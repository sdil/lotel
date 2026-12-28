use std::borrow::Cow;
use std::sync::Arc;

use rune::tok::type_;
use rune::{
    Align, Color, Cursor, Cx, Drag, El, FileDialogOptions, Key, KeyEvent, MagnifyEvent, Phase,
    ScrollSpec, Shape, Side, TextStyle, Tx, WheelEvent, canvas, col, el, row, spacer, text,
    text_input,
};

use crate::model::{Attr, Span, SpanEvent};
use crate::state::AppState;
use crate::trace::{
    AppScreen, MapLayout, MapNodeBox, RowItem, SortMode, TraceSummary, TraceView,
    compute_map_layout, default_root_span, edge_geom, fit_str, fmt_clock_ns, fmt_dur_compact,
    fmt_dur_ns, kind_label, plural_spans, root_service_name, status_label, svc_accent_rgb,
    trace_err_count, trace_max_end, trace_min_start, trace_spans_of,
};

// ---------------- Palette & typography ----------------

#[derive(Clone, Copy)]
pub struct Pal {
    pub bg: Color,
    pub card: Color,
    pub hover: Color,
    pub sel: Color,
    pub border: Color,
    pub text: Color,
    pub muted: Color,
    pub dim: Color,
    pub accent: Color,
    pub bar: Color,
    pub track: Color,
    pub ok: Color,
    pub err: Color,
    pub err_bg: Color,
    pub err_bar: Color,
    pub pill: Color,
    pub line_normal: Color,
    pub line_err: Color,
    pub pill_fill: Color,
    pub pill_stroke: Color,
    pub sel_card_bg: Color,
    pub map_bg: Color,
}

fn dark_palette() -> Pal {
    Pal {
        bg: Color::srgb(0x141416),
        card: Color::srgb(0x1e1e23),
        hover: Color::srgb(0x2a2a33),
        sel: Color::srgb(0x2c2d4a),
        border: Color::srgb(0x32323c),
        text: Color::srgb(0xf4f4f5),
        muted: Color::srgb(0xa1a1aa),
        dim: Color::srgb(0x71717a),
        accent: Color::srgb(0x818cf8),
        bar: Color::srgb(0x6366f1),
        track: Color::srgb(0x2a2a34),
        ok: Color::srgb(0x34d399),
        err: Color::srgb(0xf87171),
        err_bg: Color::srgb(0x3a1d22),
        err_bar: Color::srgb(0xef4444),
        pill: Color::srgb(0x26262e),
        line_normal: Color::srgb(0x555563),
        line_err: Color::srgb(0xef4444),
        pill_fill: Color::srgb(0x202028),
        pill_stroke: Color::srgb(0x3a3a46),
        sel_card_bg: Color::srgb(0x2b2d50),
        map_bg: Color::srgb(0x141416),
    }
}

fn light_palette() -> Pal {
    Pal {
        bg: Color::srgb(0xf5f5f7),
        card: Color::srgb(0xffffff),
        hover: Color::srgb(0xf0f0f5),
        sel: Color::srgb(0xe6eaff),
        border: Color::srgb(0xdcdce3),
        text: Color::srgb(0x18181b),
        muted: Color::srgb(0x52525b),
        dim: Color::srgb(0x71717a),
        accent: Color::srgb(0x4338ca),
        bar: Color::srgb(0x6366f1),
        track: Color::srgb(0xecedf2),
        ok: Color::srgb(0x059669),
        err: Color::srgb(0xdc2626),
        err_bg: Color::srgb(0xfef2f2),
        err_bar: Color::srgb(0xef4444),
        pill: Color::srgb(0xf4f4f7),
        line_normal: Color::srgb(0x9ca3af),
        line_err: Color::srgb(0xef4444),
        pill_fill: Color::srgb(0xffffff),
        pill_stroke: Color::srgb(0xd4d4dc),
        sel_card_bg: Color::srgb(0xeef0ff),
        map_bg: Color::srgb(0xf7f8fa),
    }
}

pub fn palette_for(light_mode: bool) -> Pal {
    if light_mode {
        light_palette()
    } else {
        dark_palette()
    }
}

fn f_title() -> TextStyle {
    TextStyle::new(15.0, 600.0)
}

fn f_bold() -> TextStyle {
    TextStyle::new(13.0, 600.0)
}

fn f_body() -> TextStyle {
    type_::BODY
}

fn f_small() -> TextStyle {
    TextStyle::new(12.0, 400.0)
}

fn f_small_bold() -> TextStyle {
    TextStyle::new(12.0, 600.0)
}

fn f_sec() -> TextStyle {
    TextStyle::new(12.0, 600.0)
}

fn f_mono() -> TextStyle {
    TextStyle::new(12.0, 400.0).mono()
}

fn f_mono_bold() -> TextStyle {
    TextStyle::new(12.0, 600.0).mono()
}

fn btn(key: impl Into<String>, label: &str, p: Pal, active: bool) -> El {
    let label_s = label.to_string();
    let key_s: String = key.into();
    let (bg, fg, bcol, font) = if active {
        (p.sel_card_bg, p.accent, p.accent, f_small_bold())
    } else {
        (p.card, p.text, p.border, f_body())
    };
    el()
        .key(key_s)
        .role("button")
        .label(label)
        .h(32.0)
        .px(11.0)
        .items_center()
        .justify_center()
        .radius(6.0)
        .fill(bg)
        .border(1.0, bcol)
        .hover_fill(if active { p.sel_card_bg } else { p.hover })
        .cursor(Cursor::Pointer)
        .focusable(true)
        .child(text(label_s).font(font).color(fg).truncate())
}

fn action_btn(key: &str, label: &str, p: Pal, enabled: bool, active: bool) -> El {
    let (bg, fg, bcol) = if !enabled {
        (p.card, p.dim, p.border)
    } else if active {
        (p.sel_card_bg, p.accent, p.accent)
    } else {
        (p.card, p.text, p.border)
    };
    el()
        .key(key.to_string())
        .role("button")
        .label(label)
        .disabled(!enabled)
        .h(32.0)
        .px(11.0)
        .items_center()
        .justify_center()
        .radius(6.0)
        .fill(bg)
        .border(1.0, bcol)
        .hover_fill(if enabled { p.hover } else { bg })
        .cursor(if enabled { Cursor::Pointer } else { Cursor::Default })
        .focusable(enabled)
        .child(
            text(label.to_string())
                .font(if active && enabled { f_small_bold() } else { f_body() })
                .color(fg)
                .truncate(),
        )
}

// ---------------- Top navbar & filter bar ----------------

fn draw_top_header(s: &AppState, p: Pal, traces_count: usize) -> El {
    let live_txt = if s.live { "Live: ON" } else { "Live: OFF" };
    let port_txt = if s.server_running() {
        format!("gRPC :{} · HTTP :{}", s.grpc_port, s.http_port)
    } else {
        "OTLP stopped".to_string()
    };
    let info = format!("{} across {} traces", plural_spans(s.spans.len()), traces_count);

    let mut bar = row()
        .key("top-header")
        .w_full()
        .h(76.0)
        .pl(20.0)
        .pr(20.0)
        .pt(26.0)
        .pb(12.0)
        .gap(10.0)
        .items_center()
        .fill(p.card)
        .child(text("Local OTel Viewer").font(f_title()).color(p.text))
        .child(text(port_txt).font(f_small()).color(p.muted).ml(4.0))
        .child(text(info).font(f_small()).color(p.muted));

    if s.ingest_error.is_some() {
        bar = bar.child(
            text("Ingest offline")
                .font(f_small_bold())
                .color(p.err)
                .ml(6.0),
        );
    }

    bar = bar
        .child(spacer())
        .child(btn("live-btn", live_txt, p, s.live).on_press(|s: &mut AppState| s.toggle_live()))
        .child(
            btn("load-trace-btn", "Load trace", p, false).on_press(|_s: &mut AppState, tx: &mut Tx| {
                let options = FileDialogOptions {
                    title: "Load trace JSON".to_string(),
                    ..FileDialogOptions::default()
                }
                .filter("OTel trace JSON", &["json"]);
                tx.open_file(options, |s: &mut AppState, result, tx: &mut Tx| match result {
                    Ok(Some(path)) => {
                        let _ = s.load_trace_from_path(&path);
                        tx.instant();
                    }
                    Ok(None) => {}
                    Err(e) => {
                        s.set_file_notice(format!("Open dialog unavailable: {e}"), true);
                        tx.instant();
                    }
                });
            }),
        )
        .child(
            btn("settings-btn", "Settings", p, s.settings_open)
                .on_press(|s: &mut AppState| s.toggle_settings()),
        )
        .child(btn("clear-btn", "Clear", p, false).on_press(|s: &mut AppState| s.clear()));

    if let Some(err) = &s.ingest_error {
        col()
            .key("top-navbar")
            .w_full()
            .h(105.0)
            .fill(p.card)
            .child(bar)
            .child(
                row()
                    .w_full()
                    .h(27.0)
                    .px(20.0)
                    .items_center()
                    .gap(8.0)
                    .fill(p.err_bg)
                    .border_sides([1.0, 0.0, 1.0, 0.0], p.border)
                    .child(
                        text(format!("OTLP ingest error: {err}"))
                            .font(f_small())
                            .color(p.err)
                            .truncate()
                            .w_full(),
                    ),
            )
            .child(el().w_full().h(1.0).fill(p.border))
    } else {
        col()
            .key("top-navbar")
            .w_full()
            .h(77.0)
            .fill(p.card)
            .child(bar)
            .child(el().w_full().h(1.0).fill(p.border))
    }
}

fn draw_filter_bar(s: &AppState, p: Pal, matching: usize) -> El {
    let shown_txt = if s.filter_edit.text.is_empty() {
        "Showing all traces".to_string()
    } else if matching == 1 {
        "1 matching trace".to_string()
    } else {
        format!("{matching} matching traces")
    };

    let mut r = row()
        .key("main-filter-bar")
        .w_full()
        .h(56.0)
        .px(16.0)
        .py(6.0)
        .gap(12.0)
        .items_center()
        .child(text("Search").font(f_bold()).color(p.text))
        .child(
            text_input(&s.filter_edit, f_body())
                .key("main-search-field")
                .label("Search traces")
                .single_line()
                .placeholder("Search by service, span name, or trace ID...", p.dim)
                .color(p.text)
                .caret(p.text, p.accent.alpha(0.25))
                .on_edit(|s: &mut AppState| &mut s.filter_edit)
                .grow(1.0)
                .h(36.0)
                .px(12.0)
                .align_y(Align::Center)
                .radius(6.0)
                .fill(p.card)
                .border(1.0, p.border)
                .focus_border(p.accent),
        )
        .child(text(shown_txt).font(f_small()).color(p.muted));

    if !s.filter_edit.text.is_empty() {
        r = r.child(
            btn("clear-filter-btn", "Clear filter", p, false)
                .on_press(|s: &mut AppState| s.clear_filter()),
        );
    }

    let sort_label = format!("{} \u{25be}", s.sort_mode.label());
    r = r.child(
        row()
            .gap(6.0)
            .items_center()
            .child(text("Sort").font(f_small()).color(p.muted))
            .child(
                btn("sort-btn", &sort_label, p, s.sort_open)
                    .w(128.0)
                    .role("combobox")
                    .label(format!("Sort traces by {}, {}", s.sort_mode.label(), s.sort_mode.hint()))
                    .on_press(|s: &mut AppState| s.toggle_sort_menu()),
            ),
    );
    r
}

fn sort_option(
    key: &str,
    mode: SortMode,
    selected: bool,
    p: Pal,
) -> El {
    let label = mode.label().to_string();
    let hint = mode.hint().to_string();
    row()
        .key(key.to_string())
        .role("option")
        .label(format!("{label}, {hint}"))
        .w_full()
        .h(42.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(5.0)
        .fill(if selected { p.sel } else { p.card })
        .hover_fill(if selected { p.sel } else { p.hover })
        .cursor(Cursor::Pointer)
        .focusable(true)
        .on_press(move |s: &mut AppState| s.set_sort_mode(mode))
        .child(
            text(if selected { "\u{2713}" } else { "" })
                .font(f_bold())
                .color(p.accent)
                .w(14.0)
                .align(Align::Center),
        )
        .child(
            col()
                .gap(1.0)
                .grow(1.0)
                .shrink()
                .child(
                    text(label)
                        .font(if selected { f_small_bold() } else { f_body() })
                        .color(if selected { p.accent } else { p.text }),
                )
                .child(text(hint).font(f_small()).color(p.muted)),
        )
}

fn draw_sort_menu(s: &AppState, p: Pal) -> El {
    col()
        .key("sort-menu")
        .role("listbox")
        .label("Sort traces by")
        .anchored("sort-btn", Side::Bottom, Align::End, 6.0)
        .w(196.0)
        .padding(6.0)
        .gap(2.0)
        .radius(8.0)
        .fill(p.card)
        .border(1.0, p.border)
        .child(
            text("Sort traces by")
                .font(f_small_bold())
                .color(p.muted)
                .px(8.0)
                .pt(2.0)
                .pb(4.0),
        )
        .child(sort_option(
            "sort-opt-duration",
            SortMode::Duration,
            s.sort_mode == SortMode::Duration,
            p,
        ))
        .child(sort_option(
            "sort-opt-time",
            SortMode::Time,
            s.sort_mode == SortMode::Time,
            p,
        ))
}

// ---------------- Trace list ----------------

fn trace_card_height(t: &TraceSummary) -> f32 {
    if t.matches.is_empty() {
        78.0
    } else {
        101.0 + 26.0 * t.matches.len() as f32
    }
}

fn trace_card(t: &TraceSummary, p: Pal) -> El {
    let tid = t.trace_id.clone();
    let first_sid = t.matches.first().map(|m| m.span_id.clone());
    let cnt_txt = if t.err_count > 0 {
        format!("{} err · {}", t.err_count, plural_spans(t.span_count))
    } else {
        plural_spans(t.span_count)
    };
    let cnt_col = if t.err_count > 0 { p.err } else { p.muted };
    let cnt_font = if t.err_count > 0 { f_small_bold() } else { f_small() };
    let short_tid = if t.trace_id.len() >= 12 {
        t.trace_id[..12].to_string()
    } else {
        t.trace_id.clone()
    };
    let sub_txt = format!("{}  ·  {}", fit_str(&t.services_text, 72), short_tid);
    let outer_h = trace_card_height(t);
    let card_h = outer_h - 10.0;

    let header = col()
        .w_full()
        .gap(5.0)
        .cursor(Cursor::Pointer)
        .child(
            row()
                .w_full()
                .h(25.0)
                .gap(10.0)
                .items_center()
                .child(
                    el()
                        .size(8.0, 8.0)
                        .radius(4.0)
                        .fill(if t.err_count > 0 { p.err } else { p.ok }),
                )
                .child(
                    text(t.root_name.clone())
                        .font(f_bold())
                        .color(p.text)
                        .truncate()
                        .grow(1.0)
                        .shrink(),
                )
                .child(text(cnt_txt).font(cnt_font).color(cnt_col))
                .child(text(fmt_clock_ns(t.min_start)).font(f_mono()).color(p.muted))
                .child(text(fmt_dur_ns(t.dur_ns)).font(f_mono_bold()).color(p.text)),
        )
        .child(
            row()
                .w_full()
                .h(20.0)
                .pl(18.0)
                .gap(8.0)
                .items_center()
                .child(
                    text(sub_txt)
                        .font(f_small())
                        .color(p.muted)
                        .truncate()
                        .grow(1.0)
                        .shrink(),
                )
                .child(text("Open ›").font(f_small()).color(p.muted)),
        );

    let mut card = col()
        .w_full()
        .h(card_h)
        .px(12.0)
        .pt(9.0)
        .pb(8.0)
        .gap(5.0)
        .radius(8.0)
        .fill(p.card)
        .border(1.0, p.border)
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.open_trace_at_span(&tid, first_sid.as_deref(), Some(tx))
        })
        .child(header);

    if !t.matches.is_empty() {
        let mut block = col()
            .key(format!("match-list-{}", t.trace_id))
            .w_full()
            .gap(2.0)
            .child(
                row()
                    .w_full()
                    .h(18.0)
                    .pl(18.0)
                    .gap(6.0)
                    .items_center()
                    .child(
                        text(format!("Matched spans ({})", t.matches.len()))
                            .font(f_small_bold())
                            .color(p.accent),
                    )
                    .child(
                        text("click one to open that span")
                            .font(f_small())
                            .color(p.dim)
                            .truncate()
                            .shrink(),
                    ),
            );
        for m in &t.matches {
            let mtid = t.trace_id.clone();
            let msid = m.span_id.clone();
            block = block.child(
                row()
                    .key(format!("match-item-{}-{}", t.trace_id, m.span_id))
                    .role("button")
                    .label(format!("Open matched span {} in trace", m.span_name))
                    .w_full()
                    .h(24.0)
                    .pl(10.0)
                    .pr(4.0)
                    .gap(8.0)
                    .items_center()
                    .radius(4.0)
                    .fill(p.card)
                    .hover_fill(p.sel_card_bg)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.open_trace_at_span(&mtid, Some(&msid), Some(tx))
                    })
                    .child(text("›").font(f_bold()).color(p.accent).shrink())
                    .child(
                        text(format!("{} · {}", m.span_name, m.service_name))
                            .font(f_small_bold())
                            .color(p.text)
                            .truncate()
                            .max_w(260.0)
                            .shrink(),
                    )
                    .child(
                        text(m.detail.clone())
                            .font(f_small())
                            .color(p.muted)
                            .truncate()
                            .grow(1.0)
                            .shrink(),
                    )
                    .child(text("Open ›").font(f_small()).color(p.accent).shrink()),
            );
        }
        card = card.child(block);
    }

    el().w_full().h(outer_h).pb(10.0).child(card)
}

fn draw_trace_list(s: &AppState, p: Pal) -> El {
    let summaries = s.filtered_summaries();
    if summaries.is_empty() {
        let mut empty = col()
            .key("empty-list")
            .w_full()
            .grow(1.0)
            .center()
            .gap(10.0)
            .padding(20.0);
        if s.spans.is_empty() {
            empty = empty.child(
                text("No traces yet")
                    .font(TextStyle::new(16.0, 600.0))
                    .color(p.text),
            );
            if s.server_running() {
                empty = empty
                    .child(
                        text(format!(
                            "Listening for OTLP/gRPC on :{} and OTLP/HTTP on :{}",
                            s.grpc_port, s.http_port
                        ))
                        .font(f_small())
                        .color(p.muted),
                    )
                    .child(
                        text(format!("OTEL_EXPORTER_OTLP_ENDPOINT={}", s.grpc_endpoint()))
                            .font(f_mono())
                            .color(p.dim)
                            .mt(6.0),
                    )
                    .child(
                        text(format!("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT={}/v1/traces", s.http_endpoint()))
                            .font(f_mono())
                            .color(p.dim),
                    );
            } else {
                empty = empty
                    .child(
                        text("Ingest servers are stopped — open Settings to start them")
                            .font(f_small())
                            .color(p.muted),
                    )
                    .child(
                        text(format!(
                            "gRPC: {} · HTTP: {}",
                            s.grpc_endpoint(),
                            s.http_endpoint()
                        ))
                        .font(f_mono())
                        .color(p.dim)
                        .mt(6.0),
                    );
            }
        } else {
            empty = empty.child(
                text("No traces match the current filter")
                    .font(f_body())
                    .color(p.muted),
            );
        }
        return empty;
    }

    let key_items = Arc::clone(&summaries);
    let build_items = summaries;
    let height_items = Arc::clone(&build_items);
    let row_h = if s.filter_edit.text.is_empty() {
        78.0
    } else {
        127.0
    };
    let version = (s.rev, s.filter_edit.text.clone(), s.sort_mode);
    col()
        .key("trace-list-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key("trace-list-rows")
                .w_full()
                .virtual_rows_version(version.clone())
                .virtual_rows(
                    build_items.len(),
                    row_h,
                    move |_: &AppState, i: usize| -> Cow<'_, str> {
                        Cow::Owned(format!("trace-card-{}", key_items[i].trace_id))
                    },
                    move |_: &AppState, i: usize| trace_card(&build_items[i], p),
                )
                .virtual_row_heights(move |_: &AppState, i: usize| {
                    trace_card_height(&height_items[i])
                })
                .virtual_row_heights_version(version),
        )
}

// ---------------- Span inspector ----------------

fn find_selected_ix(trace_spans: &[Arc<Span>], sel_sid: &str) -> Option<usize> {
    if !sel_sid.is_empty() {
        if let Some(i) = trace_spans.iter().position(|sp| sp.span_id == sel_sid) {
            return Some(i);
        }
    }
    if trace_spans.is_empty() {
        return None;
    }
    if let Some(root) = default_root_span(trace_spans) {
        if let Some(i) = trace_spans.iter().position(|sp| sp.span_id == root) {
            return Some(i);
        }
    }
    Some(0)
}

fn copy_chip(
    ui_key: String,
    payload: String,
    aria: String,
    copied: bool,
    p: Pal,
) -> El {
    let state_key = ui_key.clone();
    el()
        .key(ui_key)
        .role("button")
        .label(format!("Copy {aria}"))
        .w(42.0)
        .h(22.0)
        .center()
        .radius(4.0)
        .fill(if copied { p.sel_card_bg } else { p.card })
        .border(1.0, if copied { p.ok } else { p.border })
        .hover_fill(p.hover)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            tx.copy(payload.clone());
            s.copied_key = state_key.clone();
        })
        .child(
            text(if copied { "\u{2713}" } else { "Copy" })
                .font(TextStyle::new(if copied { 12.0 } else { 10.0 }, 600.0))
                .color(if copied { p.ok } else { p.muted }),
        )
}

fn meta_row(
    copy_key: String,
    label: &str,
    value: String,
    copied_key: &str,
    p: Pal,
) -> El {
    let copied = copied_key == copy_key;
    let payload = value.clone();
    row()
        .w_full()
        .items_start()
        .gap(8.0)
        .py(2.0)
        .child(
            text(label.to_string())
                .font(f_small())
                .color(p.muted)
                .w(88.0)
                .shrink(),
        )
        .child(
            text(value)
                .font(f_mono())
                .color(p.text)
                .wrap()
                .grow(1.0)
                .shrink(),
        )
        .child(copy_chip(
            copy_key,
            payload,
            label.to_string(),
            copied,
            p,
        ))
}

fn attr_kv_row(
    row_key: String,
    copy_key: String,
    a: &Attr,
    key_w: f32,
    key_lines: usize,
    val_lines: usize,
    indent: f32,
    copied_key: &str,
    p: Pal,
) -> El {
    let copied = copied_key == copy_key;
    let payload = a.value.clone();
    row()
        .key(row_key)
        .w_full()
        .pl(indent)
        .items_start()
        .gap(8.0)
        .py(2.0)
        .child(
            text(a.key.clone())
                .font(f_small())
                .color(p.muted)
                .wrap()
                .max_lines(key_lines)
                .w(key_w)
                .shrink(),
        )
        .child(
            text(a.value.clone())
                .font(f_mono())
                .color(p.text)
                .wrap()
                .max_lines(val_lines)
                .grow(1.0)
                .shrink(),
        )
        .child(copy_chip(
            copy_key,
            payload,
            format!("{} value", a.key),
            copied,
            p,
        ))
}

fn kv_section(
    key: &str,
    copy_prefix: &str,
    title: String,
    attrs: &[Attr],
    copied_key: &str,
    p: Pal,
) -> El {
    let mut c = col().key(key.to_string()).w_full().gap(3.0).pt(6.0).child(
        text(title)
            .font(f_sec())
            .color(p.accent)
            .wrap()
            .w_full(),
    );
    if attrs.is_empty() {
        c = c.child(text("none").font(f_small()).color(p.dim).h(20.0));
    } else {
        for (i, a) in attrs.iter().enumerate() {
            let copy_key = format!("copy-{copy_prefix}-{i}");
            c = c.child(attr_kv_row(
                format!("kv-{i}"),
                copy_key,
                a,
                136.0,
                3,
                6,
                0.0,
                copied_key,
                p,
            ));
        }
    }
    c
}

fn attr_block_text(attrs: &[Attr], indent: &str) -> String {
    if attrs.is_empty() {
        return format!("{indent}(none)\n");
    }
    let mut out = String::new();
    for a in attrs {
        out.push_str(&format!("{indent}{}: {}\n", a.key, a.value));
    }
    out
}

fn span_copy_text(sp: &Span, tmin: u64) -> String {
    let offset_ns = sp.start_unix_nano.saturating_sub(tmin);
    let mut out = String::new();
    out.push_str(&format!("name: {}\n", sp.name));
    out.push_str(&format!("service: {}\n", sp.service_name));
    out.push_str(&format!(
        "status: {}{}\n",
        status_label(sp.status_code),
        if sp.status_message.is_empty() {
            String::new()
        } else {
            format!(" ({})", sp.status_message)
        }
    ));
    out.push_str(&format!("kind: {}\n", kind_label(sp.kind)));
    out.push_str(&format!("duration: {}\n", fmt_dur_ns(sp.duration_ns)));
    out.push_str(&format!("start_offset: +{}\n", fmt_dur_ns(offset_ns)));
    out.push_str(&format!("start_time: {}\n", fmt_clock_ns(sp.start_unix_nano)));
    out.push_str(&format!("trace_id: {}\n", sp.trace_id));
    out.push_str(&format!("span_id: {}\n", sp.span_id));
    if !sp.parent_span_id.is_empty() {
        out.push_str(&format!("parent_span_id: {}\n", sp.parent_span_id));
    }
    out.push_str(&format!(
        "scope: {}\n",
        if sp.scope_name.is_empty() { "-" } else { &sp.scope_name }
    ));
    out.push_str(&format!("\nattributes ({}):\n", sp.attributes.len()));
    out.push_str(&attr_block_text(&sp.attributes, "  "));
    if !sp.events.is_empty() {
        out.push_str(&format!("\nevents ({}):\n", sp.events.len()));
        for ev in &sp.events {
            let ev_off = ev.time_unix_nano.saturating_sub(sp.start_unix_nano);
            out.push_str(&format!("  {} (+{})\n", ev.name, fmt_dur_ns(ev_off)));
            out.push_str(&attr_block_text(&ev.attributes, "    "));
        }
    }
    out.push_str(&format!(
        "\nresource attributes ({}):\n",
        sp.resource_attrs.len()
    ));
    out.push_str(&attr_block_text(&sp.resource_attrs, "  "));
    out
}

fn draw_span_inspector(
    s: &AppState,
    p: Pal,
    trace_spans: &[Arc<Span>],
    tmin: u64,
) -> El {
    let sel_ix = find_selected_ix(trace_spans, &s.selected_span);
    let mut body = col()
        .w_full()
        .h_fit()
        .padding(14.0)
        .gap(6.0);

    if let Some(ix) = sel_ix {
        let sp = &trace_spans[ix];
        let status_col = if sp.status_code == 2 {
            p.err
        } else if sp.status_code == 1 {
            p.ok
        } else {
            p.muted
        };
        let all_copy = span_copy_text(sp, tmin);
        body = body
            .child(
                row()
                    .key("insp-header")
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(
                        text(sp.name.clone())
                            .key("insp-name")
                            .font(f_title())
                            .color(p.text)
                            .wrap()
                            .grow(1.0)
                            .shrink(),
                    )
                    .child(copy_chip(
                        "copy-span-all".to_string(),
                        all_copy,
                        "all span data".to_string(),
                        s.copied_key == "copy-span-all",
                        p,
                    )),
            )
            .child(
                text(format!(
                    "{} · {} · {}",
                    status_label(sp.status_code),
                    kind_label(sp.kind),
                    sp.service_name
                ))
                .key("insp-sub")
                .font(f_small_bold())
                .color(status_col)
                .wrap()
                .w_full(),
            );

        if !sp.status_message.is_empty() {
            body = body.child(
                el()
                    .key("insp-err")
                    .w_full()
                    .padding(8.0)
                    .radius(6.0)
                    .fill(p.err_bg)
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .items_start()
                            .child(
                                text(sp.status_message.clone())
                                    .font(f_small())
                                    .color(p.err)
                                    .wrap()
                                    .grow(1.0)
                                    .shrink(),
                            )
                            .child(copy_chip(
                                "copy-status-message".to_string(),
                                sp.status_message.clone(),
                                "status message".to_string(),
                                s.copied_key == "copy-status-message",
                                p,
                            )),
                    ),
            );
        }

        let offset_ns = sp.start_unix_nano.saturating_sub(tmin);
        let scope_txt = if sp.scope_name.is_empty() {
            "-".to_string()
        } else {
            sp.scope_name.clone()
        };
        body = body.child(
            col()
                .key("insp-meta")
                .w_full()
                .pt(4.0)
                .gap(1.0)
                .child(meta_row(
                    "copy-meta-duration".to_string(),
                    "Duration",
                    fmt_dur_ns(sp.duration_ns),
                    &s.copied_key,
                    p,
                ))
                .child(meta_row(
                    "copy-meta-start-offset".to_string(),
                    "Start offset",
                    format!("+{}", fmt_dur_ns(offset_ns)),
                    &s.copied_key,
                    p,
                ))
                .child(meta_row(
                    "copy-meta-start-time".to_string(),
                    "Start time",
                    fmt_clock_ns(sp.start_unix_nano),
                    &s.copied_key,
                    p,
                ))
                .child(meta_row(
                    "copy-meta-trace-id".to_string(),
                    "trace_id",
                    sp.trace_id.clone(),
                    &s.copied_key,
                    p,
                ))
                .child(meta_row(
                    "copy-meta-span-id".to_string(),
                    "span_id",
                    sp.span_id.clone(),
                    &s.copied_key,
                    p,
                ))
                .child(meta_row(
                    "copy-meta-scope".to_string(),
                    "Scope",
                    scope_txt,
                    &s.copied_key,
                    p,
                )),
        );

        if !sp.parent_span_id.is_empty() {
            let pid = sp.parent_span_id.clone();
            let label = format!("Parent span {}", fit_str(&pid, 18));
            body = body.child(
                row().key("insp-parent").w_full().h(34.0).pt(2.0).items_center().child(
                    btn("parent-btn", &label, p, false)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| s.select_span(&pid, Some(tx))),
                ),
            );
        }

        body = body.child(kv_section(
            "sec-attrs",
            "attr",
            format!("Attributes ({})", sp.attributes.len()),
            &sp.attributes,
            &s.copied_key,
            p,
        ));

        if !sp.events.is_empty() {
            let mut ev_col = col()
                .key("insp-events")
                .w_full()
                .gap(4.0)
                .pt(6.0)
                .child(
                    text(format!("Events ({})", sp.events.len()))
                        .font(f_sec())
                        .color(p.accent),
                );
            for (ei, ev) in sp.events.iter().enumerate() {
                let ev_off = ev.time_unix_nano.saturating_sub(sp.start_unix_nano);
                let ev_copy_key = format!("copy-event-{ei}-name");
                let ev_payload = format!("{} (+{})", ev.name, fmt_dur_ns(ev_off));
                let mut ev_box = col().w_full().gap(2.0).pt(2.0).child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .items_start()
                        .child(
                            text(ev_payload.clone())
                                .font(f_small_bold())
                                .color(p.text)
                                .wrap()
                                .grow(1.0)
                                .shrink(),
                        )
                        .child(copy_chip(
                            ev_copy_key.clone(),
                            ev_payload,
                            format!("event {} name", ev.name),
                            s.copied_key == ev_copy_key,
                            p,
                        )),
                );
                for (ai, a) in ev.attributes.iter().enumerate() {
                    let copy_key = format!("copy-event-{ei}-attr-{ai}");
                    ev_box = ev_box.child(attr_kv_row(
                        format!("ev-{ei}-attr-{ai}"),
                        copy_key,
                        a,
                        124.0,
                        2,
                        5,
                        12.0,
                        &s.copied_key,
                        p,
                    ));
                }
                ev_col = ev_col.child(el().key(format!("ev-{ei}")).w_full().child(ev_box));
            }
            body = body.child(ev_col);
        }

        body = body.child(kv_section(
            "sec-res",
            "res",
            format!("Resource attributes ({})", sp.resource_attrs.len()),
            &sp.resource_attrs,
            &s.copied_key,
            p,
        ));
    } else {
        body = body.child(
            text("Select a span to inspect it")
                .key("insp-empty")
                .font(f_small())
                .color(p.muted)
                .wrap()
                .w_full(),
        );
    }

    let insp_w = s
        .insp_w
        .clamp(260.0, (s.detail_w - 420.0).clamp(260.0, 900.0));
    col()
        .key("inspector-scroll")
        .w(insp_w)
        .h_full()
        .fill(p.card)
        .border(1.0, p.border)
        .radius(8.0)
        .clip_rounded(8.0)
        .scroll(ScrollSpec::default())
        .child(body)
}

// ---------------- Waterfall ----------------

fn col_grip(key: &str, p: Pal, auto_name_w: f32) -> El {
    el()
        .key(key.to_string())
        .w(10.0)
        .h(28.0)
        .center()
        .cursor(Cursor::ResizeEw)
        .hit_slop(2.0)
        .child(el().w(2.0).h(16.0).radius(1.0).fill(p.border))
        .on_drag(move |s: &mut AppState, d: &mut Drag, tx: &mut Tx| match d.phase {
            Phase::Down => {
                if d.clicks >= 2 {
                    s.col_width_reset();
                } else {
                    s.col_drag_start(auto_name_w);
                }
                tx.instant();
            }
            Phase::Move => {
                s.col_drag_move(d.dx);
                tx.instant();
            }
            _ => {}
        })
        .on_double_press(|s: &mut AppState, tx: &mut Tx| {
            s.col_width_reset();
            tx.instant();
        })
}

fn insp_width_grip(p: Pal) -> El {
    el()
        .key("insp-width-grip")
        .role("separator")
        .label("Resize span inspector")
        .w(10.0)
        .h_full()
        .center()
        .cursor(Cursor::ResizeEw)
        .hit_slop(2.0)
        .child(el().w(2.0).h(32.0).radius(1.0).fill(p.border))
        .on_drag(|s: &mut AppState, d: &mut Drag, tx: &mut Tx| match d.phase {
            Phase::Down => {
                if d.clicks >= 2 {
                    s.insp_width_reset();
                } else {
                    s.insp_drag_start();
                }
                tx.instant();
            }
            Phase::Move => {
                s.insp_drag_move(d.dx);
                tx.instant();
            }
            _ => {}
        })
        .on_double_press(|s: &mut AppState, tx: &mut Tx| {
            s.insp_width_reset();
            tx.instant();
        })
}

fn map_height_grip(p: Pal) -> El {
    el()
        .key("map-height-grip")
        .role("separator")
        .label("Resize service map height")
        .w_full()
        .h(10.0)
        .center()
        .cursor(Cursor::ResizeNs)
        .hit_slop(2.0)
        .child(el().w(56.0).h(4.0).radius(2.0).fill(p.border))
        .on_drag(|s: &mut AppState, d: &mut Drag, tx: &mut Tx| match d.phase {
            Phase::Down => {
                if d.clicks >= 2 {
                    s.map_height_reset();
                } else {
                    s.map_height_drag_start();
                }
                tx.instant();
            }
            Phase::Move => {
                s.map_height_drag_move(d.dy);
                tx.instant();
            }
            _ => {}
        })
        .on_double_press(|s: &mut AppState, tx: &mut Tx| {
            s.map_height_reset();
            tx.instant();
        })
}

fn main_map_height_grip(p: Pal) -> El {
    el()
        .key("main-map-height-grip")
        .role("separator")
        .label("Resize service map height")
        .w_full()
        .h(10.0)
        .center()
        .cursor(Cursor::ResizeNs)
        .hit_slop(2.0)
        .child(el().w(56.0).h(4.0).radius(2.0).fill(p.border))
        .on_drag(|s: &mut AppState, d: &mut Drag, tx: &mut Tx| match d.phase {
            Phase::Down => {
                if d.clicks >= 2 {
                    s.list_map_height_reset();
                } else {
                    s.list_map_drag_start();
                }
                tx.instant();
            }
            Phase::Move => {
                s.list_map_drag_move(d.dy);
                tx.instant();
            }
            _ => {}
        })
        .on_double_press(|s: &mut AppState, tx: &mut Tx| {
            s.list_map_height_reset();
            tx.instant();
        })
}

fn map_side_grip(prefix: &str, p: Pal) -> El {
    el()
        .key(format!("{prefix}-side-grip"))
        .role("separator")
        .label("Resize service map side panel")
        .w(10.0)
        .h_full()
        .center()
        .cursor(Cursor::ResizeEw)
        .hit_slop(2.0)
        .child(el().w(2.0).h(32.0).radius(1.0).fill(p.border))
        .on_drag(|s: &mut AppState, d: &mut Drag, tx: &mut Tx| match d.phase {
            Phase::Down => {
                if d.clicks >= 2 {
                    s.map_side_width_reset();
                } else {
                    s.map_side_drag_start();
                }
                tx.instant();
            }
            Phase::Move => {
                s.map_side_drag_move(d.dx);
                tx.instant();
            }
            _ => {}
        })
        .on_double_press(|s: &mut AppState, tx: &mut Tx| {
            s.map_side_width_reset();
            tx.instant();
        })
}

struct WfCols {
    is_auto: bool,
    cur_name_w: f32,
    track_auto_w: f32,
    dur_col_w: f32,
}

impl WfCols {
    fn name(&self, base: El) -> El {
        if self.is_auto {
            base.grow(1.0).min_w(140.0)
        } else {
            base.w(self.cur_name_w)
        }
    }

    fn track(&self, base: El) -> El {
        if self.is_auto {
            base.w(self.track_auto_w)
        } else {
            base.grow(1.0).min_w(80.0)
        }
    }
}

fn waterfall_row(
    s: &AppState,
    sp: &Arc<Span>,
    item: &RowItem,
    p: Pal,
    tmin: u64,
    tdur: u64,
    cols: &WfCols,
    auto_name_w: f32,
) -> El {
    let sid = sp.span_id.clone();
    let tw_sid = sid.clone();
    let is_sel = !s.selected_span.is_empty() && sp.span_id == s.selected_span;

    let mut name_row = row()
        .key("wf-row-name")
        .h(26.0)
        .items_center()
        .pl(4.0 + item.depth as f32 * 14.0)
        .pr(8.0)
        .gap(6.0);

    if item.has_children {
        name_row = name_row.child(
            el()
                .key(format!("wf-tw-{tw_sid}"))
                .size(20.0, 24.0)
                .center()
                .radius(4.0)
                .hover_fill(p.hover)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState, _tx: &mut Tx| s.toggle_collapse(&tw_sid))
                .child(
                    text(if item.collapsed { "▸" } else { "▾" })
                        .font(f_mono())
                        .color(p.muted),
                ),
        );
    } else {
        name_row = name_row.child(el().w(20.0));
    }

    name_row = name_row.child(
        text(sp.name.clone())
            .font(f_body())
            .color(p.text)
            .truncate()
            .shrink(),
    );

    if item.collapsed {
        name_row = name_row.child(
            text(format!("+{} hidden", item.hidden))
                .font(f_small())
                .color(p.accent)
                .truncate()
                .shrink(),
        );
    } else if sp.is_error() {
        name_row = name_row.child(
            el()
                .px(5.0)
                .py(1.0)
                .radius(4.0)
                .fill(p.err_bg)
                .child(text("ERROR").font(TextStyle::new(10.5, 700.0)).color(p.err)),
        );
    }

    name_row = name_row.child(
        text(sp.service_name.clone())
            .font(f_small())
            .color(p.muted)
            .truncate()
            .max_w(150.0)
            .shrink(),
    );

    let off_ratio = if tdur > 0 {
        (sp.start_unix_nano.saturating_sub(tmin) as f64 / tdur as f64).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let w_ratio = if tdur > 0 {
        (sp.duration_ns as f64 / tdur as f64).clamp(0.0, 1.0 - off_ratio as f64) as f32
    } else {
        1.0
    };
    let bar_col = if sp.is_error() { p.err_bar } else { p.bar };

    let mut track_inner = el().w_full().h(18.0).radius(3.0).fill(p.track).child(
        el()
            .absolute_frac(off_ratio, 0.22)
            .w_frac(w_ratio)
            .h_frac(0.56)
            .min_w(3.0)
            .radius(2.5)
            .fill(bar_col),
    );
    for ev in &sp.events {
        let ev_off = if tdur > 0 {
            (ev.time_unix_nano.saturating_sub(tmin) as f64 / tdur as f64).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        track_inner = track_inner.child(
            el()
                .absolute_frac(ev_off, 0.16)
                .w(1.5)
                .h_frac(0.68)
                .fill(p.text.alpha(0.55)),
        );
    }

    let track_wrap = cols.track(el().h(24.0).px(6.0).items_center().child(track_inner));

    row()
        .w_full()
        .h(34.0)
        .mb(2.0)
        .pl(6.0)
        .pr(8.0)
        .items_center()
        .radius(5.0)
        .fill(if is_sel { p.sel } else { p.card })
        .hover_fill(if is_sel { p.sel } else { p.hover })
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState, tx: &mut Tx| s.select_span(&sid, Some(tx)))
        .child(cols.name(name_row))
        .child(col_grip("col-grip-row", p, auto_name_w))
        .child(track_wrap)
        .child(
            el()
                .w(cols.dur_col_w)
                .h(22.0)
                .pr(8.0)
                .items_center()
                .child(
                    text(fmt_dur_ns(sp.duration_ns))
                        .font(f_mono())
                        .color(p.text)
                        .align(Align::End)
                        .w_full()
                        .truncate(),
                ),
        )
}

fn draw_waterfall(
    s: &AppState,
    p: Pal,
    trace_spans: Arc<Vec<Arc<Span>>>,
    window_w: f32,
    tmin: u64,
    tmax: u64,
) -> El {
    let tdur = tmax.saturating_sub(tmin);
    let rows = s.trace_rows(&trace_spans, true);

    let track_auto_w: f32 = 220.0;
    let dur_col_w: f32 = 88.0;
    let split_w: f32 = 10.0;
    let eff_wf_w = if s.wf_card_w > 0.0 {
        s.wf_card_w
    } else {
        window_w - 450.0
    };
    // Exact header content width inside card border (2) and row horizontal padding (6 + 8 = 14).
    let row_inner_w = (eff_wf_w - 2.0 - 14.0).max(340.0);
    let auto_name_w = (row_inner_w - track_auto_w - dur_col_w - split_w).max(140.0);
    let max_name_w = (row_inner_w - dur_col_w - split_w - 120.0).max(180.0);
    let is_auto = s.span_col_w < 0.0;
    let cur_name_w = if is_auto {
        auto_name_w
    } else {
        s.span_col_w.clamp(140.0, max_name_w)
    };

    let cols = WfCols {
        is_auto,
        cur_name_w,
        track_auto_w,
        dur_col_w,
    };

    let head = row()
        .key("wf-head")
        .w_full()
        .h(34.0)
        .pl(6.0)
        .pr(8.0)
        .items_center()
        .child(cols.name(
            row()
                .key("wf-head-name")
                .h(26.0)
                .items_center()
                .pl(4.0)
                .pr(8.0)
                .child(text("Span").font(f_small()).color(p.muted).truncate()),
        ))
        .child(col_grip("wf-col-split", p, auto_name_w))
        .child(cols.track(
            row()
                .h(26.0)
                .px(6.0)
                .items_center()
                .justify_center()
                .child(
                    text("Timeline")
                        .font(f_small())
                        .color(p.muted)
                        .align(Align::Center)
                        .w_full()
                        .truncate(),
                ),
        ))
        .child(
            el()
                .w(dur_col_w)
                .h(26.0)
                .pr(8.0)
                .items_center()
                .child(
                    text("Duration")
                        .font(f_small())
                        .color(p.muted)
                        .align(Align::End)
                        .w_full()
                        .truncate(),
                ),
        );

    let t_spans_for_key = Arc::clone(&trace_spans);
    let t_spans_for_build = trace_spans;
    let items_for_key = Arc::clone(&rows);
    let items_for_build = rows;
    let n_rows = items_for_build.len();
    let row_version = (
        s.selected_span.clone(),
        s.collapse_version,
        cur_name_w.to_bits(),
        s.rev,
    );

    let list = col()
        .key("wf-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .key("wf-rows")
                .w_full()
                .virtual_rows_version(row_version)
                .virtual_rows(
                    n_rows,
                    36.0,
                    move |_: &AppState, i: usize| -> Cow<'_, str> {
                        let item = &items_for_key[i];
                        Cow::Owned(format!("wf-row-{}", t_spans_for_key[item.ix].span_id))
                    },
                    move |s: &AppState, i: usize| {
                        let item = &items_for_build[i];
                        let sp = &t_spans_for_build[item.ix];
                        waterfall_row(s, sp, item, p, tmin, tdur, &cols, auto_name_w)
                    },
                ),
        );

    col()
        .key("wf-col")
        .on_layout(|s: &mut AppState, r: [f32; 4]| {
            if (s.wf_card_w - r[2]).abs() > 0.5 {
                s.wf_card_w = r[2];
            }
        })
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .h_full()
        .fill(p.card)
        .border(1.0, p.border)
        .radius(8.0)
        .clip_rounded(8.0)
        .child(head)
        .child(el().w_full().h(1.0).fill(p.border))
        .child(list)
}

// ---------------- Service map ----------------

fn draw_map_zoom_controls(prefix: &str, s: &AppState, p: Pal) -> El {
    row()
        .key(format!("{prefix}-zoom-row"))
        .h(30.0)
        .gap(6.0)
        .items_center()
        .child(
            btn(format!("{prefix}-z-out"), "−", p, false)
                .w(32.0)
                .px(0.0)
                .on_press(|s: &mut AppState| s.zoom_out()),
        )
        .child(
            el()
                .w(52.0)
                .h(28.0)
                .center()
                .radius(5.0)
                .fill(p.pill)
                .child(
                    text(format!("{}%", (s.map_zoom * 100.0).round() as i32))
                        .font(f_mono())
                        .color(p.text),
                ),
        )
        .child(
            btn(format!("{prefix}-z-in"), "+", p, false)
                .w(32.0)
                .px(0.0)
                .on_press(|s: &mut AppState| s.zoom_in()),
        )
        .child(
            btn(format!("{prefix}-z-reset"), "Reset", p, false)
                .on_press(|s: &mut AppState| s.zoom_reset()),
        )
}

fn map_pan_drag(s: &mut AppState, d: &mut Drag, tx: &mut Tx) {
    match d.phase {
        Phase::Down => {
            s.map_drag_base_x = s.map_pan_x;
            s.map_drag_base_y = s.map_pan_y;
        }
        Phase::Move | Phase::Up => {
            if s.screen == AppScreen::List
                && (s.map_pan_x != s.map_drag_base_x + d.dx
                    || s.map_pan_y != s.map_drag_base_y + d.dy)
            {
                s.list_map_auto_fit = false;
            }
            s.map_pan_x = s.map_drag_base_x + d.dx;
            s.map_pan_y = s.map_drag_base_y + d.dy;
            tx.instant();
        }
    }
}

fn map_wheel(s: &mut AppState, ev: WheelEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl {
        if ev.dy < 0.0 {
            s.zoom_in();
        } else if ev.dy > 0.0 {
            s.zoom_out();
        }
    } else {
        if ev.dx != 0.0 || ev.dy != 0.0 {
            if s.screen == AppScreen::List {
                s.list_map_auto_fit = false;
            }
        }
        s.map_pan_x += ev.dx;
        s.map_pan_y += ev.dy;
    }
    tx.instant();
    true
}

fn map_magnify(s: &mut AppState, ev: MagnifyEvent, tx: &mut Tx) -> bool {
    // Ctrl + wheel is already handled by `map_wheel`; use this for trackpad pinch.
    if !ev.wheel && ev.delta != 0.0 {
        s.zoom_by((1.0 + ev.delta).clamp(0.2, 5.0));
        tx.instant();
    }
    true
}

fn edges_canvas(
    layout: &MapLayout,
    zoom: f32,
    sel_key: &str,
    p: Pal,
    key: String,
) -> El {
    let z = zoom;
    let mut shape = Shape::new();
    for e in &layout.edges {
        let g = edge_geom(*e, &layout.nodes, z);
        let src_sel = layout.nodes[e.src_nix].key == sel_key && !sel_key.is_empty();
        let dst_sel = layout.nodes[e.dst_nix].key == sel_key && !sel_key.is_empty();
        let col = if e.err_count > 0 {
            p.line_err
        } else if src_sel || dst_sel {
            p.accent
        } else {
            p.line_normal
        };
        let t = (2.4 * z).max(2.0);
        let dir = if g.x2 >= g.x1 { 1.0 } else { -1.0 };
        let tip_x = g.x2 - dir * (2.0 * z);
        shape = shape.stroke(
            vec![[g.x1, g.y1], [g.mx, g.y1], [g.mx, g.y2], [tip_x, g.y2]],
            t,
            col,
        );
        let ah = 8.0 * z.max(0.8);
        let aw = 5.0 * z.max(0.8);
        shape = shape.fill(
            vec![
                [g.x2 - dir * (1.0 * z), g.y2],
                [g.x2 - dir * ah, g.y2 - aw],
                [g.x2 - dir * ah, g.y2 + aw],
            ],
            col,
        );
    }
    canvas(shape).key(key).absolute(0.0, 0.0).w_full().h_full()
}

fn map_node_el(
    prefix: &str,
    idx: usize,
    n: &MapNodeBox,
    is_sel: bool,
    p: Pal,
    z: f32,
) -> El {
    let key_name = n.key.clone();
    let bcol = if is_sel { p.accent } else { p.border };
    let bw = if is_sel {
        (2.2 * z).max(2.0)
    } else {
        (1.3 * z).max(1.0)
    };
    let compact = n.h < 46.0;
    let sub = if n.is_client {
        format!("{} requests", n.span_count)
    } else if n.err_count > 0 && compact {
        format!("{} · {} · {} err", n.span_count, fmt_dur_compact(n.avg_ns), n.err_count)
    } else if n.err_count > 0 {
        format!("{} · {} · {} err", plural_spans(n.span_count), fmt_dur_compact(n.avg_ns), n.err_count)
    } else if compact {
        format!("{} · {} avg", n.span_count, fmt_dur_compact(n.avg_ns))
    } else {
        format!("{} · {} avg", plural_spans(n.span_count), fmt_dur_compact(n.avg_ns))
    };
    let sub_col = if n.err_count > 0 && !n.is_client {
        p.err
    } else {
        p.muted
    };

    el()
        .key(format!("{prefix}-node-{idx}"))
        .absolute(n.x, n.y)
        .size(n.w, n.h)
        .radius((9.0 * z).max(5.0))
        .fill(if is_sel { p.sel_card_bg } else { p.card })
        .border(bw, bcol)
        .hover_fill(if is_sel { p.sel } else { p.hover })
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut AppState, _tx: &mut Tx| {
            s.selected_map_svc = key_name.clone();
        })
        .on_drag(map_pan_drag)
        .child(
            el()
                .absolute(7.0 * z, 10.0 * z)
                .size((4.2 * z).max(3.0), (n.h - 20.0 * z).max(10.0))
                .radius(2.0 * z)
                .fill(Color::srgb(svc_accent_rgb(&n.name))),
        )
        .child(
            col()
                .w_full()
                .h_full()
                .pl(17.0 * z)
                .pr(8.0 * z)
                .justify_center()
                .gap(3.0 * z)
                .child(
                    text(n.name.clone())
                        .font(TextStyle::new((13.5 * z).max(9.6), 600.0))
                        .color(p.text)
                        .truncate()
                        .w_full(),
                )
                .child(
                    text(sub)
                        .font(TextStyle::new((11.0 * z).max(8.6), 400.0))
                        .color(sub_col)
                        .truncate()
                        .w_full(),
                ),
        )
}

fn find_map_sel_node(
    layout: &[MapNodeBox],
    sel_key: &str,
    preferred_svc: &str,
) -> Option<usize> {
    if !sel_key.is_empty() {
        if let Some(i) = layout.iter().position(|n| n.key == sel_key) {
            return Some(i);
        }
    }
    if !preferred_svc.is_empty() {
        if let Some(i) = layout.iter().position(|n| n.key == preferred_svc) {
            return Some(i);
        }
    }
    let mut best: Option<usize> = None;
    for (i, n) in layout.iter().enumerate() {
        if !n.is_client {
            match best {
                None => best = Some(i),
                Some(b) if n.span_count > layout[b].span_count => best = Some(i),
                _ => {}
            }
        }
    }
    best.or_else(|| if layout.is_empty() { None } else { Some(0) })
}

fn draw_map_side_panel(
    s: &AppState,
    p: Pal,
    layout: &MapLayout,
    scope_spans: &Arc<Vec<Arc<Span>>>,
    preferred_svc: &str,
    prefix: &str,
) -> El {
    let sel_ix = find_map_sel_node(&layout.nodes, &s.selected_map_svc, preferred_svc);
    let has_explicit = !s.selected_map_svc.is_empty();
    let mut body = col().w_full().h_fit().padding(10.0).gap(5.0);

    if let Some(ix) = sel_ix {
        let n = &layout.nodes[ix];
        body = body.child(
            text(n.name.clone())
                .font(f_bold())
                .color(p.text)
                .wrap()
                .w_full(),
        );
        if n.is_client {
            body = body.child(
                text("Entry point into traced services")
                    .font(f_small())
                    .color(p.muted)
                    .wrap()
                    .w_full(),
            );
        } else {
            body = body
                .child(
                    text(format!("Spans {} · Errors {}", n.span_count, n.err_count))
                        .font(f_small())
                        .color(p.muted)
                        .wrap()
                        .w_full(),
                )
                .child(
                    text(format!(
                        "Avg {} · p95 {}",
                        fmt_dur_ns(n.avg_ns),
                        fmt_dur_ns(n.p95_ns)
                    ))
                    .font(f_mono())
                    .color(p.muted)
                    .wrap()
                    .w_full(),
                );
        }

        body = body.child(
            text(format!("Spans ({})", n.span_ixs.len()))
                .font(f_small())
                .color(p.muted)
                .pt(4.0),
        );

        let lim = n.span_ixs.len().min(50);
        for k in 0..lim {
            let si = n.span_ixs[k];
            if si < scope_spans.len() {
                let sp = &scope_spans[si];
                let sid = sp.span_id.clone();
                let is_cur = !s.selected_span.is_empty() && sp.span_id == s.selected_span;
                body = body.child(
                    el()
                        .key(format!("map-sp-item-{k}"))
                        .w_full()
                        .h(28.0)
                        .px(8.0)
                        .radius(5.0)
                        .fill(if is_cur { p.sel_card_bg } else { p.pill })
                        .hover_fill(if is_cur { p.sel } else { p.hover })
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| s.pick_map_span(&sid, Some(tx)))
                        .child(
                            row()
                                .w_full()
                                .h_full()
                                .gap(6.0)
                                .items_center()
                                .child(
                                    text(sp.name.clone())
                                        .font(f_mono())
                                        .color(p.text)
                                        .truncate()
                                        .grow(1.0)
                                        .shrink(),
                                )
                                .child(
                                    text(fmt_dur_ns(sp.duration_ns))
                                        .font(f_mono())
                                        .color(if sp.is_error() { p.err } else { p.muted }),
                                ),
                        ),
                );
            }
        }
    } else {
        body = body.child(
            text("Select a service in the map")
                .font(f_small())
                .color(p.muted)
                .wrap()
                .w_full(),
        );
    }

    let side_w = s.map_side_w.clamp(180.0, 560.0);
    col()
        .key(format!("{prefix}-map-side"))
        .w(side_w)
        .h_full()
        .fill(p.card)
        .border(if has_explicit { 1.6 } else { 1.0 }, if has_explicit { p.accent } else { p.border })
        .radius(8.0)
        .clip_rounded(8.0)
        .scroll(ScrollSpec::default())
        .child(body)
}

fn draw_map_body(
    s: &AppState,
    p: Pal,
    scope_spans: Arc<Vec<Arc<Span>>>,
    preferred_svc: &str,
    fixed_h: Option<f32>,
    prefix: &str,
) -> El {
    // Center the fitted graph when it is smaller than the canvas so compact
    // (Both mode) and global maps don't hug the top-left corner.
    let natural = compute_map_layout(&scope_spans, s.map_zoom, 0.0, 0.0);
    let center_x = ((s.map_view_w - natural.width) * 0.5).max(0.0);
    let center_y = ((s.map_view_h - natural.height) * 0.5).max(0.0);
    let layout = compute_map_layout(
        &scope_spans,
        s.map_zoom,
        s.map_pan_x + center_x,
        s.map_pan_y + center_y,
    );
    let sel_key = s.selected_map_svc.clone();
    let z = s.map_zoom;

    let mut viewport = el()
        .key(format!("{prefix}-map-canvas"))
        .grow(1.0)
        .h_full()
        .fill(p.map_bg)
        .radius(6.0)
        .border(1.0, p.border)
        .clip_rounded(6.0)
        .cursor(Cursor::Grab)
        .on_layout(|s: &mut AppState, r: [f32; 4]| {
            if (s.map_view_w - r[2]).abs() > 0.5 || (s.map_view_h - r[3]).abs() > 0.5 {
                s.map_view_w = r[2];
                s.map_view_h = r[3];
                if s.screen == AppScreen::List && s.list_map_auto_fit {
                    s.zoom_reset();
                }
            }
        })
        .on_drag(map_pan_drag)
        .on_wheel(map_wheel)
        .on_magnify(map_magnify);

    viewport = viewport.child(edges_canvas(
        &layout,
        z,
        &sel_key,
        p,
        format!("{prefix}-edges"),
    ));

    // Edge count pills above lines, below nodes.
    for (ei, e) in layout.edges.iter().enumerate() {
        let g = edge_geom(*e, &layout.nodes, z);
        let lbl = format!("{}", e.count);
        let pw = ((lbl.len() as f32 * 7.2 + 16.0) * z).max(30.0 * z);
        viewport = viewport.child(
            el()
                .key(format!("{prefix}-pill-{ei}"))
                .absolute(g.mx - pw * 0.5, g.my - 12.0 * z)
                .size(pw, (24.0 * z).max(20.0))
                .radius((12.0 * z).max(8.0))
                .fill(p.pill_fill)
                .border((1.2 * z).max(1.0), if e.err_count > 0 { p.line_err } else { p.pill_stroke })
                .center()
                .child(
                    text(lbl)
                        .font(TextStyle::new((11.5 * z).max(10.0), 600.0))
                        .color(if e.err_count > 0 { p.err } else { p.text }),
                ),
        );
    }

    for (ni, n) in layout.nodes.iter().enumerate() {
        let is_sel = !sel_key.is_empty() && n.key == sel_key;
        if is_sel {
            viewport = viewport.child(
                el()
                    .key(format!("{prefix}-glow-{ni}"))
                    .absolute(n.x - 4.5 * z, n.y - 4.5 * z)
                    .size(n.w + 9.0 * z, n.h + 9.0 * z)
                    .radius((12.0 * z).max(6.0))
                    .fill(p.accent.alpha(0.16))
                    .border((1.5 * z).max(1.2), p.accent.alpha(0.7)),
            );
        }
        viewport = viewport.child(map_node_el(prefix, ni, n, is_sel, p, z));
    }

    if layout.nodes.is_empty() {
        viewport = viewport.child(
            text("No spans in this view")
                .font(f_body())
                .color(p.muted)
                .absolute(24.0, 24.0),
        );
    }

    let mut r = row().w_full().gap(0.0).child(viewport);
    if let Some(h) = fixed_h {
        r = r.h(h);
    } else {
        r = r.grow(1.0).min_h(0.0);
    }
    r.child(map_side_grip(prefix, p))
        .child(draw_map_side_panel(
            s,
            p,
            &layout,
            &scope_spans,
            preferred_svc,
            prefix,
        ))
}

fn draw_trace_map_card(s: &AppState, p: Pal, trace_spans: Arc<Vec<Arc<Span>>>) -> El {
    let is_map_only = s.trace_view == TraceView::Map;
    let max_body_h = (s.detail_h - 335.0).max(140.0);
    let eff_body_h = s.map_body_h.clamp(140.0, max_body_h);
    let body_h: Option<f32> = if is_map_only { None } else { Some(eff_body_h) };
    let root_svc = root_service_name(&trace_spans);

    let card = col()
        .key("trace-map-card")
        .px(14.0)
        .py(10.0)
        .gap(6.0)
        .fill(p.card)
        .border(1.0, p.border)
        .radius(8.0)
        .clip_rounded(8.0)
        .child(
            row()
                .w_full()
                .h(32.0)
                .gap(10.0)
                .items_center()
                .child(text("Trace service map").font(f_bold()).color(p.text))
                .child(
                    text("labels = calls (red = errors) · click node · drag to pan")
                        .font(f_small())
                        .color(p.muted)
                        .truncate()
                        .shrink(),
                )
                .child(spacer())
                .child(draw_map_zoom_controls("trace", s, p)),
        )
        .child(draw_map_body(
            s,
            p,
            trace_spans,
            &root_svc,
            body_h,
            "trace-map",
        ));

    if is_map_only {
        card.mx(14.0)
            .my(4.0)
            .grow(1.0)
            .min_h(0.0)
            .h_full()
    } else {
        // Inner height: header 32 + gap 6 + body + vertical padding 20.
        card.mx(14.0).mt(4.0).mb(2.0).h(eff_body_h + 58.0)
    }
}

fn draw_main_map_card(s: &AppState, p: Pal) -> El {
    let max_body_h = (s.detail_h - 330.0).max(120.0);
    let eff_h = s.list_map_h.clamp(120.0, max_body_h);
    let scope = Arc::new(s.spans.as_ref().clone());
    col()
        .key("main-map-card")
        .mx(14.0)
        .mt(4.0)
        .mb(2.0)
        .px(14.0)
        .py(10.0)
        .gap(6.0)
        .fill(p.card)
        .border(1.0, p.border)
        .radius(8.0)
        .clip_rounded(8.0)
        .h(eff_h + 58.0)
        .child(
            row()
                .w_full()
                .h(32.0)
                .gap(10.0)
                .items_center()
                .child(text("Service map").font(f_bold()).color(p.text))
                .child(
                    text("all traces · labels = calls (red = errors) · click node · drag to pan")
                        .font(f_small())
                        .color(p.muted)
                        .truncate()
                        .shrink(),
                )
                .child(spacer())
                .child(draw_map_zoom_controls("main", s, p)),
        )
        .child(draw_map_body(
            s,
            p,
            scope,
            "",
            Some(eff_h),
            "main-map",
        ))
}

// ---------------- Screens ----------------

fn draw_trace_detail(s: &AppState, p: Pal, cx: &Cx<AppState>) -> El {
    let trace_spans = Arc::new(trace_spans_of(&s.spans, &s.trace_id));
    let err_c = trace_err_count(&trace_spans);
    let tmin = trace_min_start(&trace_spans);
    let tmax = trace_max_end(&trace_spans);
    let tdur = tmax.saturating_sub(tmin);
    let root_id = default_root_span(&trace_spans).unwrap_or_default();
    let root_name = trace_spans
        .iter()
        .find(|sp| sp.span_id == root_id)
        .map(|sp| sp.name.clone())
        .unwrap_or_else(|| "Trace".to_string());

    let mut toolbar = row()
        .w_full()
        .h(42.0)
        .px(14.0)
        .pt(4.0)
        .gap(8.0)
        .items_center()
        .child(btn("back-btn", "← All traces", p, false).on_press(|s: &mut AppState| s.back()))
        .child(
            text(root_name)
                .font(f_title())
                .color(p.text)
                .truncate()
                .shrink()
                .max_w(380.0),
        );

    if err_c > 0 {
        toolbar = toolbar.child(text(format!("{err_c} error span(s)")).font(f_small_bold()).color(p.err));
    }

    toolbar = toolbar
        .child(spacer())
        .child(
            btn("tv-map", "Map", p, s.trace_view == TraceView::Map)
                .on_press(|s: &mut AppState| s.set_trace_view(TraceView::Map)),
        )
        .child(
            btn("tv-wf", "Waterfall", p, s.trace_view == TraceView::Waterfall)
                .on_press(|s: &mut AppState| s.set_trace_view(TraceView::Waterfall)),
        )
        .child(
            btn("tv-both", "Both", p, s.trace_view == TraceView::Both)
                .on_press(|s: &mut AppState| s.set_trace_view(TraceView::Both)),
        );

    if s.trace_view != TraceView::Map {
        toolbar = toolbar
            .child(
                btn("expand-btn", "Expand all", p, false)
                    .on_press(|s: &mut AppState| s.expand_all()),
            )
            .child(
                btn("collapse-btn", "Collapse all", p, false)
                    .on_press(|s: &mut AppState| s.collapse_all()),
            );
    }

    toolbar = toolbar
        .child(
            btn("save-trace-btn", "Save JSON", p, false).on_press(|s: &mut AppState, tx: &mut Tx| {
                let name = format!("{}.json", s.current_trace_file_stem());
                let options = FileDialogOptions {
                    title: "Save trace JSON".to_string(),
                    file_name: Some(name),
                    ..FileDialogOptions::default()
                }
                .filter("OTel trace JSON", &["json"]);
                tx.save_file(options, |s: &mut AppState, result, tx: &mut Tx| match result {
                    Ok(Some(path)) => {
                        let _ = s.save_current_trace_to_path(&path);
                        tx.instant();
                    }
                    Ok(None) => {}
                    Err(e) => {
                        s.set_file_notice(format!("Save dialog unavailable: {e}"), true);
                        tx.instant();
                    }
                });
            }),
        )
        .child(
            btn("share-trace-btn", "Save HTML", p, false).on_press(|s: &mut AppState, tx: &mut Tx| {
                let name = format!("{}.html", s.current_trace_file_stem());
                let options = FileDialogOptions {
                    title: "Share trace as HTML".to_string(),
                    file_name: Some(name),
                    ..FileDialogOptions::default()
                }
                .filter("HTML page", &["html"]);
                tx.save_file(options, |s: &mut AppState, result, tx: &mut Tx| match result {
                    Ok(Some(path)) => {
                        let _ = s.share_current_trace_to_path(&path);
                        tx.instant();
                    }
                    Ok(None) => {}
                    Err(e) => {
                        s.set_file_notice(format!("Share dialog unavailable: {e}"), true);
                        tx.instant();
                    }
                });
            }),
        );

    let meta = row()
        .w_full()
        .h(26.0)
        .px(16.0)
        .gap(14.0)
        .items_center()
        .child(text(s.trace_id.clone()).font(f_mono()).color(p.muted).truncate().shrink())
        .child(spacer())
        .child(text(plural_spans(trace_spans.len())).font(f_small()).color(p.muted))
        .child(text(format!("start {}", fmt_clock_ns(tmin))).font(f_small()).color(p.muted))
        .child(text(format!("duration {}", fmt_dur_ns(tdur))).font(f_small()).color(p.muted));

    let mut root = col()
        .key("trace-detail-root")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(2.0)
        .fill(p.bg)
        .on_layout(|s: &mut AppState, r: [f32; 4]| {
            s.set_detail_bounds(r[2], r[3]);
        })
        .child(toolbar)
        .child(meta);

    if s.trace_view == TraceView::Map || s.trace_view == TraceView::Both {
        root = root.child(draw_trace_map_card(s, p, Arc::clone(&trace_spans)));
    }
    if s.trace_view == TraceView::Both {
        root = root.child(map_height_grip(p));
    }

    if s.trace_view == TraceView::Waterfall || s.trace_view == TraceView::Both {
        root = root.child(
            row()
                .key("wf-inspector-split")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(14.0)
                .pt(4.0)
                .pb(12.0)
                .gap(0.0)
                .child(draw_waterfall(
                    s,
                    p,
                    Arc::clone(&trace_spans),
                    cx.window_width(),
                    tmin,
                    tmax,
                ))
                .child(insp_width_grip(p))
                .child(draw_span_inspector(s, p, trace_spans.as_slice(), tmin)),
        );
    }

    root
}

fn draw_global_map_view(s: &AppState, p: Pal) -> El {
    let scope = Arc::new(s.spans.as_ref().clone());
    col()
        .key("global-map-root")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(14.0)
        .pt(4.0)
        .pb(14.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .h(38.0)
                .gap(10.0)
                .items_center()
                .child(btn("back-btn", "← All traces", p, false).on_press(|s: &mut AppState| s.back()))
                .child(text("Service map").font(f_title()).color(p.text))
                .child(text("all traces").font(f_small()).color(p.muted))
                .child(spacer())
                .child(draw_map_zoom_controls("global", s, p)),
        )
        .child(
            col()
                .key("gmap-card")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .padding(10.0)
                .radius(8.0)
                .fill(p.card)
                .border(1.0, p.border)
                .clip_rounded(8.0)
                .child(draw_map_body(
                    s,
                    p,
                    scope,
                    "",
                    None,
                    "global-map",
                )),
        )
}

fn settings_status_row(
    key: &str,
    label: &str,
    running: bool,
    endpoint: String,
    p: Pal,
) -> El {
    let dot_col = if running { p.ok } else { p.muted };
    row()
        .key(key.to_string())
        .w_full()
        .gap(8.0)
        .items_center()
        .child(el().size(8.0, 8.0).radius(4.0).fill(dot_col))
        .child(
            text(format!(
                "{label} ingest: {}",
                if running { "Running" } else { "Stopped" }
            ))
            .font(f_bold())
            .color(p.text),
        )
        .child(spacer())
        .child(text(endpoint).font(f_mono()).color(p.muted).truncate())
}

fn draw_settings_panel(s: &AppState, p: Pal) -> El {
    let grpc_running = s.grpc_running();
    let http_running = s.http_running();
    let running = s.server_running();
    let theme_label = if s.light_mode {
        "\u{1F319} Dark mode"
    } else {
        "\u{2600}\u{FE0F} Light mode"
    };
    let theme_now = if s.light_mode {
        "Currently using light mode"
    } else {
        "Currently using dark mode"
    };

    let field_style = |base: El, key: &str, label: &str| {
        base.key(key.to_string())
            .label(label.to_string())
            .single_line()
            .placeholder("http://0.0.0.0", p.dim)
            .color(p.text)
            .caret(p.text, p.accent.alpha(0.25))
            .h(36.0)
            .px(10.0)
            .align_y(Align::Center)
            .radius(6.0)
            .fill(p.card)
            .border(1.0, p.border)
            .focus_border(p.accent)
    };

    let grpc_url = field_style(
        text_input(&s.grpc_url_edit, f_body()).on_edit(|s: &mut AppState| &mut s.grpc_url_edit),
        "settings-grpc-url-field",
        "gRPC ingest URL",
    )
    .grow(1.0)
    .min_w(0.0);
    let grpc_port = field_style(
        text_input(&s.grpc_port_edit, f_body()).on_edit(|s: &mut AppState| &mut s.grpc_port_edit),
        "settings-grpc-port-field",
        "gRPC ingest port",
    )
    .w(92.0);
    let http_url = field_style(
        text_input(&s.http_url_edit, f_body()).on_edit(|s: &mut AppState| &mut s.http_url_edit),
        "settings-http-url-field",
        "HTTP ingest URL",
    )
    .grow(1.0)
    .min_w(0.0);
    let http_port = field_style(
        text_input(&s.http_port_edit, f_body()).on_edit(|s: &mut AppState| &mut s.http_port_edit),
        "settings-http-port-field",
        "HTTP ingest port",
    )
    .w(92.0);

    let mut panel = col()
        .key("settings-panel")
        .role("dialog")
        .label("Settings")
        .anchored("settings-btn", Side::Bottom, Align::End, 6.0)
        .w(480.0)
        .padding(16.0)
        .gap(9.0)
        .radius(10.0)
        .fill(p.card)
        .border(1.0, p.border)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .child(text("Settings").font(f_title()).color(p.text))
                .child(spacer())
                .child(
                    btn("settings-close", "Close", p, false)
                        .on_press(|s: &mut AppState| s.close_settings()),
                ),
        )
        .child(el().w_full().h(1.0).fill(p.border))
        .child(settings_status_row(
            "settings-grpc-status",
            "OTLP/gRPC",
            grpc_running,
            s.grpc_endpoint(),
            p,
        ))
        .child(settings_status_row(
            "settings-http-status",
            "OTLP/HTTP",
            http_running,
            s.http_endpoint(),
            p,
        ))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .child(
                    col()
                        .gap(2.0)
                        .grow(1.0)
                        .shrink()
                        .child(text("Appearance").font(f_small_bold()).color(p.muted))
                        .child(text(theme_now).font(f_small()).color(p.dim)),
                )
                .child(
                    btn("settings-theme-btn", theme_label, p, false)
                        .on_press(|s: &mut AppState, tx: &mut Tx| s.toggle_theme(tx)),
                ),
        )
        .child(el().w_full().h(1.0).fill(p.border))
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(text("OTLP/gRPC ingest").font(f_small_bold()).color(p.muted))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .items_center()
                        .child(grpc_url)
                        .child(grpc_port),
                ),
        )
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(text("OTLP/HTTP ingest").font(f_small_bold()).color(p.muted))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .items_center()
                        .child(http_url)
                        .child(http_port),
                ),
        )
        .child(
            text("Host/URL and port to bind for each protocol (must be different ports). A port in a URL overrides its Port field; 0.0.0.0 accepts remote/Docker connections.")
                .font(f_small())
                .color(p.dim)
                .wrap()
                .w_full(),
        );

    if let Some(err) = &s.settings_error {
        panel = panel.child(
            el()
                .key("settings-error")
                .w_full()
                .padding(8.0)
                .radius(6.0)
                .fill(p.err_bg)
                .child(
                    text(err.clone())
                        .font(f_small())
                        .color(p.err)
                        .wrap()
                        .w_full(),
                ),
        );
    }

    panel.child(
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(
                action_btn("settings-start-btn", "Start servers", p, !running, false)
                    .on_press(|s: &mut AppState| {
                        let _ = s.start_servers();
                    }),
            )
            .child(
                action_btn("settings-stop-btn", "Stop servers", p, running, true)
                    .on_press(|s: &mut AppState| s.stop_servers()),
            )
            .child(spacer())
            .child(
                text(if running {
                    "Stop to change URL/port"
                } else {
                    "Start to apply"
                })
                .font(f_small())
                .color(p.dim),
            ),
    )
}

fn draw_file_notice(s: &AppState, p: Pal) -> El {
    let Some(msg) = &s.file_notice else {
        return col();
    };
    let is_err = s.file_notice_error;
    row()
        .key("file-notice")
        .w_full()
        .min_h(34.0)
        .px(16.0)
        .py(5.0)
        .gap(10.0)
        .items_center()
        .fill(if is_err { p.err_bg } else { p.card })
        .border_sides([0.0, 0.0, 1.0, 0.0], if is_err { p.err } else { p.border })
        .child(
            text(msg.clone())
                .font(f_small())
                .color(if is_err { p.err } else { p.text })
                .wrap()
                .max_lines(2)
                .grow(1.0)
                .shrink(),
        )
        .child(
            btn("file-notice-dismiss", "Dismiss", p, false)
                .on_press(|s: &mut AppState| s.clear_file_notice()),
        )
}

pub fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let p = palette_for(s.light_mode);
    let traces_count = {
        let mut ids = std::collections::HashSet::with_capacity(256);
        for sp in s.spans.iter() {
            ids.insert(sp.trace_id.as_str());
        }
        ids.len()
    };

    let mut root = col()
        .key("native-root")
        .w_full()
        .h_full()
        .fill(p.bg)
        .child(draw_top_header(s, p, traces_count));

    if s.file_notice.is_some() {
        root = root.child(draw_file_notice(s, p));
    }

    match s.screen {
        AppScreen::List => {
            let matching = s.filtered_summaries().len();
            root = root.child(
                col()
                    .key("list-root")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .gap(0.0)
                    .on_layout(|s: &mut AppState, r: [f32; 4]| {
                        s.set_detail_bounds(r[2], r[3]);
                    })
                    .child(draw_main_map_card(s, p))
                    .child(main_map_height_grip(p))
                    .child(draw_filter_bar(s, p, matching))
                    .child(draw_trace_list(s, p)),
            );
        }
        AppScreen::Trace => {
            root = root.child(draw_trace_detail(s, p, cx));
        }
        AppScreen::GlobalMap => {
            root = root.child(draw_global_map_view(s, p));
        }
    }

    if s.screen == AppScreen::List && s.sort_open {
        root = root
            .child(
                el()
                    .key("sort-backdrop")
                    .role("none")
                    .w_full()
                    .h_full()
                    .anchored_backdrop("sort-btn")
                    .press_on_down()
                    .on_press(|s: &mut AppState| s.close_sort_menu()),
            )
            .child(draw_sort_menu(s, p));
    }

    if s.settings_open {
        root = root
            .child(
                el()
                    .key("settings-backdrop")
                    .role("none")
                    .w_full()
                    .h_full()
                    .anchored_backdrop("settings-btn")
                    .press_on_down()
                    .on_press(|s: &mut AppState| s.close_settings()),
            )
            .child(draw_settings_panel(s, p));
    }
    root
}

pub fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match &ev.key {
        Key::Escape => {
            if s.settings_open {
                s.close_settings();
                tx.instant();
                true
            } else if s.sort_open {
                s.close_sort_menu();
                tx.instant();
                true
            } else if s.screen != AppScreen::List {
                s.back();
                tx.instant();
                true
            } else {
                false
            }
        }
        Key::Text(ch) if ch == "/" && s.screen == AppScreen::List && tx.focused().is_none() => {
            tx.focus("main-search-field", true);
            true
        }
        _ => false,
    }
}

// ---------------- Demo scenes for headless snapshots ----------------

pub fn demo_spans() -> Vec<Span> {
    let base = 1_786_000_000_000_000_000u64; // 2026-08 realistic epoch ns
    let mut out = Vec::new();

    let mut mk = |tid: &str, sid: &str, pid: &str, name: &str, svc: &str, scope: &str, kind: i32, off_ms: u64, dur_ms: u64, status: i32, msg: &str| {
        let start = base + off_ms * 1_000_000;
        let end = start + dur_ms * 1_000_000;
        let mut sp = Span::new(
            svc,
            scope,
            vec![
                Attr { key: "service.name".into(), value: svc.into() },
                Attr { key: "service.version".into(), value: "1.42.0".into() },
                Attr { key: "deployment.environment".into(), value: "production".into() },
            ],
            tid,
            sid,
            pid,
            name,
            start,
            end,
        );
        sp.kind = kind;
        sp.status_code = status;
        sp.status_message = msg.to_string();
        out.push(sp);
    };

    // Trace 1: checkout with error downstream
    let t1 = "4bf92f3577b34da6a3ce929d0e0e4736";
    mk(t1, "1111111111111101", "", "POST /checkout", "frontend", "http-server", 2, 0, 342, 2, "upstream payment declined");
    mk(t1, "1111111111111102", "1111111111111101", "auth.verify", "auth-svc", "otel-rs", 3, 4, 28, 1, "");
    mk(t1, "1111111111111103", "1111111111111101", "checkout.process", "checkout-api", "checkout-lib", 1, 36, 292, 2, "payment failed");
    mk(t1, "1111111111111104", "1111111111111103", "inventory.reserve", "inventory-svc", "inventory-sdk", 3, 44, 46, 1, "");
    mk(t1, "1111111111111105", "1111111111111104", "SELECT inventory", "postgres-db", "sqlx", 3, 51, 29, 1, "");
    mk(t1, "1111111111111106", "1111111111111103", "cache.get cart", "redis-cache", "redis-client", 3, 96, 6, 0, "");
    mk(t1, "1111111111111107", "1111111111111103", "payment.charge", "payment-svc", "payments", 3, 110, 164, 2, "card declined: insufficient funds");
    mk(t1, "1111111111111108", "1111111111111107", "stripe.charges.create", "payment-svc", "stripe-sdk", 3, 114, 152, 2, "insufficient_funds");
    mk(t1, "1111111111111109", "1111111111111103", "notify.shipment", "notification-svc", "messaging", 4, 282, 32, 1, "");

    // Trace 2: healthy order fetch
    let t2 = "6c91a8e2f3d44b19a5e70d18b2c4f901";
    mk(t2, "2222222222222201", "", "GET /api/orders/{id}", "api-gateway", "axum", 2, 900, 58, 1, "");
    mk(t2, "2222222222222202", "2222222222222201", "orders.get", "checkout-api", "otel-rs", 1, 908, 42, 1, "");
    mk(t2, "2222222222222203", "2222222222222202", "SELECT orders", "postgres-db", "sqlx", 3, 916, 26, 1, "");
    mk(t2, "2222222222222204", "2222222222222202", "cache.get order", "redis-cache", "redis-client", 3, 946, 3, 1, "");

    // Trace 3, 4, 5: extra traffic variety
    let t3 = "8d02b9c3a4e55c2ab6f81e29c3d5a012";
    mk(t3, "3333333333333301", "", "GET /healthz", "frontend", "http-server", 2, 2100, 3, 1, "");

    let t4 = "9e13ca4db5f66d3bc7a92f3ad4e6b123";
    mk(t4, "4444444444444401", "", "consumer.orders", "notification-svc", "messaging", 5, 3200, 128, 1, "");
    mk(t4, "4444444444444402", "4444444444444401", "email.send", "email-svc", "mailer", 3, 3225, 88, 1, "");

    let t5 = "af24db5ec6076e4cd8b03a4be5f7c234";
    mk(t5, "5555555555555501", "", "POST /refund", "frontend", "http-server", 2, 4900, 210, 2, "refund window expired");
    mk(t5, "5555555555555502", "5555555555555501", "refund.issue", "payment-svc", "payments", 3, 4920, 180, 2, "refund window expired");

    // Decorate key spans with attributes and events
    for sp in &mut out {
        if sp.span_id == "1111111111111101" {
            sp.attributes = vec![
                Attr { key: "http.method".into(), value: "POST".into() },
                Attr { key: "url.path".into(), value: "/checkout".into() },
                Attr { key: "http.status_code".into(), value: "502".into() },
                Attr { key: "client.address".into(), value: "10.244.1.28".into() },
                Attr { key: "user_agent.original".into(), value: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)".into() },
            ];
        } else if sp.span_id == "1111111111111107" {
            sp.attributes = vec![
                Attr { key: "rpc.service".into(), value: "PaymentService".into() },
                Attr { key: "rpc.method".into(), value: "Charge".into() },
                Attr { key: "payment.amount".into(), value: "149.99".into() },
                Attr { key: "payment.currency".into(), value: "USD".into() },
                Attr { key: "card.brand".into(), value: "visa".into() },
                Attr { key: "error.type".into(), value: "card_declined".into() },
            ];
            sp.events = vec![
                SpanEvent {
                    name: "payment.retry".into(),
                    time_unix_nano: sp.start_unix_nano + 40_000_000,
                    attributes: vec![Attr { key: "attempt".into(), value: "1".into() }],
                },
                SpanEvent {
                    name: "exception".into(),
                    time_unix_nano: sp.start_unix_nano + 158_000_000,
                    attributes: vec![
                        Attr { key: "exception.type".into(), value: "CardDeclinedError".into() },
                        Attr { key: "exception.message".into(), value: "insufficient funds on card ending 4242".into() },
                    ],
                },
            ];
        } else if sp.span_id == "1111111111111105" || sp.span_id == "2222222222222203" {
            sp.attributes = vec![
                Attr { key: "db.system".into(), value: "postgresql".into() },
                Attr { key: "db.operation.name".into(), value: "SELECT".into() },
                Attr { key: "db.namespace".into(), value: "shop_production".into() },
            ];
        }
    }
    out
}

fn seed_demo(s: &mut AppState) {
    let demo = demo_spans();
    if let Ok(mut st) = s.store.lock() {
        st.add_all(demo);
    }
    s.refresh_from_store();
}

fn scene_trace0(s: &mut AppState) {
    seed_demo(s);
    let t1 = "4bf92f3577b34da6a3ce929d0e0e4736";
    s.open_trace(t1);
    s.live = false;
}

pub static SCENES: &[(&str, fn(&mut AppState))] = &[
    ("default", |_| {}),
    ("list", |_| {}),
    ("list-demo", |s| {
        seed_demo(s);
        s.live = false;
    }),
    ("list-light", |s| {
        seed_demo(s);
        s.light_mode = true;
        s.live = false;
    }),
    ("trace-both", scene_trace0),
    ("trace-selected-svc", |s| {
        scene_trace0(s);
        s.select_span("1111111111111107", None);
    }),
    ("trace-collapsed", |s| {
        scene_trace0(s);
        s.toggle_collapse("1111111111111103");
        s.select_span("1111111111111103", None);
    }),
    ("trace-map", |s| {
        scene_trace0(s);
        s.set_trace_view(TraceView::Map);
        s.select_span("1111111111111107", None);
    }),
    ("trace-waterfall", |s| {
        scene_trace0(s);
        s.trace_view = TraceView::Waterfall;
        s.select_span("1111111111111107", None);
    }),
    ("trace-light", |s| {
        scene_trace0(s);
        s.light_mode = true;
        s.select_span("1111111111111107", None);
    }),
    ("global-map", |s| {
        seed_demo(s);
        s.live = false;
        s.open_global_map();
        s.selected_map_svc = "checkout-api".to_string();
    }),
    ("global-map-light", |s| {
        seed_demo(s);
        s.light_mode = true;
        s.live = false;
        s.open_global_map();
    }),
];
