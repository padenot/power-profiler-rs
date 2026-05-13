mod api;
mod persist;
mod profile;

use std::sync::Arc;
use axum::{
    Router,
    routing::get,
};
use tower_http::{
    cors::{Any, CorsLayer},
    services::ServeDir,
};
use usb_power_meter::PowerMeter;

use api::ServerState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2121);

    let serial_filter = std::env::var("USB_POWER_METER_SERIAL_NUMBER").ok();

    let data_dir = std::path::PathBuf::from("data");
    std::fs::create_dir_all(&data_dir)?;

    let meter = PowerMeter::start(serial_filter.as_deref()).await?;
    let state = Arc::new(ServerState { meter: meter.clone(), data_dir: data_dir.clone() });

    tokio::spawn(persist::persist_loop(meter, data_dir));

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any);

    let static_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("static");

    let app = Router::new()
        .route("/rawdata", get(api::rawdata))
        .route("/profile", get(api::profile_endpoint))
        .route("/power", get(api::power))
        .route("/reset", get(api::reset))
        .route("/stream", get(api::stream))
        .route("/sessions", get(api::sessions))
        .route("/sessions/{id}", get(api::session_data))
        .fallback_service(ServeDir::new(static_dir))
        .layer(cors)
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    eprintln!(
        "Ensure devtools.performance.recording.power.external-url is set to \
         http://localhost:{port}/power in 'about:config'."
    );
    axum::serve(listener, app).await?;
    Ok(())
}
