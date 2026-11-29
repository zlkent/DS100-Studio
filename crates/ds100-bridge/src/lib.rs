//! Single-connection device worker and state coordinator for DS100 GUI and AI Bridge.

pub mod http_api;

use chrono::Local;
use ds100_core::protocol::WaveData;
use ds100_core::screen::{
    extract_screen_trace_summary, save_rgb565_png, ScreenTraceSummary,
};
use ds100_core::transport::{
    SimulatorShared, SimulatorStateSnapshot, SimulatorTransport, Transport,
};
use ds100_core::{
    analyze_waveform, ctrl_action, execute_action, execute_motion, find_atk_drives, Client,
    DeviceInfo, DiagnosticsSnapshot, ProtocolError, QuickActionId, ScopeState, ScsiTransport,
    SignalConfig, WaveformAnalysis, SCREEN_HEIGHT, SCREEN_WIDTH,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

pub const BRIDGE_PORT_START: u16 = 49630;
pub const BRIDGE_PORT_END: u16 = 49639;
const MAX_LOGS: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub timestamp: String,
    pub source: String,
    pub message: String,
    pub ok: bool,
}

#[derive(Debug, Clone)]
pub struct BridgeSnapshot {
    pub connected: bool,
    pub mode: String,
    pub drive: Option<String>,
    pub streaming: bool,
    pub device_info: Option<DeviceInfo>,
    pub frame_pixels: Option<Arc<Vec<u16>>>,
    pub frame_id: u64,
    pub fps: f64,
    pub screen_mode: String,
    pub last_error: Option<String>,
    pub diagnostics: Option<DiagnosticsSnapshot>,
    pub sim_state: Option<SimulatorStateSnapshot>,
    pub scope_state: Option<ScopeState>,
    pub logs: Vec<ActivityEntry>,
}

impl Default for BridgeSnapshot {
    fn default() -> Self {
        Self {
            connected: false,
            mode: "disconnected".to_string(),
            drive: None,
            streaming: true,
            device_info: None,
            frame_pixels: None,
            frame_id: 0,
            fps: 0.0,
            screen_mode: "none".to_string(),
            last_error: None,
            diagnostics: None,
            sim_state: None,
            scope_state: None,
            logs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectOutcome {
    pub mode: String,
    pub drive: Option<String>,
    pub device_info: DeviceInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputStepReq {
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub wheel1: i16,
    #[serde(default)]
    pub wheel2: i16,
    #[serde(default = "default_hold_ms")]
    pub hold_ms: u64,
}

fn default_hold_ms() -> u64 {
    80
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenshotResult {
    pub path: String,
    pub width: usize,
    pub height: usize,
    pub scale: u32,
    pub frame_id: u64,
    pub screen_mode: String,
    pub trace_summary: ScreenTraceSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WaveformResponse {
    pub supported: bool,
    pub reason: Option<String>,
    pub analysis: Option<WaveformAnalysis>,
    pub raw: Option<WaveData>,
    pub trace_summary: Option<ScreenTraceSummary>,
}

enum WorkerCmd {
    Connect {
        mode: String,
        drive: Option<String>,
        source: String,
        reply: oneshot::Sender<Result<ConnectOutcome, String>>,
    },
    Disconnect {
        source: String,
        reply: oneshot::Sender<()>,
    },
    SetStreaming {
        streaming: bool,
        reply: oneshot::Sender<bool>,
    },
    Action {
        action: QuickActionId,
        repeat: u32,
        source: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    InputSteps {
        steps: Vec<InputStepReq>,
        source: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    SetRun {
        running: bool,
        source: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    CaptureFrame {
        reply: oneshot::Sender<Result<(Arc<Vec<u16>>, u64, String), String>>,
    },
    ReadWaveform {
        count: u16,
        mask: u16,
        source: String,
        reply: oneshot::Sender<Result<WaveformResponse, String>>,
    },
    SetSimSignal {
        channel: u8,
        config: SignalConfig,
        source: String,
        reply: oneshot::Sender<Result<SimulatorStateSnapshot, String>>,
    },
    StartMotion {
        action: QuickActionId,
        stop_flag: Arc<AtomicBool>,
        source: String,
        reply: oneshot::Sender<Result<(), String>>,
    },
    ScopeControl {
        action: u16,
        a: u16,
        b: u16,
        c: u16,
        source: String,
        reply: oneshot::Sender<Result<ScopeState, String>>,
    },
    #[cfg(test)]
    ConnectTest {
        transport: Box<dyn Transport>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Shutdown,
}

pub struct BridgeController {
    tx: mpsc::Sender<WorkerCmd>,
    state: Arc<RwLock<BridgeSnapshot>>,
    logs: Arc<Mutex<VecDeque<ActivityEntry>>>,
    sim_shared: Arc<Mutex<SimulatorShared>>,
    default_screenshot_dir: RwLock<PathBuf>,
}

impl BridgeController {
    pub fn start() -> Arc<Self> {
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let state = Arc::new(RwLock::new(BridgeSnapshot::default()));
        let logs = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_LOGS)));
        let sim_shared = Arc::new(Mutex::new(SimulatorShared::default()));
        let default_dir = dirs::picture_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("DS100");

        let ctrl = Arc::new(Self {
            tx,
            state: Arc::clone(&state),
            logs: Arc::clone(&logs),
            sim_shared: Arc::clone(&sim_shared),
            default_screenshot_dir: RwLock::new(default_dir),
        });

        let ctrl_worker = Arc::clone(&ctrl);
        thread::Builder::new()
            .name("ds100-device-worker".into())
            .spawn(move || ctrl_worker.worker_loop(rx))
            .expect("spawn ds100 worker thread");

        ctrl
    }

    pub fn snapshot(&self) -> BridgeSnapshot {
        self.state.read().unwrap().clone()
    }

    pub fn screenshot_dir(&self) -> PathBuf {
        self.default_screenshot_dir.read().unwrap().clone()
    }

    pub fn set_screenshot_dir(&self, dir: PathBuf) {
        *self.default_screenshot_dir.write().unwrap() = dir;
    }

    pub fn push_log(&self, source: &str, message: impl Into<String>, ok: bool) {
        let entry = ActivityEntry {
            timestamp: Local::now().format("%H:%M:%S").to_string(),
            source: source.to_string(),
            message: message.into(),
            ok,
        };
        let mut q = self.logs.lock().unwrap();
        if q.len() == MAX_LOGS {
            q.pop_front();
        }
        q.push_back(entry);
        let list: Vec<ActivityEntry> = q.iter().cloned().collect();
        drop(q);
        self.state.write().unwrap().logs = list;
    }

    pub fn logs(&self) -> Vec<ActivityEntry> {
        self.logs.lock().unwrap().iter().cloned().collect()
    }

    pub fn clear_logs(&self) {
        self.logs.lock().unwrap().clear();
        self.state.write().unwrap().logs.clear();
    }

    pub async fn connect(
        &self,
        mode: &str,
        drive: Option<String>,
        source: &str,
    ) -> Result<ConnectOutcome, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(WorkerCmd::Connect {
                mode: mode.to_string(),
                drive,
                source: source.to_string(),
                reply,
            })
            .map_err(|_| "Device worker exited.".to_string())?;
        rx.await.map_err(|_| "Worker dropped reply.".to_string())?
    }

    pub async fn disconnect(&self, source: &str) {
        let (reply, rx) = oneshot::channel();
        if self
            .tx
            .send(WorkerCmd::Disconnect {
                source: source.to_string(),
                reply,
            })
            .is_ok()
        {
            let _ = rx.await;
        }
    }

    pub async fn set_streaming(&self, streaming: bool) -> bool {
        let (reply, rx) = oneshot::channel();
        if self
            .tx
            .send(WorkerCmd::SetStreaming { streaming, reply })
            .is_ok()
        {
            rx.await.unwrap_or(streaming)
        } else {
            streaming
        }
    }

    pub async fn execute_action(
        &self,
        action: QuickActionId,
        repeat: u32,
        source: &str,
    ) -> Result<(), String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(WorkerCmd::Action {
                action,
                repeat,
                source: source.to_string(),
                reply,
            })
            .map_err(|_| "Device worker exited.".to_string())?;
        rx.await.map_err(|_| "Worker dropped reply.".to_string())?
    }

    pub async fn send_input_steps(
        &self,
        steps: Vec<InputStepReq>,
        source: &str,
    ) -> Result<(), String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(WorkerCmd::InputSteps {
                steps,
                source: source.to_string(),
                reply,
            })
            .map_err(|_| "Device worker exited.".to_string())?;
        rx.await.map_err(|_| "Worker dropped reply.".to_string())?
    }

    pub async fn set_run(&self, running: bool, source: &str) -> Result<(), String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(WorkerCmd::SetRun {
                running,
                source: source.to_string(),
                reply,
            })
            .map_err(|_| "Device worker exited.".to_string())?;
        rx.await.map_err(|_| "Worker dropped reply.".to_string())?
    }

    pub async fn capture_screenshot(
        &self,
        out_path: Option<PathBuf>,
        scale: u32,
        source: &str,
    ) -> Result<ScreenshotResult, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(WorkerCmd::CaptureFrame { reply })
            .map_err(|_| "Device worker exited.".to_string())?;
        let (pixels, frame_id, screen_mode) = rx
            .await
            .map_err(|_| "Worker dropped reply.".to_string())??;

        let path = out_path.unwrap_or_else(|| {
            let dir = self.screenshot_dir();
            let stamp = Local::now().format("%Y%m%d_%H%M%S_%3f");
            dir.join(format!("ds100_{stamp}.png"))
        });
        let scale = scale.clamp(1, 4);
        save_rgb565_png(&pixels, SCREEN_WIDTH, SCREEN_HEIGHT, &path, scale)
            .map_err(|e| e.to_string())?;
        let trace_summary = extract_screen_trace_summary(&pixels);
        let path_str = path.to_string_lossy().into_owned();
        self.push_log(source, format!("截屏已保存: {path_str}"), true);

        Ok(ScreenshotResult {
            path: path_str,
            width: SCREEN_WIDTH * scale as usize,
            height: SCREEN_HEIGHT * scale as usize,
            scale,
            frame_id,
            screen_mode,
            trace_summary,
        })
    }

    pub async fn capture_png_bytes(&self, scale: u32) -> Result<Vec<u8>, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(WorkerCmd::CaptureFrame { reply })
            .map_err(|_| "Device worker exited.".to_string())?;
        let (pixels, _, _) = rx
            .await
            .map_err(|_| "Worker dropped reply.".to_string())??;

        let rgba = ds100_core::rgb565_to_rgba(&pixels);
        let img = image::ImageBuffer::<image::Rgba<u8>, Vec<u8>>::from_raw(
            SCREEN_WIDTH as u32,
            SCREEN_HEIGHT as u32,
            rgba,
        )
        .ok_or_else(|| "Failed to build PNG buffer.".to_string())?;
        let scale = scale.clamp(1, 4);
        let mut cursor = std::io::Cursor::new(Vec::new());
        if scale == 1 {
            img.write_to(&mut cursor, image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
        } else {
            let resized = image::imageops::resize(
                &img,
                SCREEN_WIDTH as u32 * scale,
                SCREEN_HEIGHT as u32 * scale,
                image::imageops::FilterType::Nearest,
            );
            resized
                .write_to(&mut cursor, image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
        }
        Ok(cursor.into_inner())
    }

    pub async fn read_waveform(
        &self,
        count: u16,
        mask: u16,
        source: &str,
    ) -> Result<WaveformResponse, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(WorkerCmd::ReadWaveform {
                count,
                mask,
                source: source.to_string(),
                reply,
            })
            .map_err(|_| "Device worker exited.".to_string())?;
        rx.await.map_err(|_| "Worker dropped reply.".to_string())?
    }

    pub async fn set_sim_signal(
        &self,
        channel: u8,
        config: SignalConfig,
        source: &str,
    ) -> Result<SimulatorStateSnapshot, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(WorkerCmd::SetSimSignal {
                channel,
                config,
                source: source.to_string(),
                reply,
            })
            .map_err(|_| "Device worker exited.".to_string())?;
        rx.await.map_err(|_| "Worker dropped reply.".to_string())?
    }

    pub fn start_motion_bg(&self, action: QuickActionId, stop_flag: Arc<AtomicBool>, source: &str) {
        let (reply, _rx) = oneshot::channel();
        let _ = self.tx.send(WorkerCmd::StartMotion {
            action,
            stop_flag,
            source: source.to_string(),
            reply,
        });
    }

    pub async fn scope_control(
        &self,
        action: u16,
        a: u16,
        b: u16,
        c: u16,
        source: &str,
    ) -> Result<ScopeState, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(WorkerCmd::ScopeControl {
                action,
                a,
                b,
                c,
                source: source.to_string(),
                reply,
            })
            .map_err(|_| "Device worker exited.".to_string())?;
        rx.await.map_err(|_| "Worker dropped reply.".to_string())?
    }

    pub async fn get_scope_state(&self, source: &str) -> Result<ScopeState, String> {
        self.scope_control(ctrl_action::GET_STATE, 0, 0, 0, source)
            .await
    }

    pub async fn set_scope_param(
        &self,
        param: &str,
        ch: Option<u8>,
        value: &str,
        source: &str,
    ) -> Result<ScopeState, String> {
        let key = param.trim().to_ascii_lowercase().replace('-', "_");
        let ch_id = ch.unwrap_or(1);
        if !(ch_id == 1 || ch_id == 2) {
            return Err("Channel must be 1 (CH A) or 2 (CH B).".into());
        }
        let val_l = value.trim().to_ascii_lowercase();
        let parse_bool = || -> Result<u16, String> {
            match val_l.as_str() {
                "1" | "true" | "on" | "yes" | "dc" | "enable" => Ok(1),
                "0" | "false" | "off" | "no" | "ac" | "disable" => Ok(0),
                _ => Err(format!("Invalid boolean/toggle value: {value}")),
            }
        };
        let parse_i16 = || -> Result<i16, String> {
            value
                .trim()
                .parse::<i16>()
                .or_else(|_| value.trim().parse::<f64>().map(|v| v.round() as i16))
                .map_err(|_| format!("Invalid integer value: {value}"))
        };
        let parse_u16 = || -> Result<u16, String> {
            value
                .trim()
                .parse::<u16>()
                .or_else(|_| value.trim().parse::<f64>().map(|v| v.round().clamp(0.0, 65535.0) as u16))
                .map_err(|_| format!("Invalid unsigned value: {value}"))
        };

        let (action, a, b, c): (u16, u16, u16, u16) = match key.as_str() {
            "timebase_ui" | "timebase" | "tb" => (ctrl_action::SET_TIMEBASE_UI, parse_i16()? as u16, 0, 0),
            "ch_enable" | "channel_enable" | "enable" => {
                (ctrl_action::SET_CHANNEL_ENABLE, ch_id as u16, parse_bool()?, 0)
            }
            "vdiv" | "scale" | "gain" => (ctrl_action::SET_VDIV, ch_id as u16, parse_i16()? as u16, 0),
            "coupling" => {
                let dc = match val_l.as_str() {
                    "dc" | "1" | "true" => 1u16,
                    "ac" | "0" | "false" => 0u16,
                    _ => return Err(format!("Expected ac/dc for coupling, got {value}")),
                };
                (ctrl_action::SET_COUPLING, ch_id as u16, dc, 0)
            }
            "probe" => {
                let idx: i8 = match val_l.as_str() {
                    "1x" | "1" | "0" => 0,
                    "10x" | "10" | "3" => 3,
                    "100x" | "100" | "6" => 6,
                    _ => value
                        .trim()
                        .parse::<i8>()
                        .map_err(|_| format!("Expected 1x/10x/100x for probe, got {value}"))?,
                };
                (ctrl_action::SET_PROBE, ch_id as u16, idx as i16 as u16, 0)
            }
            "offset" | "v_offset" => (ctrl_action::SET_OFFSET, ch_id as u16, parse_i16()? as u16, 0),
            "invert" => (ctrl_action::SET_INVERT, ch_id as u16, parse_bool()?, 0),
            "trigger_mode" | "trig_mode" => {
                let mode = match val_l.as_str() {
                    "auto" | "0" => 0u16,
                    "norm" | "normal" | "1" => 1u16,
                    "sing" | "single" | "2" => 2u16,
                    _ => return Err(format!("Expected auto/normal/single, got {value}")),
                };
                (ctrl_action::SET_TRIGGER_MODE, mode, 0, 0)
            }
            "trigger_edge" | "trig_edge" | "edge" => {
                let edge = match val_l.as_str() {
                    "rise" | "rising" | "up" | "+" | "1" => 1u16,
                    "fall" | "falling" | "down" | "-" | "2" => 2u16,
                    _ => return Err(format!("Expected rising/falling, got {value}")),
                };
                (ctrl_action::SET_TRIGGER_EDGE, edge, 0, 0)
            }
            "trigger_source" | "trig_source" | "trigger_ch" => {
                let src = match val_l.as_str() {
                    "a" | "cha" | "ch1" | "1" => 1u16,
                    "b" | "chb" | "ch2" | "2" => 2u16,
                    _ => return Err(format!("Expected 1/2/cha/chb, got {value}")),
                };
                (ctrl_action::SET_TRIGGER_SRC_LEVEL, src, 0, 1)
            }
            "trigger_level" | "trig_level" => {
                let src = match ch {
                    Some(x) => x as u16,
                    None => self
                        .snapshot()
                        .scope_state
                        .map(|s| s.trigger_source.clamp(1, 2) as u16)
                        .unwrap_or(1),
                };
                (
                    ctrl_action::SET_TRIGGER_SRC_LEVEL,
                    src,
                    parse_i16()? as u16,
                    0,
                )
            }
            "max_speed" => (ctrl_action::SET_MAX_SPEED, parse_bool()?, 0, 0),
            "timebase_mode" | "tb_mode" => {
                let m = match val_l.as_str() {
                    "yt" | "y-t" | "normal" | "0" => 0u16,
                    "zoom" | "1" => 1u16,
                    "roll" | "xy" | "2" => 2u16,
                    _ => parse_u16()?,
                };
                (ctrl_action::SET_TIMEBASE_MODE, m, 0, 0)
            }
            "gen_wave" | "wave" => {
                let w = parse_gen_wave_str(&val_l)?;
                (ctrl_action::SET_GEN_WAVE, w as u16, 0, 0)
            }
            "gen_freq" | "freq" => {
                let hz = value
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| format!("Invalid frequency Hz: {value}"))?
                    .round()
                    .clamp(1.0, 20_000_000.0) as u32;
                (
                    ctrl_action::SET_GEN_FREQ,
                    (hz & 0xFFFF) as u16,
                    (hz >> 16) as u16,
                    0,
                )
            }
            "gen_duty" | "duty" => {
                let pct = value
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| format!("Invalid duty percent: {value}"))?
                    .clamp(1.0, 99.0);
                (ctrl_action::SET_GEN_DUTY, (pct * 100.0).round() as u16, 0, 0)
            }
            "gen_amp" | "amp" => {
                let v = value
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| format!("Invalid amplitude (V): {value}"))?
                    .clamp(0.1, 3.0);
                (ctrl_action::SET_GEN_AMP, (v * 1000.0).round() as u16, 0, 0)
            }
            "lang" | "language" => {
                let l = match val_l.as_str() {
                    "zh" | "zh-cn" | "cn" | "sc" | "0" => 0u16,
                    "zh-tw" | "tw" | "tc" | "1" => 1u16,
                    "en" | "english" | "2" => 2u16,
                    _ => return Err(format!("Expected zh/zh-tw/en, got {value}")),
                };
                (ctrl_action::SET_LANG, l, 0, 0)
            }
            "persistence" | "persist" => {
                let p = match val_l.as_str() {
                    "off" | "0" => 0u16,
                    "short" | "1" => 1u16,
                    "long" | "2" => 2u16,
                    _ => parse_u16()?,
                };
                (ctrl_action::SET_PERSISTENCE, p, 0, 0)
            }
            "math_mode" | "math" => {
                let m = match val_l.as_str() {
                    "off" | "none" | "0" => 0u16,
                    "a+b" | "add" | "1" => 1u16,
                    "a-b" | "sub" | "2" => 2u16,
                    "a*b" | "mul" | "3" => 3u16,
                    "a/b" | "div" | "4" => 4u16,
                    "fft" | "5" => 5u16,
                    _ => parse_u16()?,
                };
                (ctrl_action::SET_MATH_MODE, m, 0, 0)
            }
            "backlight" | "brightness" => {
                let pct = parse_u16()?.clamp(10, 100);
                (ctrl_action::SET_BACKLIGHT, pct, 0, 0)
            }
            _ => return Err(format!("Unsupported control parameter: {param}")),
        };
        self.scope_control(action, a, b, c, source).await
    }

    pub async fn set_siggen(
        &self,
        wave: Option<u8>,
        freq_hz: Option<u32>,
        amp_v: Option<f32>,
        duty_pct: Option<f32>,
        source: &str,
    ) -> Result<ScopeState, String> {
        let mut latest = None;
        if let Some(w) = wave {
            latest = Some(
                self.scope_control(ctrl_action::SET_GEN_WAVE, w.min(4) as u16, 0, 0, source)
                    .await?,
            );
        }
        if let Some(hz) = freq_hz {
            latest = Some(
                self.scope_control(
                    ctrl_action::SET_GEN_FREQ,
                    (hz & 0xFFFF) as u16,
                    (hz >> 16) as u16,
                    0,
                    source,
                )
                .await?,
            );
        }
        if let Some(duty) = duty_pct {
            let x100 = (duty.clamp(1.0, 99.0) * 100.0).round() as u16;
            latest = Some(
                self.scope_control(ctrl_action::SET_GEN_DUTY, x100, 0, 0, source)
                    .await?,
            );
        }
        if let Some(amp) = amp_v {
            let mv = (amp.clamp(0.1, 3.0) * 1000.0).round() as u16;
            latest = Some(
                self.scope_control(ctrl_action::SET_GEN_AMP, mv, 0, 0, source)
                    .await?,
            );
        }
        match latest {
            Some(st) => Ok(st),
            None => self.get_scope_state(source).await,
        }
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(WorkerCmd::Shutdown);
    }

    fn worker_loop(&self, rx: mpsc::Receiver<WorkerCmd>) {
        let mut client: Option<Client<Box<dyn Transport>>> = None;
        let mut current_mode = "disconnected".to_string();
        let mut current_drive: Option<String> = None;
        let mut current_info: Option<DeviceInfo> = None;
        let mut streaming = true;
        let mut frame_id = 0u64;
        let mut fps_window_start = Instant::now();
        let mut fps_frames = 0u32;
        let mut current_fps = 0.0f64;

        let sync_state = |ctrl: &BridgeController,
                          client: &Option<Client<Box<dyn Transport>>>,
                          mode: &str,
                          drive: &Option<String>,
                          info: &Option<DeviceInfo>,
                          streaming: bool,
                          frame_id: u64,
                          fps: f64,
                          last_err: Option<String>| {
            let mut g = ctrl.state.write().unwrap();
            g.connected = client.is_some();
            g.mode = mode.to_string();
            g.drive = drive.clone();
            g.device_info = info.clone();
            g.streaming = streaming;
            g.frame_id = frame_id;
            g.fps = fps;
            g.screen_mode = client
                .as_ref()
                .map(|c| c.screen_mode.clone())
                .unwrap_or_else(|| "none".to_string());
            if let Some(err) = last_err {
                g.last_error = Some(err);
            }
            g.diagnostics = client.as_ref().map(|c| c.diagnostics.snapshot());
            g.sim_state = if mode == "simulator" {
                Some(ctrl.sim_shared.lock().unwrap().snapshot())
            } else {
                None
            };
            if client.is_none() {
                g.scope_state = None;
            }
        };

        let publish_frame = |ctrl: &BridgeController,
                             pixels: Arc<Vec<u16>>,
                             frame_id: &mut u64,
                             fps_start: &mut Instant,
                             fps_frames: &mut u32,
                             current_fps: &mut f64,
                             screen_mode: &str| {
            *frame_id += 1;
            *fps_frames += 1;
            let elapsed = fps_start.elapsed().as_secs_f64();
            if elapsed >= 0.5 {
                *current_fps = *fps_frames as f64 / elapsed;
                *fps_frames = 0;
                *fps_start = Instant::now();
            }
            let mut g = ctrl.state.write().unwrap();
            g.frame_pixels = Some(pixels);
            g.frame_id = *frame_id;
            g.fps = *current_fps;
            g.screen_mode = screen_mode.to_string();
            g.last_error = None;
        };

        let drop_on_transport_error = |client: &mut Option<Client<Box<dyn Transport>>>,
                                       mode: &mut String,
                                       drive: &mut Option<String>,
                                       info: &mut Option<DeviceInfo>,
                                       streaming: &mut bool,
                                       fps: &mut f64,
                                       err_msg: &str| {
            if let Some(mut c) = client.take() {
                c.close();
            }
            *mode = "disconnected".to_string();
            *drive = None;
            *info = None;
            *streaming = true;
            *fps = 0.0;
            {
                let mut g = self.state.write().unwrap();
                g.frame_pixels = None;
                g.scope_state = None;
            }
            self.push_log(
                "usb",
                format!("设备通信中断，已自动释放句柄（重插 USB 后即可重新连接）: {err_msg}"),
                false,
            );
        };

        loop {
            let timeout = if client.is_some() && streaming {
                Duration::from_millis(1)
            } else {
                Duration::from_millis(40)
            };

            match rx.recv_timeout(timeout) {
                Ok(cmd) => match cmd {
                    WorkerCmd::Shutdown => {
                        if let Some(mut c) = client.take() {
                            c.close();
                        }
                        break;
                    }
                    WorkerCmd::Connect {
                        mode,
                        drive,
                        source,
                        reply,
                    } => {
                        if let Some(mut c) = client.take() {
                            c.close();
                        }
                        self.state.write().unwrap().frame_pixels = None;
                        let res = self.open_client(&mode, drive.as_deref());
                        match res {
                            Ok((mut new_client, actual_mode, actual_drive)) => {
                                match new_client.info() {
                                    Ok(info) => {
                                        current_mode = actual_mode.clone();
                                        current_drive = actual_drive.clone();
                                        current_info = Some(info.clone());
                                        streaming = true;
                                        let init_scope_state = if info
                                            .capabilities
                                            .iter()
                                            .any(|x| x == "control")
                                        {
                                            new_client.scope_state().ok()
                                        } else {
                                            None
                                        };
                                        self.state.write().unwrap().scope_state = init_scope_state;
                                        // Return connect outcome immediately; the streaming loop grabs the initial baseline frame right after.
                                        client = Some(new_client);
                                        self.push_log(
                                            &source,
                                            format!(
                                                "已连接 ({actual_mode}{})",
                                                actual_drive
                                                    .as_ref()
                                                    .map(|d| format!(" {d}"))
                                                    .unwrap_or_default()
                                            ),
                                            true,
                                        );
                                        sync_state(
                                            self,
                                            &client,
                                            &current_mode,
                                            &current_drive,
                                            &current_info,
                                            streaming,
                                            frame_id,
                                            current_fps,
                                            None,
                                        );
                                        let _ = reply.send(Ok(ConnectOutcome {
                                            mode: actual_mode,
                                            drive: actual_drive,
                                            device_info: info,
                                        }));
                                    }
                                    Err(e) => {
                                        new_client.close();
                                        let msg = e.to_string();
                                        self.push_log(&source, format!("连接握手失败: {msg}"), false);
                                        current_mode = "disconnected".into();
                                        current_drive = None;
                                        current_info = None;
                                        sync_state(
                                            self,
                                            &client,
                                            &current_mode,
                                            &current_drive,
                                            &current_info,
                                            streaming,
                                            frame_id,
                                            current_fps,
                                            Some(msg.clone()),
                                        );
                                        let _ = reply.send(Err(msg));
                                    }
                                }
                            }
                            Err(msg) => {
                                self.push_log(&source, format!("连接失败: {msg}"), false);
                                current_mode = "disconnected".into();
                                current_drive = None;
                                current_info = None;
                                sync_state(
                                    self,
                                    &client,
                                    &current_mode,
                                    &current_drive,
                                    &current_info,
                                    streaming,
                                    frame_id,
                                    current_fps,
                                    Some(msg.clone()),
                                );
                                let _ = reply.send(Err(msg));
                            }
                        }
                    }
                    WorkerCmd::Disconnect { source, reply } => {
                        if let Some(mut c) = client.take() {
                            c.close();
                        }
                        current_mode = "disconnected".into();
                        current_drive = None;
                        current_info = None;
                        current_fps = 0.0;
                        self.state.write().unwrap().frame_pixels = None;
                        self.push_log(&source, "已断开设备连接", true);
                        sync_state(
                            self,
                            &client,
                            &current_mode,
                            &current_drive,
                            &current_info,
                            streaming,
                            frame_id,
                            current_fps,
                            None,
                        );
                        let _ = reply.send(());
                    }
                    WorkerCmd::SetStreaming {
                        streaming: s,
                        reply,
                    } => {
                        streaming = s;
                        sync_state(
                            self,
                            &client,
                            &current_mode,
                            &current_drive,
                            &current_info,
                            streaming,
                            frame_id,
                            current_fps,
                            None,
                        );
                        let _ = reply.send(streaming);
                    }
                    WorkerCmd::Action {
                        action,
                        repeat,
                        source,
                        reply,
                    } => {
                        let mut transport_err = None;
                        let res = if let Some(c) = client.as_mut() {
                            match execute_action(c, action, repeat, &|| false) {
                                Ok(()) => {
                                    if let Ok(Some(px)) = c.screen(&|| false) {
                                        publish_frame(
                                            self,
                                            Arc::new(px),
                                            &mut frame_id,
                                            &mut fps_window_start,
                                            &mut fps_frames,
                                            &mut current_fps,
                                            &c.screen_mode,
                                        );
                                    }
                                    Ok(())
                                }
                                Err(e) => {
                                    let msg = e.to_string();
                                    if matches!(e, ProtocolError::Transport(_)) {
                                        transport_err = Some(msg.clone());
                                    }
                                    Err(msg)
                                }
                            }
                        } else {
                            Err("No DS100 device or simulator is connected.".into())
                        };
                        match &res {
                            Ok(()) => self.push_log(
                                &source,
                                format!("执行快捷动作 {} ×{}", action.as_str(), repeat.max(1)),
                                true,
                            ),
                            Err(e) => self.push_log(
                                &source,
                                format!("动作 {} 失败: {e}", action.as_str()),
                                false,
                            ),
                        }
                        if let Some(msg) = transport_err {
                            drop_on_transport_error(
                                &mut client,
                                &mut current_mode,
                                &mut current_drive,
                                &mut current_info,
                                &mut streaming,
                                &mut current_fps,
                                &msg,
                            );
                        }
                        sync_state(
                            self,
                            &client,
                            &current_mode,
                            &current_drive,
                            &current_info,
                            streaming,
                            frame_id,
                            current_fps,
                            res.as_ref().err().cloned(),
                        );
                        let _ = reply.send(res);
                    }
                    WorkerCmd::InputSteps {
                        steps,
                        source,
                        reply,
                    } => {
                        let mut transport_err = None;
                        let res = if let Some(c) = client.as_mut() {
                            let mut active = 0u8;
                            let r = (|| -> Result<(), ProtocolError> {
                                for step in &steps {
                                    let mask = keys_to_mask(&step.keys)
                                        .map_err(ProtocolError::Protocol)?;
                                    active = mask;
                                    c.queue_input(mask, step.wheel1, step.wheel2)?;
                                    c.deliver_inputs(&|| false)?;
                                    c.input_pause(Duration::from_millis(step.hold_ms.min(2000)))?;
                                }
                                if active != 0 {
                                    c.queue_input(0, 0, 0)?;
                                    c.deliver_inputs(&|| false)?;
                                }
                                Ok(())
                            })();
                            if active != 0 && r.is_err() {
                                let _ = c.queue_input(0, 0, 0);
                                let _ = c.flush_inputs();
                            }
                            match r {
                                Ok(()) => {
                                    if let Ok(Some(px)) = c.screen(&|| false) {
                                        publish_frame(
                                            self,
                                            Arc::new(px),
                                            &mut frame_id,
                                            &mut fps_window_start,
                                            &mut fps_frames,
                                            &mut current_fps,
                                            &c.screen_mode,
                                        );
                                    }
                                    Ok(())
                                }
                                Err(e) => {
                                    let msg = e.to_string();
                                    if matches!(e, ProtocolError::Transport(_)) {
                                        transport_err = Some(msg.clone());
                                    }
                                    Err(msg)
                                }
                            }
                        } else {
                            Err("No DS100 device or simulator is connected.".into())
                        };
                        match &res {
                            Ok(()) => self.push_log(
                                &source,
                                format!("发送输入序列 ({} 步)", steps.len()),
                                true,
                            ),
                            Err(e) => self.push_log(&source, format!("输入失败: {e}"), false),
                        }
                        if let Some(msg) = transport_err {
                            drop_on_transport_error(
                                &mut client,
                                &mut current_mode,
                                &mut current_drive,
                                &mut current_info,
                                &mut streaming,
                                &mut current_fps,
                                &msg,
                            );
                        }
                        sync_state(
                            self,
                            &client,
                            &current_mode,
                            &current_drive,
                            &current_info,
                            streaming,
                            frame_id,
                            current_fps,
                            res.as_ref().err().cloned(),
                        );
                        let _ = reply.send(res);
                    }
                    WorkerCmd::SetRun {
                        running,
                        source,
                        reply,
                    } => {
                        let mut transport_err = None;
                        let res = if let Some(c) = client.as_mut() {
                            c.set_run(running).map_err(|e| {
                                let msg = e.to_string();
                                if matches!(e, ProtocolError::Transport(_)) {
                                    transport_err = Some(msg.clone());
                                }
                                msg
                            })
                        } else {
                            Err("No DS100 device or simulator is connected.".into())
                        };
                        self.push_log(
                            &source,
                            format!("设置运行状态: {running}"),
                            res.is_ok(),
                        );
                        if let Some(msg) = transport_err {
                            drop_on_transport_error(
                                &mut client,
                                &mut current_mode,
                                &mut current_drive,
                                &mut current_info,
                                &mut streaming,
                                &mut current_fps,
                                &msg,
                            );
                        }
                        sync_state(
                            self,
                            &client,
                            &current_mode,
                            &current_drive,
                            &current_info,
                            streaming,
                            frame_id,
                            current_fps,
                            res.as_ref().err().cloned(),
                        );
                        let _ = reply.send(res);
                    }
                    WorkerCmd::CaptureFrame { reply } => {
                        let mut transport_err = None;
                        let res = if let Some(c) = client.as_mut() {
                            match c.screen(&|| false) {
                                Ok(Some(px)) => {
                                    let px = Arc::new(px);
                                    publish_frame(
                                        self,
                                        Arc::clone(&px),
                                        &mut frame_id,
                                        &mut fps_window_start,
                                        &mut fps_frames,
                                        &mut current_fps,
                                        &c.screen_mode,
                                    );
                                    Ok((px, frame_id, c.screen_mode.clone()))
                                }
                                Ok(None) => {
                                    let existing = self.state.read().unwrap().frame_pixels.clone();
                                    match existing {
                                        Some(px) => Ok((px, frame_id, c.screen_mode.clone())),
                                        None => Err("No screen frame available yet.".into()),
                                    }
                                }
                                Err(e) => {
                                    let msg = e.to_string();
                                    if matches!(e, ProtocolError::Transport(_)) {
                                        transport_err = Some(msg.clone());
                                    }
                                    Err(msg)
                                }
                            }
                        } else {
                            Err("No DS100 device or simulator is connected.".into())
                        };
                        if let Some(msg) = transport_err {
                            drop_on_transport_error(
                                &mut client,
                                &mut current_mode,
                                &mut current_drive,
                                &mut current_info,
                                &mut streaming,
                                &mut current_fps,
                                &msg,
                            );
                            sync_state(
                                self,
                                &client,
                                &current_mode,
                                &current_drive,
                                &current_info,
                                streaming,
                                frame_id,
                                current_fps,
                                res.as_ref().err().cloned(),
                            );
                        }
                        let _ = reply.send(res);
                    }
                    WorkerCmd::ReadWaveform {
                        count,
                        mask,
                        source,
                        reply,
                    } => {
                        let mut transport_err = None;
                        let res = if let Some(c) = client.as_mut() {
                            let supported = current_info
                                .as_ref()
                                .is_some_and(|i| i.capabilities.iter().any(|x| x == "waveform"));
                            if !supported {
                                let trace = self
                                    .state
                                    .read()
                                    .unwrap()
                                    .frame_pixels
                                    .as_deref()
                                    .map(|v| extract_screen_trace_summary(v.as_slice()));
                                Ok(WaveformResponse {
                                    supported: false,
                                    reason: Some(
                                        "Connected firmware does not declare native `waveform` capability (e.g. rle7 streams display only). Use /inspect screenshot + screen trace summary, or analyze exported CSV."
                                            .into(),
                                    ),
                                    analysis: None,
                                    raw: None,
                                    trace_summary: trace,
                                })
                            } else {
                                match c.waveform(count.clamp(1, 4096), mask.clamp(1, 3)) {
                                    Ok(wave) => {
                                        let sr = 1.0 / wave.dt_s;
                                        let analysis =
                                            analyze_waveform(&wave.time_s, &wave.channels, sr);
                                        let trace = self
                                            .state
                                            .read()
                                            .unwrap()
                                            .frame_pixels
                                            .as_deref()
                                            .map(|v| extract_screen_trace_summary(v.as_slice()));
                                        Ok(WaveformResponse {
                                            supported: true,
                                            reason: None,
                                            analysis: Some(analysis),
                                            raw: Some(wave),
                                            trace_summary: trace,
                                        })
                                    }
                                    Err(e) => {
                                        let msg = e.to_string();
                                        if matches!(e, ProtocolError::Transport(_)) {
                                            transport_err = Some(msg.clone());
                                        }
                                        Err(msg)
                                    }
                                }
                            }
                        } else {
                            Err("No DS100 device or simulator is connected.".into())
                        };
                        self.push_log(&source, "读取实时波形与 DSP 测量", res.is_ok());
                        if let Some(msg) = transport_err {
                            drop_on_transport_error(
                                &mut client,
                                &mut current_mode,
                                &mut current_drive,
                                &mut current_info,
                                &mut streaming,
                                &mut current_fps,
                                &msg,
                            );
                        }
                        sync_state(
                            self,
                            &client,
                            &current_mode,
                            &current_drive,
                            &current_info,
                            streaming,
                            frame_id,
                            current_fps,
                            res.as_ref().err().cloned(),
                        );
                        let _ = reply.send(res);
                    }
                    WorkerCmd::SetSimSignal {
                        channel,
                        config,
                        source,
                        reply,
                    } => {
                        if channel > 1 {
                            let _ = reply.send(Err("Channel must be 0 (CH A) or 1 (CH B).".into()));
                        } else {
                            let snap = {
                                let mut g = self.sim_shared.lock().unwrap();
                                g.signals[channel as usize] = config;
                                g.snapshot()
                            };
                            if current_mode == "simulator" {
                                if let Some(c) = client.as_mut() {
                                    if let Ok(Some(px)) = c.screen(&|| false) {
                                        publish_frame(
                                            self,
                                            Arc::new(px),
                                            &mut frame_id,
                                            &mut fps_window_start,
                                            &mut fps_frames,
                                            &mut current_fps,
                                            &c.screen_mode,
                                        );
                                    }
                                }
                            }
                            self.push_log(
                                &source,
                                format!("更新仿真通道 CH{} 信号参数", if channel == 0 { "A" } else { "B" }),
                                true,
                            );
                            sync_state(
                                self,
                                &client,
                                &current_mode,
                                &current_drive,
                                &current_info,
                                streaming,
                                frame_id,
                                current_fps,
                                None,
                            );
                            let _ = reply.send(Ok(snap));
                        }
                    }
                    WorkerCmd::StartMotion {
                        action,
                        stop_flag,
                        source,
                        reply,
                    } => {
                        let mut transport_err = None;
                        let res = if let Some(c) = client.as_mut() {
                            execute_motion(c, action, &stop_flag, &|| false).map_err(|e| {
                                let msg = e.to_string();
                                if matches!(e, ProtocolError::Transport(_)) {
                                    transport_err = Some(msg.clone());
                                }
                                msg
                            })
                        } else {
                            Err("No device connected.".into())
                        };
                        self.push_log(
                            &source,
                            format!("连续移动 {}", action.as_str()),
                            res.is_ok(),
                        );
                        if let Some(msg) = transport_err {
                            drop_on_transport_error(
                                &mut client,
                                &mut current_mode,
                                &mut current_drive,
                                &mut current_info,
                                &mut streaming,
                                &mut current_fps,
                                &msg,
                            );
                        }
                        sync_state(
                            self,
                            &client,
                            &current_mode,
                            &current_drive,
                            &current_info,
                            streaming,
                            frame_id,
                            current_fps,
                            res.as_ref().err().cloned(),
                        );
                        let _ = reply.send(res);
                    }
                    WorkerCmd::ScopeControl {
                        action,
                        a,
                        b,
                        c,
                        source,
                        reply,
                    } => {
                        let mut transport_err = None;
                        let res = if let Some(c_dev) = client.as_mut() {
                            let supported = current_info
                                .as_ref()
                                .is_some_and(|i| i.capabilities.iter().any(|x| x == "control"));
                            if !supported {
                                Err("Connected firmware does not declare `control` capability."
                                    .into())
                            } else {
                                c_dev.scope_control(action, a, b, c).map_err(|e| {
                                    let msg = e.to_string();
                                    if matches!(e, ProtocolError::Transport(_)) {
                                        transport_err = Some(msg.clone());
                                    }
                                    msg
                                })
                            }
                        } else {
                            Err("No DS100 device or simulator is connected.".into())
                        };
                        if let Ok(st) = &res {
                            self.state.write().unwrap().scope_state = Some(st.clone());
                        }
                        if action != ctrl_action::GET_STATE {
                            self.push_log(
                                &source,
                                format!("直接控制指令 action={action} ({a},{b},{c})"),
                                res.is_ok(),
                            );
                        }
                        if let Some(msg) = transport_err {
                            drop_on_transport_error(
                                &mut client,
                                &mut current_mode,
                                &mut current_drive,
                                &mut current_info,
                                &mut streaming,
                                &mut current_fps,
                                &msg,
                            );
                        }
                        sync_state(
                            self,
                            &client,
                            &current_mode,
                            &current_drive,
                            &current_info,
                            streaming,
                            frame_id,
                            current_fps,
                            res.as_ref().err().cloned(),
                        );
                        let _ = reply.send(res);
                    }
                    #[cfg(test)]
                    WorkerCmd::ConnectTest { transport, reply } => {
                        if let Some(mut c) = client.take() {
                            c.close();
                        }
                        let mut c = Client::new(transport);
                        let res = match c.info() {
                            Ok(info) => {
                                current_mode = "usb".to_string();
                                current_drive = Some("E:".to_string());
                                current_info = Some(info);
                                streaming = true;
                                client = Some(c);
                                sync_state(
                                    self,
                                    &client,
                                    &current_mode,
                                    &current_drive,
                                    &current_info,
                                    streaming,
                                    frame_id,
                                    current_fps,
                                    None,
                                );
                                Ok(())
                            }
                            Err(e) => Err(e.to_string()),
                        };
                        let _ = reply.send(res);
                    }
                },
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if streaming {
                        if let Some(c) = client.as_mut() {
                            match c.screen(&|| false) {
                                Ok(Some(px)) => {
                                    publish_frame(
                                        self,
                                        Arc::new(px),
                                        &mut frame_id,
                                        &mut fps_window_start,
                                        &mut fps_frames,
                                        &mut current_fps,
                                        &c.screen_mode,
                                    );
                                    sync_state(
                                        self,
                                        &client,
                                        &current_mode,
                                        &current_drive,
                                        &current_info,
                                        streaming,
                                        frame_id,
                                        current_fps,
                                        None,
                                    );
                                }
                                Ok(None) => {}
                                Err(e) => {
                                    let msg = e.to_string();
                                    if matches!(e, ProtocolError::Transport(_)) {
                                        drop_on_transport_error(
                                            &mut client,
                                            &mut current_mode,
                                            &mut current_drive,
                                            &mut current_info,
                                            &mut streaming,
                                            &mut current_fps,
                                            &msg,
                                        );
                                    } else {
                                        streaming = false;
                                        self.push_log(
                                            "stream",
                                            format!("实时流中断: {msg}"),
                                            false,
                                        );
                                    }
                                    sync_state(
                                        self,
                                        &client,
                                        &current_mode,
                                        &current_drive,
                                        &current_info,
                                        streaming,
                                        frame_id,
                                        current_fps,
                                        Some(msg),
                                    );
                                }
                            }
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn open_client(
        &self,
        mode: &str,
        drive: Option<&str>,
    ) -> Result<(Client<Box<dyn Transport>>, String, Option<String>), String> {
        match mode.to_ascii_lowercase().as_str() {
            "simulator" | "demo" => {
                let t: Box<dyn Transport> =
                    Box::new(SimulatorTransport::new(Arc::clone(&self.sim_shared)));
                Ok((Client::new(t), "simulator".to_string(), None))
            }
            "usb" => {
                let target = if let Some(d) = drive {
                    d.to_string()
                } else {
                    find_atk_drives().into_iter().next().ok_or_else(|| {
                        "未检测到卷标为 ATK-DSO 的设备，请确认已用 USB 连接并在示波器开启 PC Remote。"
                            .to_string()
                    })?
                };
                let t: Box<dyn Transport> =
                    Box::new(ScsiTransport::open(&target, 12).map_err(|e| e.to_string())?);
                Ok((Client::new(t), "usb".to_string(), Some(target)))
            }
            _ => {
                // auto: try USB first, then fall back to error unless drive is explicitly "simulator"
                if let Some(d) = drive {
                    let t: Box<dyn Transport> =
                        Box::new(ScsiTransport::open(d, 12).map_err(|e| e.to_string())?);
                    return Ok((Client::new(t), "usb".to_string(), Some(d.to_string())));
                }
                if let Some(d) = find_atk_drives().into_iter().next() {
                    if let Ok(scsi) = ScsiTransport::open(&d, 12) {
                        let t: Box<dyn Transport> = Box::new(scsi);
                        return Ok((Client::new(t), "usb".to_string(), Some(d)));
                    }
                }
                let t: Box<dyn Transport> =
                    Box::new(SimulatorTransport::new(Arc::clone(&self.sim_shared)));
                Ok((Client::new(t), "simulator".to_string(), None))
            }
        }
    }
}

pub fn parse_gen_wave_str(raw: &str) -> Result<u8, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "off" | "none" | "0" => Ok(0),
        "sine" | "sin" | "1" => Ok(1),
        "square" | "sq" | "pwm" | "2" => Ok(2),
        "triangle" | "tri" | "3" => Ok(3),
        "sawtooth" | "saw" | "4" => Ok(4),
        other => Err(format!(
            "Unsupported generator waveform: {other} (expected off/sine/square/triangle/sawtooth)"
        )),
    }
}

pub fn keys_to_mask(keys: &[String]) -> Result<u8, String> {
    let mut mask = 0u8;
    for k in keys {
        match k.trim().to_ascii_uppercase().as_str() {
            "" => {}
            "P" => mask |= 1,
            "A" => mask |= 2,
            "M" => mask |= 4,
            "E" => mask |= 8,
            other => return Err(format!("Unsupported key name: {other} (expected P/A/M/E)")),
        }
    }
    Ok(mask)
}

pub fn list_atk_files_json(drive: Option<&str>) -> Result<serde_json::Value, String> {
    let drives = if let Some(d) = drive {
        vec![d.to_string()]
    } else {
        find_atk_drives()
    };
    let Some(root) = drives.first() else {
        return Ok(serde_json::json!({
            "drive": null,
            "files": []
        }));
    };
    let entries = ds100_core::find_device_files(Path::new(root)).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "drive": root,
        "files": entries
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ds100_core::protocol::{make_response, CMD_INFO};
    use std::sync::atomic::AtomicUsize;

    struct UnplugAfterInfoTransport {
        closed: Arc<AtomicBool>,
        calls: Arc<AtomicUsize>,
    }

    impl Transport for UnplugAfterInfoTransport {
        fn exchange(&mut self, cdb: &[u8; 16]) -> Result<Vec<u8>, ProtocolError> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let cmd = cdb[1];
            let seq = u32::from_le_bytes(cdb[4..8].try_into().unwrap());
            if cmd == CMD_INFO && n == 0 {
                let json = br#"{"protocol":1,"model":"mock-usb","screen_width":480,"screen_height":320,"capabilities":["screen","control"]}"#;
                return make_response(cmd, seq, json, false);
            }
            self.close();
            Err(ProtocolError::Transport("The SCSI request failed (Win32 1167).".into()))
        }

        fn close(&mut self) {
            self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn transport_error_auto_disconnects_and_closes_handle() {
        let ctrl = BridgeController::start();
        ctrl.push_log("test", "entry 1", true);
        assert_eq!(ctrl.logs().len(), 1);
        ctrl.clear_logs();
        assert!(ctrl.logs().is_empty());

        let closed = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let (reply, rx) = oneshot::channel();
        ctrl.tx
            .send(WorkerCmd::ConnectTest {
                transport: Box::new(UnplugAfterInfoTransport {
                    closed: Arc::clone(&closed),
                    calls,
                }),
                reply,
            })
            .unwrap();
        rx.await.unwrap().unwrap();
        assert!(ctrl.snapshot().connected);

        // Next screen poll or control call hits Win32 1167 transport error -> auto-disconnect & close handle
        let err = ctrl.get_scope_state("test").await.unwrap_err();
        assert!(err.contains("Win32 1167") || err.contains("No DS100 device"));
        let snap = ctrl.snapshot();
        assert!(!snap.connected);
        assert_eq!(snap.mode, "disconnected");
        assert!(snap.frame_pixels.is_none());
        assert!(snap.scope_state.is_none());
        assert!(closed.load(std::sync::atomic::Ordering::SeqCst));
        ctrl.shutdown();
    }
}
