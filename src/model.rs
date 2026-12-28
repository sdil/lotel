use serde::ser::{Serialize, SerializeMap, SerializeStruct, Serializer};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

pub const MAX_SPANS: usize = 50_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attr {
    pub key: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpanEvent {
    pub name: String,
    pub time_unix_nano: u64,
    pub attributes: Vec<Attr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub trace_id: String,
    pub span_id: String,
    pub parent_span_id: String,
    pub trace_state: String,
    pub name: String,
    pub kind: i32,
    pub start_unix_nano: u64,
    pub end_unix_nano: u64,
    pub duration_ns: u64,
    pub status_code: i32,
    pub status_message: String,
    pub service_name: String,
    pub scope_name: String,
    pub resource_attrs: Vec<Attr>,
    pub attributes: Vec<Attr>,
    pub events: Vec<SpanEvent>,
    pub seq: u64,
}

impl Span {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        service_name: impl Into<String>,
        scope_name: impl Into<String>,
        resource_attrs: Vec<Attr>,
        trace_id: impl Into<String>,
        span_id: impl Into<String>,
        parent_span_id: impl Into<String>,
        name: impl Into<String>,
        start_unix_nano: u64,
        end_unix_nano: u64,
    ) -> Self {
        Self {
            service_name: service_name.into(),
            scope_name: scope_name.into(),
            resource_attrs,
            trace_id: trace_id.into(),
            span_id: span_id.into(),
            parent_span_id: parent_span_id.into(),
            trace_state: String::new(),
            name: name.into(),
            kind: 0,
            start_unix_nano,
            end_unix_nano,
            duration_ns: end_unix_nano.saturating_sub(start_unix_nano),
            status_code: 0,
            status_message: String::new(),
            attributes: Vec::new(),
            events: Vec::new(),
            seq: 0,
        }
    }

    pub fn is_error(&self) -> bool {
        self.status_code == 2
    }
}

pub fn find_service_name(attrs: &[Attr]) -> String {
    attrs
        .iter()
        .find(|a| a.key == "service.name")
        .map(|a| a.value.clone())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

struct AttrsAsObject<'a>(&'a [Attr]);

impl Serialize for AttrsAsObject<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for a in self.0 {
            map.serialize_entry(&a.key, &a.value)?;
        }
        map.end()
    }
}

struct EventSer<'a>(&'a SpanEvent);

impl Serialize for EventSer<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut st = serializer.serialize_struct("SpanEvent", 3)?;
        st.serialize_field("name", &self.0.name)?;
        st.serialize_field("timeUnixNano", &self.0.time_unix_nano.to_string())?;
        st.serialize_field("attributes", &AttrsAsObject(&self.0.attributes))?;
        st.end()
    }
}

struct SpanSer<'a>(&'a Span);

impl Serialize for SpanSer<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let s = self.0;
        let mut st = serializer.serialize_struct("Span", 16)?;
        st.serialize_field("traceId", &s.trace_id)?;
        st.serialize_field("spanId", &s.span_id)?;
        st.serialize_field("parentSpanId", &s.parent_span_id)?;
        st.serialize_field("name", &s.name)?;
        st.serialize_field("kind", &s.kind)?;
        st.serialize_field("serviceName", &s.service_name)?;
        st.serialize_field("scopeName", &s.scope_name)?;
        st.serialize_field("startUnixNano", &s.start_unix_nano.to_string())?;
        st.serialize_field("endUnixNano", &s.end_unix_nano.to_string())?;
        st.serialize_field("durationNs", &s.duration_ns.to_string())?;
        st.serialize_field("statusCode", &s.status_code)?;
        st.serialize_field("statusMessage", &s.status_message)?;
        st.serialize_field("attributes", &AttrsAsObject(&s.attributes))?;
        st.serialize_field("resourceAttributes", &AttrsAsObject(&s.resource_attrs))?;
        let events: Vec<EventSer<'_>> = s.events.iter().map(EventSer).collect();
        st.serialize_field("events", &events)?;
        st.end()
    }
}

struct SpansListJson<'a>(&'a [Arc<Span>]);

impl Serialize for SpansListJson<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct Item<'b>(&'b Arc<Span>);
        impl Serialize for Item<'_> {
            fn serialize<S2: Serializer>(&self, ser: S2) -> Result<S2::Ok, S2::Error> {
                SpanSer(self.0).serialize(ser)
            }
        }
        serializer.collect_seq(self.0.iter().map(Item))
    }
}

pub fn encode_spans_json(spans: &[Arc<Span>]) -> Vec<u8> {
    serde_json::to_vec(&SpansListJson(spans)).unwrap_or_else(|_| b"[]".to_vec())
}

pub fn encode_spans_json_pretty(spans: &[Arc<Span>]) -> Vec<u8> {
    serde_json::to_vec_pretty(&SpansListJson(spans)).unwrap_or_else(|_| b"[]".to_vec())
}

/// In-memory span store with a 50,000-span cap and cheap O(1) immutable snapshots.
pub struct Store {
    buf: VecDeque<Arc<Span>>,
    next_seq: u64,
    revision: u64,
    snapshot: Arc<Vec<Arc<Span>>>,
    snapshot_dirty: bool,
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    pub fn new() -> Self {
        Self {
            buf: VecDeque::new(),
            next_seq: 0,
            revision: 0,
            snapshot: Arc::new(Vec::new()),
            snapshot_dirty: false,
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Removes any existing spans belonging to the given trace IDs, then adds
    /// `incoming` (used when loading a saved trace file so reloading replaces
    /// rather than duplicates the trace).
    pub fn add_replacing_traces(&mut self, replace_ids: &std::collections::HashSet<String>, incoming: Vec<Span>) {
        if !replace_ids.is_empty() {
            self.buf.retain(|sp| !replace_ids.contains(&sp.trace_id));
        }
        self.add_all(incoming);
    }

    pub fn add_all(&mut self, mut incoming: Vec<Span>) {
        if incoming.is_empty() {
            return;
        }
        for mut item in incoming.drain(..) {
            item.seq = self.next_seq;
            self.next_seq += 1;
            self.buf.push_back(Arc::new(item));
        }
        let excess = self.buf.len().saturating_sub(MAX_SPANS);
        for _ in 0..excess {
            self.buf.pop_front();
        }
        self.revision += 1;
        self.snapshot_dirty = true;
    }

    pub fn clear_all(&mut self) {
        if !self.buf.is_empty() || self.snapshot_dirty {
            self.buf.clear();
            self.snapshot = Arc::new(Vec::new());
            self.snapshot_dirty = false;
            self.revision += 1;
        }
    }

    pub fn snapshot(&mut self) -> Arc<Vec<Arc<Span>>> {
        if self.snapshot_dirty {
            self.snapshot = Arc::new(self.buf.iter().cloned().collect());
            self.snapshot_dirty = false;
        }
        Arc::clone(&self.snapshot)
    }
}

pub type SharedStore = Arc<Mutex<Store>>;

pub fn new_shared_store() -> SharedStore {
    Arc::new(Mutex::new(Store::new()))
}
