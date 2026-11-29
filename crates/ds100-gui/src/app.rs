//! Root egui application state, top toolbar, and view routing.

use crate::theme::*;
use crate::views;
use ds100_bridge::{BridgeController, BridgeSnapshot};
use ds100_core::{
    find_atk_drives, find_device_files, rgb565_to_rgba, DeviceFileEntry, FirmwareInspectReport,
    SignalConfig, SCREEN_HEIGHT, SCREEN_WIDTH,
};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::runtime::Handle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Live,
    Analyzer,
    Firmware,
    Diagnostics,
}

#[derive(Debug, Clone)]
pub struct ToastMessage {
    pub text: String,
    pub is_error: bool,
}

pub struct Ds100StudioApp {
    pub ctrl: Arc<BridgeController>,
    pub rt: Handle,
    pub bridge_port: Option<u16>,
    pub active_tab: ActiveTab,

    // Device connection toolbar state
    pub available_drives: Vec<String>,
    pub selected_target: String, // "simulator" or drive root e.g. "E:\\"
    pub drives_scanning: Arc<AtomicBool>,
    pub pending_drives: Arc<Mutex<Option<Vec<String>>>>,
    pub files_scanning: Arc<AtomicBool>,
    pub pending_files: Arc<Mutex<Option<Vec<DeviceFileEntry>>>>,
    pub has_auto_selected_drive: bool,

    // Live screen texture
    pub screen_texture: Option<egui::TextureHandle>,
    pub last_rendered_frame_id: u64,
    pub pixel_perfect_1x: bool,

    // Hardware panel state
    pub hold_mask: u8,
    pub active_motion: Option<Arc<AtomicBool>>,
    pub sim_ch_a: SignalConfig,
    pub sim_ch_b: SignalConfig,
    pub siggen_wave: u8,
    pub siggen_freq_hz: u32,
    pub siggen_amp_v: f32,
    pub siggen_duty_pct: f32,
    pub siggen_synced: bool,

    // Hot-replug polling & detached floating log viewport state
    pub last_drive_poll: std::time::Instant,
    pub prev_connected: bool,
    pub show_log_window: bool,
    pub log_window_always_on_top: bool,
    pub last_log_window_top: bool,

    // Shared toast / async status
    pub toast: Arc<Mutex<Option<ToastMessage>>>,

    // Live hardware WAVE_READ state
    pub live_wave_fetching: Arc<AtomicBool>,
    pub pending_live_wave:
        Arc<Mutex<Option<(Result<ds100_bridge::WaveformResponse, String>, bool)>>>,
    pub last_live_wave: Option<ds100_core::WaveData>,
    pub last_live_analysis: Option<ds100_core::WaveformAnalysis>,
    pub live_wave_auto: bool,
    pub last_live_wave_poll: std::time::Instant,

    // View states
    pub analyzer_state: views::analyzer::AnalyzerState,
    pub firmware_state: views::firmware::FirmwareWizardState,
}

impl Ds100StudioApp {
    pub fn new(
        ctrl: Arc<BridgeController>,
        rt: Handle,
        bridge_port: Option<u16>,
        ctx: &egui::Context,
    ) -> Self {
        let snap = ctrl.snapshot();
        let selected_target = if snap.mode == "usb" {
            snap.drive.unwrap_or_else(|| "simulator".into())
        } else {
            "simulator".to_string()
        };

        let app = Self {
            ctrl,
            rt,
            bridge_port,
            active_tab: ActiveTab::Live,
            available_drives: Vec::new(),
            selected_target,
            drives_scanning: Arc::new(AtomicBool::new(false)),
            pending_drives: Arc::new(Mutex::new(None)),
            files_scanning: Arc::new(AtomicBool::new(false)),
            pending_files: Arc::new(Mutex::new(None)),
            has_auto_selected_drive: false,
            screen_texture: None,
            last_rendered_frame_id: 0,
            pixel_perfect_1x: false,
            hold_mask: 0,
            active_motion: None,
            sim_ch_a: SignalConfig::default_ch_a(),
            sim_ch_b: SignalConfig::default_ch_b(),
            siggen_wave: 1,
            siggen_freq_hz: 1_000,
            siggen_amp_v: 2.5,
            siggen_duty_pct: 50.0,
            siggen_synced: false,
            last_drive_poll: std::time::Instant::now(),
            prev_connected: snap.connected,
            show_log_window: true,
            log_window_always_on_top: false,
            last_log_window_top: false,
            toast: Arc::new(Mutex::new(None)),
            live_wave_fetching: Arc::new(AtomicBool::new(false)),
            pending_live_wave: Arc::new(Mutex::new(None)),
            last_live_wave: None,
            last_live_analysis: None,
            live_wave_auto: false,
            last_live_wave_poll: std::time::Instant::now(),
            analyzer_state: views::analyzer::AnalyzerState::new(),
            firmware_state: views::firmware::FirmwareWizardState::new(),
        };
        app.refresh_drives_async(ctx, false);
        app
    }

    pub fn set_toast(&self, text: impl Into<String>, is_error: bool) {
        *self.toast.lock().unwrap() = Some(ToastMessage {
            text: text.into(),
            is_error,
        });
    }

    pub fn refresh_drives_async(&self, ctx: &egui::Context, also_refresh_files: bool) {
        if self
            .drives_scanning
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            let scan_files = also_refresh_files
                && self
                    .files_scanning
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok();
            let drives_flag = Arc::clone(&self.drives_scanning);
            let pending_drives = Arc::clone(&self.pending_drives);
            let files_flag = Arc::clone(&self.files_scanning);
            let pending_files = Arc::clone(&self.pending_files);
            let ctx = ctx.clone();
            self.rt.spawn_blocking(move || {
                let drives = find_atk_drives();
                *pending_drives.lock().unwrap() = Some(drives.clone());
                drives_flag.store(false, Ordering::SeqCst);
                ctx.request_repaint();

                if scan_files {
                    let files = drives
                        .first()
                        .and_then(|root| find_device_files(Path::new(root)).ok())
                        .unwrap_or_default();
                    *pending_files.lock().unwrap() = Some(files);
                    files_flag.store(false, Ordering::SeqCst);
                    ctx.request_repaint();
                }
            });
        } else if also_refresh_files {
            if let Some(root) = self.available_drives.first().cloned() {
                if self
                    .files_scanning
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    let files_flag = Arc::clone(&self.files_scanning);
                    let pending_files = Arc::clone(&self.pending_files);
                    let ctx = ctx.clone();
                    self.rt.spawn_blocking(move || {
                        let files = find_device_files(Path::new(&root)).unwrap_or_default();
                        *pending_files.lock().unwrap() = Some(files);
                        files_flag.store(false, Ordering::SeqCst);
                        ctx.request_repaint();
                    });
                }
            }
        }
    }

    fn poll_background_results(&mut self, ctx: &egui::Context, snap: &BridgeSnapshot) {
        if let Some(drives) = self.pending_drives.lock().unwrap().take() {
            let prev_empty = self.available_drives.is_empty();
            self.available_drives = drives;
            if !self.has_auto_selected_drive {
                self.has_auto_selected_drive = true;
                if self.selected_target == "simulator"
                    && snap.mode == "disconnected"
                    && !self.available_drives.is_empty()
                {
                    self.selected_target = self.available_drives[0].clone();
                }
            } else if !snap.connected && !self.available_drives.is_empty() && prev_empty {
                self.selected_target = self.available_drives[0].clone();
                self.set_toast(
                    format!("检测到 USB 设备 ({})，点击「连接设备」即可连接", self.selected_target),
                    false,
                );
            } else if self.selected_target != "simulator"
                && !self.available_drives.contains(&self.selected_target)
            {
                self.selected_target = self
                    .available_drives
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "simulator".into());
            }
        }
        if let Some(files) = self.pending_files.lock().unwrap().take() {
            self.analyzer_state.device_files = files;
        }
        if let Some((res, open_in_analyzer)) = self.pending_live_wave.lock().unwrap().take() {
            match res {
                Ok(resp) if resp.supported => {
                    self.last_live_analysis = resp.analysis;
                    if let Some(wave) = resp.raw {
                        self.last_live_wave = Some(wave.clone());
                        if open_in_analyzer {
                            self.analyzer_state
                                .load_live_waveform(wave, "实时数据流 (WAVE_READ)");
                            self.active_tab = ActiveTab::Analyzer;
                            self.set_toast("已拉取实时波形数据流", false);
                        }
                    }
                }
                Ok(resp) => {
                    self.live_wave_auto = false;
                    self.set_toast(
                        resp.reason
                            .unwrap_or_else(|| "当前固件不支持原生 WAVE_READ 数据流".into()),
                        true,
                    );
                }
                Err(err) => {
                    self.live_wave_auto = false;
                    self.set_toast(err, true);
                }
            }
        }
        self.analyzer_state.poll_async_load(ctx);
    }

    pub fn fetch_live_waveform_async(&self, ctx: &egui::Context, open_in_analyzer: bool) {
        if self
            .live_wave_fetching
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let ctrl = Arc::clone(&self.ctrl);
        let flag = Arc::clone(&self.live_wave_fetching);
        let pending = Arc::clone(&self.pending_live_wave);
        let ctx = ctx.clone();
        self.rt.spawn(async move {
            let res = ctrl.read_waveform(2000, 3, "gui").await;
            *pending.lock().unwrap() = Some((res, open_in_analyzer));
            flag.store(false, Ordering::SeqCst);
            ctx.request_repaint();
        });
    }

    pub fn send_scope_control(&self, ctx: &egui::Context, action: u16, a: u16, b: u16, c: u16) {
        let ctrl = Arc::clone(&self.ctrl);
        let toast = Arc::clone(&self.toast);
        let ctx = ctx.clone();
        self.rt.spawn(async move {
            if let Err(e) = ctrl.scope_control(action, a, b, c, "gui").await {
                *toast.lock().unwrap() = Some(ToastMessage {
                    text: e,
                    is_error: true,
                });
            }
            ctx.request_repaint();
        });
    }

    pub fn send_siggen_apply(&self, ctx: &egui::Context) {
        let ctrl = Arc::clone(&self.ctrl);
        let toast = Arc::clone(&self.toast);
        let ctx = ctx.clone();
        let wave = Some(self.siggen_wave);
        let freq = Some(self.siggen_freq_hz.max(1));
        let amp = Some(self.siggen_amp_v.clamp(0.1, 3.0));
        let duty = Some(self.siggen_duty_pct.clamp(1.0, 99.0));
        self.rt.spawn(async move {
            match ctrl.set_siggen(wave, freq, amp, duty, "gui-siggen").await {
                Ok(_) => {
                    *toast.lock().unwrap() = Some(ToastMessage {
                        text: "已直接更新内置信号发生器参数".into(),
                        is_error: false,
                    });
                }
                Err(e) => {
                    *toast.lock().unwrap() = Some(ToastMessage {
                        text: e,
                        is_error: true,
                    });
                }
            }
            ctx.request_repaint();
        });
    }

    pub fn refresh_scope_state_async(&self, ctx: &egui::Context) {
        let ctrl = Arc::clone(&self.ctrl);
        let toast = Arc::clone(&self.toast);
        let ctx = ctx.clone();
        self.rt.spawn(async move {
            if let Err(e) = ctrl.get_scope_state("gui-sync").await {
                *toast.lock().unwrap() = Some(ToastMessage {
                    text: e,
                    is_error: true,
                });
            }
            ctx.request_repaint();
        });
    }

    pub fn connect_selected(&self, ctx: &egui::Context) {
        let ctrl = Arc::clone(&self.ctrl);
        let target = self.selected_target.clone();
        let toast = Arc::clone(&self.toast);
        let ctx = ctx.clone();
        self.rt.spawn(async move {
            let res = if target == "simulator" {
                ctrl.connect("simulator", None, "gui").await
            } else {
                ctrl.connect("usb", Some(target), "gui").await
            };
            if let Err(e) = res {
                *toast.lock().unwrap() = Some(ToastMessage {
                    text: e,
                    is_error: true,
                });
            } else {
                *toast.lock().unwrap() = Some(ToastMessage {
                    text: "设备连接成功".into(),
                    is_error: false,
                });
            }
            ctx.request_repaint();
        });
    }

    pub fn disconnect(&self, ctx: &egui::Context) {
        let ctrl = Arc::clone(&self.ctrl);
        let ctx = ctx.clone();
        self.rt.spawn(async move {
            ctrl.disconnect("gui").await;
            ctx.request_repaint();
        });
    }

    fn update_screen_texture(&mut self, ctx: &egui::Context, snap: &BridgeSnapshot) {
        if let Some(pixels) = &snap.frame_pixels {
            if snap.frame_id != self.last_rendered_frame_id || self.screen_texture.is_none() {
                let rgba = rgb565_to_rgba(pixels);
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [SCREEN_WIDTH, SCREEN_HEIGHT],
                    &rgba,
                );
                let opts = egui::TextureOptions::NEAREST;
                match &mut self.screen_texture {
                    Some(tex) => tex.set(img, opts),
                    None => {
                        self.screen_texture = Some(ctx.load_texture("ds100-screen", img, opts));
                    }
                }
                self.last_rendered_frame_id = snap.frame_id;
            }
        }
    }
}

impl eframe::App for Ds100StudioApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let snap = self.ctrl.snapshot();
        self.poll_background_results(ctx, &snap);
        if snap.connected {
            if !self.siggen_synced {
                if let Some(st) = &snap.scope_state {
                    self.siggen_wave = st.gen_wave.min(4);
                    self.siggen_freq_hz = st.gen_freq_hz.max(1);
                    self.siggen_amp_v = st.gen_amp_v.clamp(0.1, 3.0);
                    self.siggen_duty_pct = st.gen_duty_pct.clamp(1.0, 99.0);
                    self.siggen_synced = true;
                }
            }
        } else {
            self.siggen_synced = false;
        }
        if self.prev_connected && !snap.connected {
            self.last_drive_poll = std::time::Instant::now();
            self.refresh_drives_async(ctx, false);
        }
        self.prev_connected = snap.connected;
        if !snap.connected && self.last_drive_poll.elapsed() >= std::time::Duration::from_secs(2) {
            self.last_drive_poll = std::time::Instant::now();
            self.refresh_drives_async(ctx, false);
        }
        if !snap.connected {
            ctx.request_repaint_after(std::time::Duration::from_secs(2));
        }

        if self.active_tab == ActiveTab::Live {
            self.update_screen_texture(ctx, &snap);
            if self.live_wave_auto
                && snap.connected
                && snap
                    .device_info
                    .as_ref()
                    .is_some_and(|i| i.capabilities.iter().any(|c| c == "waveform"))
                && self.last_live_wave_poll.elapsed() >= std::time::Duration::from_millis(250)
            {
                self.last_live_wave_poll = std::time::Instant::now();
                self.fetch_live_waveform_async(ctx, false);
            }
            if snap.connected && snap.streaming {
                ctx.request_repaint_after(std::time::Duration::from_millis(33));
            }
        } else if self.active_tab == ActiveTab::Diagnostics && snap.connected && snap.streaming {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }

        // Top modern toolbar
        egui::TopBottomPanel::top("top_bar")
            .frame(
                egui::Frame::none()
                    .fill(BG_CARD)
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(14.0, 10.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("DS100 Studio")
                            .size(18.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.label(
                        egui::RichText::new("ALIENTEK 示波器上位机")
                            .size(12.0)
                            .color(TEXT_MUTED),
                    );
                    ui.separator();

                    // Segmented navigation tabs
                    for (tab, label) in [
                        (ActiveTab::Live, "实时示波"),
                        (ActiveTab::Analyzer, "波形分析"),
                        (ActiveTab::Firmware, "固件向导"),
                        (ActiveTab::Diagnostics, "诊断与设置"),
                    ] {
                        let selected = self.active_tab == tab;
                        let btn = egui::Button::new(
                            egui::RichText::new(label)
                                .size(13.5)
                                .strong()
                                .color(if selected { ACCENT_BLUE } else { TEXT_PRIMARY }),
                        )
                        .fill(if selected {
                            ACCENT_BLUE.linear_multiply(0.18)
                        } else {
                            BG_CONTROL
                        })
                        .stroke(egui::Stroke::new(
                            1.0_f32,
                            if selected { ACCENT_BLUE } else { BORDER_SUBTLE },
                        ));
                        if ui.add(btn).clicked() {
                            self.active_tab = tab;
                            if tab == ActiveTab::Analyzer {
                                self.analyzer_state.ensure_default_loaded();
                                self.refresh_drives_async(ctx, true);
                            }
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Floating activity log window toggle
                        let log_btn = egui::Button::new(
                            egui::RichText::new("📋 日志窗口")
                                .size(12.0)
                                .color(if self.show_log_window {
                                    ACCENT_BLUE
                                } else {
                                    TEXT_PRIMARY
                                })
                                .strong(),
                        )
                        .fill(if self.show_log_window {
                            ACCENT_BLUE.linear_multiply(0.18)
                        } else {
                            BG_CONTROL
                        })
                        .stroke(egui::Stroke::new(
                            1.0_f32,
                            if self.show_log_window {
                                ACCENT_BLUE
                            } else {
                                BORDER_SUBTLE
                            },
                        ));
                        if ui
                            .add(log_btn)
                            .on_hover_text("开启/关闭独立的 AI 协同与操作日志悬浮窗")
                            .clicked()
                        {
                            self.show_log_window = !self.show_log_window;
                        }

                        // AI Bridge status badge
                        if let Some(port) = self.bridge_port {
                            let resp = ui.add(
                                egui::Button::new(
                                    egui::RichText::new(format!("AI Bridge :{port}"))
                                        .size(12.0)
                                        .color(STATUS_GREEN)
                                        .strong(),
                                )
                                .fill(STATUS_GREEN.linear_multiply(0.14))
                                .stroke(egui::Stroke::new(1.0_f32, STATUS_GREEN.linear_multiply(0.5))),
                            );
                            if resp.on_hover_text("点击复制 HTTP Bridge 地址").clicked() {
                                ctx.copy_text(format!("http://127.0.0.1:{port}"));
                                self.set_toast(format!("已复制 Bridge 地址 http://127.0.0.1:{port}"), false);
                            }
                        } else {
                            status_pill(ui, "Bridge 未启动", STATUS_RED);
                        }

                        // Screenshot button
                        if snap.connected && ui.button("📸 截屏 PNG").clicked() {
                            let ctrl = Arc::clone(&self.ctrl);
                            let toast = Arc::clone(&self.toast);
                            let ctx_c = ctx.clone();
                            self.rt.spawn(async move {
                                match ctrl.capture_screenshot(None, 2, "gui").await {
                                    Ok(res) => {
                                        *toast.lock().unwrap() = Some(ToastMessage {
                                            text: format!("截屏已保存: {}", res.path),
                                            is_error: false,
                                        });
                                    }
                                    Err(e) => {
                                        *toast.lock().unwrap() = Some(ToastMessage {
                                            text: e,
                                            is_error: true,
                                        });
                                    }
                                }
                                ctx_c.request_repaint();
                            });
                        }

                        // Stream pause/resume
                        if snap.connected {
                            let label = if snap.streaming { "⏸ 暂停流" } else { "▶ 恢复流" };
                            if ui.button(label).clicked() {
                                let ctrl = Arc::clone(&self.ctrl);
                                let next = !snap.streaming;
                                let ctx_c = ctx.clone();
                                self.rt.spawn(async move {
                                    ctrl.set_streaming(next).await;
                                    ctx_c.request_repaint();
                                });
                            }
                        }

                        // Connect / Disconnect
                        if snap.connected {
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("断开").color(STATUS_RED).strong(),
                                    )
                                    .fill(STATUS_RED.linear_multiply(0.14)),
                                )
                                .clicked()
                            {
                                self.disconnect(ctx);
                            }
                        } else if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("连接设备").color(BG_MAIN).strong(),
                                )
                                .fill(ACCENT_BLUE),
                            )
                            .clicked()
                        {
                            self.connect_selected(ctx);
                        }

                        if ui.button("↻").on_hover_text("刷新 ATK-DSO 设备盘符").clicked() {
                            self.refresh_drives_async(ctx, self.active_tab == ActiveTab::Analyzer);
                        }

                        let display_target = if self.selected_target == "simulator" {
                            "内置仿真器 (Demo)".to_string()
                        } else {
                            format!("USB ({})", self.selected_target)
                        };
                        egui::ComboBox::from_id_salt("device_target_combo")
                            .selected_text(display_target)
                            .width(175.0)
                            .show_ui(ui, |ui| {
                                for d in &self.available_drives {
                                    ui.selectable_value(
                                        &mut self.selected_target,
                                        d.clone(),
                                        format!("USB 实机 ({d})"),
                                    );
                                }
                                ui.selectable_value(
                                    &mut self.selected_target,
                                    "simulator".to_string(),
                                    "内置仿真器 (Demo)",
                                );
                            });
                    });
                });
            });

        // Bottom toast/status bar
        egui::TopBottomPanel::bottom("bottom_status")
            .frame(
                egui::Frame::none()
                    .fill(BG_CARD)
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(14.0, 6.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (mode_txt, mode_col) = match snap.mode.as_str() {
                        "usb" => ("实机 USB 已连接", STATUS_GREEN),
                        "simulator" => ("内置仿真模式", ACCENT_BLUE),
                        _ => ("未连接", TEXT_MUTED),
                    };
                    status_pill(ui, mode_txt, mode_col);

                    if snap.connected {
                        ui.label(
                            egui::RichText::new(format!(
                                "模式: {}  |  帧号: {}  |  FPS: {:.1}",
                                snap.screen_mode, snap.frame_id, snap.fps
                            ))
                            .monospace()
                            .size(12.0)
                            .color(TEXT_MUTED),
                        );
                        if let Some(diag) = &snap.diagnostics {
                            if let Some(p50) = diag.latency_p50_ms {
                                ui.label(
                                    egui::RichText::new(format!("  |  RTT p50: {p50:.1} ms"))
                                        .monospace()
                                        .size(12.0)
                                        .color(TEXT_MUTED),
                                );
                            }
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let toast_opt = self.toast.lock().unwrap().clone();
                        if let Some(t) = toast_opt {
                            let c = if t.is_error { STATUS_RED } else { STATUS_GREEN };
                            ui.label(egui::RichText::new(t.text).size(12.0).color(c));
                        } else if let Some(err) = &snap.last_error {
                            ui.label(egui::RichText::new(err).size(12.0).color(STATUS_RED));
                        }
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG_MAIN).inner_margin(egui::Margin::same(12.0)))
            .show(ctx, |ui| match self.active_tab {
                ActiveTab::Live => views::live::render(self, ui, ctx, &snap),
                ActiveTab::Analyzer => views::analyzer::render(self, ui),
                ActiveTab::Firmware => views::firmware::render(self, ui, ctx),
                ActiveTab::Diagnostics => views::diagnostics::render(self, ui, ctx, &snap),
            });

        self.render_log_viewport(ctx, &snap);
    }
}

impl Ds100StudioApp {
    fn render_log_viewport(&mut self, ctx: &egui::Context, snap: &BridgeSnapshot) {
        if !self.show_log_window {
            return;
        }
        let main_outer = ctx.input(|i| i.viewport().outer_rect);
        let height = main_outer
            .map(|r| r.height().clamp(520.0, 820.0))
            .unwrap_or(680.0);
        let mut builder = egui::ViewportBuilder::default()
            .with_title("AI 协同与设备操作日志 — DS100 Studio")
            .with_inner_size([360.0, height])
            .with_min_inner_size([280.0, 320.0]);
        if let Some(outer) = main_outer {
            builder = builder.with_position([outer.max.x + 12.0, outer.min.y]);
        }
        if self.log_window_always_on_top {
            builder = builder.with_always_on_top();
        }

        let viewport_id = egui::ViewportId::from_hash_of("ds100_activity_log_window");
        ctx.show_viewport_immediate(viewport_id, builder, |vctx, _class| {
            if vctx.input(|i| i.viewport().close_requested()) {
                self.show_log_window = false;
                return;
            }
            if self.log_window_always_on_top != self.last_log_window_top {
                self.last_log_window_top = self.log_window_always_on_top;
                vctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                    if self.log_window_always_on_top {
                        egui::WindowLevel::AlwaysOnTop
                    } else {
                        egui::WindowLevel::Normal
                    },
                ));
            }
            if snap.connected {
                vctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::none().fill(BG_MAIN).inner_margin(egui::Margin::same(12.0)))
                .show(vctx, |ui| {
                    ui.horizontal(|ui| {
                        section_heading(ui, "AI 协同与设备操作日志");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("清空").clicked() {
                                self.ctrl.clear_logs();
                            }
                            ui.checkbox(&mut self.log_window_always_on_top, "置顶");
                        });
                    });
                    let bridge_txt = self
                        .bridge_port
                        .map(|p| format!("http://127.0.0.1:{p}"))
                        .unwrap_or_else(|| "Bridge 未启动".to_string());
                    ui.label(
                        egui::RichText::new(format!(
                            "{bridge_txt}  |  共 {} 条记录",
                            snap.logs.len()
                        ))
                        .monospace()
                        .size(11.0)
                        .color(TEXT_MUTED),
                    );
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            if snap.logs.is_empty() {
                                ui.label(
                                    egui::RichText::new(
                                        "暂无操作记录；AI Skill 调用、热插拔或参数控制会实时显示在此。",
                                    )
                                    .size(12.0)
                                    .color(TEXT_MUTED),
                                );
                            } else {
                                for entry in &snap.logs {
                                    let col = if entry.ok { TEXT_PRIMARY } else { STATUS_RED };
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            egui::RichText::new(&entry.timestamp)
                                                .monospace()
                                                .size(11.0)
                                                .color(TEXT_MUTED),
                                        );
                                        ui.label(
                                            egui::RichText::new(format!("[{}]", entry.source))
                                                .monospace()
                                                .size(11.0)
                                                .color(ACCENT_BLUE),
                                        );
                                        ui.label(
                                            egui::RichText::new(&entry.message).size(12.0).color(col),
                                        );
                                    });
                                }
                            }
                        });
                });
        });
    }
}

pub fn run_quick_action(app: &Ds100StudioApp, ctx: &egui::Context, action: ds100_core::QuickActionId) {
    let ctrl = Arc::clone(&app.ctrl);
    let toast = Arc::clone(&app.toast);
    let ctx = ctx.clone();
    app.rt.spawn(async move {
        if let Err(e) = ctrl.execute_action(action, 1, "gui").await {
            *toast.lock().unwrap() = Some(ToastMessage {
                text: e,
                is_error: true,
            });
        }
        ctx.request_repaint();
    });
}

pub fn send_raw_step(
    app: &Ds100StudioApp,
    ctx: &egui::Context,
    keys_mask: u8,
    wheel1: i16,
    wheel2: i16,
) {
    let mut keys = Vec::new();
    if (keys_mask & 1) != 0 {
        keys.push("P".to_string());
    }
    if (keys_mask & 2) != 0 {
        keys.push("A".to_string());
    }
    if (keys_mask & 4) != 0 {
        keys.push("M".to_string());
    }
    if (keys_mask & 8) != 0 {
        keys.push("E".to_string());
    }
    let ctrl = Arc::clone(&app.ctrl);
    let toast = Arc::clone(&app.toast);
    let ctx = ctx.clone();
    app.rt.spawn(async move {
        let step = ds100_bridge::InputStepReq {
            keys,
            wheel1,
            wheel2,
            hold_ms: 80,
        };
        if let Err(e) = ctrl.send_input_steps(vec![step], "gui").await {
            *toast.lock().unwrap() = Some(ToastMessage {
                text: e,
                is_error: true,
            });
        }
        ctx.request_repaint();
    });
}

pub fn spawn_inspect_firmware(
    path: PathBuf,
    out: Arc<Mutex<Option<Result<FirmwareInspectReport, String>>>>,
    ctx: &egui::Context,
) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let res = ds100_core::inspect_firmware_image(&path).map_err(|e| e.to_string());
        *out.lock().unwrap() = Some(res);
        ctx.request_repaint();
    });
}
