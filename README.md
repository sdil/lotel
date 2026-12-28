# otel-viewer

Minimal OpenTelemetry trace viewer written in [Blood](https://github.com/anomalyco/blood). Keeps spans in memory and serves a simple web UI.

## Ports

- **OTLP trace ingest: port `4317`** — accepts **OTLP/gRPC** (plaintext HTTP/2, `/opentelemetry.proto.collector.trace.v1.TraceService/Export`) and **OTLP/HTTP** (`POST /v1/traces`) on the same port.
  - gRPC supports per-message protobuf with `identity` or `gzip` compression.
  - HTTP supports `application/x-protobuf` and `application/json`, optional `Content-Encoding: gzip`, `Content-Length` and chunked bodies.
- **Web UI: port `8124`** — open **http://localhost:8124/**. `/v1/traces` is also accepted on `8124` for convenience.

Binds `0.0.0.0` on both ports, so Docker containers reaching `host.docker.internal:4317` can send either gRPC or HTTP/protobuf traces here without changing their `OTEL_EXPORTER_OTLP_ENDPOINT`.

## Run

```sh
blood build
./otel_viewer
```

Env overrides:
- `OTEL_VIEWER_OTLP_PORT` — OTLP ingest port (default `4317`)
- `OTEL_VIEWER_UI_PORT` — UI port (default `8124`; `OTEL_VIEWER_PORT` also works as an alias)

Point an OpenTelemetry SDK at `OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4317` (works for both `grpc` and `http/protobuf` exporters).

## HTTP endpoints

| Method & path | Purpose |
|---|---|
| `POST /v1/traces` | OTLP/HTTP trace ingestion (ports `4317` and `8124`) |
| `GET /` | Minimal web UI (auto-refreshes every 2s, filter and Clear). Click a trace to open its detail view with a waterfall timeline and span inspector (attributes, events, resource attributes, parent-span navigation, copyable trace ID). |
| `GET /api/traces` | All stored spans as JSON |
| `POST /clear` | Clears the in-memory store |
| `GET /healthz` | Health check (`ok`) |

## Notes

- Storage is in memory only (nothing written to disk). Keeps the most recent **50,000** spans.

## Test

```sh
blood check
blood test
blood lint
```
