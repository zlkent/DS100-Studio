//! Axum HTTP Bridge server for AI Skill & CLI integration.

use crate::{
    list_atk_files_json, parse_gen_wave_str, ActivityEntry, BridgeController, ConnectOutcome,
    InputStepReq, ScreenshotResult, WaveformResponse, BRIDGE_PORT_END, BRIDGE_PORT_START,
};
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ds100_core::transport::{SignalConfig, SignalKind, SimulatorStateSnapshot};
use ds100_core::{
    analyze_waveform, load_csv, DeviceInfo, DiagnosticsSnapshot, QuickActionId, ScopeState,
    WaveformAnalysis,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

#[derive(Clone)]
struct AppState {
    ctrl: Arc<BridgeController>,
    port: u16,
}

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(serde_json::json!({
                "ok": false,
                "error": self.1
            })),
        )
            .into_response()
    }
}

fn bad_req(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}

#[derive(Serialize)]
struct HealthResponse {
    service: &'static str,
    version: &'static str,
    port: u16,
    connected: bool,
    mode: String,
    drive: Option<String>,
    streaming: bool,
    screen_mode: String,
    frame_id: u64,
    fps: f64,
    capabilities: Vec<String>,
    last_error: Option<String>,
}

async fn get_health(State(st): State<AppState>) -> Json<HealthResponse> {
    let snap = st.ctrl.snapshot();
    let caps = snap
        .device_info
        .as_ref()
        .map(|i| i.capabilities.clone())
        .unwrap_or_default();
    Json(HealthResponse {
        service: "ds100-bridge",
        version: env!("CARGO_PKG_VERSION"),
        port: st.port,
        connected: snap.connected,
        mode: snap.mode,
        drive: snap.drive,
        streaming: snap.streaming,
        screen_mode: snap.screen_mode,
        frame_id: snap.frame_id,
        fps: snap.fps,
        capabilities: caps,
        last_error: snap.last_error,
    })
}

#[derive(Deserialize)]
struct ConnectReq {
    #[serde(default = "default_auto")]
    mode: String,
    #[serde(default)]
    drive: Option<String>,
}

fn default_auto() -> String {
    "auto".to_string()
}

async fn post_connect(
    State(st): State<AppState>,
    Json(req): Json<ConnectReq>,
) -> Result<Json<ConnectOutcome>, ApiError> {
    let out = st
        .ctrl
        .connect(&req.mode, req.drive, "ai-bridge")
        .await
        .map_err(bad_req)?;
    Ok(Json(out))
}

async fn post_disconnect(State(st): State<AppState>) -> Json<serde_json::Value> {
    st.ctrl.disconnect("ai-bridge").await;
    Json(serde_json::json!({ "ok": true }))
}

#[derive(Serialize)]
struct InfoResponse {
    connected: bool,
    mode: String,
    drive: Option<String>,
    device_info: Option<DeviceInfo>,
    diagnostics: Option<DiagnosticsSnapshot>,
    sim_state: Option<SimulatorStateSnapshot>,
}

async fn get_info(State(st): State<AppState>) -> Json<InfoResponse> {
    let snap = st.ctrl.snapshot();
    Json(InfoResponse {
        connected: snap.connected,
        mode: snap.mode,
        drive: snap.drive,
        device_info: snap.device_info,
        diagnostics: snap.diagnostics,
        sim_state: snap.sim_state,
    })
}

#[derive(Deserialize)]
struct ActionReq {
    action: String,
    #[serde(default = "default_repeat")]
    repeat: u32,
}

fn default_repeat() -> u32 {
    1
}

async fn post_action(
    State(st): State<AppState>,
    Json(req): Json<ActionReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let action: QuickActionId = req.action.parse().map_err(bad_req)?;
    let t0 = std::time::Instant::now();
    st.ctrl
        .execute_action(action, req.repeat, "ai-bridge")
        .await
        .map_err(bad_req)?;
    let snap = st.ctrl.snapshot();
    Ok(Json(serde_json::json!({
        "ok": true,
        "action": action.as_str(),
        "repeat": req.repeat,
        "elapsed_ms": t0.elapsed().as_millis(),
        "frame_id": snap.frame_id,
        "sim_state": snap.sim_state
    })))
}

#[derive(Deserialize)]
struct InputReq {
    #[serde(default)]
    keys: Vec<String>,
    #[serde(default)]
    wheel1: i16,
    #[serde(default)]
    wheel2: i16,
    #[serde(default = "default_hold")]
    hold_ms: u64,
    #[serde(default)]
    steps: Option<Vec<InputStepReq>>,
}

fn default_hold() -> u64 {
    80
}

async fn post_input(
    State(st): State<AppState>,
    Json(req): Json<InputReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let steps = req.steps.unwrap_or_else(|| {
        vec![InputStepReq {
            keys: req.keys,
            wheel1: req.wheel1,
            wheel2: req.wheel2,
            hold_ms: req.hold_ms,
        }]
    });
    if steps.is_empty() {
        return Err(bad_req("At least one input step is required."));
    }
    st.ctrl
        .send_input_steps(steps, "ai-bridge")
        .await
        .map_err(bad_req)?;
    let snap = st.ctrl.snapshot();
    Ok(Json(serde_json::json!({
        "ok": true,
        "frame_id": snap.frame_id,
        "sim_state": snap.sim_state
    })))
}

#[derive(Deserialize)]
struct ScreenshotQuery {
    path: Option<String>,
    #[serde(default = "default_scale")]
    scale: u32,
}

fn default_scale() -> u32 {
    1
}

async fn get_screenshot(
    State(st): State<AppState>,
    Query(q): Query<ScreenshotQuery>,
) -> Result<Json<ScreenshotResult>, ApiError> {
    let path = q.path.map(PathBuf::from);
    let res = st
        .ctrl
        .capture_screenshot(path, q.scale, "ai-bridge")
        .await
        .map_err(bad_req)?;
    Ok(Json(res))
}

async fn get_screenshot_png(
    State(st): State<AppState>,
    Query(q): Query<ScreenshotQuery>,
) -> Result<Response, ApiError> {
    let bytes = st
        .ctrl
        .capture_png_bytes(q.scale)
        .await
        .map_err(bad_req)?;
    Ok(([(header::CONTENT_TYPE, "image/png")], bytes).into_response())
}

#[derive(Deserialize)]
struct WaveformQuery {
    #[serde(default = "default_count")]
    count: u16,
    #[serde(default = "default_mask")]
    mask: u16,
}

fn default_count() -> u16 {
    1024
}

fn default_mask() -> u16 {
    3
}

async fn get_waveform(
    State(st): State<AppState>,
    Query(q): Query<WaveformQuery>,
) -> Result<Json<WaveformResponse>, ApiError> {
    let res = st
        .ctrl
        .read_waveform(q.count, q.mask, "ai-bridge")
        .await
        .map_err(bad_req)?;
    Ok(Json(res))
}

#[derive(Deserialize)]
struct InspectQuery {
    save_dir: Option<String>,
    #[serde(default = "default_inspect_scale")]
    scale: u32,
}

fn default_inspect_scale() -> u32 {
    2
}

#[derive(Serialize)]
struct InspectResponse {
    mode: String,
    screenshot: ScreenshotResult,
    waveform: WaveformResponse,
    device_info: Option<DeviceInfo>,
    diagnostics: Option<DiagnosticsSnapshot>,
    sim_state: Option<SimulatorStateSnapshot>,
}

async fn get_inspect(
    State(st): State<AppState>,
    Query(q): Query<InspectQuery>,
) -> Result<Json<InspectResponse>, ApiError> {
    let out_path = q.save_dir.map(|d| {
        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S_%3f");
        PathBuf::from(d).join(format!("ds100_inspect_{stamp}.png"))
    });
    let screenshot = st
        .ctrl
        .capture_screenshot(out_path, q.scale, "ai-inspect")
        .await
        .map_err(bad_req)?;
    let waveform = st
        .ctrl
        .read_waveform(1024, 3, "ai-inspect")
        .await
        .map_err(bad_req)?;
    let snap = st.ctrl.snapshot();
    Ok(Json(InspectResponse {
        mode: snap.mode,
        screenshot,
        waveform,
        device_info: snap.device_info,
        diagnostics: snap.diagnostics,
        sim_state: snap.sim_state,
    }))
}

#[derive(Deserialize)]
struct FilesQuery {
    drive: Option<String>,
}

async fn get_files(Query(q): Query<FilesQuery>) -> Result<Json<serde_json::Value>, ApiError> {
    let res = list_atk_files_json(q.drive.as_deref()).map_err(bad_req)?;
    Ok(Json(res))
}

#[derive(Deserialize)]
struct CsvAnalyzeReq {
    path: String,
}

#[derive(Serialize)]
struct CsvAnalyzeResp {
    format: String,
    source: String,
    sample_rate_hz: Option<f64>,
    sample_count: usize,
    analysis: WaveformAnalysis,
}

async fn post_csv_analyze(
    State(st): State<AppState>,
    Json(req): Json<CsvAnalyzeReq>,
) -> Result<Json<CsvAnalyzeResp>, ApiError> {
    let wf = load_csv(std::path::Path::new(&req.path)).map_err(|e| bad_req(e.to_string()))?;
    let sr = wf.sample_rate_hz.unwrap_or(1.0);
    let analysis = analyze_waveform(&wf.time_s, &wf.channels, sr);
    st.ctrl
        .push_log("ai-bridge", format!("分析 CSV: {}", req.path), true);
    Ok(Json(CsvAnalyzeResp {
        format: wf.format,
        source: wf.source,
        sample_rate_hz: wf.sample_rate_hz,
        sample_count: wf.sample_count,
        analysis,
    }))
}

#[derive(Deserialize)]
struct SimSignalReq {
    channel: u8,
    kind: SignalKind,
    freq_hz: f64,
    vpp: f64,
    #[serde(default)]
    offset_v: f64,
    #[serde(default = "default_duty")]
    duty_pct: f64,
    #[serde(default)]
    noise_vrms: f64,
    #[serde(default)]
    phase_deg: f64,
}

fn default_duty() -> f64 {
    50.0
}

async fn post_sim_signal(
    State(st): State<AppState>,
    Json(req): Json<SimSignalReq>,
) -> Result<Json<SimulatorStateSnapshot>, ApiError> {
    let cfg = SignalConfig {
        kind: req.kind,
        freq_hz: req.freq_hz,
        vpp: req.vpp,
        offset_v: req.offset_v,
        duty_pct: req.duty_pct,
        noise_vrms: req.noise_vrms,
        phase_deg: req.phase_deg,
    };
    let snap = st
        .ctrl
        .set_sim_signal(req.channel, cfg, "ai-bridge")
        .await
        .map_err(bad_req)?;
    Ok(Json(snap))
}

async fn get_logs(State(st): State<AppState>) -> Json<Vec<ActivityEntry>> {
    Json(st.ctrl.logs())
}

async fn get_state(State(st): State<AppState>) -> Result<Json<ScopeState>, ApiError> {
    let state = st.ctrl.get_scope_state("ai-bridge").await.map_err(bad_req)?;
    Ok(Json(state))
}

#[derive(Deserialize)]
struct ControlReq {
    action: Option<u16>,
    #[serde(default)]
    a: u16,
    #[serde(default)]
    b: u16,
    #[serde(default)]
    c: u16,
    param: Option<String>,
    ch: Option<u8>,
    value: Option<serde_json::Value>,
}

async fn post_control(
    State(st): State<AppState>,
    Json(req): Json<ControlReq>,
) -> Result<Json<ScopeState>, ApiError> {
    let state = if let Some(action) = req.action {
        st.ctrl
            .scope_control(action, req.a, req.b, req.c, "ai-bridge")
            .await
            .map_err(bad_req)?
    } else if let Some(param) = req.param {
        let val_str = match req.value {
            Some(serde_json::Value::String(s)) => s,
            Some(serde_json::Value::Number(n)) => n.to_string(),
            Some(serde_json::Value::Bool(v)) => v.to_string(),
            _ => return Err(bad_req("Control request requires `value`.")),
        };
        st.ctrl
            .set_scope_param(&param, req.ch, &val_str, "ai-bridge")
            .await
            .map_err(bad_req)?
    } else {
        return Err(bad_req(
            "Control request requires either `action` or `param` + `value`.",
        ));
    };
    Ok(Json(state))
}

#[derive(Deserialize)]
struct SiggenReq {
    wave: Option<serde_json::Value>,
    freq_hz: Option<u32>,
    amp_v: Option<f32>,
    duty_pct: Option<f32>,
}

async fn post_siggen(
    State(st): State<AppState>,
    Json(req): Json<SiggenReq>,
) -> Result<Json<ScopeState>, ApiError> {
    let wave = match req.wave {
        Some(serde_json::Value::String(s)) => Some(parse_gen_wave_str(&s).map_err(bad_req)?),
        Some(serde_json::Value::Number(n)) => {
            let v = n
                .as_u64()
                .ok_or_else(|| bad_req("Invalid numeric waveform index."))?;
            Some(v.min(4) as u8)
        }
        None => None,
        _ => return Err(bad_req("Invalid `wave` value.")),
    };
    let state = st
        .ctrl
        .set_siggen(wave, req.freq_hz, req.amp_v, req.duty_pct, "ai-bridge")
        .await
        .map_err(bad_req)?;
    Ok(Json(state))
}

pub fn build_router(ctrl: Arc<BridgeController>, port: u16) -> Router {
    let state = AppState { ctrl, port };
    Router::new()
        .route("/health", get(get_health))
        .route("/connect", post(post_connect))
        .route("/disconnect", post(post_disconnect))
        .route("/info", get(get_info))
        .route("/state", get(get_state))
        .route("/control", post(post_control))
        .route("/siggen", post(post_siggen))
        .route("/action", post(post_action))
        .route("/input", post(post_input))
        .route("/screenshot", get(get_screenshot))
        .route("/screenshot.png", get(get_screenshot_png))
        .route("/waveform", get(get_waveform))
        .route("/inspect", get(get_inspect))
        .route("/files", get(get_files))
        .route("/csv/analyze", post(post_csv_analyze))
        .route("/simulator/signal", post(post_sim_signal))
        .route("/logs", get(get_logs))
        .with_state(state)
}

pub async fn start_http_bridge(
    ctrl: Arc<BridgeController>,
    preferred_port: Option<u16>,
) -> anyhow::Result<(u16, JoinHandle<()>)> {
    let ports: Vec<u16> = if let Some(p) = preferred_port {
        vec![p]
    } else {
        (BRIDGE_PORT_START..=BRIDGE_PORT_END).collect()
    };

    let mut bound = None;
    for p in ports {
        let addr = SocketAddr::from(([127, 0, 0, 1], p));
        if let Ok(listener) = TcpListener::bind(addr).await {
            bound = Some((p, listener));
            break;
        }
    }
    let (port, listener) = bound
        .ok_or_else(|| anyhow::anyhow!("No free port found in range 49630..=49639"))?;

    let app = build_router(ctrl, port);
    let handle = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            tracing::error!("HTTP bridge server error: {e}");
        }
    });

    Ok((port, handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bridge_simulator_e2e_flow() {
        let ctrl = BridgeController::start();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = build_router(Arc::clone(&ctrl), port);
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let base = format!("http://127.0.0.1:{port}");
        let res = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
            let health: serde_json::Value = ureq::get(&format!("{base}/health")).call()?.into_json()?;
            assert_eq!(health["service"], "ds100-bridge");
            assert_eq!(health["connected"], false);

            let conn: serde_json::Value = ureq::post(&format!("{base}/connect"))
                .send_json(serde_json::json!({"mode": "simulator"}))?
                .into_json()?;
            assert_eq!(conn["mode"], "simulator");

            let act: serde_json::Value = ureq::post(&format!("{base}/action"))
                .send_json(serde_json::json!({"action": "time_up", "repeat": 1}))?
                .into_json()?;
            assert_eq!(act["ok"], true);

            let tmp = std::env::temp_dir().join("ds100_bridge_test_inspect");
            let inspect: serde_json::Value = ureq::get(&format!(
                "{base}/inspect?save_dir={}",
                tmp.to_string_lossy()
            ))
            .call()?
            .into_json()?;
            let png_path = inspect["screenshot"]["path"].as_str().unwrap();
            assert!(std::path::Path::new(png_path).exists());
            assert_eq!(inspect["waveform"]["supported"], true);
            assert!(inspect["waveform"]["analysis"]["channels"]["CH A"]["v_pp"]
                .as_f64()
                .unwrap()
                > 1.0);

            let st: serde_json::Value = ureq::get(&format!("{base}/state")).call()?.into_json()?;
            assert_eq!(st["version"], 1);

            let ctrl_res: serde_json::Value = ureq::post(&format!("{base}/control"))
                .send_json(serde_json::json!({"param": "probe", "ch": 1, "value": "10x"}))?
                .into_json()?;
            assert_eq!(ctrl_res["ch1_probe"], 3);

            let sg_res: serde_json::Value = ureq::post(&format!("{base}/siggen"))
                .send_json(serde_json::json!({
                    "wave": "square",
                    "freq_hz": 25000,
                    "amp_v": 2.5,
                    "duty_pct": 40.0
                }))?
                .into_json()?;
            assert_eq!(sg_res["gen_wave"], 2);
            assert_eq!(sg_res["gen_freq_hz"], 25000);
            assert!((sg_res["gen_amp_v"].as_f64().unwrap() - 2.5).abs() < 0.05);
            assert!((sg_res["gen_duty_pct"].as_f64().unwrap() - 40.0).abs() < 0.2);

            let _ = std::fs::remove_dir_all(&tmp);
            Ok(())
        })
        .await
        .unwrap();

        res.unwrap();
        server.abort();
        ctrl.shutdown();
    }
}
