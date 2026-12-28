use std::sync::Arc;

use serde_json::Value;

use crate::model::{Attr, Span, SpanEvent, encode_spans_json, encode_spans_json_pretty};

/// Pretty-printed JSON array of spans for saving/sharing a trace as a file.
pub fn encode_trace_json(spans: &[Arc<Span>]) -> Vec<u8> {
    encode_spans_json_pretty(spans)
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

fn str_field(obj: &Value, key: &str) -> String {
    obj.get(key).map(value_to_string).unwrap_or_default()
}

fn parse_u64_field(obj: &Value, key: &str) -> Result<u64, String> {
    match obj.get(key) {
        Some(Value::String(s)) => s
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("Invalid {key}: {s:?}")),
        Some(Value::Number(n)) => n
            .as_u64()
            .ok_or_else(|| format!("Invalid {key}: {n}")),
        Some(Value::Null) | None => Err(format!("Missing {key}")),
        Some(other) => Err(format!("Invalid {key}: {other}")),
    }
}

fn parse_int_or_enum(v: Option<&Value>, names: &[(&str, i32)]) -> i32 {
    match v {
        Some(Value::Number(n)) => n.as_i64().map(|x| x as i32).unwrap_or(0),
        Some(Value::String(s)) => {
            let t = s.trim();
            if let Ok(n) = t.parse::<i32>() {
                return n;
            }
            let up = t.to_ascii_uppercase();
            for (name, val) in names {
                if up == *name || up.ends_with(name.trim_start_matches("SPAN_KIND_").trim_start_matches("STATUS_CODE_")) {
                    return *val;
                }
            }
            0
        }
        _ => 0,
    }
}

fn parse_attrs(v: Option<&Value>) -> Vec<Attr> {
    match v {
        Some(Value::Object(map)) => map
            .iter()
            .map(|(k, val)| Attr {
                key: k.clone(),
                value: value_to_string(val),
            })
            .collect(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| {
                let key = item
                    .get("key")
                    .and_then(|k| k.as_str())
                    .unwrap_or("")
                    .to_string();
                if key.is_empty() {
                    return None;
                }
                let val = item
                    .get("value")
                    .map(|v| {
                        if let Some(o) = v.as_object() {
                            for k in ["stringValue", "intValue", "doubleValue", "boolValue"] {
                                if let Some(x) = o.get(k) {
                                    return value_to_string(x);
                                }
                            }
                            if let Some(arr) = o.get("arrayValue").and_then(|a| a.get("values")).and_then(|x| x.as_array()) {
                                let parts: Vec<String> = arr.iter().map(value_to_string).collect();
                                return format!("[{}]", parts.join(", "));
                            }
                            if let Some(kv) = o.get("kvlistValue").and_then(|a| a.get("values")).and_then(|x| x.as_array()) {
                                let parts: Vec<String> = kv
                                    .iter()
                                    .map(|e| {
                                        format!(
                                            "{}={}",
                                            e.get("key").and_then(|k| k.as_str()).unwrap_or(""),
                                            e.get("value").map(value_to_string).unwrap_or_default()
                                        )
                                    })
                                    .collect();
                                return format!("{{{}}}", parts.join(", "));
                            }
                        }
                        value_to_string(v)
                    })
                    .unwrap_or_default();
                Some(Attr { key, value: val })
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_events(v: Option<&Value>, default_time: u64) -> Vec<SpanEvent> {
    let Some(items) = v.and_then(|x| x.as_array()) else {
        return Vec::new();
    };
    items
        .iter()
        .map(|ev| {
            let time_unix_nano = ev
                .get("timeUnixNano")
                .and_then(|x| match x {
                    Value::String(s) => s.trim().parse::<u64>().ok(),
                    Value::Number(n) => n.as_u64(),
                    _ => None,
                })
                .unwrap_or(default_time);
            SpanEvent {
                name: ev.get("name").map(value_to_string).unwrap_or_default(),
                time_unix_nano,
                attributes: parse_attrs(ev.get("attributes")),
            }
        })
        .collect()
}

/// Parses a saved OTel Viewer trace JSON file (or `/api/traces` JSON output).
pub fn decode_trace_json(bytes: &[u8]) -> Result<Vec<Span>, String> {
    let root: Value = serde_json::from_slice(bytes).map_err(|e| format!("Invalid JSON: {e}"))?;
    let mut items: Vec<&Value> = Vec::new();
    if let Some(arr) = root.as_array() {
        items.extend(arr.iter());
    } else if let Some(arr) = root.get("spans").and_then(|v| v.as_array()) {
        items.extend(arr.iter());
    } else if let Some(arr) = root.get("traces").and_then(|v| v.as_array()) {
        for tr in arr {
            if let Some(spans) = tr.get("spans").and_then(|v| v.as_array()) {
                items.extend(spans.iter());
            }
        }
    } else {
        return Err("Expected a JSON array of spans (OTel trace JSON file)".to_string());
    }
    if items.is_empty() {
        return Err("No spans found in file".to_string());
    }

    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        if !item.is_object() {
            return Err(format!("Span {} is not a JSON object", idx + 1));
        }
        let trace_id = str_field(item, "traceId").trim().to_string();
        let span_id = str_field(item, "spanId").trim().to_string();
        if trace_id.is_empty() || span_id.is_empty() {
            return Err(format!("Span {} is missing traceId or spanId", idx + 1));
        }
        let name = str_field(item, "name");
        let parent_span_id = item
            .get("parentSpanId")
            .map(value_to_string)
            .unwrap_or_default()
            .trim()
            .to_string();
        let trace_state = item
            .get("traceState")
            .map(value_to_string)
            .unwrap_or_default();
        let resource_attrs = parse_attrs(item.get("resourceAttributes"));
        let mut service_name = str_field(item, "serviceName");
        if service_name.is_empty() {
            service_name = resource_attrs
                .iter()
                .find(|a| a.key == "service.name")
                .map(|a| a.value.clone())
                .unwrap_or_else(|| "unknown".to_string());
        }
        let scope_name = str_field(item, "scopeName");
        let start_unix_nano = parse_u64_field(item, "startUnixNano")?;
        let end_unix_nano = parse_u64_field(item, "endUnixNano")?;
        let duration_ns = match item.get("durationNs") {
            Some(Value::Null) | None => end_unix_nano.saturating_sub(start_unix_nano),
            Some(_) => parse_u64_field(item, "durationNs")?,
        };
        let kind = parse_int_or_enum(
            item.get("kind"),
            &[
                ("SPAN_KIND_UNSPECIFIED", 0),
                ("SPAN_KIND_INTERNAL", 1),
                ("SPAN_KIND_SERVER", 2),
                ("SPAN_KIND_CLIENT", 3),
                ("SPAN_KIND_PRODUCER", 4),
                ("SPAN_KIND_CONSUMER", 5),
            ],
        );
        let status_code = parse_int_or_enum(
            item.get("statusCode"),
            &[
                ("STATUS_CODE_UNSET", 0),
                ("STATUS_CODE_OK", 1),
                ("STATUS_CODE_ERROR", 2),
                ("UNSET", 0),
                ("OK", 1),
                ("ERROR", 2),
            ],
        );
        let status_message = item
            .get("statusMessage")
            .map(value_to_string)
            .unwrap_or_default();
        let attributes = parse_attrs(item.get("attributes"));
        let events = parse_events(item.get("events"), start_unix_nano);
        out.push(Span {
            trace_id,
            span_id,
            parent_span_id,
            trace_state,
            name,
            kind,
            start_unix_nano,
            end_unix_nano,
            duration_ns,
            status_code,
            status_message,
            service_name,
            scope_name,
            resource_attrs,
            attributes,
            events,
            seq: 0,
        });
    }
    Ok(out)
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Builds a self-contained HTML page presenting the trace (service map,
/// waterfall, span inspector) with no external assets or network access.
pub fn build_share_html(spans: &[Arc<Span>], trace_id: &str) -> String {
    let compact = encode_spans_json(spans);
    let json = String::from_utf8_lossy(&compact);
    // Prevent embedded `</script>` from closing our data script tag.
    let safe_json = json.replace("</", "<\\/");
    let title = spans
        .iter()
        .find(|s| s.parent_span_id.is_empty())
        .or_else(|| spans.first())
        .map(|s| s.name.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Trace {}", &trace_id[..trace_id.len().min(8)]));
    let escaped_title = escape_html(&title);
    let escaped_trace_id = escape_html(trace_id);
    HTML_TEMPLATE
        .replace("__TITLE__", &escaped_title)
        .replace("__TRACE_ID__", &escaped_trace_id)
        .replace("__TRACE_JSON__", &safe_json)
}

const HTML_TEMPLATE: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>__TITLE__ · OTel Trace</title>
<style>
  :root {
    --bg:#0d0f14; --panel:#151821; --panel2:#1b1f2b; --border:#2a3040;
    --text:#e7eaf1; --muted:#97a1b4; --dim:#6c7688;
    --accent:#818cf8; --ok:#34d399; --err:#ef4444; --hover:#22283a;
  }
  * { box-sizing: border-box; }
  html, body { margin:0; padding:0; background:var(--bg); color:var(--text); font:14px/1.45 -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif; }
  .wrap { max-width: 1480px; margin: 0 auto; padding: 22px 24px 40px; }
  header { display:flex; flex-wrap:wrap; align-items:flex-start; gap:12px 18px; margin-bottom:14px; }
  .brand { font-size:12px; letter-spacing:.08em; text-transform:uppercase; color:var(--dim); margin-bottom:4px; }
  h1 { margin:0; font-size:21px; line-height:1.25; font-weight:650; word-break:break-word; }
  .mono { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size:12px; }
  .trace-id { color:var(--muted); margin-top:3px; }
  .chips { display:flex; flex-wrap:wrap; gap:8px; margin-left:auto; align-items:center; }
  .chip { background:var(--panel); border:1px solid var(--border); border-radius:999px; padding:5px 11px; font-size:12px; color:var(--muted); white-space:nowrap; }
  .chip b { color:var(--text); font-weight:600; }
  .chip.err { color:var(--err); border-color:rgba(239,68,68,.45); }
  .card { background:var(--panel); border:1px solid var(--border); border-radius:10px; overflow:hidden; margin-bottom:14px; }
  .card-head { display:flex; align-items:center; gap:10px; padding:11px 14px; border-bottom:1px solid var(--border); }
  .card-title { font-weight:650; font-size:13px; }
  .card-sub { color:var(--dim); font-size:12px; }
  .map-wrap { padding:10px; overflow:auto; background:#0f121a; }
  #svc-map { width:100%; min-height:150px; display:block; }
  .split { display:grid; grid-template-columns:minmax(0, 1fr) 420px; gap:14px; align-items:start; }
  @media (max-width: 980px) { .split { grid-template-columns: 1fr; } }
  .wf-head, .wf-row { display:grid; grid-template-columns:minmax(190px, 1.25fr) minmax(180px, 1.5fr) 92px; align-items:center; column-gap:8px; }
  .wf-head { padding:8px 12px; color:var(--muted); font-size:12px; border-bottom:1px solid var(--border); }
  .wf-body { max-height: 62vh; overflow:auto; }
  .wf-row { padding:6px 12px; border-bottom:1px solid rgba(42,48,64,.55); cursor:pointer; }
  .wf-row:hover { background:var(--hover); }
  .wf-row.selected { background:rgba(129,140,248,.16); box-shadow: inset 2px 0 0 var(--accent); }
  .wf-name { display:flex; align-items:center; gap:7px; min-width:0; }
  .dot { width:8px; height:8px; border-radius:50%; flex:0 0 auto; }
  .name-text { overflow:hidden; text-overflow:ellipsis; white-space:nowrap; font-weight:550; }
  .svc { color:var(--muted); font-size:12px; margin-left:auto; white-space:nowrap; max-width:110px; overflow:hidden; text-overflow:ellipsis; }
  .badge { font-size:10px; font-weight:700; letter-spacing:.03em; color:var(--err); background:rgba(239,68,68,.16); border:1px solid rgba(239,68,68,.45); border-radius:4px; padding:1px 5px; flex:0 0 auto; }
  .track { height:18px; background:#202536; border-radius:4px; position:relative; overflow:hidden; }
  .bar { position:absolute; top:3px; height:12px; border-radius:3px; min-width:2px; }
  .dur { text-align:right; font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; font-size:12px; color:var(--text); white-space:nowrap; }
  .inspector { background:var(--panel); border:1px solid var(--border); border-radius:10px; max-height: 80vh; overflow:auto; }
  .insp-body { padding:14px; }
  h2 { margin:0 0 4px; font-size:16px; line-height:1.3; word-break:break-word; }
  .sub { font-size:12px; font-weight:600; color:var(--muted); margin-bottom:10px; }
  .kv-table { width:100%; border-collapse:collapse; font-size:12px; }
  .kv-table td { padding:4px 0; vertical-align:top; border-top:1px solid rgba(42,48,64,.5); word-break:break-word; }
  .kv-table td.k { width:42%; color:var(--muted); padding-right:10px; }
  .kv-table td.v { font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace; }
  .section-title { color:var(--accent); font-size:12px; font-weight:700; margin:14px 0 4px; }
  .err-box { background:rgba(239,68,68,.14); border:1px solid rgba(239,68,68,.35); color:#fca5a5; border-radius:6px; padding:8px; font-size:12px; margin:8px 0; white-space:pre-wrap; }
  .event { border-top:1px solid rgba(42,48,64,.5); padding-top:8px; margin-top:8px; }
  .event-name { font-weight:600; font-size:12px; }
  .empty { color:var(--muted); padding:24px; text-align:center; }
  footer { color:var(--dim); font-size:12px; margin-top:18px; }
</style>
</head>
<body>
<div class="wrap">
  <header>
    <div>
      <div class="brand">OTel Viewer · shared trace</div>
      <h1 id="title">__TITLE__</h1>
      <div class="trace-id mono" id="trace-id">__TRACE_ID__</div>
    </div>
    <div class="chips" id="chips"></div>
  </header>
  <section class="card">
    <div class="card-head">
      <span class="card-title">Service map</span>
      <span class="card-sub">all services in this trace</span>
    </div>
    <div class="map-wrap"><svg id="svc-map" xmlns="http://www.w3.org/2000/svg"></svg></div>
  </section>
  <div class="split">
    <section class="card" style="margin-bottom:0">
      <div class="card-head">
        <span class="card-title">Waterfall</span>
        <span class="card-sub">click a span to inspect it</span>
      </div>
      <div class="wf-head"><div>Span</div><div>Timeline</div><div style="text-align:right">Duration</div></div>
      <div class="wf-body" id="wf"></div>
    </section>
    <aside class="inspector" id="inspector"></aside>
  </div>
  <footer>Standalone OTel trace export — data embedded inline; no network access required.</footer>
</div>
<script id="trace-data" type="application/json">__TRACE_JSON__</script>
<script>
(function () {
  "use strict";
  const spans = JSON.parse(document.getElementById("trace-data").textContent);
  const palette = ["#818cf8", "#22d3ee", "#34d399", "#fbbf24", "#e879f9", "#60a5fa", "#a78bfa", "#f59e0b"];
  const colorCache = new Map();
  function colorFor(name) {
    if (!colorCache.has(name)) {
      let h = 0;
      for (const c of String(name || "")) h = (h * 31 + c.charCodeAt(0)) >>> 0;
      colorCache.set(name, palette[h % palette.length]);
    }
    return colorCache.get(name);
  }
  function fmtDur(ns) {
    const n = Number(ns) || 0;
    if (n < 1e3) return n + " ns";
    if (n < 1e6) return (n / 1e3).toFixed(1) + " µs";
    if (n < 1e9) return (n / 1e6).toFixed(2) + " ms";
    return (n / 1e9).toFixed(3) + " s";
  }
  function fmtDurCompact(ns) {
    const n = Number(ns) || 0;
    if (n < 1e3) return n + " ns";
    if (n < 1e6) return (n / 1e3).toFixed(n < 1e4 ? 1 : 0) + " µs";
    if (n < 1e7) return (n / 1e6).toFixed(1) + " ms";
    if (n < 1e9) return Math.round(n / 1e6) + " ms";
    return (n / 1e9).toFixed(1) + " s";
  }
  function kindLabel(k) {
    if (Number(k) === 1) return "INTERNAL";
    if (Number(k) === 2) return "SERVER";
    if (Number(k) === 3) return "CLIENT";
    if (Number(k) === 4) return "PRODUCER";
    if (Number(k) === 5) return "CONSUMER";
    return "UNSPEC";
  }
  function statusLabel(k) {
    if (Number(k) === 2) return "ERROR";
    if (Number(k) === 1) return "OK";
    return "UNSET";
  }
  function el(tag, cls, text) {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined) e.textContent = text;
    return e;
  }
  function svgEl(tag, attrs) {
    const e = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [k, v] of Object.entries(attrs || {})) e.setAttribute(k, v);
    return e;
  }
  if (!Array.isArray(spans) || spans.length === 0) {
    document.getElementById("wf").appendChild(el("div", "empty", "No spans in this trace."));
    return;
  }
  const byId = new Map(spans.map(s => [s.spanId, s]));
  const t0 = Math.min.apply(null, spans.map(s => Number(s.startUnixNano)));
  const t1 = Math.max.apply(null, spans.map(s => Number(s.endUnixNano)));
  const totalDur = Math.max(1, t1 - t0);
  const root = spans.find(s => !s.parentSpanId || !byId.has(s.parentSpanId)) || spans[0];
  const errCount = spans.filter(s => Number(s.statusCode) === 2).length;
  document.getElementById("title").textContent = root.name || "Trace";
  document.title = (root.name || "Trace") + " · OTel Trace";
  document.getElementById("trace-id").textContent = root.traceId || "";

  const chips = document.getElementById("chips");
  const spansChip = el("span", "chip");
  spansChip.innerHTML = "<b>" + spans.length + "</b> span" + (spans.length === 1 ? "" : "s");
  chips.appendChild(spansChip);
  const errChip = el("span", "chip" + (errCount ? " err" : ""));
  errChip.innerHTML = "<b>" + errCount + "</b> error" + (errCount === 1 ? "" : "s");
  chips.appendChild(errChip);
  const durChip = el("span", "chip", "");
  durChip.innerHTML = "duration <b>" + fmtDur(totalDur) + "</b>";
  chips.appendChild(durChip);
  const svcs = Array.from(new Set(spans.map(s => s.serviceName || "unknown"))).sort();
  const svcChip = el("span", "chip", "");
  svcChip.innerHTML = "<b>" + svcs.length + "</b> service" + (svcs.length === 1 ? "" : "s");
  chips.appendChild(svcChip);
  if (t0 > 0) {
    const timeChip = el("span", "chip", "");
    timeChip.innerHTML = "start <b>" + new Date(Math.round(t0 / 1e6)).toLocaleString() + "</b>";
    chips.appendChild(timeChip);
  }

  // ---- Tree ordering ----
  const children = new Map();
  const roots = [];
  for (const s of spans) {
    const pid = s.parentSpanId && byId.has(s.parentSpanId) ? s.parentSpanId : null;
    if (pid) {
      if (!children.has(pid)) children.set(pid, []);
      children.get(pid).push(s);
    } else {
      roots.push(s);
    }
  }
  for (const arr of children.values()) arr.sort((a, b) => Number(a.startUnixNano) - Number(b.startUnixNano));
  roots.sort((a, b) => Number(a.startUnixNano) - Number(b.startUnixNano));
  const ordered = [];
  const seen = new Set();
  function walk(s, depth) {
    if (seen.has(s.spanId)) return;
    seen.add(s.spanId);
    ordered.push({ span: s, depth });
    for (const c of (children.get(s.spanId) || [])) walk(c, depth + 1);
  }
  for (const r of roots) walk(r, 0);
  for (const s of spans) if (!seen.has(s.spanId)) walk(s, 0);

  // ---- Service map (simple layered SVG) ----
  (function drawMap() {
    const svg = document.getElementById("svc-map");
    const nodeMap = new Map();
    const edgeMap = new Map();
    function node(name) {
      if (!nodeMap.has(name)) nodeMap.set(name, { name, spans: 0, errors: 0, x: 0, y: 0, w: 0, h: 0 });
      return nodeMap.get(name);
    }
    function addEdge(a, b) {
      if (!a || !b || a === b) return;
      const k = a + "\u0000" + b;
      if (!edgeMap.has(k)) edgeMap.set(k, { a, b, count: 0, errors: 0 });
      return edgeMap.get(k);
    }
    for (const s of spans) {
      const svc = s.serviceName || "unknown";
      const n = node(svc);
      n.spans++;
      if (Number(s.statusCode) === 2) n.errors++;
      let src = null;
      if (s.parentSpanId && byId.has(s.parentSpanId)) {
        const ps = byId.get(s.parentSpanId);
        const psSvc = ps.serviceName || "unknown";
        if (psSvc !== svc) src = psSvc;
      } else {
        node("client").spans++;
        src = "client";
      }
      const e = addEdge(src, svc);
      if (e) { e.count++; if (Number(s.statusCode) === 2) e.errors++; }
    }
    const nodes = Array.from(nodeMap.values());
    const edges = Array.from(edgeMap.values());
    const depth = new Map(nodes.map(n => [n.name, n.name === "client" ? 0 : 1]));
    for (let it = 0; it < nodes.length + 1; it++) {
      let changed = false;
      for (const e of edges) {
        if (e.a === "client") continue;
        const d = (depth.get(e.a) || 0) + 1;
        if (d > (depth.get(e.b) || 0)) { depth.set(e.b, d); changed = true; }
      }
      if (!changed) break;
    }
    const layers = new Map();
    for (const n of nodes) {
      const d = Math.max(0, depth.get(n.name) || 0);
      if (!layers.has(d)) layers.set(d, []);
      layers.get(d).push(n);
    }
    for (const arr of layers.values()) arr.sort((a, b) => a.name.localeCompare(b.name));
    const nw = 154, nh = 46, colStep = 196, rowStep = 66;
    let maxCols = 0, maxRows = 0;
    for (const [d, arr] of layers.entries()) { maxCols = Math.max(maxCols, d + 1); maxRows = Math.max(maxRows, arr.length); }
    for (const [d, arr] of layers.entries()) {
      const total = (arr.length - 1) * rowStep + nh;
      const offsetY = (maxRows * rowStep - total) / 2;
      arr.forEach((n, i) => {
        n.x = d * colStep + 14;
        n.y = offsetY + i * rowStep + 10;
        n.w = nw; n.h = nh;
      });
    }
    const width = Math.max(500, maxCols * colStep + 28);
    const height = Math.max(150, maxRows * rowStep + 20);
    svg.setAttribute("viewBox", "0 0 " + width + " " + height);
    svg.setAttribute("height", height);
    const defs = svgEl("defs");
    for (const [id, color] of [["arrow", "#667085"], ["arrow-err", "#ef4444"]]) {
      const m = svgEl("marker", { id, viewBox: "0 0 10 10", refX: "9", refY: "5", markerWidth: "7", markerHeight: "7", orient: "auto-start-reverse" });
      m.appendChild(svgEl("path", { d: "M 0 0 L 10 5 L 0 10 z", fill: color }));
      defs.appendChild(m);
    }
    svg.appendChild(defs);
    for (const e of edges) {
      const a = nodeMap.get(e.a), b = nodeMap.get(e.b);
      if (!a || !b) continue;
      const x1 = a.x + a.w, y1 = a.y + a.h / 2, x2 = b.x, y2 = b.y + b.h / 2;
      const mx = Math.max(x1 + 16, x1 + (x2 - x1) * 0.5);
      const color = e.errors ? "#ef4444" : "#667085";
      const p = svgEl("path", {
        d: "M " + x1 + " " + y1 + " L " + mx + " " + y1 + " L " + mx + " " + y2 + " L " + x2 + " " + y2,
        fill: "none", stroke: color, "stroke-width": e.errors ? "2.2" : "1.5", "marker-end": "url(#" + (e.errors ? "arrow-err" : "arrow") + ")"
      });
      svg.appendChild(p);
      const label = svgEl("rect", { x: mx - 11, y: (y1 + y2) / 2 - 9, width: "22", height: "18", rx: "9", fill: "#0d0f14", stroke: color, "stroke-width": "1" });
      svg.appendChild(label);
      const txt = svgEl("text", { x: mx, y: (y1 + y2) / 2 + 4, "text-anchor": "middle", fill: e.errors ? "#fca5a5" : "#cbd5e1", "font-size": "11", "font-weight": "600" });
      txt.textContent = String(e.count);
      svg.appendChild(txt);
    }
    for (const n of nodes) {
      const g = svgEl("g");
      g.appendChild(svgEl("rect", { x: n.x, y: n.y, width: n.w, height: n.h, rx: "8", fill: "#151821", stroke: n.errors ? "#ef4444" : "#2a3040", "stroke-width": n.errors ? "1.5" : "1" }));
      g.appendChild(svgEl("rect", { x: n.x + 7, y: n.y + 9, width: "4", height: n.h - 18, rx: "2", fill: n.name === "client" ? "#94a3b8" : colorFor(n.name) }));
      const name = svgEl("text", { x: n.x + 18, y: n.y + 20, fill: "#e7eaf1", "font-size": "13", "font-weight": "600" });
      name.textContent = n.name.length > 22 ? n.name.slice(0, 21) + "…" : n.name;
      g.appendChild(name);
      const sub = svgEl("text", { x: n.x + 18, y: n.y + 36, fill: n.errors ? "#fca5a5" : "#97a1b4", "font-size": "11" });
      sub.textContent = n.spans + (n.spans === 1 ? " span" : " spans") + (n.errors ? " · " + n.errors + " err" : "");
      g.appendChild(sub);
      svg.appendChild(g);
    }
  })();

  // ---- Waterfall ----
  const wf = document.getElementById("wf");
  const rowEls = new Map();
  const selColor = "#818cf8";
  function renderWaterfall() {
    wf.textContent = "";
    for (const item of ordered) {
      const s = item.span;
      const row = el("div", "wf-row");
      row.dataset.sid = s.spanId;
      const nameCell = el("div", "wf-name");
      nameCell.style.paddingLeft = (item.depth * 14) + "px";
      const dot = el("span", "dot");
      dot.style.background = colorFor(s.serviceName || "unknown");
      nameCell.appendChild(dot);
      nameCell.appendChild(el("span", "name-text", s.name || "(unnamed span)"));
      if (Number(s.statusCode) === 2) nameCell.appendChild(el("span", "badge", "ERROR"));
      const svc = el("span", "svc", s.serviceName || "unknown");
      nameCell.appendChild(svc);
      const track = el("div", "track");
      const bar = el("div", "bar");
      const startRel = Math.max(0, Number(s.startUnixNano) - t0);
      const dur = Math.max(0, Number(s.endUnixNano) - Number(s.startUnixNano));
      bar.style.left = Math.min(99.5, (startRel / totalDur) * 100) + "%";
      bar.style.width = Math.max(0.6, (dur / totalDur) * 100) + "%";
      bar.style.background = Number(s.statusCode) === 2 ? "#ef4444" : colorFor(s.serviceName || "unknown");
      track.appendChild(bar);
      const durEl = el("div", "dur", fmtDur(dur));
      row.appendChild(nameCell);
      row.appendChild(track);
      row.appendChild(durEl);
      row.addEventListener("click", () => selectSpan(s.spanId));
      wf.appendChild(row);
      rowEls.set(s.spanId, row);
    }
  }

  // ---- Inspector ----
  const inspector = document.getElementById("inspector");
  function table(attrs) {
    const t = el("table", "kv-table");
    const entries = Object.entries(attrs || {});
    if (entries.length === 0) return el("div", "card-sub", "none");
    for (const [k, v] of entries) {
      const tr = el("tr");
      tr.appendChild(el("td", "k", k));
      tr.appendChild(el("td", "v", typeof v === "string" ? v : JSON.stringify(v)));
      t.appendChild(tr);
    }
    return t;
  }
  function selectSpan(sid) {
    const s = byId.get(sid);
    if (!s) return;
    for (const [id, r] of rowEls) r.classList.toggle("selected", id === sid);
    inspector.textContent = "";
    const body = el("div", "insp-body");
    body.appendChild(el("h2", "", s.name || "(unnamed span)"));
    const sub = el("div", "sub", statusLabel(s.statusCode) + " · " + kindLabel(s.kind) + " · " + (s.serviceName || "unknown"));
    if (Number(s.statusCode) === 2) sub.style.color = "#f87171";
    else if (Number(s.statusCode) === 1) sub.style.color = "#34d399";
    body.appendChild(sub);
    if (s.statusMessage) body.appendChild(el("div", "err-box", s.statusMessage));
    const meta = [
      ["Duration", fmtDur(Number(s.endUnixNano) - Number(s.startUnixNano))],
      ["Start offset", "+" + fmtDur(Math.max(0, Number(s.startUnixNano) - t0))],
      ["Start time", t0 > 0 ? new Date(Math.round(Number(s.startUnixNano) / 1e6)).toLocaleString() : ""],
      ["trace_id", s.traceId],
      ["span_id", s.spanId],
      ["parent_span_id", s.parentSpanId || "-"],
      ["Scope", s.scopeName || "-"],
    ];
    const mt = el("table", "kv-table");
    for (const [k, v] of meta) {
      const tr = el("tr");
      tr.appendChild(el("td", "k", k));
      tr.appendChild(el("td", "v", v));
      mt.appendChild(tr);
    }
    body.appendChild(mt);
    const attrs = Object.entries(s.attributes || {});
    body.appendChild(el("div", "section-title", "Attributes (" + attrs.length + ")"));
    body.appendChild(table(s.attributes));
    const events = Array.isArray(s.events) ? s.events : [];
    if (events.length) {
      body.appendChild(el("div", "section-title", "Events (" + events.length + ")"));
      for (const ev of events) {
        const box = el("div", "event");
        const off = Math.max(0, Number(ev.timeUnixNano) - Number(s.startUnixNano));
        box.appendChild(el("div", "event-name", (ev.name || "(event)") + "  (+" + fmtDur(off) + ")"));
        box.appendChild(table(ev.attributes));
        body.appendChild(box);
      }
    }
    const resc = Object.entries(s.resourceAttributes || {});
    body.appendChild(el("div", "section-title", "Resource attributes (" + resc.length + ")"));
    body.appendChild(table(s.resourceAttributes));
    inspector.appendChild(body);
  }

  renderWaterfall();
  selectSpan(ordered.length ? ordered[0].span.spanId : root.spanId);
})();
</script>
</body>
</html>
"##;
