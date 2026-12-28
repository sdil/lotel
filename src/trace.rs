use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{Local, TimeZone};

use crate::model::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppScreen {
    List,
    Trace,
    GlobalMap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TraceView {
    Map,
    Waterfall,
    Both,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SortMode {
    #[default]
    Time,
    Duration,
}

impl SortMode {
    pub fn label(self) -> &'static str {
        match self {
            SortMode::Time => "Time",
            SortMode::Duration => "Duration",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            SortMode::Time => "newest first",
            SortMode::Duration => "longest first",
        }
    }
}

pub fn sort_trace_summaries(list: &mut [TraceSummary], mode: SortMode) {
    match mode {
        SortMode::Time => list.sort_by(|a, b| {
            b.min_start
                .cmp(&a.min_start)
                .then_with(|| a.trace_id.cmp(&b.trace_id))
        }),
        SortMode::Duration => list.sort_by(|a, b| {
            b.dur_ns
                .cmp(&a.dur_ns)
                .then_with(|| b.min_start.cmp(&a.min_start))
                .then_with(|| a.trace_id.cmp(&b.trace_id))
        }),
    }
}

pub fn fmt_dur_ns(ns: u64) -> String {
    if ns < 1_000 {
        format!("{ns} ns")
    } else if ns < 1_000_000 {
        let tenths = ns / 100;
        format!("{}.{:01} µs", tenths / 10, tenths % 10)
    } else if ns < 1_000_000_000 {
        let h = ns / 10_000;
        format!("{}.{:02} ms", h / 100, h % 100)
    } else {
        let t = ns / 1_000_000;
        format!("{}.{:03} s", t / 1_000, t % 1_000)
    }
}

pub fn fmt_dur_compact(ns: u64) -> String {
    if ns < 1_000 {
        format!("{ns} ns")
    } else if ns < 1_000_000 {
        let us = (ns + 500) / 1_000;
        if us < 10 {
            let tenths = (ns + 50) / 100;
            format!("{}.{:01} µs", tenths / 10, tenths % 10)
        } else {
            format!("{us} µs")
        }
    } else if ns < 10_000_000 {
        let tenths = (ns + 50_000) / 100_000;
        format!("{}.{:01} ms", tenths / 10, tenths % 10)
    } else if ns < 1_000_000_000 {
        let ms = (ns + 500_000) / 1_000_000;
        format!("{ms} ms")
    } else {
        let ds = (ns + 50_000_000) / 100_000_000;
        format!("{}.{:01} s", ds / 10, ds % 10)
    }
}

pub fn fmt_clock_ns(epoch_ns: u64) -> String {
    if epoch_ns == 0 || epoch_ns > 9_223_372_036_854_775_807 {
        return String::new();
    }
    let secs = (epoch_ns / 1_000_000_000) as i64;
    let nanos = (epoch_ns % 1_000_000_000) as u32;
    let Some(dt) = Local.timestamp_opt(secs, nanos).single() else {
        return String::new();
    };
    dt.format("%H:%M:%S%.3f").to_string()
}

pub fn fit_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn kind_label(kind: i32) -> &'static str {
    match kind {
        1 => "INTERNAL",
        2 => "SERVER",
        3 => "CLIENT",
        4 => "PRODUCER",
        5 => "CONSUMER",
        _ => "UNSPEC",
    }
}

pub fn status_label(code: i32) -> &'static str {
    match code {
        2 => "ERROR",
        1 => "OK",
        _ => "UNSET",
    }
}

pub fn plural_spans(n: usize) -> String {
    if n == 1 {
        "1 span".to_string()
    } else {
        format!("{n} spans")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpanMatchPreview {
    pub span_id: String,
    pub span_name: String,
    pub service_name: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceSummary {
    pub trace_id: String,
    pub root_name: String,
    pub services_text: String,
    pub min_start: u64,
    pub dur_ns: u64,
    pub span_count: usize,
    pub err_count: usize,
    /// Every span in this trace matching the active filter, in span order,
    /// each with a short description of what matched. Empty when no filter is active.
    pub matches: Vec<SpanMatchPreview>,
}

struct TraceAcc {
    summary: TraceSummary,
    max_end: u64,
    has_root: bool,
    services: Vec<String>,
    matches: Vec<SpanMatchPreview>,
}

fn contains_ci(hay: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if hay.is_ascii() && needle_lower.is_ascii() {
        let h = hay.as_bytes();
        let n = needle_lower.as_bytes();
        n.len() <= h.len() && h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
    } else {
        hay.to_lowercase().contains(needle_lower)
    }
}

fn attrs_match_filter(attrs: &[crate::model::Attr], lf: &str) -> bool {
    attrs
        .iter()
        .any(|a| contains_ci(&a.key, lf) || contains_ci(&a.value, lf))
}

/// True when any field of the span — names, IDs, status, scope, attributes,
/// resource attributes, or events (names and event attributes) — matches the
/// already-lowercased filter.
pub fn span_matches_filter(sp: &Span, lf: &str) -> bool {
    if lf.is_empty() {
        return true;
    }
    contains_ci(&sp.name, lf)
        || contains_ci(&sp.service_name, lf)
        || contains_ci(&sp.trace_id, lf)
        || contains_ci(&sp.span_id, lf)
        || contains_ci(&sp.parent_span_id, lf)
        || contains_ci(&sp.trace_state, lf)
        || contains_ci(&sp.scope_name, lf)
        || contains_ci(&sp.status_message, lf)
        || contains_ci(kind_label(sp.kind), lf)
        || contains_ci(status_label(sp.status_code), lf)
        || attrs_match_filter(&sp.attributes, lf)
        || attrs_match_filter(&sp.resource_attrs, lf)
        || sp
            .events
            .iter()
            .any(|ev| contains_ci(&ev.name, lf) || attrs_match_filter(&ev.attributes, lf))
}

fn match_attrs_detail(label: &str, attrs: &[crate::model::Attr], lf: &str) -> Option<String> {
    for a in attrs {
        if contains_ci(&a.key, lf) || contains_ci(&a.value, lf) {
            return Some(format!("{label} {} = {}", a.key, a.value));
        }
    }
    None
}

/// Human-readable description of the first field on `sp` matching the
/// already-lowercased filter, used for the main-screen search preview.
pub fn span_match_detail(sp: &Span, lf: &str) -> String {
    if lf.is_empty() {
        return String::new();
    }
    if contains_ci(&sp.name, lf) {
        return format!("span name: {}", sp.name);
    }
    if contains_ci(&sp.service_name, lf) {
        return format!("service: {}", sp.service_name);
    }
    if contains_ci(&sp.scope_name, lf) {
        return format!("scope: {}", sp.scope_name);
    }
    if contains_ci(&sp.status_message, lf) {
        return format!("status message: {}", sp.status_message);
    }
    if contains_ci(&sp.trace_id, lf) {
        return format!("trace_id: {}", sp.trace_id);
    }
    if contains_ci(&sp.span_id, lf) {
        return format!("span_id: {}", sp.span_id);
    }
    if contains_ci(&sp.parent_span_id, lf) {
        return format!("parent_span_id: {}", sp.parent_span_id);
    }
    if contains_ci(&sp.trace_state, lf) {
        return format!("trace_state: {}", sp.trace_state);
    }
    if contains_ci(kind_label(sp.kind), lf) {
        return format!("kind: {}", kind_label(sp.kind));
    }
    if contains_ci(status_label(sp.status_code), lf) {
        return format!("status: {}", status_label(sp.status_code));
    }
    if let Some(d) = match_attrs_detail("attribute", &sp.attributes, lf) {
        return d;
    }
    if let Some(d) = match_attrs_detail("resource", &sp.resource_attrs, lf) {
        return d;
    }
    for ev in &sp.events {
        if contains_ci(&ev.name, lf) {
            return format!("event {}", ev.name);
        }
        for a in &ev.attributes {
            if contains_ci(&a.key, lf) || contains_ci(&a.value, lf) {
                return format!("event {} · {} = {}", ev.name, a.key, a.value);
            }
        }
    }
    String::new()
}

pub fn summarize_traces(spans: &[Arc<Span>], filter: &str) -> Vec<TraceSummary> {
    let lf = filter.to_lowercase();
    let filtering = !lf.is_empty();
    let mut acc: Vec<(TraceAcc, bool)> = Vec::new();
    let mut tmap: HashMap<&str, usize> = HashMap::new();

    for sp in spans {
        let tid: &str = &sp.trace_id;
        let matched = span_matches_filter(sp, &lf);
        let preview = if filtering && matched {
            Some(SpanMatchPreview {
                span_id: sp.span_id.clone(),
                span_name: sp.name.clone(),
                service_name: sp.service_name.clone(),
                detail: span_match_detail(sp, &lf),
            })
        } else {
            None
        };
        if let Some(&ti) = tmap.get(tid) {
            let (a, hit) = &mut acc[ti];
            *hit |= matched;
            if let Some(pv) = preview {
                a.matches.push(pv);
            }
            a.summary.span_count += 1;
            if sp.is_error() {
                a.summary.err_count += 1;
            }
            if sp.start_unix_nano < a.summary.min_start {
                a.summary.min_start = sp.start_unix_nano;
            }
            if sp.end_unix_nano > a.max_end {
                a.max_end = sp.end_unix_nano;
            }
            if sp.parent_span_id.is_empty() && !a.has_root {
                a.summary.root_name = sp.name.clone();
                a.has_root = true;
            }
            if !a.services.contains(&sp.service_name) {
                a.services.push(sp.service_name.clone());
            }
        } else {
            tmap.insert(tid, acc.len());
            let is_root = sp.parent_span_id.is_empty();
            let mut matches = Vec::new();
            if let Some(pv) = preview {
                matches.push(pv);
            }
            acc.push((
                TraceAcc {
                    summary: TraceSummary {
                        trace_id: sp.trace_id.clone(),
                        root_name: sp.name.clone(),
                        services_text: String::new(),
                        min_start: sp.start_unix_nano,
                        dur_ns: 0,
                        span_count: 1,
                        err_count: usize::from(sp.is_error()),
                        matches: Vec::new(),
                    },
                    max_end: sp.end_unix_nano,
                    has_root: is_root,
                    services: vec![sp.service_name.clone()],
                    matches,
                },
                matched,
            ));
        }
    }

    let mut out: Vec<TraceSummary> = acc
        .into_iter()
        .filter_map(|(a, hit)| {
            hit.then(|| TraceSummary {
                dur_ns: a.max_end.saturating_sub(a.summary.min_start),
                services_text: a.services.join(", "),
                matches: a.matches,
                ..a.summary
            })
        })
        .collect();
    out.sort_by(|a, b| b.min_start.cmp(&a.min_start));
    out
}

pub fn trace_spans_of(spans: &[Arc<Span>], tid: &str) -> Vec<Arc<Span>> {
    spans
        .iter()
        .filter(|sp| sp.trace_id == tid)
        .cloned()
        .collect()
}

pub fn find_span_index(spans: &[Arc<Span>], sid: &str) -> Option<usize> {
    spans.iter().position(|sp| sp.span_id == sid)
}

pub fn default_root_span(spans: &[Arc<Span>]) -> Option<String> {
    let mut fallback = None;
    for sp in spans {
        if fallback.is_none() {
            fallback = Some(sp.span_id.clone());
        }
        if sp.parent_span_id.is_empty() {
            return Some(sp.span_id.clone());
        }
    }
    fallback
}

pub fn trace_min_start(spans: &[Arc<Span>]) -> u64 {
    spans.iter().map(|s| s.start_unix_nano).min().unwrap_or(0)
}

pub fn trace_max_end(spans: &[Arc<Span>]) -> u64 {
    spans.iter().map(|s| s.end_unix_nano).max().unwrap_or(0)
}

pub fn trace_err_count(spans: &[Arc<Span>]) -> usize {
    spans.iter().filter(|s| s.is_error()).count()
}

pub fn root_service_name(trace_spans: &[Arc<Span>]) -> String {
    if trace_spans.is_empty() {
        return String::new();
    }
    match default_root_span(trace_spans) {
        Some(rid) => find_span_index(trace_spans, &rid)
            .map(|i| trace_spans[i].service_name.clone())
            .unwrap_or_default(),
        None => String::new(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowItem {
    pub ix: usize,
    pub depth: usize,
    pub has_children: bool,
    pub collapsed: bool,
    pub hidden: usize,
}

fn count_desc(ix: usize, kids: &[Vec<usize>], seen: &mut [bool]) -> usize {
    let mut total = 0;
    for &k in &kids[ix] {
        if !seen[k] {
            seen[k] = true;
            total += 1 + count_desc(k, kids, seen);
        }
    }
    total
}

#[allow(clippy::too_many_arguments)]
fn walk_tree(
    ix: usize,
    depth: usize,
    spans: &[Arc<Span>],
    collapsed: &HashSet<String>,
    apply_collapse: bool,
    kids: &[Vec<usize>],
    seen: &mut [bool],
    out: &mut Vec<RowItem>,
) {
    if seen[ix] {
        return;
    }
    seen[ix] = true;
    let closed_now = apply_collapse && collapsed.contains(&spans[ix].span_id);
    let hidden = if closed_now {
        let mut desc_seen = seen.to_vec();
        desc_seen[ix] = true;
        let hidden = count_desc(ix, kids, &mut desc_seen);
        // Mark hidden descendants as visited too, so the orphan pass below does not
        // re-emit them as roots after their collapsed ancestor stopped recursion.
        for i in 0..seen.len() {
            if desc_seen[i] {
                seen[i] = true;
            }
        }
        hidden
    } else {
        0
    };
    out.push(RowItem {
        ix,
        depth,
        has_children: !kids[ix].is_empty(),
        collapsed: closed_now,
        hidden,
    });
    if !closed_now {
        for &k in &kids[ix] {
            walk_tree(k, depth + 1, spans, collapsed, apply_collapse, kids, seen, out);
        }
    }
}

pub fn order_trace_rows(
    spans: &[Arc<Span>],
    collapsed: &HashSet<String>,
    apply_collapse: bool,
) -> Vec<RowItem> {
    let n = spans.len();
    let mut by_id = HashMap::with_capacity(n);
    for (i, sp) in spans.iter().enumerate() {
        by_id.entry(sp.span_id.as_str()).or_insert(i);
    }
    let mut parent_ix = vec![None; n];
    let mut kids_ix = vec![Vec::new(); n];
    for (i, sp) in spans.iter().enumerate() {
        if !sp.parent_span_id.is_empty() && sp.parent_span_id != sp.span_id {
            if let Some(&p) = by_id.get(sp.parent_span_id.as_str()) {
                parent_ix[i] = Some(p);
                kids_ix[p].push(i);
            }
        }
    }
    for kl in &mut kids_ix {
        kl.sort_by_key(|&k| spans[k].start_unix_nano);
    }
    let mut roots: Vec<usize> = (0..n).filter(|&i| parent_ix[i].is_none()).collect();
    roots.sort_by_key(|&r| spans[r].start_unix_nano);

    let mut out = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    for r in roots {
        walk_tree(r, 0, spans, collapsed, apply_collapse, &kids_ix, &mut seen, &mut out);
    }
    for i in 0..n {
        if !seen[i] {
            walk_tree(i, 0, spans, collapsed, apply_collapse, &kids_ix, &mut seen, &mut out);
        }
    }
    out
}

// ---------------- Service map graph layout ----------------

#[derive(Clone, Debug)]
pub struct MapNodeBox {
    pub key: String,
    pub name: String,
    pub is_client: bool,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub span_count: usize,
    pub err_count: usize,
    pub avg_ns: u64,
    pub p95_ns: u64,
    pub span_ixs: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EdgeAgg {
    pub src_nix: usize,
    pub dst_nix: usize,
    pub count: usize,
    pub err_count: usize,
}

#[derive(Clone, Debug)]
pub struct MapLayout {
    pub nodes: Vec<MapNodeBox>,
    pub edges: Vec<EdgeAgg>,
    pub width: f32,
    pub height: f32,
}

pub const CLIENT_NODE_KEY: &str = "__client__";

fn get_or_make_node(
    nodes: &mut Vec<MapNodeBox>,
    nmap: &mut HashMap<String, usize>,
    key: &str,
    name: &str,
    is_client: bool,
) -> usize {
    if let Some(&ix) = nmap.get(key) {
        return ix;
    }
    let ix = nodes.len();
    nmap.insert(key.to_string(), ix);
    nodes.push(MapNodeBox {
        key: key.to_string(),
        name: name.to_string(),
        is_client,
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
        span_count: 0,
        err_count: 0,
        avg_ns: 0,
        p95_ns: 0,
        span_ixs: Vec::new(),
    });
    ix
}

pub fn compute_map_layout(
    spans: &[Arc<Span>],
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
) -> MapLayout {
    let mut nodes: Vec<MapNodeBox> = Vec::new();
    let mut nmap: HashMap<String, usize> = HashMap::new();
    let mut uid_map: HashMap<String, usize> = HashMap::with_capacity(spans.len());
    for (i, sp) in spans.iter().enumerate() {
        uid_map.insert(format!("{}|{}", sp.trace_id, sp.span_id), i);
    }

    let mut edges: Vec<EdgeAgg> = Vec::new();
    let mut edge_map: HashMap<(usize, usize), usize> = HashMap::new();

    for (i, sp) in spans.iter().enumerate() {
        let svc = if sp.service_name.is_empty() {
            "unknown"
        } else {
            sp.service_name.as_str()
        };
        let nix = get_or_make_node(&mut nodes, &mut nmap, svc, svc, false);
        nodes[nix].span_ixs.push(i);
        nodes[nix].span_count += 1;
        if sp.is_error() {
            nodes[nix].err_count += 1;
        }

        let mut src_nix: Option<usize> = None;
        if !sp.parent_span_id.is_empty() {
            let pk = format!("{}|{}", sp.trace_id, sp.parent_span_id);
            if let Some(&pi) = uid_map.get(&pk) {
                let p_svc_raw = spans[pi].service_name.as_str();
                let p_svc = if p_svc_raw.is_empty() { "unknown" } else { p_svc_raw };
                if p_svc != svc {
                    src_nix = Some(get_or_make_node(&mut nodes, &mut nmap, p_svc, p_svc, false));
                }
            }
        } else {
            let c = get_or_make_node(&mut nodes, &mut nmap, CLIENT_NODE_KEY, "client", true);
            nodes[c].span_count += 1;
            src_nix = Some(c);
        }

        if let Some(src) = src_nix {
            if src != nix {
                if let Some(&eix) = edge_map.get(&(src, nix)) {
                    edges[eix].count += 1;
                    if sp.is_error() {
                        edges[eix].err_count += 1;
                    }
                } else {
                    edge_map.insert((src, nix), edges.len());
                    edges.push(EdgeAgg {
                        src_nix: src,
                        dst_nix: nix,
                        count: 1,
                        err_count: usize::from(sp.is_error()),
                    });
                }
            }
        }
    }

    for node in &mut nodes {
        let mut durs: Vec<u64> = node.span_ixs.iter().map(|&six| spans[six].duration_ns).collect();
        durs.sort_unstable();
        if !durs.is_empty() {
            let total: u64 = durs.iter().sum();
            node.avg_ns = total / durs.len() as u64;
            let pidx = ((durs.len() * 95).div_ceil(100)).saturating_sub(1).min(durs.len() - 1);
            node.p95_ns = durs[pidx];
        }
    }

    let real_count = nodes.iter().filter(|n| !n.is_client).count();
    let mut depths = vec![0usize; nodes.len()];
    for _ in 0..(real_count + 1) {
        let mut changed = false;
        for e in &edges {
            if !nodes[e.src_nix].is_client && !nodes[e.dst_nix].is_client && e.src_nix != e.dst_nix {
                let nd = depths[e.src_nix] + 1;
                if nd > depths[e.dst_nix] {
                    depths[e.dst_nix] = nd;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    let has_client = nmap.contains_key(CLIENT_NODE_KEY);
    let col_offset = usize::from(has_client);
    let mut col_of = vec![0usize; nodes.len()];
    let mut max_col = 0usize;
    for ni in 0..nodes.len() {
        let c = if nodes[ni].is_client {
            0
        } else {
            depths[ni] + col_offset
        };
        col_of[ni] = c;
        max_col = max_col.max(c);
    }
    let mut cols = vec![Vec::new(); max_col + 1];
    for ni in 0..nodes.len() {
        cols[col_of[ni]].push(ni);
    }
    for cl in &mut cols {
        cl.sort_by(|&a, &b| nodes[a].name.cmp(&nodes[b].name));
    }
    let max_rows = cols.iter().map(Vec::len).max().unwrap_or(1).max(1);

    let box_w = 194.0 * zoom;
    let box_h = 66.0 * zoom;
    let col_step = 232.0 * zoom;
    let row_step = 110.0 * zoom;

    for (ci, col) in cols.iter().enumerate() {
        let col_len = col.len();
        for (ri, &ni) in col.iter().enumerate() {
            let x = ci as f32 * col_step + 20.0 * zoom + pan_x;
            let col_offset_y = ((max_rows - col_len) as f32 * row_step) * 0.5;
            let y = ri as f32 * row_step + col_offset_y + 20.0 * zoom + pan_y;
            nodes[ni].x = x;
            nodes[ni].y = y;
            nodes[ni].w = box_w;
            nodes[ni].h = box_h;
        }
    }

    MapLayout {
        nodes,
        edges,
        width: (cols.len() as f32 * col_step).max(620.0 * zoom),
        height: (max_rows as f32 * row_step + 44.0 * zoom).max(200.0 * zoom),
    }
}

pub fn fit_map_zoom(spans: &[Arc<Span>], avail_w: f32, avail_h: f32) -> f32 {
    if spans.is_empty() {
        return 1.0;
    }
    let nat = compute_map_layout(spans, 1.0, 0.0, 0.0);
    if nat.width <= 1.0 || nat.height <= 1.0 {
        return 1.0;
    }
    let zx = (avail_w - 24.0) / nat.width;
    let zy = (avail_h - 24.0) / nat.height;
    // Allow zooming out far enough to fit every node in compact views (Both mode).
    1.2_f32.min(0.45_f32.max(zx.min(zy)))
}

#[derive(Clone, Copy, Debug)]
pub struct EdgeGeom {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    pub mx: f32,
    pub my: f32,
}

pub fn edge_geom(e: EdgeAgg, nodes: &[MapNodeBox], zoom: f32) -> EdgeGeom {
    let a = &nodes[e.src_nix];
    let b = &nodes[e.dst_nix];
    let x1 = a.x + a.w;
    let y1 = a.y + a.h * 0.5;
    let x2 = b.x;
    let y2 = b.y + b.h * 0.5;
    let mx = if x2 >= x1 {
        x1 + (x2 - x1) * 0.5
    } else {
        x1 + 28.0 * zoom
    };
    EdgeGeom {
        x1,
        y1,
        x2,
        y2,
        mx,
        my: (y1 + y2) * 0.5,
    }
}

pub fn svc_accent_rgb(name: &str) -> u32 {
    const COLORS: [u32; 8] = [
        0x818cf8, 0x22d3ee, 0x34d399, 0xfbbf24, 0xe879f9, 0x60a5fa, 0xa78bfa, 0xf59e0b,
    ];
    if name.is_empty() {
        return 0x71717a;
    }
    let mut h: u64 = 0;
    for c in name.chars() {
        h = (h * 31 + c as u64) & 0xffff_ffff;
    }
    COLORS[(h % 8) as usize]
}

#[cfg(test)]
pub fn find_map_hit(layout: &MapLayout, x: f32, y: f32) -> Option<String> {
    // Note: layout nodes carry x/y already including pan offsets.
    for n in &layout.nodes {
        if x >= n.x && x <= n.x + n.w && y >= n.y && y <= n.y + n.h {
            return Some(n.key.clone());
        }
    }
    None
}
