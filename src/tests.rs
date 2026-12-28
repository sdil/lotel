use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use hyper::body::Incoming;
use hyper::{Request, Response, Version};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::{TokioExecutor, TokioIo};
use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
use opentelemetry_proto::tonic::common::v1::{
    AnyValue, ArrayValue, InstrumentationScope, KeyValue, KeyValueList, any_value,
};
use opentelemetry_proto::tonic::resource::v1::Resource;
use opentelemetry_proto::tonic::trace::v1::{
    ResourceSpans, ScopeSpans, Span as ProtoSpan, Status, span::Event as ProtoEvent,
};
use prost::Message;
use rune::{App, AppSpec, ColorScheme, Env, Key, KeyEvent, MagnifyEvent, Mods, Runtime};
use tokio::task::JoinSet;

use crate::export::{build_share_html, decode_trace_json, encode_trace_json};
use crate::model::{
    Attr, SharedStore, Span, SpanEvent, Store, encode_spans_json, find_service_name,
    new_shared_store,
};
use crate::otlp::{
    grpc_decode_batch, gunzip_limited, gzip_compress, ingest_otlp_bytes, parse_otlp_json,
    parse_otlp_protobuf,
};
use crate::server::{IngestProtocol, IngestServer, start_ingest_server_on};
use crate::state::{AppState, WakeNotifier};
use crate::trace::{
    AppScreen, SortMode, TraceView, compute_map_layout, find_map_hit, fit_map_zoom, fit_str,
    fmt_dur_compact, fmt_dur_ns, plural_spans, sort_trace_summaries, status_label,
    summarize_traces, trace_spans_of,
};
use crate::ui;

fn hex_bytes(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn kv(k: &str, v: &str) -> KeyValue {
    KeyValue {
        key: k.to_string(),
        value: Some(AnyValue {
            value: Some(any_value::Value::StringValue(v.to_string())),
        }),
        key_strindex: 0,
    }
}

fn sample_proto_request() -> ExportTraceServiceRequest {
    let res_a = Resource {
        attributes: vec![kv("service.name", "checkout-service"), kv("deployment.environment", "prod")],
        ..Default::default()
    };
    let res_b = Resource {
        attributes: vec![kv("service.name", "payment-svc")],
        ..Default::default()
    };
    let tid = hex_bytes("0102030405060708090a0b0c0d0e0f10");
    let s1 = ProtoSpan {
        trace_id: tid.clone(),
        span_id: hex_bytes("a1a2a3a4a5a6a7a8"),
        parent_span_id: vec![],
        name: "GET /checkout".to_string(),
        kind: 2,
        start_time_unix_nano: 1_700_000_000_000_000_000,
        end_time_unix_nano: 1_700_000_000_123_456_789,
        status: Some(Status {
            code: 1,
            message: String::new(),
        }),
        attributes: vec![
            kv("http.method", "GET"),
            KeyValue {
                key: "count".into(),
                value: Some(AnyValue { value: Some(any_value::Value::IntValue(42)), }),
                key_strindex: 0,
            },
            KeyValue {
                key: "ok".into(),
                value: Some(AnyValue { value: Some(any_value::Value::BoolValue(true)), }),
                key_strindex: 0,
            },
            KeyValue {
                key: "tags".into(),
                value: Some(AnyValue {
                    value: Some(any_value::Value::ArrayValue(ArrayValue {
                        values: vec![
                            AnyValue { value: Some(any_value::Value::StringValue("a".into())), },
                            AnyValue { value: Some(any_value::Value::IntValue(2)), },
                        ],
                    })),
                }),
                key_strindex: 0,
            },
            KeyValue {
                key: "meta".into(),
                value: Some(AnyValue {
                    value: Some(any_value::Value::KvlistValue(KeyValueList {
                        values: vec![kv("region", "eu")],
                    })),
                }),
                key_strindex: 0,
            },
        ],
        events: vec![ProtoEvent {
            time_unix_nano: 1_700_000_000_010_000_000,
            name: "cache.hit".to_string(),
            attributes: vec![kv("key", "cart:42")],
            ..Default::default()
        }],
        ..Default::default()
    };
    let s2 = ProtoSpan {
        trace_id: tid.clone(),
        span_id: hex_bytes("b1b2b3b4b5b6b7b8"),
        parent_span_id: hex_bytes("a1a2a3a4a5a6a7a8"),
        name: "Charge".to_string(),
        kind: 3,
        start_time_unix_nano: 1_700_000_000_010_000_000,
        end_time_unix_nano: 1_700_000_000_020_000_000,
        status: Some(Status {
            code: 2,
            message: "card declined".to_string(),
        }),
        ..Default::default()
    };

    ExportTraceServiceRequest {
        resource_spans: vec![
            ResourceSpans {
                resource: Some(res_a),
                scope_spans: vec![ScopeSpans {
                    scope: Some(InstrumentationScope {
                        name: "my-tracer".to_string(),
                        ..Default::default()
                    }),
                    spans: vec![s1],
                    ..Default::default()
                }],
                ..Default::default()
            },
            ResourceSpans {
                resource: Some(res_b),
                scope_spans: vec![ScopeSpans {
                    scope: Some(InstrumentationScope {
                        name: "payments".to_string(),
                        ..Default::default()
                    }),
                    spans: vec![s2],
                    ..Default::default()
                }],
                ..Default::default()
            },
        ],
    }
}

#[test]
fn protobuf_parsing_extracts_spans_attrs_events_and_status() {
    let req = sample_proto_request();
    let bytes = req.encode_to_vec();
    let spans = parse_otlp_protobuf(&bytes).expect("valid protobuf");
    assert_eq!(spans.len(), 2);
    let s0 = &spans[0];
    assert_eq!(s0.trace_id, "0102030405060708090a0b0c0d0e0f10");
    assert_eq!(s0.span_id, "a1a2a3a4a5a6a7a8");
    assert_eq!(s0.parent_span_id, "");
    assert_eq!(s0.service_name, "checkout-service");
    assert_eq!(s0.scope_name, "my-tracer");
    assert_eq!(s0.kind, 2);
    assert_eq!(s0.status_code, 1);
    assert_eq!(s0.duration_ns, 123_456_789);
    assert!(s0.attributes.iter().any(|a| a.key == "count" && a.value == "42"));
    assert!(s0.attributes.iter().any(|a| a.key == "ok" && a.value == "true"));
    assert!(s0.attributes.iter().any(|a| a.key == "tags" && a.value == "[a, 2]"));
    assert!(s0.attributes.iter().any(|a| a.key == "meta" && a.value == "{region=eu}"));
    assert_eq!(s0.events.len(), 1);
    assert_eq!(s0.events[0].name, "cache.hit");
    assert_eq!(s0.events[0].attributes[0].value, "cart:42");
    let s1 = &spans[1];
    assert_eq!(s1.service_name, "payment-svc");
    assert_eq!(s1.status_code, 2);
    assert_eq!(s1.status_message, "card declined");
    assert_eq!(s1.parent_span_id, "a1a2a3a4a5a6a7a8");

    assert!(parse_otlp_protobuf(&[0xff, 0xff, 0xff]).is_err());
}

const TEST_JSON_PAYLOAD: &str = r#"{
  "resourceSpans": [{
    "resource": {
      "attributes": [
        {"key": "service.name", "value": {"stringValue": "checkout-service"}},
        {"key": "deployment.environment", "value": {"stringValue": "prod"}}
      ]
    },
    "scopeSpans": [{
      "scope": {"name": "my-tracer"},
      "spans": [
        {
          "traceId": "AQIDBAUGBwgJCgsMDQ4PEA==",
          "spanId": "oaKjpKWmp6g=",
          "name": "GET /checkout",
          "kind": "SPAN_KIND_SERVER",
          "startTimeUnixNano": "1700000000000000000",
          "endTimeUnixNano": "1700000000123456789",
          "status": {"code": "STATUS_CODE_OK"},
          "attributes": [
            {"key": "http.method", "value": {"stringValue": "GET"}},
            {"key": "count", "value": {"intValue": "42"}},
            {"key": "ok", "value": {"boolValue": true}},
            {"key": "ratio", "value": {"doubleValue": 1.5}},
            {"key": "tags", "value": {"arrayValue": {"values": [{"stringValue": "a"}, {"intValue": "2"}]}}},
            {"key": "meta", "value": {"kvlistValue": {"values": [{"key": "region", "value": {"stringValue": "eu"}}]}}}
          ],
          "events": [{
            "name": "checkout.start",
            "timeUnixNano": "1700000000005000000",
            "attributes": [{"key": "cart.items", "value": {"intValue": 3}}]
          }]
        },
        {
          "traceId": "4bf92f3577b34da6a3ce929d0e0e4736",
          "spanId": "b1b2b3b4b5b6b7b8",
          "parentSpanId": "oaKjpKWmp6g=",
          "name": "Charge",
          "kind": 3,
          "startTimeUnixNano": 1700000000100000000,
          "endTimeUnixNano": 1700000000200000000,
          "status": {"code": "STATUS_CODE_ERROR", "message": "declined"}
        }
      ]
    }]
  }]
}"#;

#[test]
fn json_parsing_handles_base64_and_hex_ids_enums_and_values() {
    let spans = parse_otlp_json(TEST_JSON_PAYLOAD.as_bytes()).expect("valid json");
    assert_eq!(spans.len(), 2);
    let s0 = &spans[0];
    assert_eq!(s0.trace_id, "0102030405060708090a0b0c0d0e0f10");
    assert_eq!(s0.span_id, "a1a2a3a4a5a6a7a8");
    assert_eq!(s0.parent_span_id, "");
    assert_eq!(s0.name, "GET /checkout");
    assert_eq!(s0.kind, 2);
    assert_eq!(s0.status_code, 1);
    assert_eq!(s0.start_unix_nano, 1_700_000_000_000_000_000);
    assert_eq!(s0.end_unix_nano, 1_700_000_000_123_456_789);
    assert_eq!(s0.duration_ns, 123_456_789);
    assert_eq!(s0.service_name, "checkout-service");
    assert_eq!(s0.scope_name, "my-tracer");
    assert!(s0.attributes.iter().any(|a| a.key == "ratio" && a.value == "1.5"));
    assert!(s0.attributes.iter().any(|a| a.key == "tags" && a.value == "[a, 2]"));
    assert!(s0.attributes.iter().any(|a| a.key == "meta" && a.value == "{region=eu}"));
    assert_eq!(s0.events.len(), 1);
    assert_eq!(s0.events[0].attributes[0].value, "3");

    let s1 = &spans[1];
    assert_eq!(s1.trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
    assert_eq!(s1.kind, 3);
    assert_eq!(s1.status_code, 2);
    assert_eq!(s1.status_message, "declined");
    assert_eq!(s1.parent_span_id, "a1a2a3a4a5a6a7a8");

    assert!(parse_otlp_json(b"not json").is_err());
    assert!(parse_otlp_json(b"[]").is_err());
    assert_eq!(parse_otlp_json(b"{}").unwrap().len(), 0);
}

#[test]
fn gzip_and_ingest_and_grpc_framing_work() {
    let store = new_shared_store();
    let gz_json = gzip_compress(TEST_JSON_PAYLOAD.as_bytes());
    let out = ingest_otlp_bytes("application/json", "gzip", &gz_json, &store);
    assert!(out.ok && out.is_json);
    assert_eq!(store.lock().unwrap().len(), 2);

    let pb = sample_proto_request().encode_to_vec();
    let gz_pb = gzip_compress(&pb);
    let out2 = ingest_otlp_bytes("application/x-protobuf", "gzip", &gz_pb, &store);
    assert!(out2.ok && !out2.is_json);
    assert_eq!(store.lock().unwrap().len(), 4);

    let bad = ingest_otlp_bytes("application/json", "gzip", b"not gzip", &store);
    assert!(!bad.ok && bad.error_message.contains("gzip"));

    // gRPC framing: uncompressed + compressed frames in one body with grpc-encoding gzip
    let mut body = Vec::new();
    body.push(0u8);
    body.extend_from_slice(&(pb.len() as u32).to_be_bytes());
    body.extend_from_slice(&pb);
    body.push(1u8);
    body.extend_from_slice(&(gz_pb.len() as u32).to_be_bytes());
    body.extend_from_slice(&gz_pb);
    let decoded = grpc_decode_batch(&body, "gzip").expect("grpc decode");
    assert_eq!(decoded.len(), 4);
    assert!(grpc_decode_batch(&body, "identity").is_err());
    assert!(grpc_decode_batch(&[0, 0, 0], "identity").is_err());

    assert_eq!(gunzip_limited(&gz_pb).unwrap(), pb);
}

#[test]
fn store_caps_at_50000_spans_and_encodes_json() {
    let mut st = Store::new();
    let mut batch = Vec::new();
    for i in 0..60_000u64 {
        let mut sp = Span::new(
            "svc",
            "scope",
            vec![],
            format!("{i:032x}"),
            format!("{:016x}", i % 1000),
            "",
            "op",
            100 + i,
            200 + i,
        );
        sp.attributes = vec![Attr {
            key: "k".into(),
            value: "v".into(),
        }];
        batch.push(sp);
    }
    st.add_all(batch);
    assert_eq!(st.len(), 50_000);
    let snap = st.snapshot();
    assert_eq!(snap.len(), 50_000);
    assert_eq!(snap[0].seq, 10_000);
    assert_eq!(snap[0].start_unix_nano, 100 + 10_000);
    assert_eq!(snap[49_999].seq, 59_999);
    let json = encode_spans_json(&snap[..2]);
    let v: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2);
    assert_eq!(v[0]["serviceName"], "svc");
    assert!(v[0]["startUnixNano"].is_string());
    st.clear_all();
    assert!(st.is_empty());
    assert_eq!(st.snapshot().len(), 0);

    let attrs = vec![
        Attr { key: "other".into(), value: "x".into() },
        Attr { key: "service.name".into(), value: "web".into() },
    ];
    assert_eq!(find_service_name(&attrs), "web");
}

#[test]
fn formatting_helpers_match_expected_strings() {
    assert_eq!(fmt_dur_ns(500), "500 ns");
    assert_eq!(fmt_dur_ns(1_500), "1.5 µs");
    assert_eq!(fmt_dur_ns(1_234_567), "1.23 ms");
    assert_eq!(fmt_dur_ns(1_500_000_000), "1.500 s");
    assert_eq!(fmt_dur_compact(15_000), "15 µs");
    assert_eq!(fmt_dur_compact(1_200), "1.2 µs");
    assert_eq!(fmt_dur_compact(1_500_000), "1.5 ms");
    assert_eq!(plural_spans(1), "1 span");
    assert_eq!(plural_spans(3), "3 spans");
    assert_eq!(status_label(2), "ERROR");
    assert_eq!(fit_str("hello", 10), "hello");
    let t = fit_str("abcdefghij", 5);
    assert_eq!(t, "abcd…");
    assert!(fit_str("🦀🦀🦀🦀🦀", 3).ends_with('…'));
}

fn mk_span(tid: &str, sid: &str, pid: &str, name: &str, svc: &str, start_off: u64, dur: u64, status: i32) -> Span {
    let start = 1_700_000_000_000_000_000 + start_off;
    Span {
        trace_id: tid.to_string(),
        span_id: sid.to_string(),
        parent_span_id: pid.to_string(),
        trace_state: String::new(),
        name: name.to_string(),
        kind: 2,
        start_unix_nano: start,
        end_unix_nano: start + dur,
        duration_ns: dur,
        status_code: status,
        status_message: if status == 2 { "failed".to_string() } else { String::new() },
        service_name: svc.to_string(),
        scope_name: "test-scope".to_string(),
        resource_attrs: vec![Attr { key: "service.name".into(), value: svc.to_string() }],
        attributes: vec![Attr { key: "http.method".into(), value: "GET".into() }],
        events: vec![],
        seq: 0,
    }
}

fn make_test_spans() -> Vec<Span> {
    let base_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let base_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    vec![
        mk_span(base_a, "root000000000001", "", "GET /checkout", "frontend", 0, 100_000_000, 2),
        mk_span(base_a, "child0000000002", "root000000000001", "checkout", "api", 10_000_000, 80_000_000, 2),
        mk_span(base_a, "gc000000000003", "child0000000002", "cache.get", "redis-svc", 15_000_000, 10_000_000, 0),
        mk_span(base_a, "pay00000000004", "child0000000002", "pay.charge", "pay-svc", 30_000_000, 30_000_000, 2),
        mk_span(base_a, "paydb000000005", "pay00000000004", "db.query", "pay-svc", 35_000_000, 10_000_000, 0),
        mk_span(base_a, "notify00000006", "child0000000002", "notify", "api", 65_000_000, 10_000_000, 0),
        mk_span(base_b, "broot0000000007", "", "GET /health", "frontend", 200_000_000, 5_000_000, 1),
        mk_span(base_b, "bchild00000008", "broot0000000007", "health.db", "api", 201_000_000, 2_000_000, 1),
    ]
}

fn test_app_state(spans: Vec<Span>) -> AppState {
    let store = new_shared_store();
    store.lock().unwrap().add_all(spans);
    AppState::new(store, WakeNotifier::default(), 4317, 4318)
}

#[test]
fn trace_summary_filter_tree_and_state_transitions() {
    let mut s = test_app_state(make_test_spans());
    assert_eq!(s.spans.len(), 8);
    let all = summarize_traces(&s.spans, "");
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].trace_id, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"); // newest first
    assert_eq!(all[1].root_name, "GET /checkout");
    assert_eq!(all[1].span_count, 6);
    assert_eq!(all[1].err_count, 3);
    assert_eq!(all[1].dur_ns, 100_000_000);
    assert_eq!(summarize_traces(&s.spans, "checkout").len(), 1);
    assert_eq!(summarize_traces(&s.spans, "HEALTH").len(), 1);
    assert!(summarize_traces(&s.spans, "nonexistent-xyz").is_empty());

    // Sort modes: duration puts the longest trace first, time keeps newest first.
    let mut by_dur = summarize_traces(&s.spans, "");
    sort_trace_summaries(&mut by_dur, SortMode::Duration);
    assert_eq!(by_dur[0].trace_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(by_dur[1].trace_id, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    let mut by_time = summarize_traces(&s.spans, "");
    sort_trace_summaries(&mut by_time, SortMode::Time);
    assert_eq!(by_time[0].trace_id, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");

    // Open trace defaults to Both with root selected.
    s.open_trace("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(s.screen, AppScreen::Trace);
    assert_eq!(s.trace_view, TraceView::Both);
    assert_eq!(s.selected_span, "root000000000001");

    let t_spans = trace_spans_of(&s.spans, &s.trace_id);
    assert_eq!(s.trace_rows(&t_spans, true).len(), 6);

    // Collapse child -> its 4 descendants hide.
    s.toggle_collapse("child0000000002");
    let after = s.trace_rows(&t_spans, true);
    assert_eq!(after.len(), 2);
    assert!(after[1].collapsed);
    assert_eq!(after[1].hidden, 4);

    // Collapse all leaves only root; expand all restores 6.
    s.collapse_all();
    assert_eq!(s.trace_rows(&t_spans, true).len(), 1);
    s.expand_all();
    assert_eq!(s.trace_rows(&t_spans, true).len(), 6);

    // Selecting hidden descendant uncollapses ancestors and highlights service on map.
    s.toggle_collapse("pay00000000004");
    assert_eq!(s.trace_rows(&t_spans, true).len(), 5);
    s.select_span("paydb000000005", None);
    assert_eq!(s.selected_span, "paydb000000005");
    assert_eq!(s.selected_map_svc, "pay-svc");
    assert_eq!(s.trace_rows(&t_spans, true).len(), 6);

    // Resizable span column state.
    assert!(s.span_col_w < 0.0);
    s.col_drag_start(700.0);
    s.col_drag_move(-120.0);
    assert!((s.span_col_w - 580.0).abs() < 0.01);
    s.col_width_reset();
    assert!(s.span_col_w < 0.0);

    // Back / clear.
    s.back();
    assert_eq!(s.screen, AppScreen::List);
    s.clear();
    assert!(s.spans.is_empty());
    assert!(s.store.lock().unwrap().is_empty());
}

#[test]
fn trace_search_matches_every_span_field_attribute_and_event_and_keeps_whole_trace() {
    let tid_a = "cccccccccccccccccccccccccccccccc";
    let tid_b = "dddddddddddddddddddddddddddddddd";
    let mut root = mk_span(tid_a, "croot00000000001", "", "POST /order", "orders-api", 0, 50_000, 2);
    root.attributes = vec![
        Attr { key: "http.route".into(), value: "/orders/{id}".into() },
        Attr { key: "http.status_code".into(), value: "503".into() },
    ];
    root.resource_attrs = vec![
        Attr { key: "service.name".into(), value: "orders-api".into() },
        Attr { key: "deployment.environment".into(), value: "canary-eu".into() },
    ];
    root.status_message = "upstream unavailable".into();
    root.events = vec![crate::model::SpanEvent {
        name: "exception".into(),
        time_unix_nano: root.start_unix_nano + 10,
        attributes: vec![Attr {
            key: "exception.message".into(),
            value: "card declined at gateway".into(),
        }],
    }];
    let mut child = mk_span(tid_a, "cchild0000000002", "croot00000000001", "db.query", "orders-db", 10_000, 20_000, 0);
    child.scope_name = "sqlx-tracer".into();
    let other = mk_span(tid_b, "droot00000000001", "", "GET /health", "health-api", 100_000, 5_000, 1);
    let spans: Vec<_> = [root, child, other].into_iter().map(Arc::new).collect();

    for query in [
        "canary-eu",             // resource attribute value
        "deployment.environment", // resource attribute key
        "http.route",            // span attribute key
        "/orders/{id}",          // span attribute value
        "503",                   // numeric attribute value
        "upstream unavailable",  // status message
        "exception.message",     // event attribute key
        "card declined",         // event attribute value
        "sqlx-tracer",           // instrumentation scope
        "cchild0000000002",      // span id
        "orders-db",             // child span service
        "ERROR",                 // status label
    ] {
        let hits = summarize_traces(&spans, query);
        assert_eq!(hits.len(), 1, "query {query:?} should match trace A only");
        assert_eq!(hits[0].trace_id, tid_a);
        // The whole trace is reported, not just the matching span.
        assert_eq!(hits[0].span_count, 2, "query {query:?}");
        assert_eq!(hits[0].err_count, 1, "query {query:?}");
        assert_eq!(hits[0].dur_ns, 50_000, "query {query:?}");
        assert_eq!(hits[0].root_name, "POST /order", "query {query:?}");
    }
    assert!(summarize_traces(&spans, "no-such-value-xyz").is_empty());

    // Search previews identify every matched span and the matching field/value.
    let by_event = summarize_traces(&spans, "card declined");
    assert_eq!(by_event[0].matches.len(), 1);
    let pv = &by_event[0].matches[0];
    assert_eq!(pv.span_id, "croot00000000001");
    assert_eq!(pv.span_name, "POST /order");
    assert!(pv.detail.contains("event exception"), "detail: {}", pv.detail);
    assert!(pv.detail.contains("exception.message = card declined at gateway"), "detail: {}", pv.detail);

    let by_service = summarize_traces(&spans, "orders-db");
    assert_eq!(by_service[0].matches.len(), 1);
    let pv = &by_service[0].matches[0];
    assert_eq!(pv.span_id, "cchild0000000002");
    assert_eq!(pv.span_name, "db.query");
    assert_eq!(pv.service_name, "orders-db");
    assert!(pv.detail.contains("service: orders-db"));

    let by_res = summarize_traces(&spans, "canary-eu");
    let pv = &by_res[0].matches[0];
    assert_eq!(pv.span_id, "croot00000000001");
    assert!(pv.detail.contains("resource deployment.environment = canary-eu"), "detail: {}", pv.detail);

    let by_attr = summarize_traces(&spans, "503");
    let pv = &by_attr[0].matches[0];
    assert!(pv.detail.contains("attribute http.status_code = 503"), "detail: {}", pv.detail);

    // Multiple matching spans in a trace are all returned, in span order.
    let multi = summarize_traces(&spans, "orders");
    assert_eq!(multi[0].matches.len(), 2);
    assert_eq!(multi[0].matches[0].span_id, "croot00000000001");
    assert_eq!(multi[0].matches[0].service_name, "orders-api");
    assert_eq!(multi[0].matches[1].span_id, "cchild0000000002");
    assert_eq!(multi[0].matches[1].service_name, "orders-db");

    // With no filter there are no match previews.
    let unfiltered = summarize_traces(&spans, "");
    assert_eq!(unfiltered.len(), 2);
    assert!(unfiltered.iter().all(|t| t.matches.is_empty()));
}

#[test]
fn service_map_layout_hit_test_zoom_and_global_drilldown() {
    let mut s = test_app_state(make_test_spans());
    let scope = trace_spans_of(&s.spans, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let layout = compute_map_layout(&scope, 1.0, 0.0, 0.0);
    assert_eq!(layout.nodes.len(), 5); // client + frontend, api, redis-svc, pay-svc
    assert!(layout.edges.len() >= 3);

    for n in &layout.nodes {
        if n.key == "pay-svc" {
            assert_eq!(find_map_hit(&layout, n.x + n.w * 0.5, n.y + n.h * 0.5).as_deref(), Some("pay-svc"));
            s.map_click_at(n.x + n.w * 0.5, n.y + n.h * 0.5);
            assert_eq!(s.selected_map_svc, "pay-svc");
        }
    }

    s.open_global_map();
    assert_eq!(s.screen, AppScreen::GlobalMap);
    let before_zoom = s.map_zoom;
    s.zoom_in();
    assert!(s.map_zoom > before_zoom);
    s.zoom_reset();
    for _ in 0..30 {
        s.zoom_out();
    }
    assert!(s.map_zoom >= 0.4);
    let fz = fit_map_zoom(&s.spans, 100.0, 100.0);
    assert!(fz >= 0.44);

    s.pick_map_span("paydb000000005", None);
    assert_eq!(s.screen, AppScreen::Trace);
    assert_eq!(s.trace_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(s.selected_span, "paydb000000005");
}

// ---------------- Real network server tests ----------------

fn parse_http1(raw: &[u8]) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let sep = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("header end");
    let head = String::from_utf8_lossy(&raw[..sep]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut headers = Vec::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    let body = raw[sep + 4..].to_vec();
    (status, headers, body)
}

fn raw_tcp(port: u16, bytes: &[u8]) -> Vec<u8> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(bytes).unwrap();
    s.flush().unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    out
}

fn build_grpc_frame(payload: &[u8], gzip: bool) -> Vec<u8> {
    let data = if gzip { gzip_compress(payload) } else { payload.to_vec() };
    let mut out = Vec::with_capacity(5 + data.len());
    out.push(if gzip { 1 } else { 0 });
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&data);
    out
}

async fn http2_client(port: u16) -> (hyper::client::conn::http2::SendRequest<Full<Bytes>>, tokio::task::JoinHandle<()>) {
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("tcp connect");
    let (sender, conn) = hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
        .await
        .expect("h2 handshake");
    let task = tokio::spawn(async move {
        let _ = conn.await;
    });
    (sender, task)
}

async fn send_grpc_export(
    sender: &hyper::client::conn::http2::SendRequest<Full<Bytes>>,
    frame: Vec<u8>,
    grpc_encoding: &str,
) -> (u16, Vec<u8>, Option<String>, hyper::HeaderMap) {
    let mut builder = Request::builder()
        .method("POST")
        .uri("http://localhost/opentelemetry.proto.collector.trace.v1.TraceService/Export")
        .version(Version::HTTP_2)
        .header("content-type", "application/grpc")
        .header("te", "trailers");
    if !grpc_encoding.is_empty() {
        builder = builder.header("grpc-encoding", grpc_encoding);
    }
    let req = builder.body(Full::new(Bytes::from(frame))).unwrap();
    let mut sender = sender.clone();
    let resp: Response<Incoming> = sender.send_request(req).await.expect("send_request");
    read_resp(resp).await
}

async fn read_resp(resp: Response<Incoming>) -> (u16, Vec<u8>, Option<String>, hyper::HeaderMap) {
    let status = resp.status().as_u16();
    let mut trailers = None;
    let mut body = resp.into_body();
    let mut bytes = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.expect("frame");
        match frame.into_data() {
            Ok(d) => bytes.extend_from_slice(&d),
            Err(f) => {
                if let Ok(t) = f.into_trailers() {
                    trailers = Some(t);
                }
            }
        }
    }
    let gs = trailers
        .as_ref()
        .and_then(|t| t.get("grpc-status"))
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    (status, bytes, gs, trailers.unwrap_or_default())
}

fn start_test_server(protocol: IngestProtocol) -> (IngestServer, SharedStore) {
    let store = new_shared_store();
    let srv = start_ingest_server_on(
        "127.0.0.1:0",
        protocol,
        store.clone(),
        WakeNotifier::default(),
    )
    .expect("start server");
    (srv, store)
}

#[test]
fn http1_json_protobuf_gzip_chunked_and_helper_endpoints() {
    let (srv, store) = start_test_server(IngestProtocol::Http);
    let port = srv.local_addr.port();

    // Health check
    let raw = raw_tcp(port, format!("GET /healthz HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n").as_bytes());
    let (st, _, body) = parse_http1(&raw);
    assert_eq!(st, 200);
    assert_eq!(body, b"ok");

    // JSON POST
    let json = TEST_JSON_PAYLOAD.as_bytes();
    let req = format!(
        "POST /v1/traces HTTP/1.1\r\nHost: localhost:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        json.len()
    );
    let mut raw_req = req.into_bytes();
    raw_req.extend_from_slice(json);
    let (st, _, body) = parse_http1(&raw_tcp(port, &raw_req));
    assert_eq!(st, 200);
    assert_eq!(body, b"{}");

    // gzipped protobuf POST
    let pb = gzip_compress(&sample_proto_request().encode_to_vec());
    let req = format!(
        "POST /v1/traces HTTP/1.1\r\nHost: localhost:{port}\r\nContent-Type: application/x-protobuf\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        pb.len()
    );
    let mut raw_req = req.into_bytes();
    raw_req.extend_from_slice(&pb);
    let (st, _, _) = parse_http1(&raw_tcp(port, &raw_req));
    assert_eq!(st, 200);

    // Chunked JSON POST (split into small chunks with chunk extensions)
    let mut clean = Vec::new();
    for piece in TEST_JSON_PAYLOAD.as_bytes().chunks(37) {
        clean.extend_from_slice(format!("{:x};ext=1\r\n", piece.len()).as_bytes());
        clean.extend_from_slice(piece);
        clean.extend_from_slice(b"\r\n");
    }
    clean.extend_from_slice(b"0\r\n\r\n");
    let req = format!(
        "POST /v1/traces HTTP/1.1\r\nHost: localhost:{port}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    );
    let mut raw_req = req.into_bytes();
    raw_req.extend_from_slice(&clean);
    let (st, _, _) = parse_http1(&raw_tcp(port, &raw_req));
    assert_eq!(st, 200);

    assert_eq!(store.lock().unwrap().len(), 6);

    // /api/traces JSON endpoint
    let raw = raw_tcp(port, format!("GET /api/traces HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").as_bytes());
    let (st, _, body) = parse_http1(&raw);
    assert_eq!(st, 200);
    let arr: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(arr.as_array().unwrap().len(), 6);

    // Bad JSON -> 400
    let bad = b"POST /v1/traces HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 3\r\nConnection: close\r\n\r\nxxx";
    let (st, _, _) = parse_http1(&raw_tcp(port, bad));
    assert_eq!(st, 400);

    // Clear endpoint empties store
    let raw = raw_tcp(port, format!("POST /clear HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes());
    assert_eq!(parse_http1(&raw).0, 200);
    assert!(store.lock().unwrap().is_empty());

    srv.stop();
}

#[test]
fn grpc_http2_ingest_and_24_held_persistent_connections_without_starvation() {
    let (srv, store) = start_test_server(IngestProtocol::Grpc);
    let port = srv.local_addr.port();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async move {
        let pb = sample_proto_request().encode_to_vec();

        // Open 24 persistent HTTP/2 gRPC connections and keep them idle.
        let mut senders = Vec::new();
        for _ in 0..24 {
            let (s, _task) = http2_client(port).await;
            senders.push(s);
        }

        // While all 24 are held open & idle, other clients must still succeed.
        let (s_main, _t_main) = http2_client(port).await;
        let (st, body, gs, _) = send_grpc_export(&s_main, build_grpc_frame(&pb, false), "").await;
        assert_eq!(st, 200);
        assert_eq!(body, vec![0, 0, 0, 0, 0]);
        assert_eq!(gs.as_deref(), Some("0"));

        let (st, _, gs, _) = send_grpc_export(&s_main, build_grpc_frame(&pb, true), "gzip").await;
        assert_eq!(st, 200);
        assert_eq!(gs.as_deref(), Some("0"));

        // gRPC over HTTP/2 error path: invalid protobuf -> grpc-status 3
        let (st, _, gs, trailers) = send_grpc_export(&s_main, build_grpc_frame(&[0xff, 0xff], false), "").await;
        assert_eq!(st, 200);
        assert_eq!(gs.as_deref(), Some("3"));
        assert!(trailers.contains_key("grpc-message"));

        // Now release all 24 held connections to send gRPC requests concurrently.
        let mut set = JoinSet::new();
        for s in &senders {
            let s = s.clone();
            let pb = pb.clone();
            set.spawn(async move {
                let (st, body, gs, _) = send_grpc_export(&s, build_grpc_frame(&pb, false), "identity").await;
                st == 200 && body == vec![0, 0, 0, 0, 0] && gs.as_deref() == Some("0")
            });
        }
        while let Some(res) = set.join_next().await {
            assert!(res.unwrap(), "held gRPC connection request failed");
        }

        let expected = 2 /* identity */ + 2 /* gzip */ + 48 /* 24 held */;
        assert_eq!(store.lock().unwrap().len(), expected);
    });

    srv.stop();
}

#[test]
fn separate_http_and_grpc_ports_ingest_independently_and_reject_cross_protocol() {
    let store = new_shared_store();
    let notifier = WakeNotifier::default();
    let http_srv = start_ingest_server_on(
        "127.0.0.1:0",
        IngestProtocol::Http,
        store.clone(),
        notifier.clone(),
    )
    .expect("start HTTP server");
    let grpc_srv = start_ingest_server_on(
        "127.0.0.1:0",
        IngestProtocol::Grpc,
        store.clone(),
        notifier,
    )
    .expect("start gRPC server");
    let http_port = http_srv.local_addr.port();
    let grpc_port = grpc_srv.local_addr.port();
    assert_ne!(http_port, grpc_port);

    // OTLP/HTTP JSON on the HTTP port works.
    let json = TEST_JSON_PAYLOAD.as_bytes();
    let req = format!(
        "POST /v1/traces HTTP/1.1\r\nHost: localhost:{http_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        json.len()
    );
    let mut raw = req.into_bytes();
    raw.extend_from_slice(json);
    assert_eq!(parse_http1(&raw_tcp(http_port, &raw)).0, 200);

    // HTTP POST /v1/traces is not accepted on the gRPC port.
    let wrong = raw_tcp(grpc_port, &raw);
    assert_eq!(parse_http1(&wrong).0, 404);
    assert_eq!(store.lock().unwrap().len(), 2);

    // Health exists on both ports, helper endpoints on HTTP.
    for p in [http_port, grpc_port] {
        let h = raw_tcp(p, b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        assert_eq!(parse_http1(&h).0, 200);
    }
    let traces = raw_tcp(http_port, b"GET /api/traces HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    let (st, _, body) = parse_http1(&traces);
    assert_eq!(st, 200);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap().as_array().unwrap().len(), 2);

    // gRPC Export works on the gRPC port and is rejected on the HTTP port;
    // OTLP/HTTP JSON over HTTP/2 works on the HTTP port.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let pb = sample_proto_request().encode_to_vec();
        let (g, _tg) = http2_client(grpc_port).await;
        let (st, body, gs, _) = send_grpc_export(&g, build_grpc_frame(&pb, false), "").await;
        assert_eq!(st, 200);
        assert_eq!(body, vec![0, 0, 0, 0, 0]);
        assert_eq!(gs.as_deref(), Some("0"));

        let (h, _th) = http2_client(http_port).await;
        let (st, _, gs, _) = send_grpc_export(&h, build_grpc_frame(&pb, false), "").await;
        assert_eq!(st, 404, "gRPC Export must be rejected on the HTTP port");
        assert_eq!(gs, None);

        let req = Request::builder()
            .method("POST")
            .uri("http://localhost/v1/traces")
            .version(Version::HTTP_2)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from_static(TEST_JSON_PAYLOAD.as_bytes())))
            .unwrap();
        let mut m = h.clone();
        let resp = m.send_request(req).await.unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"{}");
    });
    // 2 from initial HTTP JSON + 2 from gRPC Export + 2 from HTTP/2 JSON.
    assert_eq!(store.lock().unwrap().len(), 6);

    http_srv.stop();
    grpc_srv.stop();
}

// ---------------- Headless Rune UI interaction & layout tests ----------------

fn make_ui_rt(spans: Vec<Span>) -> Runtime<AppState> {
    let state = test_app_state(spans);
    let spec = AppSpec {
        min_size: None,
        scenes: &[],
        setup: None,
        poll: None,
        on_key: Some(ui::on_key),
        ..AppSpec::without_init("OTel Viewer Test", (1440.0, 920.0), ui::view)
    };
    App::new(spec)
        .with_state(state)
        .color_scheme(ColorScheme::Dark)
        .headless_runtime((1440.0, 920.0), Env::new(true, 1.0))
}

fn click_key(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("element '{key}' not found in frame"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
}

fn rect_of(rt: &Runtime<AppState>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("no element with key {key}"))
        .rect
}

#[test]
fn ui_navbar_top_margin_cards_open_both_map_and_waterfall_and_interactions() {
    let mut rt = make_ui_rt(make_test_spans());
    rt.frame(0.0);
    assert_eq!(rt.state.screen, AppScreen::List);

    // Top navbar: 26pt top margin so buttons clear traffic lights (y=6..20), divider below.
    let navbar = rect_of(&rt, "top-navbar");
    assert_eq!(navbar[3], 77.0);
    let live_rect = rect_of(&rt, "live-btn");
    assert!(live_rect[1] >= 26.0, "Live button top {} should be >= 26pt", live_rect[1]);
    assert!(rt.find("gmap-btn").is_none(), "Service map button should be removed from the navbar");
    assert!(rt.find("theme-btn").is_none(), "Theme toggle should live in Settings, not the navbar");
    assert!(rt.find("clear-btn").is_some());
    assert!(rt.find("main-search-field").is_some());

    // Main screen top part shows the service map across all traces.
    let main_map = rect_of(&rt, "main-map-card");
    assert!(rt.find("main-map-map-canvas").is_some());
    assert!(rt.find("main-map-map-side").is_some());
    assert!(rt.find("main-map-height-grip").is_some());
    assert!(main_map[1] >= navbar[3]);

    // Filter bar sits below the service map and above trace cards.
    let filter_rect = rect_of(&rt, "main-filter-bar");
    assert!(filter_rect[1] >= main_map[1] + main_map[3]);
    let card_rect = rect_of(&rt, "trace-card-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    assert!(card_rect[1] >= filter_rect[1] + filter_rect[3]);

    // Click trace A card -> Trace detail in Both mode with map + waterfall + inspector.
    click_key(&mut rt, "trace-card-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(rt.state.screen, AppScreen::Trace);
    assert_eq!(rt.state.trace_view, TraceView::Both);
    assert!(rt.find("trace-map-card").is_some());
    assert!(rt.find("wf-col").is_some());
    assert!(rt.find("inspector-scroll").is_some());
    assert_eq!(rt.state.selected_span, "root000000000001");

    // Default Span column takes remaining left width; header aligns with rows.
    let head_name = rect_of(&rt, "wf-head-name");
    assert!(head_name[2] > 480.0, "Span column default width {} should take most left width", head_name[2]);
    let all_names: Vec<[f32; 4]> = rt
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref() == Some("wf-row-name"))
        .map(|e| e.rect)
        .collect();
    assert!(!all_names.is_empty());
    for r in &all_names {
        assert!((r[2] - head_name[2]).abs() < 1.0, "row name width {} != header {}", r[2], head_name[2]);
    }

    // Clicking a span row in waterfall highlights its service on the map and updates inspector.
    click_key(&mut rt, "wf-row-pay00000000004");
    assert_eq!(rt.state.selected_span, "pay00000000004");
    assert_eq!(rt.state.selected_map_svc, "pay-svc");

    click_key(&mut rt, "wf-row-gc000000000003");
    assert_eq!(rt.state.selected_span, "gc000000000003");
    assert_eq!(rt.state.selected_map_svc, "redis-svc");

    // Twister collapse / Expand all / Collapse all.
    click_key(&mut rt, "wf-tw-child0000000002");
    assert!(rt.state.collapsed.contains("child0000000002"));
    assert!(rt.find("wf-row-gc000000000003").is_none());
    click_key(&mut rt, "expand-btn");
    assert!(rt.state.collapsed.is_empty());
    click_key(&mut rt, "collapse-btn");
    assert_eq!(rt.state.trace_rows(&trace_spans_of(&rt.state.spans, &rt.state.trace_id), true).len(), 1);
    click_key(&mut rt, "expand-btn");

    // Drag divider to resize Span column, then verify it stays aligned.
    let before_hw = rect_of(&rt, "wf-head-name")[2];
    let (gx, gy) = rt.find("wf-col-split").unwrap();
    rt.pointer_down(gx, gy);
    rt.pointer_move(gx - 50.0, gy);
    rt.pointer_move(gx - 130.0, gy);
    rt.frame(0.016);
    rt.pointer_up(gx - 130.0, gy);
    rt.frame(0.032);
    assert!(rt.state.span_col_w > 0.0, "drag should switch from auto to fixed width");
    let after_hw = rect_of(&rt, "wf-head-name")[2];
    assert!((after_hw - (before_hw - 130.0)).abs() < 3.0, "expected ~{} after drag, got {}", before_hw - 130.0, after_hw);

    // Theme toggle lives in the Settings panel (with sun/moon icon).
    assert!(!rt.state.light_mode);
    click_key(&mut rt, "settings-btn");
    assert!(rt.find("settings-panel").is_some());
    assert!(rt.find("settings-theme-btn").is_some());
    click_key(&mut rt, "settings-theme-btn");
    assert!(rt.state.light_mode);
    click_key(&mut rt, "settings-theme-btn");
    assert!(!rt.state.light_mode);
    click_key(&mut rt, "settings-close");
    assert!(!rt.state.settings_open);

    // Map / Waterfall / Both switcher.
    click_key(&mut rt, "tv-map");
    assert_eq!(rt.state.trace_view, TraceView::Map);
    assert!(rt.find("trace-map-card").is_some());
    assert!(rt.find("wf-col").is_none());
    click_key(&mut rt, "tv-wf");
    assert_eq!(rt.state.trace_view, TraceView::Waterfall);
    assert!(rt.find("trace-map-card").is_none());
    assert!(rt.find("wf-col").is_some());
    click_key(&mut rt, "tv-both");
    assert_eq!(rt.state.trace_view, TraceView::Both);
    assert!(rt.find("trace-map-card").is_some());
    assert!(rt.find("wf-col").is_some());

    // Zoom buttons work and never collapse map/waterfall containers.
    let z0 = rt.state.map_zoom;
    click_key(&mut rt, "trace-z-in");
    assert!(rt.state.map_zoom > z0);
    assert!(rt.find("trace-map-card").is_some());
    click_key(&mut rt, "trace-z-out");
    click_key(&mut rt, "trace-z-reset");
    assert!(rt.find("wf-col").is_some());

    // Escape returns to list.
    rt.key(KeyEvent { key: Key::Escape, mods: Mods::NONE });
    rt.frame(0.05);
    assert_eq!(rt.state.screen, AppScreen::List);

    // Back on the main screen the service map is still there; clicking a span
    // in its side panel opens that trace directly.
    assert!(rt.find("main-map-card").is_some());
    assert!(rt.find("map-sp-item-0").is_some());
    click_key(&mut rt, "map-sp-item-0");
    assert_eq!(rt.state.screen, AppScreen::Trace);
    click_key(&mut rt, "back-btn");
    assert_eq!(rt.state.screen, AppScreen::List);

    // Clear empties store and state.
    click_key(&mut rt, "clear-btn");
    assert!(rt.state.spans.is_empty());
    assert!(rt.state.store.lock().unwrap().is_empty());
}

#[test]
fn ui_search_field_typing_match_count_and_clear_filter() {
    let mut rt = make_ui_rt(make_test_spans());
    rt.frame(0.0);
    click_key(&mut rt, "main-search-field");
    assert_eq!(rt.state.filter_edit.text, "");

    for ch in ["p", "a", "y"] {
        rt.key(KeyEvent {
            key: Key::Text(ch.to_string()),
            mods: Mods::NONE,
        });
        rt.frame(0.016);
    }
    assert_eq!(rt.state.filter_edit.text, "pay");
    assert_eq!(rt.state.filtered_summaries().len(), 1);
    assert!(rt.find("clear-filter-btn").is_some());

    // Every matching span gets its own preview item in the trace card.
    let summary = &rt.state.filtered_summaries()[0];
    assert_eq!(summary.matches.len(), 2);
    assert_eq!(summary.matches[0].span_id, "pay00000000004");
    assert_eq!(summary.matches[0].span_name, "pay.charge");
    assert_eq!(summary.matches[0].service_name, "pay-svc");
    assert_eq!(summary.matches[1].span_id, "paydb000000005");
    assert_eq!(summary.matches[1].span_name, "db.query");
    let tid = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    assert!(rt.find(&format!("match-item-{tid}-pay00000000004")).is_some());
    assert!(rt.find(&format!("match-item-{tid}-paydb000000005")).is_some());

    // Picking the second match opens that exact span in trace details.
    click_key(&mut rt, &format!("match-item-{tid}-paydb000000005"));
    assert_eq!(rt.state.screen, AppScreen::Trace);
    assert_eq!(rt.state.selected_span, "paydb000000005");
    assert_eq!(rt.state.selected_map_svc, "pay-svc");
    assert!(rt.find("wf-row-paydb000000005").is_some());
    click_key(&mut rt, "back-btn");
    assert_eq!(rt.state.screen, AppScreen::List);

    // Pressing the trace card header opens the first matched span.
    click_key(&mut rt, &format!("trace-card-{tid}"));
    assert_eq!(rt.state.screen, AppScreen::Trace);
    assert_eq!(rt.state.selected_span, "pay00000000004");
    assert_eq!(rt.state.selected_map_svc, "pay-svc");
    assert!(rt.find("wf-row-pay00000000004").is_some());
    click_key(&mut rt, "back-btn");
    assert_eq!(rt.state.screen, AppScreen::List);

    click_key(&mut rt, "clear-filter-btn");
    assert_eq!(rt.state.filter_edit.text, "");
    assert!(rt.find("clear-filter-btn").is_none());
    assert_eq!(rt.state.filtered_summaries().len(), 2);
}

#[test]
fn ui_sort_dropdown_sorts_by_duration_and_time() {
    let mut rt = make_ui_rt(make_test_spans());
    rt.frame(0.0);
    let card_a = "trace-card-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let card_b = "trace-card-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    assert_eq!(rt.state.sort_mode, SortMode::Time);
    assert!(rt.find("sort-btn").is_some());
    assert!(rt.find("sort-menu").is_none());
    assert!(rect_of(&rt, card_b)[1] < rect_of(&rt, card_a)[1], "default Time sort is newest first");

    click_key(&mut rt, "sort-btn");
    assert!(rt.state.sort_open);
    assert!(rt.find("sort-menu").is_some());
    assert!(rt.find("sort-opt-duration").is_some());
    assert!(rt.find("sort-opt-time").is_some());
    assert!(rect_of(&rt, "sort-menu")[1] >= rect_of(&rt, "sort-btn")[1] + rect_of(&rt, "sort-btn")[3]);

    click_key(&mut rt, "sort-opt-duration");
    assert_eq!(rt.state.sort_mode, SortMode::Duration);
    assert!(!rt.state.sort_open);
    assert!(rt.find("sort-menu").is_none());
    assert!(rect_of(&rt, card_a)[1] < rect_of(&rt, card_b)[1], "Duration sort puts longest trace first");

    // Escape closes the dropdown without changing screens.
    click_key(&mut rt, "sort-btn");
    assert!(rt.state.sort_open);
    rt.key(KeyEvent { key: Key::Escape, mods: Mods::NONE });
    rt.frame(0.016);
    assert!(!rt.state.sort_open);
    assert_eq!(rt.state.screen, AppScreen::List);
    assert_eq!(rt.state.sort_mode, SortMode::Duration);

    // Selecting Time restores newest-first order.
    click_key(&mut rt, "sort-btn");
    click_key(&mut rt, "sort-opt-time");
    assert_eq!(rt.state.sort_mode, SortMode::Time);
    assert!(rect_of(&rt, card_b)[1] < rect_of(&rt, card_a)[1]);

    // Pressing the backdrop outside the menu dismisses it without opening anything.
    click_key(&mut rt, "sort-btn");
    assert!(rt.state.sort_open);
    rt.pointer_down(700.0, 500.0);
    rt.pointer_up(700.0, 500.0);
    rt.frame(0.016);
    assert!(!rt.state.sort_open);
    assert_eq!(rt.state.screen, AppScreen::List);
}

#[test]
fn ui_inspector_copy_buttons_copy_each_field_and_reset_feedback_on_selection() {
    let mut rt = make_ui_rt(make_test_spans());
    rt.frame(0.0);
    click_key(&mut rt, "trace-card-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(rt.state.screen, AppScreen::Trace);

    // One-click copy controls exist for the whole span, metadata rows,
    // span attributes, and resource attributes.
    for key in [
        "copy-span-all",
        "copy-meta-duration",
        "copy-meta-start-offset",
        "copy-meta-start-time",
        "copy-meta-trace-id",
        "copy-meta-span-id",
        "copy-meta-scope",
        "copy-status-message",
        "copy-attr-0",
        "copy-res-0",
    ] {
        assert!(rt.find(key).is_some(), "missing copy control {key}");
    }

    click_key(&mut rt, "copy-meta-trace-id");
    assert_eq!(rt.state.copied_key, "copy-meta-trace-id");
    click_key(&mut rt, "copy-attr-0");
    assert_eq!(rt.state.copied_key, "copy-attr-0");
    click_key(&mut rt, "copy-span-all");
    assert_eq!(rt.state.copied_key, "copy-span-all");
    assert_eq!(rt.state.screen, AppScreen::Trace);

    // Selecting another span clears the previous copy feedback.
    rt.state.select_span("child0000000002", None);
    rt.frame(0.016);
    assert_eq!(rt.state.copied_key, "");
    assert_eq!(rt.state.selected_span, "child0000000002");
}

fn drag_key(rt: &mut Runtime<AppState>, key: &str, dx: f32, dy: f32) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("element '{key}' not found"));
    rt.pointer_down(x, y);
    rt.pointer_move(x + dx * 0.5, y + dy * 0.5);
    rt.pointer_move(x + dx, y + dy);
    rt.frame(0.016);
    rt.pointer_up(x + dx, y + dy);
    rt.frame(0.032);
}

fn double_click_key(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("element '{key}' not found"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.016);
}

#[test]
fn ui_detail_panels_resize_inspector_map_height_and_map_side_panel() {
    let mut rt = make_ui_rt(make_test_spans());
    rt.frame(0.0);

    // Main-screen service map height is resizable too, and double-click resets it.
    let before_main_map = rect_of(&rt, "main-map-card")[3];
    assert!((before_main_map - 358.0).abs() < 1.0);
    drag_key(&mut rt, "main-map-height-grip", 0.0, 80.0);
    assert!((rt.state.list_map_h - 380.0).abs() < 1.0);
    assert!((rect_of(&rt, "main-map-card")[3] - (before_main_map + 80.0)).abs() < 2.0);
    double_click_key(&mut rt, "main-map-height-grip");
    assert!((rt.state.list_map_h - 300.0).abs() < 1.0);
    assert!((rect_of(&rt, "main-map-card")[3] - 358.0).abs() < 2.0);

    click_key(&mut rt, "trace-card-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(rt.state.screen, AppScreen::Trace);
    assert_eq!(rt.state.trace_view, TraceView::Both);
    assert!(rt.find("insp-width-grip").is_some());
    assert!(rt.find("map-height-grip").is_some());
    assert!(rt.find("trace-map-side-grip").is_some());

    // Bottom-right inspector panel: drag its left grip to widen it; waterfall shrinks to match.
    let before_insp = rect_of(&rt, "inspector-scroll")[2];
    let before_wf = rect_of(&rt, "wf-col")[2];
    assert!((before_insp - 410.0).abs() < 1.0);
    drag_key(&mut rt, "insp-width-grip", -120.0, 0.0);
    assert!((rt.state.insp_w - (before_insp + 120.0)).abs() < 1.0);
    assert!((rect_of(&rt, "inspector-scroll")[2] - (before_insp + 120.0)).abs() < 2.0);
    assert!((rect_of(&rt, "wf-col")[2] - (before_wf - 120.0)).abs() < 3.0);

    // The waterfall header and rows still agree after the inspector resize.
    let head_name = rect_of(&rt, "wf-head-name")[2];
    for e in rt.elements() {
        if e.key.as_deref() == Some("wf-row-name") {
            assert!((e.rect[2] - head_name).abs() < 1.0, "row width {} != header {}", e.rect[2], head_name);
        }
    }

    // Double-clicking the grip resets the inspector width.
    double_click_key(&mut rt, "insp-width-grip");
    assert!((rt.state.insp_w - 410.0).abs() < 1.0);
    assert!((rect_of(&rt, "inspector-scroll")[2] - 410.0).abs() < 1.0);

    // Service map panel: drag the horizontal grip down to make the map taller.
    let before_card_h = rect_of(&rt, "trace-map-card")[3];
    let before_canvas_h = rect_of(&rt, "trace-map-map-canvas")[3];
    assert!((before_card_h - 314.0).abs() < 1.0);
    drag_key(&mut rt, "map-height-grip", 0.0, 100.0);
    assert!((rt.state.map_body_h - 356.0).abs() < 1.0);
    assert!((rect_of(&rt, "trace-map-card")[3] - (before_card_h + 100.0)).abs() < 2.0);
    assert!((rect_of(&rt, "trace-map-map-canvas")[3] - (before_canvas_h + 100.0)).abs() < 2.0);
    // Inspector stays visible and the waterfall gets the remaining height.
    assert!(rect_of(&rt, "inspector-scroll")[3] > 100.0);
    assert!(rect_of(&rt, "wf-col")[3] > 100.0);

    double_click_key(&mut rt, "map-height-grip");
    assert!((rt.state.map_body_h - 256.0).abs() < 1.0);
    assert!((rect_of(&rt, "trace-map-card")[3] - 314.0).abs() < 2.0);

    // Service map side panel: drag its left grip to widen it; the map canvas yields space.
    let before_side = rect_of(&rt, "trace-map-map-side")[2];
    let before_map_canvas_w = rect_of(&rt, "trace-map-map-canvas")[2];
    assert!((before_side - 260.0).abs() < 1.0);
    drag_key(&mut rt, "trace-map-side-grip", -80.0, 0.0);
    assert!((rt.state.map_side_w - 340.0).abs() < 1.0);
    assert!((rect_of(&rt, "trace-map-map-side")[2] - (before_side + 80.0)).abs() < 2.0);
    assert!((rect_of(&rt, "trace-map-map-canvas")[2] - (before_map_canvas_w - 80.0)).abs() < 3.0);

    double_click_key(&mut rt, "trace-map-side-grip");
    assert!((rt.state.map_side_w - 260.0).abs() < 1.0);
    assert!((rect_of(&rt, "trace-map-map-side")[2] - 260.0).abs() < 1.0);
}

fn free_local_port() -> u16 {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    l.local_addr().unwrap().port()
}

#[test]
fn ui_settings_panel_configures_url_port_and_starts_stops_server() {
    let mut rt = make_ui_rt(make_test_spans());
    rt.frame(0.0);
    let grpc_port = free_local_port();
    let mut http_port = free_local_port();
    while http_port == grpc_port {
        http_port = free_local_port();
    }

    // Open settings from the navbar.
    click_key(&mut rt, "settings-btn");
    rt.frame(0.016);
    assert!(rt.state.settings_open);
    assert!(rt.find("settings-panel").is_some());
    assert!(rt.find("settings-grpc-url-field").is_some());
    assert!(rt.find("settings-grpc-port-field").is_some());
    assert!(rt.find("settings-http-url-field").is_some());
    assert!(rt.find("settings-http-port-field").is_some());
    assert!(rt.find("settings-grpc-status").is_some());
    assert!(rt.find("settings-http-status").is_some());
    assert!(rt.find("settings-start-btn").is_some());
    assert!(rt.find("settings-stop-btn").is_some());
    assert!(!rt.state.server_running());

    // Edit gRPC URL/port and HTTP URL/port through the real text inputs.
    rt.state.grpc_url_edit = rune::TextEdit::new("");
    rt.state.grpc_port_edit = rune::TextEdit::new("");
    rt.state.http_url_edit = rune::TextEdit::new("");
    rt.state.http_port_edit = rune::TextEdit::new("");
    rt.frame(0.016);
    for (field, value) in [
        ("settings-grpc-url-field", "http://127.0.0.1"),
        ("settings-grpc-port-field", &grpc_port.to_string()),
        ("settings-http-url-field", "http://127.0.0.1"),
        ("settings-http-port-field", &http_port.to_string()),
    ] {
        click_key(&mut rt, field);
        for ch in value.chars() {
            rt.key(KeyEvent { key: Key::Text(ch.to_string()), mods: Mods::NONE });
            rt.frame(0.016);
        }
    }
    assert_eq!(rt.state.grpc_url_edit.text, "http://127.0.0.1");
    assert_eq!(rt.state.grpc_port_edit.text, grpc_port.to_string());
    assert_eq!(rt.state.http_url_edit.text, "http://127.0.0.1");
    assert_eq!(rt.state.http_port_edit.text, http_port.to_string());

    // Start servers through the panel button; both ports answer their own protocol.
    click_key(&mut rt, "settings-start-btn");
    rt.frame(0.016);
    assert!(rt.state.grpc_running(), "gRPC server should be running after Start");
    assert!(rt.state.http_running(), "HTTP server should be running after Start");
    assert_eq!(rt.state.grpc_port, grpc_port);
    assert_eq!(rt.state.http_port, http_port);
    assert!(rt.state.ingest_error.is_none());
    assert_eq!(rt.state.grpc_endpoint(), format!("http://127.0.0.1:{grpc_port}"));
    assert_eq!(rt.state.http_endpoint(), format!("http://127.0.0.1:{http_port}"));
    let raw = raw_tcp(http_port, b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    assert_eq!(parse_http1(&raw).0, 200);
    let raw = raw_tcp(grpc_port, b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    assert_eq!(parse_http1(&raw).0, 200);

    // Stop servers through the panel button and confirm both ports are released.
    click_key(&mut rt, "settings-stop-btn");
    rt.frame(0.016);
    assert!(!rt.state.server_running(), "servers should be stopped after Stop");
    assert!(TcpStream::connect(("127.0.0.1", grpc_port)).is_err(), "gRPC port should be released");
    assert!(TcpStream::connect(("127.0.0.1", http_port)).is_err(), "HTTP port should be released");

    // Same port for both protocols is rejected, and invalid port shows an error.
    rt.state.http_port_edit = rune::TextEdit::new(grpc_port.to_string());
    rt.frame(0.016);
    click_key(&mut rt, "settings-start-btn");
    rt.frame(0.016);
    assert!(!rt.state.server_running());
    assert!(rt.state.settings_error.is_some());
    assert!(rt.find("settings-error").is_some());

    rt.state.http_port_edit = rune::TextEdit::new(http_port.to_string());
    rt.state.grpc_port_edit = rune::TextEdit::new("not-a-port");
    rt.frame(0.016);
    click_key(&mut rt, "settings-start-btn");
    rt.frame(0.016);
    assert!(!rt.state.server_running());
    assert!(rt.state.settings_error.is_some());

    rt.state.grpc_port_edit = rune::TextEdit::new(grpc_port.to_string());
    rt.frame(0.016);
    click_key(&mut rt, "settings-start-btn");
    rt.frame(0.016);
    assert!(rt.state.grpc_running() && rt.state.http_running());

    // Escape closes the settings panel without leaving the main screen.
    rt.key(KeyEvent { key: Key::Escape, mods: Mods::NONE });
    rt.frame(0.016);
    assert!(!rt.state.settings_open);
    assert!(rt.find("settings-panel").is_none());
    assert_eq!(rt.state.screen, AppScreen::List);

    // Reopen and close with the backdrop click; finally clean up servers.
    click_key(&mut rt, "settings-btn");
    rt.frame(0.016);
    assert!(rt.state.settings_open);
    rt.pointer_down(400.0, 500.0);
    rt.pointer_up(400.0, 500.0);
    rt.frame(0.016);
    assert!(!rt.state.settings_open);
    rt.state.stop_servers();
    assert!(!rt.state.server_running());
}

#[test]
fn service_maps_zoom_with_trackpad_pinch() {
    let mut rt = make_ui_rt(make_test_spans());
    rt.frame(0.0);

    // Main-screen service map: pinch out zooms in, pinch in zooms out.
    let r = rect_of(&rt, "main-map-map-canvas");
    let (cx, cy) = (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
    let z0 = rt.state.map_zoom;
    rt.magnify_event(MagnifyEvent::new(0.25).at(cx, cy));
    rt.frame(0.016);
    assert!(rt.state.map_zoom > z0, "pinch out should zoom in ({} -> {})", z0, rt.state.map_zoom);
    assert!(!rt.state.list_map_auto_fit);
    let z1 = rt.state.map_zoom;
    rt.magnify_event(MagnifyEvent::new(-0.2).at(cx, cy));
    rt.frame(0.016);
    assert!(rt.state.map_zoom < z1, "pinch in should zoom out ({} -> {})", z1, rt.state.map_zoom);

    // Trace detail map canvas supports pinch too.
    click_key(&mut rt, "trace-card-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(rt.state.screen, AppScreen::Trace);
    let r = rect_of(&rt, "trace-map-map-canvas");
    let (cx, cy) = (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
    let z0 = rt.state.map_zoom;
    rt.magnify_event(MagnifyEvent::new(0.3).at(cx, cy));
    rt.frame(0.016);
    assert!(rt.state.map_zoom > z0, "trace map pinch out should zoom in");
    assert!(rt.find("trace-map-card").is_some());
    assert!(rt.find("wf-col").is_some());

    // Reset from the zoom controls restores the auto-fit scale.
    click_key(&mut rt, "trace-z-reset");
    assert!(rt.state.map_zoom > 0.0);
}

fn temp_test_file(stem: &str, ext: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "otel-viewer-{stem}-{}-{nanos}.{ext}",
        std::process::id()
    ))
}

#[test]
fn trace_json_save_roundtrip_and_share_html_asset_escape() {
    let mut spans = make_test_spans();
    spans[0].attributes.push(Attr {
        key: "html.payload".into(),
        value: "</script><script>alert(1)</script>".into(),
    });
    let event_time = spans[0].start_unix_nano + 5_000;
    spans[0].events.push(SpanEvent {
        name: "checkout.event".into(),
        time_unix_nano: event_time,
        attributes: vec![Attr { key: "attempt".into(), value: "1".into() }],
    });
    let arcs: Vec<Arc<Span>> = spans.into_iter().map(Arc::new).collect();
    let tid = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let trace_spans: Vec<Arc<Span>> = arcs.iter().filter(|s| s.trace_id == tid).cloned().collect();
    assert_eq!(trace_spans.len(), 6);

    let json = encode_trace_json(&trace_spans);
    let txt = String::from_utf8(json.clone()).unwrap();
    assert!(txt.trim_start().starts_with('['));
    let decoded = decode_trace_json(&json).expect("decode saved trace");
    assert_eq!(decoded.len(), 6);
    let root = decoded.iter().find(|s| s.span_id == "root000000000001").unwrap();
    assert_eq!(root.name, "GET /checkout");
    assert_eq!(root.parent_span_id, "");
    assert_eq!(root.service_name, "frontend");
    assert_eq!(root.status_code, 2);
    assert_eq!(root.duration_ns, 100_000_000);
    assert!(root.attributes.iter().any(|a| a.key == "html.payload" && a.value == "</script><script>alert(1)</script>"));
    assert!(root.resource_attrs.iter().any(|a| a.key == "service.name" && a.value == "frontend"));
    assert_eq!(root.events.len(), 1);
    assert_eq!(root.events[0].name, "checkout.event");
    assert_eq!(root.events[0].attributes[0].key, "attempt");
    let child = decoded.iter().find(|s| s.span_id == "child0000000002").unwrap();
    assert_eq!(child.parent_span_id, "root000000000001");
    assert_eq!(child.service_name, "api");

    // Wrapped `{ "spans": [...] }` files also decode.
    let wrapped = format!("{{\"spans\":{}}}", txt);
    assert_eq!(decode_trace_json(wrapped.as_bytes()).unwrap().len(), 6);
    assert!(decode_trace_json(b"not json").is_err());
    assert!(decode_trace_json(b"[]").is_err());
    assert!(decode_trace_json(b"[{\"traceId\":\"\"}]").is_err());

    let html = build_share_html(&trace_spans, tid);
    assert!(html.starts_with("<!doctype html>"));
    assert!(html.contains("trace-data"));
    assert!(html.contains("Service map"));
    assert!(html.contains("Waterfall"));
    assert!(html.contains(tid));
    assert!(html.contains("GET /checkout"));
    assert!(html.contains("<\\/script><script>alert(1)"), "closing script tag in data must be escaped");
    assert!(!html.contains("</script><script>alert(1)"), "raw closing script tag must not appear in embedded data");
    assert!(!html.contains("__TRACE_JSON__"));
    assert!(html.contains("JSON.parse(document.getElementById(\"trace-data\").textContent)"));
}

#[test]
fn state_saves_loads_and_shares_trace_files_without_duplicates() {
    let mut s = test_app_state(make_test_spans());
    let tid = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    s.open_trace(tid);
    assert!(s.current_trace_file_stem().contains(tid.chars().take(12).collect::<String>().as_str()));

    let json_path = temp_test_file("trace", "json");
    let msg = s.save_current_trace_to_path(&json_path).expect("save trace json");
    assert!(msg.contains("6 spans"));
    assert!(s.file_notice.as_deref().unwrap().contains("Saved trace"));
    assert!(!s.file_notice_error);
    let saved = std::fs::read_to_string(&json_path).unwrap();
    assert!(saved.contains("\"traceId\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\""));

    let html_path = temp_test_file("share", "html");
    let msg = s.share_current_trace_to_path(&html_path).expect("share html");
    assert!(msg.contains("6 spans"));
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.contains("<!doctype html>"));
    assert!(html.contains("Waterfall"));
    assert!(html.contains(tid));

    // Loading into a fresh store restores the trace and opens it.
    let mut loaded = test_app_state(Vec::new());
    assert!(loaded.spans.is_empty());
    let msg = loaded.load_trace_from_path(&json_path).expect("load trace json");
    assert!(msg.contains("6 spans"));
    assert_eq!(loaded.screen, AppScreen::Trace);
    assert_eq!(loaded.trace_id, tid);
    assert_eq!(loaded.spans.len(), 6);
    assert_eq!(loaded.selected_span, "root000000000001");
    assert!(loaded.file_notice.as_deref().unwrap().contains("Loaded 6 spans"));
    assert!(!loaded.file_notice_error);

    // Loading the same file again replaces the trace instead of duplicating its spans.
    loaded.load_trace_from_path(&json_path).expect("reload trace json");
    assert_eq!(loaded.spans.len(), 6);
    assert_eq!(summarize_traces(&loaded.spans, tid).len(), 1);

    // Loading into a store that already has another trace keeps the other trace.
    let mut with_other = test_app_state(make_test_spans());
    let before = with_other.spans.len(); // 8 spans (trace A + trace B)
    with_other.load_trace_from_path(&json_path).unwrap();
    assert_eq!(with_other.spans.len(), before);

    // Bad file reports an error notice and does not change the store.
    let bad_path = temp_test_file("bad", "json");
    std::fs::write(&bad_path, b"not json").unwrap();
    let before_len = loaded.spans.len();
    assert!(loaded.load_trace_from_path(&bad_path).is_err());
    assert_eq!(loaded.spans.len(), before_len);
    assert!(loaded.file_notice_error);
    assert!(loaded.file_notice.as_deref().unwrap().contains("Load failed"));

    let _ = std::fs::remove_file(&json_path);
    let _ = std::fs::remove_file(&html_path);
    let _ = std::fs::remove_file(&bad_path);
}

#[test]
fn ui_file_action_buttons_and_notice_banner() {
    let mut rt = make_ui_rt(make_test_spans());
    rt.frame(0.0);
    assert!(rt.find("load-trace-btn").is_some());
    assert!(rt.find("file-notice").is_none());

    click_key(&mut rt, "trace-card-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(rt.state.screen, AppScreen::Trace);
    assert!(rt.find("save-trace-btn").is_some());
    assert!(rt.find("share-trace-btn").is_some());

    rt.state.set_file_notice("Saved trace (6 spans) to /tmp/demo.json", false);
    rt.frame(0.016);
    assert!(rt.find("file-notice").is_some());
    click_key(&mut rt, "file-notice-dismiss");
    assert!(rt.state.file_notice.is_none());
    assert!(rt.find("file-notice").is_none());
}
