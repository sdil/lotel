use std::io::Read;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use flate2::read::GzDecoder;
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::common::v1::{AnyValue, KeyValue, any_value};
use prost::Message;
use serde_json::Value;

use crate::model::{Attr, SharedStore, Span, SpanEvent, find_service_name};

pub const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_DECOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngestOutcome {
    pub ok: bool,
    pub is_json: bool,
    pub error_message: String,
}

pub fn hex_lower(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

pub fn gunzip_limited(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let decoder = GzDecoder::new(bytes);
    let mut limited = decoder.take(MAX_DECOMPRESSED_BYTES + 1);
    let mut out = Vec::with_capacity(bytes.len().min(1024 * 1024).saturating_mul(4));
    limited
        .read_to_end(&mut out)
        .map_err(|e| format!("invalid gzip body: {e}"))?;
    if out.len() as u64 > MAX_DECOMPRESSED_BYTES {
        return Err("gzip body exceeds maximum decompressed size".to_string());
    }
    Ok(out)
}

#[cfg(test)]
pub fn gzip_compress(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(bytes).expect("gzip write");
    enc.finish().expect("gzip finish")
}

fn pb_kv_to_attr(kv: &KeyValue) -> Attr {
    Attr {
        key: kv.key.clone(),
        value: kv.value.as_ref().map(pb_any_value_str).unwrap_or_default(),
    }
}

fn pb_attrs(list: &[KeyValue]) -> Vec<Attr> {
    list.iter().map(pb_kv_to_attr).collect()
}

fn pb_any_value_str(av: &AnyValue) -> String {
    match &av.value {
        Some(any_value::Value::StringValue(s)) => s.clone(),
        Some(any_value::Value::BoolValue(b)) => {
            if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        Some(any_value::Value::IntValue(i)) => i.to_string(),
        Some(any_value::Value::DoubleValue(d)) => format!("{d}"),
        Some(any_value::Value::BytesValue(b)) => hex_lower(b),
        Some(any_value::Value::ArrayValue(arr)) => {
            let items: Vec<String> = arr.values.iter().map(pb_any_value_str).collect();
            format!("[{}]", items.join(", "))
        }
        Some(any_value::Value::KvlistValue(kvl)) => {
            let parts: Vec<String> = kvl
                .values
                .iter()
                .map(|kv| format!("{}={}", kv.key, kv.value.as_ref().map(pb_any_value_str).unwrap_or_default()))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        _ => String::new(),
    }
}

pub fn spans_from_proto(req: ExportTraceServiceRequest) -> Vec<Span> {
    let mut out = Vec::new();
    for rs in req.resource_spans {
        let res_attrs: Vec<Attr> = rs
            .resource
            .as_ref()
            .map(|r| pb_attrs(&r.attributes))
            .unwrap_or_default();
        let service_name = find_service_name(&res_attrs);
        for ss in rs.scope_spans {
            let scope_name = ss.scope.as_ref().map(|s| s.name.clone()).unwrap_or_default();
            for sp in ss.spans {
                let start = sp.start_time_unix_nano;
                let end = sp.end_time_unix_nano;
                let (status_code, status_message) = match &sp.status {
                    Some(st) => (st.code, st.message.clone()),
                    None => (0, String::new()),
                };
                let events = sp
                    .events
                    .into_iter()
                    .map(|ev| SpanEvent {
                        name: ev.name,
                        time_unix_nano: ev.time_unix_nano,
                        attributes: pb_attrs(&ev.attributes),
                    })
                    .collect();
                out.push(Span {
                    trace_id: hex_lower(&sp.trace_id),
                    span_id: hex_lower(&sp.span_id),
                    parent_span_id: hex_lower(&sp.parent_span_id),
                    trace_state: sp.trace_state,
                    name: sp.name,
                    kind: sp.kind,
                    start_unix_nano: start,
                    end_unix_nano: end,
                    duration_ns: end.saturating_sub(start),
                    status_code,
                    status_message,
                    service_name: service_name.clone(),
                    scope_name: scope_name.clone(),
                    resource_attrs: res_attrs.clone(),
                    attributes: pb_attrs(&sp.attributes),
                    events,
                    seq: 0,
                });
            }
        }
    }
    out
}

pub fn parse_otlp_protobuf(body: &[u8]) -> Result<Vec<Span>, String> {
    let req = ExportTraceServiceRequest::decode(body)
        .map_err(|e| format!("invalid OTLP protobuf payload: {e}"))?;
    Ok(spans_from_proto(req))
}

fn j_str(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn j_u64(v: &Value, key: &str) -> u64 {
    match v.get(key) {
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        Some(Value::Number(n)) => n.as_u64().or_else(|| n.as_f64().map(|f| f as u64)).unwrap_or(0),
        _ => 0,
    }
}

fn j_i64_val(v: &Value) -> i64 {
    match v {
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        Value::Number(n) => n.as_i64().unwrap_or(0),
        _ => 0,
    }
}

fn is_hex_of_len(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn j_id_hex(v: &Value, key: &str) -> String {
    let raw = j_str(v, key);
    if raw.is_empty() {
        return String::new();
    }
    if is_hex_of_len(&raw, 32) || is_hex_of_len(&raw, 16) {
        return raw.to_ascii_lowercase();
    }
    if let Ok(bs) = STANDARD.decode(raw.as_bytes()) {
        if !bs.is_empty() {
            return hex_lower(&bs);
        }
    }
    if let Ok(bs) = STANDARD_NO_PAD.decode(raw.as_bytes()) {
        if !bs.is_empty() {
            return hex_lower(&bs);
        }
    }
    if is_hex_of_len(&raw, 32) || is_hex_of_len(&raw, 16) {
        return raw.to_ascii_lowercase();
    }
    raw.to_ascii_lowercase()
}

fn j_span_kind(v: &Value) -> i32 {
    match v.get("kind") {
        Some(Value::String(s)) => match s.as_str() {
            "SPAN_KIND_UNSPECIFIED" => 0,
            "SPAN_KIND_INTERNAL" => 1,
            "SPAN_KIND_SERVER" => 2,
            "SPAN_KIND_CLIENT" => 3,
            "SPAN_KIND_PRODUCER" => 4,
            "SPAN_KIND_CONSUMER" => 5,
            other => other.trim().parse::<i32>().unwrap_or(0),
        },
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        _ => 0,
    }
}

fn j_status_code(st: &Value) -> i32 {
    match st.get("code") {
        Some(Value::String(s)) => match s.as_str() {
            "STATUS_CODE_UNSET" => 0,
            "STATUS_CODE_OK" => 1,
            "STATUS_CODE_ERROR" => 2,
            other => other.trim().parse::<i32>().unwrap_or(0),
        },
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        _ => 0,
    }
}

fn j_any_value(v: &Value) -> String {
    if let Some(obj) = v.as_object() {
        if let Some(s) = obj.get("stringValue").and_then(Value::as_str) {
            return s.to_string();
        }
        if let Some(b) = obj.get("boolValue").and_then(Value::as_bool) {
            return if b { "true" } else { "false" }.to_string();
        }
        if let Some(n) = obj.get("intValue") {
            return j_i64_val(n).to_string();
        }
        if let Some(d) = obj.get("doubleValue") {
            return match d {
                Value::Number(n) => n.to_string(),
                Value::String(s) => s.clone(),
                _ => d.to_string(),
            };
        }
        if let Some(s) = obj.get("bytesValue").and_then(Value::as_str) {
            return match STANDARD.decode(s.as_bytes()) {
                Ok(bs) => hex_lower(&bs),
                Err(_) => s.to_string(),
            };
        }
        if let Some(av) = obj.get("arrayValue") {
            let items: Vec<String> = av
                .get("values")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().map(j_any_value).collect())
                .unwrap_or_default();
            return format!("[{}]", items.join(", "));
        }
        if let Some(kv) = obj.get("kvlistValue") {
            let kvs = j_key_values(kv, "values");
            let parts: Vec<String> = kvs.iter().map(|a| format!("{}={}", a.key, a.value)).collect();
            return format!("{{{}}}", parts.join(", "));
        }
    }
    match v {
        Value::String(s) => s.clone(),
        _ => v.to_string(),
    }
}

fn j_key_values(parent: &Value, field: &str) -> Vec<Attr> {
    parent
        .get(field)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|item| Attr {
                    key: j_str(item, "key"),
                    value: item.get("value").map(j_any_value).unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_otlp_json(body: &[u8]) -> Result<Vec<Span>, String> {
    let root: Value =
        serde_json::from_slice(body).map_err(|e| format!("invalid OTLP JSON payload: {e}"))?;
    let mut out = Vec::new();
    let Some(resource_spans) = root.get("resourceSpans").and_then(Value::as_array) else {
        if root.is_object() {
            return Ok(out);
        }
        return Err("invalid OTLP JSON payload: root must be an object".to_string());
    };
    for rs in resource_spans {
        let res_attrs = rs
            .get("resource")
            .map(|r| j_key_values(r, "attributes"))
            .unwrap_or_default();
        let service_name = find_service_name(&res_attrs);
        let Some(scope_spans) = rs.get("scopeSpans").and_then(Value::as_array) else {
            continue;
        };
        for ss in scope_spans {
            let scope_name = ss
                .get("scope")
                .map(|sc| j_str(sc, "name"))
                .unwrap_or_default();
            let Some(spans) = ss.get("spans").and_then(Value::as_array) else {
                continue;
            };
            for sp in spans {
                let start = j_u64(sp, "startTimeUnixNano");
                let end = j_u64(sp, "endTimeUnixNano");
                let (status_code, status_message) = match sp.get("status") {
                    Some(st) if st.is_object() => (j_status_code(st), j_str(st, "message")),
                    _ => (0, String::new()),
                };
                let attributes = j_key_values(sp, "attributes");
                let events = sp
                    .get("events")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .map(|ev| SpanEvent {
                                name: j_str(ev, "name"),
                                time_unix_nano: j_u64(ev, "timeUnixNano"),
                                attributes: j_key_values(ev, "attributes"),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                out.push(Span {
                    trace_id: j_id_hex(sp, "traceId"),
                    span_id: j_id_hex(sp, "spanId"),
                    parent_span_id: j_id_hex(sp, "parentSpanId"),
                    trace_state: j_str(sp, "traceState"),
                    name: j_str(sp, "name"),
                    kind: j_span_kind(sp),
                    start_unix_nano: start,
                    end_unix_nano: end,
                    duration_ns: end.saturating_sub(start),
                    status_code,
                    status_message,
                    service_name: service_name.clone(),
                    scope_name: scope_name.clone(),
                    resource_attrs: res_attrs.clone(),
                    attributes,
                    events,
                    seq: 0,
                });
            }
        }
    }
    Ok(out)
}

pub fn ingest_otlp_bytes(
    content_type: &str,
    content_encoding: &str,
    body: &[u8],
    store: &SharedStore,
) -> IngestOutcome {
    let enc = content_encoding.to_ascii_lowercase();
    let ct = content_type.to_ascii_lowercase();
    let is_json = ct.contains("json");

    let payload: Vec<u8> = if enc.contains("gzip") {
        match gunzip_limited(body) {
            Ok(v) => v,
            Err(_) => {
                return IngestOutcome {
                    ok: false,
                    is_json,
                    error_message: "invalid gzip body".to_string(),
                };
            }
        }
    } else {
        body.to_vec()
    };

    let parsed = if is_json {
        parse_otlp_json(&payload)
    } else {
        parse_otlp_protobuf(&payload)
    };

    match parsed {
        Ok(spans) => {
            if let Ok(mut s) = store.lock() {
                s.add_all(spans);
            }
            IngestOutcome {
                ok: true,
                is_json,
                error_message: String::new(),
            }
        }
        Err(message) => {
            eprintln!("otlp: rejected trace batch: {message}");
            IngestOutcome {
                ok: false,
                is_json,
                error_message: message,
            }
        }
    }
}

pub fn grpc_decode_batch(body: &[u8], grpc_encoding: &str) -> Result<Vec<Span>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < body.len() {
        if body.len() - pos < 5 {
            return Err("truncated gRPC message header".to_string());
        }
        let flag = body[pos];
        let msg_len = u32::from_be_bytes([body[pos + 1], body[pos + 2], body[pos + 3], body[pos + 4]]) as usize;
        pos += 5;
        if msg_len > MAX_BODY_BYTES || body.len() - pos < msg_len {
            return Err("gRPC message length out of bounds".to_string());
        }
        let slice = &body[pos..pos + msg_len];
        match flag {
            0 => {
                out.extend(parse_otlp_protobuf(slice)?);
            }
            1 => {
                if !grpc_encoding.eq_ignore_ascii_case("gzip") {
                    return Err("unsupported gRPC message compression".to_string());
                }
                let raw = gunzip_limited(slice).map_err(|_| "invalid gzip gRPC message".to_string())?;
                out.extend(parse_otlp_protobuf(&raw)?);
            }
            _ => return Err("invalid gRPC compressed flag".to_string()),
        }
        pos += msg_len;
    }
    Ok(out)
}

pub fn add_spans_to_store(store: &SharedStore, spans: Vec<Span>) {
    if spans.is_empty() {
        return;
    }
    if let Ok(mut s) = store.lock() {
        s.add_all(spans);
    }
}
