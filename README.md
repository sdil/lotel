# OTel Viewer (macOS app, Rust + Rune UI)

Native macOS OpenTelemetry trace viewer written in **Rust** using the [Rune UI](https://github.com/anomalyco/rune) framework (`anomalyco/rune`, Metal backend). Receives OTLP traces over gRPC and HTTP, keeps them in memory, and displays them in a native macOS window.

## Build & run

Requires the Rust toolchain pinned in `rust-toolchain.toml` (`1.99.1`).

```sh
cargo run
```

Or build and launch the macOS `.app` bundle:

```sh
./build_app.sh            # debug profile (fast rebuilds; deps opt-level 2)
./build_app.sh --release  # optimized release build
open OTelViewer.app
```

OTLP trace ingest runs two listeners (both bind `0.0.0.0` by default):
- **OTLP/gRPC** on **port `4317`** — plaintext HTTP/2, protobuf, `identity` or `gzip` message compression. Use `OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4317` with a `grpc` exporter.
- **OTLP/HTTP** on **port `4318`** — `POST http://localhost:4318/v1/traces`, protobuf or JSON, optional `Content-Encoding: gzip`, `Content-Length` and chunked bodies, HTTP/1.1 and HTTP/2. Use `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT=http://localhost:4318/v1/traces` (or `OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318`) with an `http/protobuf` or `http/json` exporter.

Each listener accepts only its own protocol; helper endpoints (`GET /api/traces`, `/clear`, `/healthz`) are on the HTTP port, and `/healthz` also responds on the gRPC port. Initial ports default to `4317` and `4318`; override with `OTEL_VIEWER_OTLP_PORT` / `OTEL_VIEWER_OTLP_GRPC_PORT` and `OTEL_VIEWER_OTLP_HTTP_PORT`, or change both ingest URLs/ports and start/stop the servers at runtime from the **Settings** panel.

Docker containers can use `http://host.docker.internal:4317` (gRPC) or `http://host.docker.internal:4318` (HTTP).

## Features

- **Trace list** — below the main-screen service map, grouped by trace with root span name, services, span/error counts, start time and duration; wide **Search / filter** field in the main section above the trace cards searching every field of every span in a trace — span/service/scope names, trace/span/parent IDs, status and kind, status message, span attributes and values, resource attributes and values, and event names/attributes — returning the whole trace when any span matches (with match count and `Clear filter`), showing every matched span in the trace card as its own clickable row (`span · service · matching field/value`) so you can pick which span to open, and clicking a row jumps straight to that span in trace details (clicking the card header opens the first match); **Sort** dropdown to sort traces by **Duration** (longest first) or **Time** (newest first); live refresh with a `Live: ON` / `Live: OFF` toggle; dark by default (theme switch is in Settings); `Clear` button; `Esc` / `← All traces` to go back.
- **Top navbar** — generous 26 pt top margin with macOS traffic lights clear above buttons, divider, `Live` toggle, `Settings`, `Clear`.
- **Settings panel** — click **Settings** in the top bar to configure separate **OTLP/gRPC** and **OTLP/HTTP** ingest **URL**s and **Port**s (defaults `0.0.0.0:4317` and `0.0.0.0:4318`), see both derived endpoints, and **Start servers** / **Stop servers** without restarting the app. The two ports must be different; use `0.0.0.0` to accept remote/Docker connections. It also contains the **Light mode / Dark mode** toggle with a sun/moon icon.
- **Save / load / share traces** — **Save JSON** in the trace detail toolbar writes the current trace as pretty-printed JSON (`Save trace` native dialog), **Load trace** in the top navbar imports a saved JSON file (or a `/api/traces` export) and opens it in trace details, and **Save HTML** writes a self-contained standalone HTML page with the embedded trace, service map, waterfall, and span inspector that can be shared with anyone (no network or extra files needed).
  - Waterfall timeline with parent/child indentation, proportional bars with event ticks, `ERROR` badges, **resizable Span column** (drag the divider between `Span` and `Timeline` — by default `Span` fills all remaining left width with `Timeline` and `Duration` on the right; double-click divider to reset), and **collapse/expand** toggles (`▾`/`▸`) on parent spans (`+N hidden` while collapsed) plus **Expand all** / **Collapse all**.
  - Span inspector on the right: status and error message, duration/offset/start time, trace/span IDs, scope, parent-span jump button, attributes, events with attributes, and resource attributes — with one-click **Copy** buttons for every field and **Copy** all span data to the clipboard; drag the grip between waterfall and inspector to resize it (double-click resets).
  - The service map panel is also resizable: drag the horizontal grip under the map in **Both** mode to change its height, and drag the grip between map and side panel to resize the map side panel (double-click resets either). Clicking a span in the waterfall **highlights its service on the service map** (highlight ring + edges, map side panel details, and panning to it if off-screen).
  - **Service map**: large readable nodes with service accent stripes and avg/p95 stats, orthogonal edges with call-count pills and red error edges, auto-fit zoom, `−` / `%` / `+` / `Reset` controls (never collapse the view), trackpad wheel pan & pinch/Ctrl+wheel zoom, drag to pan, clickable nodes and spans in the side panel.
- **Main-screen service map** — the top of the main screen shows the cross-service dependency map across all traces with zoom controls, a resizable side panel listing each service's spans, and a resizable height (drag the grip below it; double-click resets). Clicking a span in the side panel jumps straight into its trace inspector.

Data is stored in memory only (keeps the most recent **50,000** spans). Helper endpoints on the HTTP ingest port: `GET /api/traces` (or `GET /v1/traces`), `POST /clear` (or `POST /api/clear`, `DELETE /api/traces`), and `GET /healthz`.

## Test

```sh
cargo test
```
