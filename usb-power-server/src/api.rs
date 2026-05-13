use std::path::PathBuf;
use std::sync::Arc;
use axum::{
    extract::{Path, Query, State, WebSocketUpgrade},
    http::StatusCode,
    response::{IntoResponse, Json, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use usb_power_meter::PowerMeter;

use crate::persist;
use crate::profile;

// ─── Shared server state ─────────────────────────────────────────────────────

pub struct ServerState {
    pub meter: Arc<PowerMeter>,
    pub data_dir: PathBuf,
}

pub type AppState = Arc<ServerState>;

// ─── /rawdata ────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct RawDataQuery {
    last: Option<f64>,
}

#[derive(Serialize)]
struct RawDataDevice {
    #[serde(rename = "deviceName")]
    device_name: String,
    #[serde(rename = "startTime", skip_serializing_if = "Option::is_none")]
    start_time: Option<f64>,
    #[serde(rename = "sampleTimes")]
    sample_times: Vec<f64>,
    voltages: Vec<f32>,
    currents: Vec<f32>,
    samples: Vec<f32>,
}

pub async fn rawdata(
    State(s): State<AppState>,
    Query(q): Query<RawDataQuery>,
) -> impl IntoResponse {
    let start_wall = s.meter.start_wall_ms().await;

    let data: Vec<RawDataDevice> = if let Some(last) = q.last {
        s.meter.samples_since(last).await.into_iter()
            .map(|d| RawDataDevice {
                device_name: d.info.name,
                start_time: None,
                sample_times: d.times,
                voltages: d.voltages,
                currents: d.currents,
                samples: d.powers,
            })
            .collect()
    } else {
        s.meter.all_samples().await.into_iter()
            .map(|d| RawDataDevice {
                device_name: d.info.name,
                start_time: Some(start_wall),
                sample_times: d.times,
                voltages: d.voltages,
                currents: d.currents,
                samples: d.powers,
            })
            .collect()
    };

    Json(data)
}

// ─── /profile ────────────────────────────────────────────────────────────────

pub async fn profile_endpoint(State(s): State<AppState>) -> Result<Json<Value>, AppError> {
    let devices = s.meter.all_samples().await;
    if devices.is_empty() {
        return Err(AppError("No device is being sampled".into()));
    }
    let start_wall = s.meter.start_wall_ms().await;
    Ok(Json(profile::build_profile(start_wall, &devices)))
}

// ─── /power ──────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct PowerQuery {
    start: Option<f64>,
    end: Option<f64>,
}

pub async fn power(
    State(s): State<AppState>,
    Query(q): Query<PowerQuery>,
) -> Result<Json<Value>, AppError> {
    let (start, end) = match (q.start, q.end) {
        (Some(s), Some(e)) => (s, e),
        _ => return Err(AppError("The /power API requires start and end timestamps".into())),
    };
    let start_wall = s.meter.start_wall_ms().await;
    if end - start_wall < 0.0 {
        return Err(AppError("Requested end time is before this instance started".into()));
    }
    let devices = s.meter.all_samples().await;
    Ok(Json(json!(profile::build_power_track(start, end, start_wall, &devices))))
}

// ─── /reset ──────────────────────────────────────────────────────────────────

pub async fn reset(State(s): State<AppState>) -> &'static str {
    s.meter.reset().await;
    "Power data reset"
}

// ─── /stream WebSocket ───────────────────────────────────────────────────────

pub async fn stream(ws: WebSocketUpgrade, State(s): State<AppState>) -> Response {
    ws.on_upgrade(|mut socket| async move {
        let mut last_ms = 0.0f64;
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let data = s.meter.samples_since(last_ms).await;
            for d in &data {
                for i in 0..d.times.len() {
                    let msg = json!({
                        "device":    d.info.name,
                        "time_ms":   d.times[i],
                        "voltage_v": d.voltages[i],
                        "current_a": d.currents[i],
                        "power_w":   d.powers[i],
                    }).to_string();
                    if socket.send(axum::extract::ws::Message::Text(msg.into())).await.is_err() {
                        return;
                    }
                    last_ms = last_ms.max(d.times[i]);
                }
            }
        }
    })
}

// ─── /sessions ───────────────────────────────────────────────────────────────

pub async fn sessions(State(s): State<AppState>) -> Result<Json<Vec<persist::SessionMeta>>, AppError> {
    let dir = s.data_dir.clone();
    let list = tokio::task::spawn_blocking(move || persist::list_sessions(&dir))
        .await.map_err(|e| AppError(e.to_string()))??;
    Ok(Json(list))
}

pub async fn session_data(
    State(s): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    if id.contains('/') || id.contains('\\') || id.contains("..") {
        return Err(AppError("invalid session id".into()));
    }
    let path = s.data_dir.join(format!("{id}.parquet"));
    let result = tokio::task::spawn_blocking(move || persist::read_session(&path))
        .await.map_err(|e| AppError(e.to_string()))??;
    Ok(Json(result))
}

// ─── Error helper ────────────────────────────────────────────────────────────

pub struct AppError(String);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (StatusCode::INTERNAL_SERVER_ERROR, self.0).into_response()
    }
}

impl From<anyhow::Error> for AppError {
    fn from(e: anyhow::Error) -> Self { AppError(e.to_string()) }
}
