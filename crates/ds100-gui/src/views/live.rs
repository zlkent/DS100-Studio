//! Live oscilloscope mirror + direct parameter/menu/siggen controls + WAVE_READ + collapsible hardware keys.

use crate::app::{run_quick_action, send_raw_step, Ds100StudioApp};
use crate::theme::*;
use ds100_bridge::BridgeSnapshot;
use ds100_core::{
    ctrl_action, QuickActionId, ScopeState, SignalConfig, SignalKind, SCREEN_HEIGHT, SCREEN_WIDTH,
};
use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub fn render(app: &mut Ds100StudioApp, ui: &mut egui::Ui, ctx: &egui::Context, snap: &BridgeSnapshot) {
    let avail = ui.available_size();
    let right_width = 415.0f32.min((avail.x * 0.38).max(340.0));

    ui.horizontal_top(|ui| {
        // Left: Oscilloscope screen viewport
        let left_w = (ui.available_width() - right_width - 12.0).max(480.0);
        ui.allocate_ui_with_layout(
            egui::vec2(left_w, avail.y),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                card_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        section_heading(ui, "实时示波器画面 (480 × 320)");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.checkbox(&mut app.pixel_perfect_1x, "1:1 原始像素");
                            if let Some(info) = &snap.device_info {
                                ui.label(
                                    egui::RichText::new(&info.model)
                                        .size(12.0)
                                        .color(TEXT_MUTED),
                                );
                            }
                        });
                    });
                    ui.add_space(6.0);

                    let box_w = ui.available_width();
                    let box_h = (ui.available_height() - 36.0).max(320.0);
                    let (draw_w, draw_h) = if app.pixel_perfect_1x {
                        (SCREEN_WIDTH as f32, SCREEN_HEIGHT as f32)
                    } else {
                        let scale = (box_w / SCREEN_WIDTH as f32).min(box_h / SCREEN_HEIGHT as f32);
                        (SCREEN_WIDTH as f32 * scale, SCREEN_HEIGHT as f32 * scale)
                    };

                    let (rect, resp) = ui.allocate_exact_size(
                        egui::vec2(box_w, box_h),
                        egui::Sense::hover(),
                    );
                    ui.painter()
                        .rect_filled(rect, egui::Rounding::same(8.0), egui::Color32::from_rgb(6, 9, 14));

                    let img_rect = egui::Rect::from_center_size(
                        rect.center(),
                        egui::vec2(draw_w, draw_h),
                    );
                    if let Some(tex) = &app.screen_texture {
                        ui.painter().image(
                            tex.id(),
                            img_rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                        ui.painter().rect_stroke(
                            img_rect,
                            egui::Rounding::same(4.0),
                            egui::Stroke::new(1.0_f32, BORDER_SUBTLE),
                        );
                    } else {
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "请点击右上角「连接设备」\n支持 DS100-Remote 固件 USB 实机 或 内置仿真器 (Demo)",
                            egui::FontId::proportional(15.0),
                            TEXT_MUTED,
                        );
                    }

                    // Hover coordinate readout
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if let Some(pos) = resp.hover_pos() {
                            if img_rect.contains(pos) {
                                let px = (((pos.x - img_rect.min.x) / img_rect.width())
                                    * SCREEN_WIDTH as f32)
                                    .clamp(0.0, 479.0) as usize;
                                let py = (((pos.y - img_rect.min.y) / img_rect.height())
                                    * SCREEN_HEIGHT as f32)
                                    .clamp(0.0, 319.0) as usize;
                                ui.label(
                                    egui::RichText::new(format!("坐标: ({px}, {py})"))
                                        .monospace()
                                        .size(12.0)
                                        .color(ACCENT_BLUE),
                                );
                            }
                        }
                        if let Some(sim) = &snap.sim_state {
                            ui.label(
                                egui::RichText::new(format!(
                                    "时基: {}/div  |  CH A: {}/div  |  CH B: {}/div  |  当前: CH{}",
                                    sim.timebase_label,
                                    sim.ch_a_scale_label,
                                    sim.ch_b_scale_label,
                                    if sim.active_channel == 0 { "A" } else { "B" }
                                ))
                                .monospace()
                                .size(12.0)
                                .color(TEXT_MUTED),
                            );
                        }
                    });
                });
            },
        );

        ui.add_space(8.0);

        // Right: Scrollable control cards
        ui.allocate_ui_with_layout(
            egui::vec2(right_width, avail.y),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let enabled = snap.connected;
                    let control_supported = enabled
                        && snap
                            .device_info
                            .as_ref()
                            .is_some_and(|i| i.capabilities.iter().any(|c| c == "control"));
                    let st_opt = snap.scope_state.clone();

                    ui.add_enabled_ui(enabled, |ui| {
                        // Card 1: Direct Acquisition & Trigger Controls
                        card_frame().show(ui, |ui| {
                            ui.horizontal(|ui| {
                                section_heading(ui, "采集与触发直控");
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if control_supported && ui.small_button("🔄 同步状态").clicked() {
                                        app.refresh_scope_state_async(ctx);
                                    }
                                });
                            });
                            ui.columns(2, |cols| {
                                if cols[0]
                                    .add_sized(
                                        [cols[0].available_width(), 32.0],
                                        egui::Button::new(
                                            egui::RichText::new("⚡ AUTO 自动波形")
                                                .strong()
                                                .color(ACCENT_BLUE),
                                        ),
                                    )
                                    .clicked()
                                {
                                    run_quick_action(app, ctx, QuickActionId::Auto);
                                }
                                if cols[1]
                                    .add_sized(
                                        [cols[1].available_width(), 32.0],
                                        egui::Button::new(
                                            egui::RichText::new("⏯ 运行 / 暂停").strong(),
                                        ),
                                    )
                                    .clicked()
                                {
                                    run_quick_action(app, ctx, QuickActionId::RunPause);
                                }
                            });

                            if let Some(st) = &st_opt {
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("时基档位:").color(TEXT_MUTED).size(12.0));
                                    if ui.button(" − ").clicked() {
                                        let next = (st.timebase_ui - 1).max(0);
                                        app.send_scope_control(ctx, ctrl_action::SET_TIMEBASE_UI, next as u16, 0, 0);
                                    }
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "#{} ({:.2} MSa/s)",
                                            st.timebase_ui,
                                            st.sample_rate_hz as f64 / 1_000_000.0
                                        ))
                                        .monospace()
                                        .size(12.0)
                                        .color(ACCENT_BLUE),
                                    );
                                    if ui.button(" + ").clicked() {
                                        let next = (st.timebase_ui + 1).min(29);
                                        app.send_scope_control(ctx, ctrl_action::SET_TIMEBASE_UI, next as u16, 0, 0);
                                    }
                                });

                                ui.horizontal_wrapped(|ui| {
                                    ui.label(egui::RichText::new("触发:").color(TEXT_MUTED).size(12.0));
                                    for (idx, lbl) in [(0u16, "自动"), (1, "普通"), (2, "单次")] {
                                        let active = st.trigger_mode as u16 == idx;
                                        if ui.selectable_label(active, lbl).clicked() {
                                            app.send_scope_control(ctx, ctrl_action::SET_TRIGGER_MODE, idx, 0, 0);
                                        }
                                    }
                                    ui.separator();
                                    for (src, lbl) in [(1u16, "CH A"), (2, "CH B")] {
                                        let active = st.trigger_source as u16 == src;
                                        if ui.selectable_label(active, lbl).clicked() {
                                            app.send_scope_control(ctx, ctrl_action::SET_TRIGGER_SRC_LEVEL, src, 0, 1);
                                        }
                                    }
                                    ui.separator();
                                    for (edge, lbl) in [(1u16, "↑ 上升沿"), (2, "↓ 下降沿")] {
                                        let active = st.trigger_edge as u16 == edge;
                                        if ui.selectable_label(active, lbl).clicked() {
                                            app.send_scope_control(ctx, ctrl_action::SET_TRIGGER_EDGE, edge, 0, 0);
                                        }
                                    }
                                });

                                ui.horizontal_wrapped(|ui| {
                                    ui.label(egui::RichText::new("触发电平:").color(TEXT_MUTED).size(12.0));
                                    if ui.button(" − ").clicked() {
                                        let lvl = st.trigger_level.saturating_sub(10);
                                        app.send_scope_control(
                                            ctx,
                                            ctrl_action::SET_TRIGGER_SRC_LEVEL,
                                            st.trigger_source.clamp(1, 2) as u16,
                                            lvl as u16,
                                            0,
                                        );
                                    }
                                    ui.label(
                                        egui::RichText::new(format!("{}", st.trigger_level))
                                            .monospace()
                                            .size(12.0),
                                    );
                                    if ui.button(" + ").clicked() {
                                        let lvl = st.trigger_level.saturating_add(10);
                                        app.send_scope_control(
                                            ctx,
                                            ctrl_action::SET_TRIGGER_SRC_LEVEL,
                                            st.trigger_source.clamp(1, 2) as u16,
                                            lvl as u16,
                                            0,
                                        );
                                    }
                                    if ui.button("归零").clicked() {
                                        app.send_scope_control(
                                            ctx,
                                            ctrl_action::SET_TRIGGER_SRC_LEVEL,
                                            st.trigger_source.clamp(1, 2) as u16,
                                            0,
                                            0,
                                        );
                                    }
                                });

                                ui.horizontal_wrapped(|ui| {
                                    ui.label(egui::RichText::new("时基模式:").color(TEXT_MUTED).size(12.0));
                                    for (m, lbl) in [(0u16, "Y-T"), (1, "缩放"), (2, "滚动/XY")] {
                                        if ui.selectable_label(st.timebase_mode as u16 == m, lbl).clicked() {
                                            app.send_scope_control(ctx, ctrl_action::SET_TIMEBASE_MODE, m, 0, 0);
                                        }
                                    }
                                    ui.separator();
                                    let max_sp = st.max_speed != 0;
                                    if ui.selectable_label(max_sp, "⚡ 最高速 200M").clicked() {
                                        app.send_scope_control(ctx, ctrl_action::SET_MAX_SPEED, u16::from(!max_sp), 0, 0);
                                    }
                                });
                            } else {
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new("当前固件未声明 control 能力；请刷入新版 V5.4 rle7 固件以启用全功能直控。")
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                );
                            }
                        });

                        // Card 2: CH A & CH B Direct Channel Settings
                        if let Some(st) = &st_opt {
                            ui.add_space(8.0);
                            card_frame().show(ui, |ui| {
                                section_heading(ui, "通道参数直控 (CH A / CH B)");
                                channel_direct_controls(app, ui, ctx, 1, st);
                                ui.separator();
                                channel_direct_controls(app, ui, ctx, 2, st);
                            });

                            // Card 3: Built-in Signal Generator
                            ui.add_space(8.0);
                            card_frame().show(ui, |ui| {
                                section_heading(ui, "内置信号发生器 (直接硬件输出)");
                                ui.horizontal_wrapped(|ui| {
                                    for (w, lbl) in [
                                        (0u8, "关闭"),
                                        (1, "正弦"),
                                        (2, "方波"),
                                        (3, "三角"),
                                        (4, "锯齿"),
                                    ] {
                                        if ui.selectable_label(app.siggen_wave == w, lbl).clicked() {
                                            app.siggen_wave = w;
                                        }
                                    }
                                });
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("频率(Hz):").size(12.0).color(TEXT_MUTED));
                                    ui.add(
                                        egui::DragValue::new(&mut app.siggen_freq_hz)
                                            .range(1..=10_000_000)
                                            .speed(100.0),
                                    );
                                    for (hz, lbl) in [
                                        (1_000u32, "1k"),
                                        (10_000, "10k"),
                                        (100_000, "100k"),
                                        (1_000_000, "1M"),
                                    ] {
                                        if ui.small_button(lbl).clicked() {
                                            app.siggen_freq_hz = hz;
                                        }
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("幅值(V):").size(12.0).color(TEXT_MUTED));
                                    ui.add(
                                        egui::DragValue::new(&mut app.siggen_amp_v)
                                            .range(0.1..=3.0)
                                            .speed(0.05)
                                            .fixed_decimals(2),
                                    );
                                    ui.label(egui::RichText::new("占空比(%):").size(12.0).color(TEXT_MUTED));
                                    ui.add(
                                        egui::DragValue::new(&mut app.siggen_duty_pct)
                                            .range(1.0..=99.0)
                                            .speed(1.0)
                                            .fixed_decimals(1),
                                    );
                                });
                                ui.horizontal(|ui| {
                                    if ui
                                        .add_sized(
                                            [ui.available_width(), 28.0],
                                            egui::Button::new(
                                                egui::RichText::new("📤 应用到内置信号发生器")
                                                    .strong()
                                                    .color(ACCENT_BLUE),
                                            ),
                                        )
                                        .clicked()
                                    {
                                        app.send_siggen_apply(ctx);
                                    }
                                });
                                ui.label(
                                    egui::RichText::new(format!(
                                        "当前硬件状态: wave={} | {} Hz | {:.2} V | {:.1}%",
                                        match st.gen_wave {
                                            0 => "关",
                                            1 => "正弦",
                                            2 => "方波",
                                            3 => "三角",
                                            4 => "锯齿",
                                            _ => "?",
                                        },
                                        st.gen_freq_hz,
                                        st.gen_amp_v,
                                        st.gen_duty_pct
                                    ))
                                    .monospace()
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                                );
                            });

                            // Card 5: Device Menu Settings (Language / Math / Persistence / Backlight)
                            ui.add_space(8.0);
                            card_frame().show(ui, |ui| {
                                section_heading(ui, "菜单功能直控 (语言 / 运算 / 余晖 / 背光)");
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(egui::RichText::new("语言:").size(12.0).color(TEXT_MUTED));
                                    for (l, lbl) in [(0u16, "简体"), (1, "繁體"), (2, "EN")] {
                                        if ui.selectable_label(st.lang as u16 == l, lbl).clicked() {
                                            app.send_scope_control(ctx, ctrl_action::SET_LANG, l, 0, 0);
                                        }
                                    }
                                    ui.separator();
                                    ui.label(egui::RichText::new("余晖:").size(12.0).color(TEXT_MUTED));
                                    for (p, lbl) in [(0u16, "关"), (1, "短"), (2, "长")] {
                                        if ui.selectable_label(st.persistence as u16 == p, lbl).clicked() {
                                            app.send_scope_control(ctx, ctrl_action::SET_PERSISTENCE, p, 0, 0);
                                        }
                                    }
                                });
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(egui::RichText::new("运算:").size(12.0).color(TEXT_MUTED));
                                    for (m, lbl) in [
                                        (0u16, "关"),
                                        (1, "A+B"),
                                        (2, "A-B"),
                                        (3, "A×B"),
                                        (4, "A÷B"),
                                        (5, "FFT"),
                                    ] {
                                        if ui.selectable_label(st.math_mode as u16 == m, lbl).clicked() {
                                            app.send_scope_control(ctx, ctrl_action::SET_MATH_MODE, m, 0, 0);
                                        }
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("背光:").size(12.0).color(TEXT_MUTED));
                                    for pct in [25u16, 50, 75, 100] {
                                        let active = (st.backlight_pct - pct as f32).abs() < 8.0;
                                        if ui.selectable_label(active, format!("{pct}%")).clicked() {
                                            app.send_scope_control(ctx, ctrl_action::SET_BACKLIGHT, pct, 0, 0);
                                        }
                                    }
                                });
                            });
                        }

                        ui.add_space(8.0);
                        // Advanced collapsible raw hardware P/A/M/E buttons & dual wheels
                        card_frame().show(ui, |ui| {
                            egui::CollapsingHeader::new(
                                egui::RichText::new("高级：原机实体按键与双拨轮 (P/A/M/E)")
                                    .size(13.0)
                                    .color(TEXT_MUTED),
                            )
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    if ui.button("🔀 切换通道").clicked() {
                                        run_quick_action(app, ctx, QuickActionId::Channel);
                                    }
                                    if ui.button("↩ 退出/回中").clicked() {
                                        run_quick_action(app, ctx, QuickActionId::CenterExit);
                                    }
                                });
                                ui.columns(4, |cols| {
                                    motion_button(app, &mut cols[0], "← 左", QuickActionId::Left);
                                    motion_button(app, &mut cols[1], "→ 右", QuickActionId::Right);
                                    motion_button(app, &mut cols[2], "↑ 上", QuickActionId::Up);
                                    motion_button(app, &mut cols[3], "↓ 下", QuickActionId::Down);
                                });
                                ui.add_space(4.0);
                                ui.columns(4, |cols| {
                                    for (idx, (bit, name, double_act)) in [
                                        (1u8, "P", QuickActionId::DoubleP),
                                        (2u8, "A", QuickActionId::DoubleA),
                                        (4u8, "M", QuickActionId::DoubleM),
                                        (8u8, "E", QuickActionId::DoubleE),
                                    ]
                                    .into_iter()
                                    .enumerate()
                                    {
                                        let ui_c = &mut cols[idx];
                                        let held = (app.hold_mask & bit) != 0;
                                        if ui_c
                                            .add_sized(
                                                [ui_c.available_width(), 28.0],
                                                egui::Button::new(
                                                    egui::RichText::new(name).strong().size(13.0),
                                                ),
                                            )
                                            .clicked()
                                        {
                                            send_raw_step(app, ctx, bit, 0, 0);
                                        }
                                        let hold_btn = egui::Button::new(
                                            egui::RichText::new(if held { "松开" } else { "按住" })
                                                .size(11.0)
                                                .color(if held { BG_MAIN } else { TEXT_MUTED }),
                                        )
                                        .fill(if held { STATUS_AMBER } else { BG_CONTROL });
                                        if ui_c
                                            .add_sized([ui_c.available_width(), 22.0], hold_btn)
                                            .clicked()
                                        {
                                            app.hold_mask ^= bit;
                                            send_raw_step(app, ctx, app.hold_mask, 0, 0);
                                        }
                                        if ui_c
                                            .add_sized(
                                                [ui_c.available_width(), 20.0],
                                                egui::Button::new(
                                                    egui::RichText::new("双击").size(10.5),
                                                ),
                                            )
                                            .clicked()
                                        {
                                            run_quick_action(app, ctx, double_act);
                                        }
                                    }
                                });
                                ui.add_space(6.0);
                                ui.columns(2, |cols| {
                                    wheel_control(app, &mut cols[0], ctx, "拨轮 I (水平/时基)", 0);
                                    wheel_control(app, &mut cols[1], ctx, "拨轮 II (垂直/量程)", 1);
                                });
                            });
                        });
                    });

                    // Live WAVE_READ stream card (when firmware declares "waveform" capability)
                    let wave_supported = snap.connected
                        && snap
                            .device_info
                            .as_ref()
                            .is_some_and(|i| i.capabilities.iter().any(|c| c == "waveform"));
                    if wave_supported {
                        ui.add_space(8.0);
                        card_frame().show(ui, |ui| {
                            section_heading(ui, "实时波形数据流 (WAVE_READ)");
                            let fetching = app.live_wave_fetching.load(Ordering::Relaxed);
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .add_enabled(
                                        !fetching,
                                        egui::Button::new(if fetching {
                                            "⏳ 拉取中..."
                                        } else {
                                            "📡 拉取实时波形"
                                        }),
                                    )
                                    .clicked()
                                {
                                    app.fetch_live_waveform_async(ctx, false);
                                }
                                ui.checkbox(&mut app.live_wave_auto, "自动刷新 (4Hz)");
                                if ui
                                    .add_enabled(
                                        app.last_live_wave.is_some(),
                                        egui::Button::new("📊 送入波形分析 / FFT"),
                                    )
                                    .clicked()
                                {
                                    if let Some(wave) = app.last_live_wave.clone() {
                                        app.analyzer_state
                                            .load_live_waveform(wave, "实时数据流 (WAVE_READ)");
                                        app.active_tab = crate::app::ActiveTab::Analyzer;
                                    }
                                }
                            });
                            if let Some(analysis) = &app.last_live_analysis {
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "点数: {}   采样率: {:.2} kSa/s",
                                        analysis.sample_count,
                                        analysis.sample_rate_hz / 1000.0
                                    ))
                                    .monospace()
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                                );
                                for (name, ch) in &analysis.channels {
                                    let freq_str = ch
                                        .freq_hz
                                        .map(|f| format!("{f:.1} Hz"))
                                        .unwrap_or_else(|| "--".into());
                                    let duty_str = ch
                                        .duty_cycle_pct
                                        .map(|d| format!("{d:.1}%"))
                                        .unwrap_or_else(|| "--".into());
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{name}: Vpp {:.3}V  Vrms {:.3}V  Freq {freq_str}  Duty {duty_str}",
                                            ch.v_pp, ch.v_rms
                                        ))
                                        .monospace()
                                        .size(11.5)
                                        .color(ACCENT_BLUE),
                                    );
                                }
                            } else {
                                ui.label(
                                    egui::RichText::new("点击「拉取实时波形」或开启自动刷新，直接读取 DMA 原始采样与标定系数。")
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                );
                            }
                        });
                    }

                    // Card 3: Simulator signal presets (only in simulator mode)
                    if snap.mode == "simulator" {
                        ui.add_space(8.0);
                        card_frame().show(ui, |ui| {
                            section_heading(ui, "仿真信号快速切换 (供调试与 AI 验测)");
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("标准 1kHz 正弦 + PWM").clicked() {
                                    apply_sim_preset(
                                        app,
                                        ctx,
                                        SignalConfig::default_ch_a(),
                                        SignalConfig::default_ch_b(),
                                    );
                                }
                                if ui.button("3.3V 电源纹波异常").clicked() {
                                    apply_sim_preset(
                                        app,
                                        ctx,
                                        SignalConfig {
                                            kind: SignalKind::NoisySine,
                                            freq_hz: 50_000.0,
                                            vpp: 0.25,
                                            offset_v: 3.30,
                                            duty_pct: 50.0,
                                            noise_vrms: 0.04,
                                            phase_deg: 0.0,
                                        },
                                        SignalConfig {
                                            kind: SignalKind::Sine,
                                            freq_hz: 1_000.0,
                                            vpp: 0.005,
                                            offset_v: 0.0,
                                            duty_pct: 50.0,
                                            noise_vrms: 0.001,
                                            phase_deg: 0.0,
                                        },
                                    );
                                }
                                if ui.button("10kHz PWM 20% 占空比").clicked() {
                                    apply_sim_preset(
                                        app,
                                        ctx,
                                        SignalConfig {
                                            kind: SignalKind::Pwm,
                                            freq_hz: 10_000.0,
                                            vpp: 3.3,
                                            offset_v: 1.65,
                                            duty_pct: 20.0,
                                            noise_vrms: 0.02,
                                            phase_deg: 0.0,
                                        },
                                        SignalConfig::default_ch_b(),
                                    );
                                }
                            });
                        });
                    }

                    // Card 4: AI & user activity log
                    ui.add_space(8.0);
                    card_frame().show(ui, |ui| {
                        section_heading(ui, "AI 协同与设备操作日志");
                        if snap.logs.is_empty() {
                            ui.label(
                                egui::RichText::new("暂无操作记录；AI Skill 调用或按键操作会实时显示在此。")
                                    .size(12.0)
                                    .color(TEXT_MUTED),
                            );
                        } else {
                            for entry in snap.logs.iter().rev().take(8) {
                                let col = if entry.ok { TEXT_PRIMARY } else { STATUS_RED };
                                ui.horizontal(|ui| {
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
                                    ui.label(egui::RichText::new(&entry.message).size(12.0).color(col));
                                });
                            }
                        }
                    });
                });
            },
        );
    });
}

fn motion_button(
    app: &mut Ds100StudioApp,
    ui: &mut egui::Ui,
    label: &str,
    action: QuickActionId,
) {
    let resp = ui.add_sized([ui.available_width(), 28.0], egui::Button::new(label));
    if resp.drag_started() || resp.is_pointer_button_down_on() {
        if app.active_motion.is_none() {
            let stop = Arc::new(AtomicBool::new(false));
            app.active_motion = Some(Arc::clone(&stop));
            app.ctrl.start_motion_bg(action, stop, "gui-motion");
        }
    } else if let Some(stop) = app.active_motion.as_ref() {
        if !ui.input(|i| i.pointer.any_down()) {
            stop.store(true, Ordering::Relaxed);
            app.active_motion = None;
        }
    }
}

fn wheel_control(
    app: &Ds100StudioApp,
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    title: &str,
    wheel_idx: usize,
) {
    egui::Frame::none()
        .fill(BG_CONTROL)
        .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
        .rounding(egui::Rounding::same(8.0))
        .inner_margin(egui::Margin::same(8.0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(title).size(12.0).color(TEXT_MUTED));
            ui.horizontal(|ui| {
                if ui.button(" ◀ -1 ").clicked() {
                    let (w1, w2) = if wheel_idx == 0 { (-1, 0) } else { (0, -1) };
                    send_raw_step(app, ctx, app.hold_mask, w1, w2);
                }
                if ui.button(" +1 ▶ ").clicked() {
                    let (w1, w2) = if wheel_idx == 0 { (1, 0) } else { (0, 1) };
                    send_raw_step(app, ctx, app.hold_mask, w1, w2);
                }
            });
            let resp = ui.allocate_response(egui::vec2(ui.available_width(), 16.0), egui::Sense::hover());
            if resp.hovered() {
                let scroll = ui.input(|i| i.smooth_scroll_delta.y);
                if scroll.abs() > 8.0 {
                    let step = if scroll > 0.0 { 1 } else { -1 };
                    let (w1, w2) = if wheel_idx == 0 { (step, 0) } else { (0, step) };
                    send_raw_step(app, ctx, app.hold_mask, w1, w2);
                }
            }
            ui.painter().text(
                resp.rect.center(),
                egui::Align2::CENTER_CENTER,
                "悬停支持鼠标滚轮",
                egui::FontId::proportional(10.5),
                TEXT_MUTED,
            );
        });
}

fn apply_sim_preset(
    app: &mut Ds100StudioApp,
    ctx: &egui::Context,
    ch_a: SignalConfig,
    ch_b: SignalConfig,
) {
    app.sim_ch_a = ch_a.clone();
    app.sim_ch_b = ch_b.clone();
    let ctrl = Arc::clone(&app.ctrl);
    let ctx = ctx.clone();
    app.rt.spawn(async move {
        let _ = ctrl.set_sim_signal(0, ch_a, "gui-preset").await;
        let _ = ctrl.set_sim_signal(1, ch_b, "gui-preset").await;
        ctx.request_repaint();
    });
}

fn channel_direct_controls(
    app: &Ds100StudioApp,
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    ch: u16,
    st: &ScopeState,
) {
    let (label, enabled, vdiv, coupling_dc, probe, invert, offset, color) = if ch == 1 {
        (
            "CH A",
            st.ch1_enabled,
            st.ch1_vdiv,
            st.ch1_coupling_dc,
            st.ch1_probe,
            st.ch1_invert,
            st.ch1_offset,
            ACCENT_BLUE,
        )
    } else {
        (
            "CH B",
            st.ch2_enabled,
            st.ch2_vdiv,
            st.ch2_coupling_dc,
            st.ch2_probe,
            st.ch2_invert,
            st.ch2_offset,
            STATUS_GREEN,
        )
    };
    ui.horizontal_wrapped(|ui| {
        if ui
            .selectable_label(enabled, egui::RichText::new(label).strong().color(color))
            .clicked()
        {
            app.send_scope_control(ctx, ctrl_action::SET_CHANNEL_ENABLE, ch, u16::from(!enabled), 0);
        }
        if ui.small_button("V−").clicked() {
            let next = vdiv.saturating_sub(1);
            app.send_scope_control(ctx, ctrl_action::SET_VDIV, ch, next as u16, 0);
        }
        ui.label(egui::RichText::new(format!("#{vdiv}")).monospace().size(11.5));
        if ui.small_button("V+").clicked() {
            let next = (vdiv + 1).min(12);
            app.send_scope_control(ctx, ctrl_action::SET_VDIV, ch, next as u16, 0);
        }
        if ui.selectable_label(!coupling_dc, "AC").clicked() {
            app.send_scope_control(ctx, ctrl_action::SET_COUPLING, ch, 0, 0);
        }
        if ui.selectable_label(coupling_dc, "DC").clicked() {
            app.send_scope_control(ctx, ctrl_action::SET_COUPLING, ch, 1, 0);
        }
        for (p_idx, p_lbl) in [(0u16, "1X"), (3, "10X"), (6, "100X")] {
            if ui.selectable_label(probe as u16 == p_idx, p_lbl).clicked() {
                app.send_scope_control(ctx, ctrl_action::SET_PROBE, ch, p_idx, 0);
            }
        }
        if ui.selectable_label(invert, "反相").clicked() {
            app.send_scope_control(ctx, ctrl_action::SET_INVERT, ch, u16::from(!invert), 0);
        }
    });
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("偏移:").size(11.5).color(TEXT_MUTED));
        if ui.small_button("↓").clicked() {
            app.send_scope_control(ctx, ctrl_action::SET_OFFSET, ch, offset.saturating_sub(25) as u16, 0);
        }
        ui.label(egui::RichText::new(format!("{offset}")).monospace().size(11.5));
        if ui.small_button("↑").clicked() {
            app.send_scope_control(ctx, ctrl_action::SET_OFFSET, ch, offset.saturating_add(25) as u16, 0);
        }
        if ui.small_button("归零").clicked() {
            app.send_scope_control(ctx, ctrl_action::SET_OFFSET, ch, 0, 0);
        }
    });
}
