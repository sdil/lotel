use std::convert::Infallible;
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::header::{CONTENT_TYPE, HeaderValue};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as AutoBuilder;
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::model::{SharedStore, encode_spans_json};
use crate::state::WakeNotifier;
use crate::otlp::{
    MAX_BODY_BYTES, add_spans_to_store, grpc_decode_batch, ingest_otlp_bytes,
};

const GRPC_EXPORT_PATH: &str = "/opentelemetry.proto.collector.trace.v1.TraceService/Export";

pub enum RespBody {
    Full(Full<Bytes>),
    Grpc(GrpcBody),
}

impl RespBody {
    fn full(bytes: impl Into<Bytes>) -> Self {
        RespBody::Full(Full::new(bytes.into()))
    }
}

impl Body for RespBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.get_mut() {
            RespBody::Full(inner) => Pin::new(inner).poll_frame(cx),
            RespBody::Grpc(inner) => Pin::new(inner).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            RespBody::Full(inner) => inner.is_end_stream(),
            RespBody::Grpc(inner) => inner.is_end_stream(),
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            RespBody::Full(inner) => inner.size_hint(),
            RespBody::Grpc(inner) => inner.size_hint(),
        }
    }
}

pub struct GrpcBody {
    data: Option<Bytes>,
    trailers: Option<hyper::HeaderMap>,
}

impl Body for GrpcBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        if let Some(data) = self.data.take() {
            return Poll::Ready(Some(Ok(Frame::data(data))));
        }
        if let Some(trailers) = self.trailers.take() {
            return Poll::Ready(Some(Ok(Frame::trailers(trailers))));
        }
        Poll::Ready(None)
    }

    fn is_end_stream(&self) -> bool {
        self.data.is_none() && self.trailers.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        match (&self.data, &self.trailers) {
            (Some(d), None) => SizeHint::with_exact(d.len() as u64),
            (None, None) => SizeHint::with_exact(0),
            _ => SizeHint::new(),
        }
    }
}

fn percent_encode_grpc_message(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    for &b in msg.as_bytes() {
        if (0x20..=0x7e).contains(&b) && b != b'%' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn grpc_response(status_code: u32, message: Option<&str>, include_data: bool) -> Response<RespBody> {
    let mut trailers = hyper::HeaderMap::new();
    trailers.insert("grpc-status", HeaderValue::from_str(&status_code.to_string()).unwrap());
    if let Some(m) = message {
        if let Ok(v) = HeaderValue::from_str(&percent_encode_grpc_message(m)) {
            trailers.insert("grpc-message", v);
        }
    }
    let body = if include_data {
        Bytes::from_static(&[0u8, 0, 0, 0, 0])
    } else {
        Bytes::new()
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/grpc")
        .body(RespBody::Grpc(GrpcBody {
            data: if include_data { Some(body) } else { None },
            trailers: Some(trailers),
        }))
        .unwrap()
}

fn http_reply(status: u16, content_type: &str, body: Vec<u8>) -> Response<RespBody> {
    Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
        .header(CONTENT_TYPE, content_type)
        .header("access-control-allow-origin", "*")
        .body(RespBody::full(body))
        .unwrap()
}

async fn read_body_limited(body: Incoming, max: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(4096);
    let mut body = std::pin::pin!(body);
    while let Some(next) = std::future::poll_fn(|cx| body.as_mut().poll_frame(cx)).await {
        let frame = next.map_err(|e| format!("failed to read request body: {e}"))?;
        if let Ok(data) = frame.into_data() {
            if out.len().saturating_add(data.len()) > max {
                return Err("request body too large".to_string());
            }
            out.extend_from_slice(&data);
        }
    }
    Ok(out)
}

fn header_str<'a>(req: &'a Request<Incoming>, name: &str) -> &'a str {
    req.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IngestProtocol {
    Grpc,
    Http,
}

pub async fn handle_request(
    req: Request<Incoming>,
    protocol: IngestProtocol,
    store: SharedStore,
    notifier: WakeNotifier,
) -> Result<Response<RespBody>, Infallible> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let content_type = header_str(&req, "content-type").to_string();
    let content_encoding = header_str(&req, "content-encoding").to_string();
    let grpc_encoding = header_str(&req, "grpc-encoding").to_string();
    let is_grpc = content_type.to_ascii_lowercase().contains("grpc")
        || path.starts_with("/opentelemetry.proto.");

    // Each listener serves only its own protocol on its own port.
    if protocol == IngestProtocol::Grpc && !is_grpc {
        if method == Method::GET && path == "/healthz" {
            return Ok(http_reply(200, "text/plain; charset=utf-8", b"ok".to_vec()));
        }
        return Ok(http_reply(
            404,
            "text/plain; charset=utf-8",
            b"not found on gRPC ingest port (use gRPC Export or the HTTP ingest port)\n".to_vec(),
        ));
    }
    if protocol == IngestProtocol::Http && is_grpc {
        return Ok(http_reply(
            404,
            "text/plain; charset=utf-8",
            b"not found on HTTP ingest port (use POST /v1/traces or the gRPC ingest port)\n".to_vec(),
        ));
    }

    if method == Method::OPTIONS && !is_grpc {
        return Ok(Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header("access-control-allow-origin", "*")
            .header("access-control-allow-methods", "GET, POST, DELETE, OPTIONS")
            .header("access-control-allow-headers", "*")
            .body(RespBody::full(Vec::new()))
            .unwrap());
    }

    let body_bytes = match read_body_limited(req.into_body(), MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(e) => {
            return if is_grpc {
                Ok(grpc_response(3, Some(&e), false))
            } else {
                Ok(http_reply(413, "text/plain; charset=utf-8", e.into_bytes()))
            };
        }
    };

    if is_grpc {
        if path != GRPC_EXPORT_PATH {
            return Ok(grpc_response(12, Some("unknown method"), false));
        }
        match grpc_decode_batch(&body_bytes, &grpc_encoding) {
            Ok(spans) => {
                add_spans_to_store(&store, spans);
                notifier.notify();
                Ok(grpc_response(0, None, true))
            }
            Err(msg) => {
                eprintln!("otlp: rejected gRPC trace batch: {msg}");
                Ok(grpc_response(3, Some(&msg), false))
            }
        }
    } else if method == Method::POST && (path == "/v1/traces" || path == "/v1/traces/") {
        let outcome = ingest_otlp_bytes(&content_type, &content_encoding, &body_bytes, &store);
        if outcome.ok {
            notifier.notify();
            if outcome.is_json {
                Ok(http_reply(200, "application/json", b"{}".to_vec()))
            } else {
                Ok(http_reply(200, "application/x-protobuf", Vec::new()))
            }
        } else {
            Ok(http_reply(
                400,
                "text/plain; charset=utf-8",
                outcome.error_message.into_bytes(),
            ))
        }
    } else if method == Method::GET && (path == "/api/traces" || path == "/v1/traces") {
        let snapshot = {
            match store.lock() {
                Ok(mut s) => s.snapshot(),
                Err(e) => e.into_inner().snapshot(),
            }
        };
        Ok(http_reply(200, "application/json", encode_spans_json(&snapshot)))
    } else if (method == Method::POST && (path == "/clear" || path == "/api/clear"))
        || (method == Method::DELETE && path == "/api/traces")
    {
        if let Ok(mut s) = store.lock() {
            s.clear_all();
        }
        Ok(http_reply(200, "application/json", b"{}".to_vec()))
    } else if method == Method::GET && path == "/healthz" {
        Ok(http_reply(
            200,
            "text/plain; charset=utf-8",
            b"ok".to_vec(),
        ))
    } else {
        Ok(http_reply(
            404,
            "text/plain; charset=utf-8",
            b"not found\n".to_vec(),
        ))
    }
}

pub async fn run_listener(
    listener: TcpListener,
    protocol: IngestProtocol,
    store: SharedStore,
    notifier: WakeNotifier,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                let Ok((stream, _peer)) = accepted else {
                    continue;
                };
                let store = Arc::clone(&store);
                let notifier = notifier.clone();
                tokio::spawn(async move {
                    let builder = AutoBuilder::new(TokioExecutor::new());
                    let io = TokioIo::new(stream);
                    let service = service_fn(move |req| handle_request(req, protocol, Arc::clone(&store), notifier.clone()));
                    let _ = builder.serve_connection_with_upgrades(io, service).await;
                });
            }
        }
    }
}

pub struct IngestServer {
    pub local_addr: SocketAddr,
    stop_tx: watch::Sender<bool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl IngestServer {
    #[cfg(test)]
    pub fn stop(mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for IngestServer {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(j) = self.join.take() {
            // Only join briefly when already shutting down; never hang Drop on background work.
            if j.thread().id() != std::thread::current().id() {
                let _ = j.join();
            }
        }
    }
}

/// Binds synchronously (so port availability is known before returning) and
/// runs the tokio multi-thread HTTP/1.1 + HTTP/2 server on its own background thread.
pub fn start_ingest_server_on(
    bind_addr: &str,
    protocol: IngestProtocol,
    store: SharedStore,
    notifier: WakeNotifier,
) -> std::io::Result<IngestServer> {
    let std_listener = StdTcpListener::bind(bind_addr)?;
    std_listener.set_nonblocking(true)?;
    let local_addr = std_listener.local_addr()?;
    let (stop_tx, stop_rx) = watch::channel(false);
    let join = std::thread::Builder::new()
        .name("otlp-ingest-runtime".to_string())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(4)
                .thread_name("otlp-ingest-worker")
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    eprintln!("otlp: failed to start tokio runtime: {e}");
                    return;
                }
            };
            rt.block_on(async move {
                let listener = match TcpListener::from_std(std_listener) {
                    Ok(l) => l,
                    Err(e) => {
                        eprintln!("otlp: failed to adopt listener: {e}");
                        return;
                    }
                };
                run_listener(listener, protocol, store, notifier, stop_rx).await;
            });
        })?;
    Ok(IngestServer {
        local_addr,
        stop_tx,
        join: Some(join),
    })
}
