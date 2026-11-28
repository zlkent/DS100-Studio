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
    analyze_waveform, execute_action, execute_motion, find_atk_drives, Client, DeviceInfo,
    DiagnosticsSnapshot, QuickActionId, ScsiTransport, SignalConfig, WaveformAnalysis,
    SCREEN_HEIGHT, SCREEN_WIDTH,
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
                        let res = if let Some(c) = client.as_mut() {
                            let r = execute_action(c, action, repeat, &|| false);
                            if r.is_ok() {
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
                            r.map_err(|e| e.to_string())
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
                        let res = if let Some(c) = client.as_mut() {
                            let mut active = 0u8;
                            let r = (|| -> Result<(), String> {
                                for step in &steps {
                                    let mask = keys_to_mask(&step.keys)?;
                                    active = mask;
                                    c.queue_input(mask, step.wheel1, step.wheel2)
                                        .map_err(|e| e.to_string())?;
                                    c.deliver_inputs(&|| false).map_err(|e| e.to_string())?;
                                    c.input_pause(Duration::from_millis(step.hold_ms.min(2000)))
                                        .map_err(|e| e.to_string())?;
                                }
                                if active != 0 {
                                    c.queue_input(0, 0, 0).map_err(|e| e.to_string())?;
                                    c.deliver_inputs(&|| false).map_err(|e| e.to_string())?;
                                }
                                Ok(())
                            })();
                            if active != 0 && r.is_err() {
                                let _ = c.queue_input(0, 0, 0);
                                let _ = c.flush_inputs();
                            }
                            if r.is_ok() {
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
                            r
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
                        let res = if let Some(c) = client.as_mut() {
                            c.set_run(running).map_err(|e| e.to_string())
                        } else {
                            Err("No DS100 device or simulator is connected.".into())
                        };
                        self.push_log(
                            &source,
                            format!("设置运行状态: {running}"),
                            res.is_ok(),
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
                        let _ = reply.send(res);
                    }
                    WorkerCmd::CaptureFrame { reply } => {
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
                                Err(e) => Err(e.to_string()),
                            }
                        } else {
                            Err("No DS100 device or simulator is connected.".into())
                        };
                        let _ = reply.send(res);
                    }
                    WorkerCmd::ReadWaveform {
                        count,
                        mask,
                        source,
                        reply,
                    } => {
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
                                    Err(e) => Err(e.to_string()),
                                }
                            }
                        } else {
                            Err("No DS100 device or simulator is connected.".into())
                        };
                        self.push_log(&source, "读取实时波形与 DSP 测量", res.is_ok());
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
                        let res = if let Some(c) = client.as_mut() {
                            execute_motion(c, action, &stop_flag, &|| false)
                                .map_err(|e| e.to_string())
                        } else {
                            Err("No device connected.".into())
                        };
                        self.push_log(
                            &source,
                            format!("连续移动 {}", action.as_str()),
                            res.is_ok(),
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
                                    streaming = false;
                                    self.push_log("stream", format!("实时流中断: {msg}"), false);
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
