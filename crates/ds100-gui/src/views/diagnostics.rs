//! Protocol telemetry, screenshot folder settings, and AI Skill integration instructions.

use crate::app::Ds100StudioApp;
use crate::theme::*;
use ds100_bridge::BridgeSnapshot;
use eframe::egui;

pub fn render(app: &mut Ds100StudioApp, ui: &mut egui::Ui, ctx: &egui::Context, snap: &BridgeSnapshot) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.columns(2, |cols| {
            // Left: Protocol diagnostics
            card_frame().show(&mut cols[0], |ui| {
                section_heading(ui, "USB / SCSI 协议遥测诊断");
                if let Some(diag) = &snap.diagnostics {
                    egui::Grid::new("diag_grid")
                        .num_columns(2)
                        .spacing([20.0, 6.0])
                        .show(ui, |ui| {
                            row(ui, "总请求数", diag.requests.to_string());
                            row(ui, "总接收字节", format!("{} bytes", diag.received_bytes));
                            row(
                                ui,
                                "延迟 p50 / p95",
                                format!(
                                    "{} / {}",
                                    diag.latency_p50_ms
                                        .map(|v| format!("{v:.2} ms"))
                                        .unwrap_or_else(|| "—".into()),
                                    diag.latency_p95_ms
                                        .map(|v| format!("{v:.2} ms"))
                                        .unwrap_or_else(|| "—".into())
                                ),
                            );
                            row(ui, "重同步次数", diag.resync_events.len().to_string());
                            row(ui, "STS1 停止报告数", diag.stop_reports.len().to_string());
                        });

                    if !diag.errors.is_empty() {
                        ui.add_space(6.0);
                        ui.label(egui::RichText::new("错误分类计数:").color(STATUS_RED).strong());
                        for (k, v) in &diag.errors {
                            ui.label(egui::RichText::new(format!("  {k}: {v}")).monospace());
                        }
                    }
                } else {
                    ui.label(
                        egui::RichText::new("设备未连接；连接后将实时记录请求延迟与重同步事件。")
                            .color(TEXT_MUTED),
                    );
                }

                ui.separator();
                section_heading(ui, "默认截屏保存目录");
                let dir = app.ctrl.screenshot_dir();
                ui.label(
                    egui::RichText::new(dir.to_string_lossy().into_owned())
                        .monospace()
                        .size(12.0)
                        .color(ACCENT_BLUE),
                );
                if ui.button("更改截屏目录...").clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        app.ctrl.set_screenshot_dir(p);
                    }
                }
            });

            // Right: AI Skill & HTTP Bridge guide
            card_frame().show(&mut cols[1], |ui| {
                section_heading(ui, "AI Skill 硬件调试协同");
                let port = app.bridge_port.unwrap_or(49630);
                ui.label("本上位机在后台自动运行本地 HTTP Bridge，AI Agent 可在不断开 GUI 的情况下直接调用 ds100-cli 或 HTTP API：");
                ui.add_space(6.0);

                let cmds = format!(
                    "ds100-cli health\nds100-cli action auto\nds100-cli inspect\nds100-cli csv-analyze <path.csv>\n\n# HTTP Bridge\ncurl http://127.0.0.1:{port}/health\ncurl http://127.0.0.1:{port}/inspect"
                );
                egui::Frame::none()
                    .fill(BG_CONTROL)
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .rounding(egui::Rounding::same(8.0))
                    .inner_margin(egui::Margin::same(10.0))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(&cmds).monospace().size(12.0));
                    });
                ui.add_space(6.0);
                if ui.button("📋 复制 AI 调试命令示例").clicked() {
                    ctx.copy_text(cmds);
                    app.set_toast("已复制 AI Bridge 测试命令", false);
                }
            });
        });
    });
}

fn row(ui: &mut egui::Ui, label: &str, val: String) {
    ui.label(egui::RichText::new(label).color(TEXT_MUTED));
    ui.label(egui::RichText::new(val).monospace().color(TEXT_PRIMARY));
    ui.end_row();
}
