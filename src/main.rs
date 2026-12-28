mod model;
mod otlp;
mod server;
mod state;
mod trace;
mod ui;

#[cfg(test)]
mod tests;

use std::time::Duration;

use rune::{AppSpec, ColorScheme, Tx, WakeKey};

use model::new_shared_store;
use state::{AppState, WakeNotifier};

const LIVE_TIMER_KEY: u64 = 1;

fn setup(s: &mut AppState, waker: rune::Waker) {
    s.notifier.set(waker);
}

fn poll(s: &mut AppState, _clock: f64, tx: &mut Tx) -> bool {
    tx.wake_after_key(WakeKey::new(LIVE_TIMER_KEY), Duration::from_millis(400));
    if s.live { s.refresh_from_store() } else { false }
}

fn main() {
    #[cfg(target_os = "macos")]
    rune::prewarm_gpu();

    let port: u16 = std::env::var("OTEL_VIEWER_OTLP_PORT")
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
        .unwrap_or(4317);

    let store = new_shared_store();
    let notifier = WakeNotifier::default();

    let (bound_port, ingest_error, server_handle) =
        match server::start_ingest_server(port, store.clone(), notifier.clone()) {
            Ok(srv) => {
                let p = srv.local_addr.port();
                (p, None, Some(srv))
            }
            Err(e) => (port, Some(format!("{e}")), None),
        };
    // Keep the ingest thread alive until the process exits (never Drop early).
    let _server_guard = server_handle.map(std::mem::forget);

    let mut state = AppState::new(store, notifier, bound_port);
    state.ingest_error = ingest_error;

    let spec = AppSpec {
        min_size: Some((1080.0, 700.0)),
        scenes: ui::SCENES,
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(ui::on_key),
        ..AppSpec::without_init("OTel Viewer", (1440.0, 920.0), ui::view)
    };

    spec.with_state(state)
        .color_scheme(ColorScheme::Dark)
        .run();
}
