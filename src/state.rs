use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use rune::{ColorScheme, TextEdit, Tx};

use crate::model::{SharedStore, Span};
use crate::trace::{
    AppScreen, MapLayout, RowItem, SortMode, TraceSummary, TraceView, compute_map_layout,
    default_root_span, find_span_index, fit_map_zoom, order_trace_rows, root_service_name,
    sort_trace_summaries, trace_spans_of,
};

pub type WakeFn = Arc<dyn Fn() + Send + Sync>;

#[derive(Default, Clone)]
pub struct WakeNotifier {
    inner: Arc<Mutex<Option<WakeFn>>>,
}

impl WakeNotifier {
    pub fn set(&self, f: WakeFn) {
        if let Ok(mut g) = self.inner.lock() {
            *g = Some(f);
        }
    }

    pub fn notify(&self) {
        let f = self.inner.lock().ok().and_then(|g| g.clone());
        if let Some(f) = f {
            f();
        }
    }
}

pub struct AppState {
    pub store: SharedStore,
    pub notifier: WakeNotifier,
    pub spans: Arc<Vec<Arc<Span>>>,
    pub rev: u64,
    pub screen: AppScreen,
    pub trace_id: String,
    pub selected_span: String,
    pub selected_map_svc: String,
    pub copied_key: String,
    pub filter_edit: TextEdit,
    pub sort_mode: SortMode,
    pub sort_open: bool,
    pub live: bool,
    pub light_mode: bool,
    pub trace_view: TraceView,
    pub map_zoom: f32,
    pub map_pan_x: f32,
    pub map_pan_y: f32,
    pub map_drag_base_x: f32,
    pub map_drag_base_y: f32,
    pub collapsed: HashSet<String>,
    pub span_col_w: f32,
    pub col_drag_base_w: f32,
    pub map_view_w: f32,
    pub map_view_h: f32,
    pub wf_card_w: f32,
    pub detail_w: f32,
    pub detail_h: f32,
    pub insp_w: f32,
    pub insp_drag_base_w: f32,
    pub map_body_h: f32,
    pub map_h_drag_base_h: f32,
    pub map_side_w: f32,
    pub map_side_drag_base_w: f32,
    pub list_map_h: f32,
    pub list_map_drag_base_h: f32,
    pub list_map_auto_fit: bool,
    pub ingest_port: u16,
    pub ingest_error: Option<String>,
    pub collapse_version: u64,
    pub summary_cache: RefCell<Option<(u64, String, SortMode, Arc<Vec<TraceSummary>>)>>,
    pub rows_cache: RefCell<Option<(String, u64, u64, Arc<Vec<RowItem>>)>>,
}

impl AppState {
    pub fn new(store: SharedStore, notifier: WakeNotifier, ingest_port: u16) -> Self {
        let (spans, rev) = match store.lock() {
            Ok(mut s) => (s.snapshot(), s.revision()),
            Err(e) => {
                let mut g = e.into_inner();
                (g.snapshot(), g.revision())
            }
        };
        let mut state = Self {
            store,
            notifier,
            spans,
            rev,
            screen: AppScreen::List,
            trace_id: String::new(),
            selected_span: String::new(),
            selected_map_svc: String::new(),
            copied_key: String::new(),
            filter_edit: TextEdit::default(),
            sort_mode: SortMode::Time,
            sort_open: false,
            live: true,
            light_mode: false,
            trace_view: TraceView::Both,
            map_zoom: 1.0,
            map_pan_x: 0.0,
            map_pan_y: 0.0,
            map_drag_base_x: 0.0,
            map_drag_base_y: 0.0,
            collapsed: HashSet::new(),
            span_col_w: -1.0,
            col_drag_base_w: 0.0,
            map_view_w: 1000.0,
            map_view_h: 300.0,
            wf_card_w: 900.0,
            detail_w: 1440.0,
            detail_h: 843.0,
            insp_w: 410.0,
            insp_drag_base_w: 410.0,
            map_body_h: 256.0,
            map_h_drag_base_h: 256.0,
            map_side_w: 260.0,
            map_side_drag_base_w: 260.0,
            list_map_h: 300.0,
            list_map_drag_base_h: 300.0,
            list_map_auto_fit: true,
            ingest_port,
            ingest_error: None,
            collapse_version: 0,
            summary_cache: RefCell::new(None),
            rows_cache: RefCell::new(None),
        };
        if !state.spans.is_empty() {
            state.fit_list_map();
        }
        state
    }

    fn fit_list_map(&mut self) {
        let avail_w = self.map_view_w.max(240.0);
        let avail_h = self.list_map_h.max(120.0);
        self.map_zoom = fit_map_zoom(&self.spans, avail_w, avail_h);
    }

    pub fn set_detail_bounds(&mut self, w: f32, h: f32) {
        if (self.detail_w - w).abs() > 0.5 || (self.detail_h - h).abs() > 0.5 {
            self.detail_w = w;
            self.detail_h = h;
            if self.screen == AppScreen::List && self.list_map_auto_fit {
                self.fit_list_map();
            }
        }
    }

    pub fn filtered_summaries(&self) -> Arc<Vec<TraceSummary>> {
        let filter = self.filter_edit.text.as_str();
        {
            let cache = self.summary_cache.borrow();
            if let Some((rev, cached_filter, cached_sort, list)) = cache.as_ref() {
                if *rev == self.rev && cached_filter == filter && *cached_sort == self.sort_mode {
                    return Arc::clone(list);
                }
            }
        }
        let mut list = crate::trace::summarize_traces(&self.spans, filter);
        sort_trace_summaries(&mut list, self.sort_mode);
        let list = Arc::new(list);
        *self.summary_cache.borrow_mut() =
            Some((self.rev, filter.to_string(), self.sort_mode, Arc::clone(&list)));
        list
    }

    pub fn trace_rows(&self, t_spans: &[Arc<Span>], apply_collapse: bool) -> Arc<Vec<RowItem>> {
        let key_tid = if apply_collapse {
            self.trace_id.clone()
        } else {
            String::new()
        };
        {
            let cache = self.rows_cache.borrow();
            if let Some((tid, rev, cv, rows)) = cache.as_ref() {
                if *tid == key_tid
                    && *rev == self.rev
                    && *cv == self.collapse_version
                    && apply_collapse
                {
                    return Arc::clone(rows);
                }
            }
        }
        let rows = Arc::new(order_trace_rows(t_spans, &self.collapsed, apply_collapse));
        if apply_collapse {
            *self.rows_cache.borrow_mut() =
                Some((key_tid, self.rev, self.collapse_version, Arc::clone(&rows)));
        }
        rows
    }

    pub fn refresh_from_store(&mut self) -> bool {
        let (rev, snapshot) = match self.store.lock() {
            Ok(mut s) => {
                if s.revision() == self.rev {
                    return false;
                }
                (s.revision(), s.snapshot())
            }
            Err(e) => {
                let mut g = e.into_inner();
                if g.revision() == self.rev {
                    return false;
                }
                (g.revision(), g.snapshot())
            }
        };
        self.rev = rev;
        self.spans = snapshot;
        if self.screen == AppScreen::List && self.list_map_auto_fit {
            self.fit_list_map();
        }
        true
    }

    pub fn toggle_live(&mut self) {
        self.live = !self.live;
        if self.live {
            self.refresh_from_store();
        }
    }

    pub fn toggle_theme(&mut self, tx: &mut Tx) {
        self.light_mode = !self.light_mode;
        tx.set_color_scheme(if self.light_mode {
            ColorScheme::Light
        } else {
            ColorScheme::Dark
        });
    }

    pub fn clear(&mut self) {
        if let Ok(mut st) = self.store.lock() {
            st.clear_all();
        }
        self.refresh_from_store();
        self.screen = AppScreen::List;
        self.sort_open = false;
        self.trace_id.clear();
        self.selected_span.clear();
        self.selected_map_svc.clear();
        self.copied_key.clear();
        self.collapsed.clear();
        self.map_pan_x = 0.0;
        self.map_pan_y = 0.0;
        self.list_map_auto_fit = true;
        self.fit_list_map();
    }

    pub fn clear_filter(&mut self) {
        self.filter_edit.clear();
    }

    pub fn toggle_sort_menu(&mut self) {
        self.sort_open = !self.sort_open;
    }

    pub fn close_sort_menu(&mut self) {
        self.sort_open = false;
    }

    pub fn set_sort_mode(&mut self, mode: SortMode) {
        self.sort_mode = mode;
        self.sort_open = false;
    }

    pub fn back(&mut self) {
        self.screen = AppScreen::List;
        self.sort_open = false;
        self.trace_id.clear();
        self.copied_key.clear();
        self.map_pan_x = 0.0;
        self.map_pan_y = 0.0;
        self.list_map_auto_fit = true;
        self.fit_list_map();
    }

    pub fn open_global_map(&mut self) {
        self.screen = AppScreen::GlobalMap;
        self.sort_open = false;
        self.map_zoom = fit_map_zoom(&self.spans, 1080.0, 760.0);
        self.map_pan_x = 0.0;
        self.map_pan_y = 0.0;
    }

    pub fn open_trace(&mut self, tid: &str) {
        self.screen = AppScreen::Trace;
        self.sort_open = false;
        self.trace_id = tid.to_string();
        let t_spans = trace_spans_of(&self.spans, tid);
        self.selected_span = default_root_span(&t_spans).unwrap_or_default();
        self.selected_map_svc.clear();
        self.copied_key.clear();
        self.trace_view = TraceView::Both;
        self.collapsed.clear();
        self.collapse_version += 1;
        self.map_zoom = fit_map_zoom(&t_spans, 1080.0, 250.0);
        self.map_pan_x = 0.0;
        self.map_pan_y = 0.0;
    }

    pub fn map_scope_spans(&self) -> Vec<Arc<Span>> {
        if self.screen == AppScreen::Trace {
            trace_spans_of(&self.spans, &self.trace_id)
        } else {
            self.spans.as_ref().clone()
        }
    }

    fn uncollapse_ancestors(&mut self, sid: &str) {
        let Some(pos) = find_span_index(&self.spans, sid) else {
            return;
        };
        let mut cur = pos;
        for _ in 0..10_000 {
            let pid = self.spans[cur].parent_span_id.clone();
            if pid.is_empty() {
                break;
            }
            if self.collapsed.remove(&pid) {
                self.collapse_version += 1;
            }
            match find_span_index(&self.spans, &pid) {
                Some(p) if p != cur => cur = p,
                _ => break,
            }
        }
    }

    fn highlight_service_for_span(&mut self, sid: &str) {
        let Some(idx) = find_span_index(&self.spans, sid) else {
            return;
        };
        let svc_key = if self.spans[idx].service_name.is_empty() {
            "unknown".to_string()
        } else {
            self.spans[idx].service_name.clone()
        };
        self.selected_map_svc = svc_key.clone();

        if self.screen == AppScreen::Trace && self.trace_view == TraceView::Waterfall {
            return;
        }

        let scope = self.map_scope_spans();
        let natural = compute_map_layout(&scope, self.map_zoom, 0.0, 0.0);
        let center_x = ((self.map_view_w - natural.width) * 0.5).max(0.0);
        let center_y = ((self.map_view_h - natural.height) * 0.5).max(0.0);
        let layout = compute_map_layout(
            &scope,
            self.map_zoom,
            self.map_pan_x + center_x,
            self.map_pan_y + center_y,
        );
        self.pan_node_into_view(&layout, &svc_key);
    }

    pub fn pan_node_into_view(&mut self, layout: &MapLayout, key: &str) {
        let view_w = self.map_view_w.max(320.0);
        let view_h = self.map_view_h.max(160.0);
        for n in &layout.nodes {
            if n.key == key {
                let cx = n.x + n.w * 0.5;
                let cy = n.y + n.h * 0.5;
                if cx < 90.0 || cx > view_w - 60.0 {
                    self.map_pan_x += view_w * 0.5 - cx;
                }
                if cy < 50.0 || cy > view_h - 50.0 {
                    self.map_pan_y += view_h * 0.5 - cy;
                }
                break;
            }
        }
    }

    pub fn select_span(&mut self, sid: &str, tx: Option<&mut Tx>) {
        self.uncollapse_ancestors(sid);
        self.highlight_service_for_span(sid);
        self.selected_span = sid.to_string();
        self.copied_key.clear();
        if let Some(tx) = tx {
            tx.scroll_center(format!("wf-row-{sid}"));
        }
    }

    pub fn pick_map_span(&mut self, sid: &str, tx: Option<&mut Tx>) {
        let Some(idx) = find_span_index(&self.spans, sid) else {
            return;
        };
        let tid = self.spans[idx].trace_id.clone();
        if self.screen != AppScreen::Trace {
            self.screen = AppScreen::Trace;
            self.sort_open = false;
            self.trace_id = tid.clone();
            self.trace_view = TraceView::Both;
            self.collapsed.clear();
            self.collapse_version += 1;
            let t_spans = trace_spans_of(&self.spans, &tid);
            self.map_zoom = fit_map_zoom(&t_spans, 1080.0, 250.0);
            self.map_pan_x = 0.0;
            self.map_pan_y = 0.0;
        }
        self.uncollapse_ancestors(sid);
        self.highlight_service_for_span(sid);
        self.selected_span = sid.to_string();
        self.copied_key.clear();
        if let Some(tx) = tx {
            if self.screen == AppScreen::Trace && self.trace_view != TraceView::Map {
                tx.scroll_center(format!("wf-row-{sid}"));
            }
        }
    }

    pub fn toggle_collapse(&mut self, sid: &str) {
        if !self.collapsed.remove(sid) {
            self.collapsed.insert(sid.to_string());
        }
        self.collapse_version += 1;
    }

    pub fn expand_all(&mut self) {
        self.collapsed.clear();
        self.collapse_version += 1;
    }

    pub fn collapse_all(&mut self) {
        let tspans = trace_spans_of(&self.spans, &self.trace_id);
        let items = order_trace_rows(&tspans, &HashSet::new(), false);
        let next: HashSet<String> = items
            .into_iter()
            .filter(|it| it.has_children)
            .map(|it| tspans[it.ix].span_id.clone())
            .collect();
        self.collapsed = next;
        self.collapse_version += 1;
    }

    pub fn set_trace_view(&mut self, view: TraceView) {
        self.trace_view = view;
        if view != TraceView::Waterfall {
            let scope = self.map_scope_spans();
            let h = if view == TraceView::Both { 250.0 } else { 680.0 };
            self.map_zoom = fit_map_zoom(&scope, 1080.0, h);
            self.map_pan_x = 0.0;
            self.map_pan_y = 0.0;
            let root_svc = root_service_name(&scope);
            if self.selected_map_svc.is_empty() {
                self.selected_map_svc = root_svc;
            }
        }
    }

    pub fn zoom_in(&mut self) {
        if self.screen == AppScreen::List {
            self.list_map_auto_fit = false;
        }
        self.map_zoom = (self.map_zoom * 1.25).min(4.0);
    }

    pub fn zoom_out(&mut self) {
        if self.screen == AppScreen::List {
            self.list_map_auto_fit = false;
        }
        self.map_zoom = (self.map_zoom / 1.25).max(0.4);
    }

    pub fn zoom_reset(&mut self) {
        self.map_pan_x = 0.0;
        self.map_pan_y = 0.0;
        let scope = self.map_scope_spans();
        if self.screen == AppScreen::List {
            self.list_map_auto_fit = true;
            self.fit_list_map();
            return;
        }
        let h = if self.screen == AppScreen::Trace {
            if self.trace_view == TraceView::Both {
                250.0
            } else {
                680.0
            }
        } else {
            700.0
        };
        self.map_zoom = fit_map_zoom(&scope, 1080.0, h);
    }

    pub fn col_drag_start(&mut self, auto_w: f32) {
        self.col_drag_base_w = if self.span_col_w >= 0.0 {
            self.span_col_w
        } else {
            auto_w
        };
    }

    pub fn col_drag_move(&mut self, dx: f32) {
        self.span_col_w = (self.col_drag_base_w + dx).max(140.0);
    }

    pub fn col_width_reset(&mut self) {
        self.span_col_w = -1.0;
    }

    pub fn insp_drag_start(&mut self) {
        self.insp_drag_base_w = self.insp_w;
    }

    pub fn insp_drag_move(&mut self, dx: f32) {
        // The grip sits left of the inspector: dragging left widens the panel.
        let max_w = (self.detail_w - 420.0).clamp(260.0, 900.0);
        self.insp_w = (self.insp_drag_base_w - dx).clamp(260.0, max_w);
    }

    pub fn insp_width_reset(&mut self) {
        self.insp_w = 410.0;
    }

    pub fn map_height_drag_start(&mut self) {
        self.map_h_drag_base_h = self.map_body_h;
    }

    pub fn map_height_drag_move(&mut self, dy: f32) {
        let max_h = (self.detail_h - 335.0).clamp(140.0, 700.0);
        self.map_body_h = (self.map_h_drag_base_h + dy).clamp(140.0, max_h);
    }

    pub fn map_height_reset(&mut self) {
        self.map_body_h = 256.0;
    }

    pub fn map_side_drag_start(&mut self) {
        self.map_side_drag_base_w = self.map_side_w;
    }

    pub fn map_side_drag_move(&mut self, dx: f32) {
        // The grip sits left of the side panel: dragging left widens it.
        self.map_side_w = (self.map_side_drag_base_w - dx).clamp(180.0, 560.0);
    }

    pub fn map_side_width_reset(&mut self) {
        self.map_side_w = 260.0;
    }

    pub fn list_map_drag_start(&mut self) {
        self.list_map_drag_base_h = self.list_map_h;
    }

    pub fn list_map_drag_move(&mut self, dy: f32) {
        let max_h = (self.detail_h - 330.0).clamp(120.0, 700.0);
        self.list_map_h = (self.list_map_drag_base_h + dy).clamp(120.0, max_h);
        if self.list_map_auto_fit {
            self.fit_list_map();
        }
    }

    pub fn list_map_height_reset(&mut self) {
        self.list_map_h = 300.0;
        self.list_map_auto_fit = true;
        self.fit_list_map();
    }

    #[cfg(test)]
    pub fn map_click_at(&mut self, x: f32, y: f32) {
        let scope = self.map_scope_spans();
        let layout = compute_map_layout(&scope, self.map_zoom, self.map_pan_x, self.map_pan_y);
        if let Some(key) = crate::trace::find_map_hit(&layout, x, y) {
            self.selected_map_svc = key;
        }
    }
}
