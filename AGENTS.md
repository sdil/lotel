This is a Rust package using the Rune UI framework (`rune` from `https://github.com/anomalyco/rune`, branch `dev`, pinned by exact `rev` in `Cargo.toml` — not the Rune scripting language crate).

Toolchain is pinned in `rust-toolchain.toml` (`1.99.1`).
Run `cargo check` after edits and `cargo test` to run unit, ingest server, and headless UI tests.

Debug builds of `lotel` include Rune's headless CLI for visual & interaction checks:
- `cargo build && ./target/debug/lotel --snap out.png --scene trace-both --size 1440x920 --scale 2 --settle`
- `./target/debug/lotel --list-scenes`
- `./target/debug/lotel --tree tree.json --scene trace-both --settle`
- `./target/debug/lotel --script steps.json` (steps: `tap`, `click`, `drag`, `type`, `key`, `wait`; `"type"` needs prior focus via `tap` or `focus_key`)

Build a macOS bundle with `./build_app.sh` (or `./build_app.sh --release`), then `open lotel.app`.
OTLP ingest listens on separate ports: gRPC on `0.0.0.0:4317` (`LOTEL_OTLP_PORT` / `LOTEL_OTLP_GRPC_PORT`) and HTTP on `0.0.0.0:4318` (`LOTEL_OTLP_HTTP_PORT`).
