//! CSV & BMP waveform analyzer with interactive egui_plot, dual cursors, FFT spectrum, and DSP metrics.

use crate::app::Ds100StudioApp;
use crate::theme::*;
use ds100_core::{
    analyze_waveform, builtin_demo_csv, load_csv, CsvWaveform, DeviceFileEntry, WaveformAnalysis,
};
use eframe::egui;
use egui_plot::{Line, Plot, PlotPoints, VLine};
use rustfft::{num_complex::Complex, FftPlanner};
use std::f64::consts::PI;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlotViewTab {
    TimeDomain,
    FftSpectrum,
    BmpPreview,
}

pub struct LoadedWaveformBundle {
    pub waveform: CsvWaveform,
    pub analysis: WaveformAnalysis,
    pub cursor_x1: f64,
    pub cursor_x2: f64,
    pub time_ch_a: Vec<[f64; 2]>,
    pub time_ch_b: Vec<[f64; 2]>,
    pub fft_ch_a: Vec<[f64; 2]>,
    pub fft_ch_b: Vec<[f64; 2]>,
}

enum AsyncLoadResult {
    Csv(LoadedWaveformBundle),
    Bmp {
        name: String,
        size: [usize; 2],
        rgba: Vec<u8>,
    },
    Err(String),
}

pub struct AnalyzerState {
    pub device_files: Vec<DeviceFileEntry>,
    pub current_waveform: Option<CsvWaveform>,
    pub current_analysis: Option<WaveformAnalysis>,
    pub cached_time_ch_a: Vec<[f64; 2]>,
    pub cached_time_ch_b: Vec<[f64; 2]>,
    pub cached_fft_ch_a: Vec<[f64; 2]>,
    pub cached_fft_ch_b: Vec<[f64; 2]>,
    pub plot_tab: PlotViewTab,
    pub show_ch_a: bool,
    pub show_ch_b: bool,
    pub enable_cursors: bool,
    pub cursor_x1: f64,
    pub cursor_x2: f64,
    pub bmp_texture: Option<egui::TextureHandle>,
    pub bmp_name: Option<String>,
    pub error_msg: Option<String>,
    pub loading_file: Arc<AtomicBool>,
    pending_load: Arc<Mutex<Option<AsyncLoadResult>>>,
}

fn build_waveform_bundle(wf: CsvWaveform) -> LoadedWaveformBundle {
    let sr = wf.sample_rate_hz.unwrap_or(1.0);
    let analysis = analyze_waveform(&wf.time_s, &wf.channels, sr);
    let dur = wf.time_s.last().copied().unwrap_or(0.001);
    let time_ch_a = wf
        .channels
        .get(&0)
        .map(|ch| wf.time_s.iter().zip(ch.iter()).map(|(&x, &y)| [x, y]).collect())
        .unwrap_or_default();
    let time_ch_b = wf
        .channels
        .get(&1)
        .map(|ch| wf.time_s.iter().zip(ch.iter()).map(|(&x, &y)| [x, y]).collect())
        .unwrap_or_default();
    let fft_ch_a = wf
        .channels
        .get(&0)
        .map(|ch| compute_fft_curve(ch, sr))
        .unwrap_or_default();
    let fft_ch_b = wf
        .channels
        .get(&1)
        .map(|ch| compute_fft_curve(ch, sr))
        .unwrap_or_default();
    LoadedWaveformBundle {
        waveform: wf,
        analysis,
        cursor_x1: dur * 0.2,
        cursor_x2: dur * 0.6,
        time_ch_a,
        time_ch_b,
        fft_ch_a,
        fft_ch_b,
    }
}

impl AnalyzerState {
    pub fn new() -> Self {
        Self {
            device_files: Vec::new(),
            current_waveform: None,
            current_analysis: None,
            cached_time_ch_a: Vec::new(),
            cached_time_ch_b: Vec::new(),
            cached_fft_ch_a: Vec::new(),
            cached_fft_ch_b: Vec::new(),
            plot_tab: PlotViewTab::TimeDomain,
            show_ch_a: true,
            show_ch_b: true,
            enable_cursors: false,
            cursor_x1: 0.0,
            cursor_x2: 0.0001,
            bmp_texture: None,
            bmp_name: None,
            error_msg: None,
            loading_file: Arc::new(AtomicBool::new(false)),
            pending_load: Arc::new(Mutex::new(None)),
        }
    }

    pub fn ensure_default_loaded(&mut self) {
        if self.current_waveform.is_none()
            && self.bmp_texture.is_none()
            && !self.loading_file.load(Ordering::Relaxed)
        {
            self.load_builtin_preset("pwm_10k");
        }
    }

    fn apply_bundle(&mut self, bundle: LoadedWaveformBundle) {
        self.cursor_x1 = bundle.cursor_x1;
        self.cursor_x2 = bundle.cursor_x2;
        self.current_waveform = Some(bundle.waveform);
        self.current_analysis = Some(bundle.analysis);
        self.cached_time_ch_a = bundle.time_ch_a;
        self.cached_time_ch_b = bundle.time_ch_b;
        self.cached_fft_ch_a = bundle.fft_ch_a;
        self.cached_fft_ch_b = bundle.fft_ch_b;
        self.plot_tab = PlotViewTab::TimeDomain;
        self.error_msg = None;
    }

    pub fn load_builtin_preset(&mut self, preset: &str) {
        let wf = builtin_demo_csv(preset);
        let bundle = build_waveform_bundle(wf);
        self.apply_bundle(bundle);
    }

    pub fn load_live_waveform(&mut self, wave: ds100_core::WaveData, source_label: &str) {
        let mut column_names = vec!["Time".to_string()];
        let mut probe_factors = std::collections::BTreeMap::new();
        let mut source_units = std::collections::BTreeMap::new();
        for &ch in wave.channels.keys() {
            column_names.push(if ch == 0 { "CH A".into() } else { "CH B".into() });
            probe_factors.insert(ch, 1.0);
            source_units.insert(ch, "V".to_string());
        }
        let wf = CsvWaveform {
            format: "DS100-WAVE-READ".into(),
            source: source_label.to_string(),
            sample_rate_hz: (wave.dt_s > 0.0).then_some(1.0 / wave.dt_s),
            sample_count: wave.sample_count,
            xlabel: "Time (s)".into(),
            ylabel: "Voltage (V)".into(),
            column_names,
            probe_factors,
            source_units,
            units_verified: true,
            time_s: wave.time_s,
            channels: wave.channels,
        };
        let bundle = build_waveform_bundle(wf);
        self.apply_bundle(bundle);
    }

    pub fn load_path_async(&self, path: PathBuf, ctx: &egui::Context) {
        if self
            .loading_file
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let flag = Arc::clone(&self.loading_file);
        let pending = Arc::clone(&self.pending_load);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            let result = if ext == "bmp" {
                match image::open(&path) {
                    Ok(img) => {
                        let rgba = img.to_rgba8();
                        let size = [rgba.width() as usize, rgba.height() as usize];
                        AsyncLoadResult::Bmp {
                            name: path.to_string_lossy().into_owned(),
                            size,
                            rgba: rgba.into_raw(),
                        }
                    }
                    Err(e) => AsyncLoadResult::Err(format!("BMP 读取失败: {e}")),
                }
            } else {
                match load_csv(&path) {
                    Ok(wf) => AsyncLoadResult::Csv(build_waveform_bundle(wf)),
                    Err(e) => AsyncLoadResult::Err(e.to_string()),
                }
            };
            *pending.lock().unwrap() = Some(result);
            flag.store(false, Ordering::SeqCst);
            ctx.request_repaint();
        });
    }

    pub fn poll_async_load(&mut self, ctx: &egui::Context) {
        let Some(result) = self.pending_load.lock().unwrap().take() else {
            return;
        };
        match result {
            AsyncLoadResult::Csv(bundle) => self.apply_bundle(bundle),
            AsyncLoadResult::Bmp { name, size, rgba } => {
                let color_img = egui::ColorImage::from_rgba_unmultiplied(size, &rgba);
                self.bmp_texture = Some(ctx.load_texture(
                    "bmp-preview",
                    color_img,
                    egui::TextureOptions::NEAREST,
                ));
                self.bmp_name = Some(name);
                self.plot_tab = PlotViewTab::BmpPreview;
                self.error_msg = None;
            }
            AsyncLoadResult::Err(msg) => {
                self.error_msg = Some(msg);
            }
        }
    }
}

pub fn render(app: &mut Ds100StudioApp, ui: &mut egui::Ui) {
    let avail = ui.available_size();
    let left_w = 240.0;
    let right_w = 320.0;
    let center_w = (avail.x - left_w - right_w - 20.0).max(360.0);

    ui.horizontal_top(|ui| {
        // Left file & preset list
        ui.allocate_ui_with_layout(
            egui::vec2(left_w, avail.y),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                card_frame().show(ui, |ui| {
                    section_heading(ui, "波形文件与示例");
                    let snap = app.ctrl.snapshot();
                    let wave_supported = snap.connected
                        && snap
                            .device_info
                            .as_ref()
                            .is_some_and(|i| i.capabilities.iter().any(|c| c == "waveform"));
                    if wave_supported {
                        let fetching = app.live_wave_fetching.load(Ordering::Relaxed);
                        if ui
                            .add_enabled(
                                !fetching,
                                egui::Button::new(if fetching {
                                    "📡 正在拉取实时波形..."
                                } else {
                                    "📡 拉取实时波形 (WAVE_READ)"
                                })
                                .min_size(egui::vec2(ui.available_width(), 30.0)),
                            )
                            .clicked()
                        {
                            app.fetch_live_waveform_async(ui.ctx(), true);
                        }
                        ui.add_space(4.0);
                    }
                    if ui
                        .add_sized([ui.available_width(), 30.0], egui::Button::new("📂 打开本地 CSV / BMP"))
                        .clicked()
                    {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("DS100 波形/截图", &["csv", "bmp"])
                            .pick_file()
                        {
                            app.analyzer_state.load_path_async(path, ui.ctx());
                        }
                    }
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("内置调试示例:").size(12.0).color(TEXT_MUTED));
                    for (id, name) in [
                        ("pwm_10k", "10kHz PWM 振铃"),
                        ("power_ripple", "3.3V 电源纹波"),
                        ("phase_sine", "双通道 60° 相位差"),
                    ] {
                        if ui
                            .add_sized([ui.available_width(), 26.0], egui::Button::new(name))
                            .clicked()
                        {
                            app.analyzer_state.load_builtin_preset(id);
                        }
                    }

                    ui.separator();
                    let scanning = app.files_scanning.load(Ordering::Relaxed)
                        || app.drives_scanning.load(Ordering::Relaxed);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("ATK-DSO 盘文件").size(12.0).color(TEXT_MUTED));
                        if ui.small_button("刷新").clicked() {
                            app.refresh_drives_async(ui.ctx(), true);
                        }
                        if scanning {
                            ui.label(egui::RichText::new("正在刷新...").size(11.0).color(ACCENT_BLUE));
                        }
                    });
                    if app.analyzer_state.loading_file.load(Ordering::Relaxed) {
                        ui.label(egui::RichText::new("正在加载波形...").size(11.5).color(ACCENT_BLUE));
                    }
                    egui::ScrollArea::vertical()
                        .max_height((avail.y - 260.0).max(120.0))
                        .show(ui, |ui| {
                            if app.analyzer_state.device_files.is_empty() {
                                ui.label(
                                    egui::RichText::new(if scanning {
                                        "正在异步扫描 ATK-DSO 文件..."
                                    } else {
                                        "未发现挂载的 ATK-DSO 盘符或其中无 CSV/BMP。"
                                    })
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                                );
                            } else {
                                let files = app.analyzer_state.device_files.clone();
                                for f in files {
                                    if ui
                                        .add_sized(
                                            [ui.available_width(), 24.0],
                                            egui::Button::new(format!("{} ({} B)", f.name, f.size_bytes)),
                                        )
                                        .clicked()
                                    {
                                        app.analyzer_state
                                            .load_path_async(PathBuf::from(&f.path), ui.ctx());
                                    }
                                }
                            }
                        });
                });
            },
        );

        ui.add_space(8.0);

        // Center plot area
        ui.allocate_ui_with_layout(
            egui::vec2(center_w, avail.y),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                card_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (tab, label) in [
                            (PlotViewTab::TimeDomain, "时域波形"),
                            (PlotViewTab::FftSpectrum, "FFT 频谱"),
                            (PlotViewTab::BmpPreview, "BMP 截图"),
                        ] {
                            let active = app.analyzer_state.plot_tab == tab;
                            if ui
                                .selectable_label(
                                    active,
                                    egui::RichText::new(label)
                                        .strong()
                                        .color(if active { ACCENT_BLUE } else { TEXT_PRIMARY }),
                                )
                                .clicked()
                            {
                                app.analyzer_state.plot_tab = tab;
                            }
                        }
                        ui.separator();
                        ui.checkbox(&mut app.analyzer_state.show_ch_a, "CH A");
                        ui.checkbox(&mut app.analyzer_state.show_ch_b, "CH B");
                        ui.checkbox(&mut app.analyzer_state.enable_cursors, "双游标 Δt");
                    });

                    if let Some(err) = &app.analyzer_state.error_msg {
                        ui.label(egui::RichText::new(err).color(STATUS_RED));
                    }

                    if app.analyzer_state.enable_cursors && app.analyzer_state.plot_tab == PlotViewTab::TimeDomain {
                        let dt = (app.analyzer_state.cursor_x2 - app.analyzer_state.cursor_x1).abs();
                        let freq_str = if dt > 1e-12 {
                            format!("{:.2} Hz", 1.0 / dt)
                        } else {
                            "∞".into()
                        };
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("X1 (s):").size(12.0).color(TEXT_MUTED));
                            ui.add(egui::DragValue::new(&mut app.analyzer_state.cursor_x1).speed(1e-5));
                            ui.label(egui::RichText::new("X2 (s):").size(12.0).color(TEXT_MUTED));
                            ui.add(egui::DragValue::new(&mut app.analyzer_state.cursor_x2).speed(1e-5));
                            ui.label(
                                egui::RichText::new(format!("Δt = {:.6} s  |  1/Δt = {freq_str}", dt))
                                    .monospace()
                                    .size(12.0)
                                    .color(ACCENT_BLUE),
                            );
                        });
                    }

                    let plot_h = (ui.available_height() - 10.0).max(260.0);
                    match app.analyzer_state.plot_tab {
                        PlotViewTab::TimeDomain => {
                            if let Some(wf) = &app.analyzer_state.current_waveform {
                                Plot::new("time_domain_plot")
                                    .height(plot_h)
                                    .legend(egui_plot::Legend::default())
                                    .x_axis_label(&wf.xlabel)
                                    .y_axis_label(&wf.ylabel)
                                    .show(ui, |plot_ui| {
                                        if app.analyzer_state.show_ch_a
                                            && !app.analyzer_state.cached_time_ch_a.is_empty()
                                        {
                                            let pts = PlotPoints::new(
                                                app.analyzer_state.cached_time_ch_a.clone(),
                                            );
                                            plot_ui.line(
                                                Line::new(pts).name("CH A").color(CHA_COLOR).width(1.8_f32),
                                            );
                                        }
                                        if app.analyzer_state.show_ch_b
                                            && !app.analyzer_state.cached_time_ch_b.is_empty()
                                        {
                                            let pts = PlotPoints::new(
                                                app.analyzer_state.cached_time_ch_b.clone(),
                                            );
                                            plot_ui.line(
                                                Line::new(pts).name("CH B").color(CHB_COLOR).width(1.8_f32),
                                            );
                                        }
                                        if app.analyzer_state.enable_cursors {
                                            plot_ui.vline(
                                                VLine::new(app.analyzer_state.cursor_x1)
                                                    .color(ACCENT_BLUE)
                                                    .style(egui_plot::LineStyle::Dashed { length: 6.0 }),
                                            );
                                            plot_ui.vline(
                                                VLine::new(app.analyzer_state.cursor_x2)
                                                    .color(STATUS_AMBER)
                                                    .style(egui_plot::LineStyle::Dashed { length: 6.0 }),
                                            );
                                        }
                                    });
                            }
                        }
                        PlotViewTab::FftSpectrum => {
                            if app.analyzer_state.current_waveform.is_some() {
                                Plot::new("fft_plot")
                                    .height(plot_h)
                                    .legend(egui_plot::Legend::default())
                                    .x_axis_label("频率 / Hz")
                                    .y_axis_label("幅值 / dBV")
                                    .show(ui, |plot_ui| {
                                        if app.analyzer_state.show_ch_a
                                            && !app.analyzer_state.cached_fft_ch_a.is_empty()
                                        {
                                            let pts = PlotPoints::new(
                                                app.analyzer_state.cached_fft_ch_a.clone(),
                                            );
                                            plot_ui.line(
                                                Line::new(pts).name("CH A 频谱").color(CHA_COLOR).width(1.6_f32),
                                            );
                                        }
                                        if app.analyzer_state.show_ch_b
                                            && !app.analyzer_state.cached_fft_ch_b.is_empty()
                                        {
                                            let pts = PlotPoints::new(
                                                app.analyzer_state.cached_fft_ch_b.clone(),
                                            );
                                            plot_ui.line(
                                                Line::new(pts).name("CH B 频谱").color(CHB_COLOR).width(1.6_f32),
                                            );
                                        }
                                    });
                            }
                        }
                        PlotViewTab::BmpPreview => {
                            if let Some(tex) = &app.analyzer_state.bmp_texture {
                                let size = tex.size_vec2();
                                let scale = (ui.available_width() / size.x).min(plot_h / size.y);
                                ui.image((tex.id(), size * scale));
                            } else {
                                ui.label(
                                    egui::RichText::new("请在左侧选择一个 .bmp 截图文件以预览。")
                                        .color(TEXT_MUTED),
                                );
                            }
                        }
                    }
                });
            },
        );

        ui.add_space(8.0);

        // Right measurement & AI diagnostic summary card
        ui.allocate_ui_with_layout(
            egui::vec2(right_w, avail.y),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                card_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        section_heading(ui, "自动测量与诊断");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let Some(analysis) = &app.analyzer_state.current_analysis {
                                if ui.small_button("导出 JSON").clicked() {
                                    if let Some(path) = rfd::FileDialog::new()
                                        .set_file_name("ds100_analysis.json")
                                        .save_file()
                                    {
                                        if let Ok(txt) = serde_json::to_string_pretty(analysis) {
                                            let _ = std::fs::write(&path, txt);
                                            app.set_toast(
                                                format!("报告已导出: {}", path.display()),
                                                false,
                                            );
                                        }
                                    }
                                }
                            }
                        });
                    });

                    egui::ScrollArea::vertical().show(ui, |ui| {
                        if let Some(analysis) = &app.analyzer_state.current_analysis {
                            if !analysis.anomalies.is_empty() {
                                egui::Frame::none()
                                    .fill(STATUS_AMBER.linear_multiply(0.14))
                                    .stroke(egui::Stroke::new(1.0_f32, STATUS_AMBER.linear_multiply(0.5)))
                                    .rounding(egui::Rounding::same(8.0))
                                    .inner_margin(egui::Margin::same(8.0))
                                    .show(ui, |ui| {
                                        ui.label(
                                            egui::RichText::new("⚠ 自动异常提示")
                                                .strong()
                                                .color(STATUS_AMBER),
                                        );
                                        for a in &analysis.anomalies {
                                            ui.label(egui::RichText::new(format!("• {a}")).size(12.0));
                                        }
                                    });
                                ui.add_space(8.0);
                            }

                            if let Some(two) = &analysis.two_channel {
                                if let (Some(deg), Some(dt)) = (two.phase_diff_deg, two.time_delay_s) {
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "双通道相位差: {deg:+.1}°  |  时延: {:.3} µs",
                                            dt * 1e6
                                        ))
                                        .monospace()
                                        .size(12.0)
                                        .color(ACCENT_BLUE),
                                    );
                                    ui.add_space(6.0);
                                }
                            }

                            for (name, m) in &analysis.channels {
                                let col = if name.contains('A') { CHA_COLOR } else { CHB_COLOR };
                                egui::Frame::none()
                                    .fill(BG_CONTROL)
                                    .stroke(egui::Stroke::new(1.0_f32, col.linear_multiply(0.4)))
                                    .rounding(egui::Rounding::same(8.0))
                                    .inner_margin(egui::Margin::same(9.0))
                                    .show(ui, |ui| {
                                        ui.label(egui::RichText::new(name).strong().color(col));
                                        egui::Grid::new(format!("grid_{name}"))
                                            .num_columns(2)
                                            .spacing([14.0, 4.0])
                                            .show(ui, |ui| {
                                                metric_row(ui, "峰峰值 Vpp", format!("{:.4} V", m.v_pp));
                                                metric_row(ui, "最大值 / 最小值", format!("{:.3} / {:.3} V", m.v_max, m.v_min));
                                                metric_row(ui, "平均值 / RMS", format!("{:.3} / {:.3} V", m.v_avg, m.v_rms));
                                                metric_row(ui, "交流纹波 AC RMS", format!("{:.4} V", m.v_ac_rms));
                                                metric_row(
                                                    ui,
                                                    "频率 / 占空比",
                                                    format!(
                                                        "{}  /  {}",
                                                        m.freq_hz
                                                            .map(fmt_freq)
                                                            .unwrap_or_else(|| "—".into()),
                                                        m.duty_cycle_pct
                                                            .map(|d| format!("{d:.1}%"))
                                                            .unwrap_or_else(|| "—".into())
                                                    ),
                                                );
                                                metric_row(
                                                    ui,
                                                    "上升 / 下降时间",
                                                    format!(
                                                        "{} / {}",
                                                        m.rise_time_s
                                                            .map(fmt_time)
                                                            .unwrap_or_else(|| "—".into()),
                                                        m.fall_time_s
                                                            .map(fmt_time)
                                                            .unwrap_or_else(|| "—".into())
                                                    ),
                                                );
                                                metric_row(
                                                    ui,
                                                    "过冲 / THD",
                                                    format!(
                                                        "{} / {}",
                                                        m.overshoot_pct
                                                            .map(|o| format!("{o:.1}%"))
                                                            .unwrap_or_else(|| "—".into()),
                                                        m.thd_pct
                                                            .map(|t| format!("{t:.1}%"))
                                                            .unwrap_or_else(|| "—".into())
                                                    ),
                                                );
                                                metric_row(
                                                    ui,
                                                    "FFT 主频",
                                                    m.dominant_freq_hz
                                                        .map(fmt_freq)
                                                        .unwrap_or_else(|| "—".into()),
                                                );
                                            });
                                    });
                                ui.add_space(8.0);
                            }
                        } else {
                            ui.label(
                                egui::RichText::new("请在左侧选择一个预设或 CSV/BMP 文件。")
                                    .size(12.0)
                                    .color(TEXT_MUTED),
                            );
                        }
                    });
                });
            },
        );
    });
}

fn metric_row(ui: &mut egui::Ui, label: &str, val: String) {
    ui.label(egui::RichText::new(label).size(12.0).color(TEXT_MUTED));
    ui.label(egui::RichText::new(val).monospace().size(12.0).color(TEXT_PRIMARY));
    ui.end_row();
}

fn fmt_freq(hz: f64) -> String {
    if hz >= 1_000_000.0 {
        format!("{:.3} MHz", hz / 1_000_000.0)
    } else if hz >= 1_000.0 {
        format!("{:.3} kHz", hz / 1_000.0)
    } else {
        format!("{hz:.2} Hz")
    }
}

fn fmt_time(s: f64) -> String {
    if s < 1e-6 {
        format!("{:.1} ns", s * 1e9)
    } else if s < 1e-3 {
        format!("{:.2} µs", s * 1e6)
    } else {
        format!("{:.3} ms", s * 1e3)
    }
}

fn compute_fft_curve(vals: &[f64], sr: f64) -> Vec<[f64; 2]> {
    if vals.len() < 16 || sr <= 0.0 {
        return Vec::new();
    }
    let max_n = vals.len().min(16384);
    let n = max_n.next_power_of_two() / if max_n.is_power_of_two() { 1 } else { 2 };
    if n < 16 {
        return Vec::new();
    }
    let mean = vals[..n].iter().sum::<f64>() / n as f64;
    let mut buf: Vec<Complex<f64>> = Vec::with_capacity(n);
    let mut wsum = 0.0;
    for (i, &v) in vals[..n].iter().enumerate() {
        let w = 0.5 * (1.0 - (2.0 * PI * i as f64 / (n - 1) as f64).cos());
        wsum += w;
        buf.push(Complex::new((v - mean) * w, 0.0));
    }
    let mut planner = FftPlanner::new();
    planner.plan_fft_forward(n).process(&mut buf);
    (1..n / 2)
        .map(|k| {
            let amp = (2.0 * buf[k].norm()) / wsum.max(1e-12);
            let dbv = 20.0 * (amp / std::f64::consts::SQRT_2).max(1e-9).log10();
            [k as f64 * sr / n as f64, dbv]
        })
        .collect()
}
