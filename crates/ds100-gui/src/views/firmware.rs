//! Multi-version rle7 firmware patch wizard + firmware binary inspector with HW/BL safety guardrails.

use crate::app::{spawn_inspect_firmware, Ds100StudioApp};
use crate::theme::*;
use ds100_core::{
    download_official_v48, prepare_rle7_from_base, FirmwareInspectReport, BASE_SHA256,
    V54_BASE_SHA256,
};
use eframe::egui;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub struct FirmwareWizardState {
    pub patch_manifest_path: String,
    pub base_firmware_path: String,
    pub output_firmware_path: String,
    pub auto_download_v48: bool,
    pub v48_patch_path: String,
    pub v54_patch_path: Option<String>,
    pub inspect_target_path: String,
    pub inspect_result: Arc<Mutex<Option<Result<FirmwareInspectReport, String>>>>,
    pub build_status: Arc<Mutex<Option<Result<String, String>>>>,
    pub building: Arc<Mutex<bool>>,
}

fn resolve_asset_file(rel: &str) -> Option<String> {
    let direct = std::path::Path::new(rel);
    if direct.exists() {
        return Some(direct.to_string_lossy().into_owned());
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent();
        for _ in 0..4 {
            let Some(d) = dir else {
                break;
            };
            let cand = d.join(rel);
            if cand.exists() {
                return Some(cand.to_string_lossy().into_owned());
            }
            dir = d.parent();
        }
    }
    None
}

impl FirmwareWizardState {
    pub fn new() -> Self {
        let v48_patch_path = resolve_asset_file("assets/firmware/rle7/patch.json")
            .unwrap_or_else(|| "assets/firmware/rle7/patch.json".to_string());
        let v54_patch_path = resolve_asset_file("assets/firmware/rle7-v54/patch.json");
        let default_patch = v54_patch_path
            .clone()
            .unwrap_or_else(|| v48_patch_path.clone());
        let auto_download_v48 = v54_patch_path.is_none();

        Self {
            patch_manifest_path: default_patch,
            base_firmware_path: String::new(),
            output_firmware_path: "firmware-output/atk_dso.bin".to_string(),
            auto_download_v48,
            v48_patch_path,
            v54_patch_path,
            inspect_target_path: String::new(),
            inspect_result: Arc::new(Mutex::new(None)),
            build_status: Arc::new(Mutex::new(None)),
            building: Arc::new(Mutex::new(false)),
        }
    }
}

pub fn render(app: &mut Ds100StudioApp, ui: &mut egui::Ui, ctx: &egui::Context) {
    let avail = ui.available_size();
    let st = &mut app.firmware_state;

    egui::ScrollArea::vertical().show(ui, |ui| {
        // Safety warning banner
        egui::Frame::none()
            .fill(STATUS_AMBER.linear_multiply(0.14))
            .stroke(egui::Stroke::new(1.0_f32, STATUS_AMBER.linear_multiply(0.65)))
            .rounding(egui::Rounding::same(10.0))
            .inner_margin(egui::Margin::same(12.0))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new("⚠ 刷写第三方固件安全提示（务必核对硬件版本与引导版本）")
                        .size(15.0)
                        .strong()
                        .color(STATUS_AMBER),
                );
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(
                        "• 上游 rle7 官方补丁仅适配官方 V4.8（实机验证于 硬件 2.4 / 引导 4.0 / LCD 0x9488）。",
                    )
                    .color(TEXT_PRIMARY),
                );
                ui.label(
                    egui::RichText::new(
                        "• 若你的机器是 硬件 2.5 / 引导 5.0 / 软件 V5.4，请勿强刷 V4.8 补丁！请选择对应的 V5.4 补丁清单并严格核对 SHA-256。",
                    )
                    .color(TEXT_PRIMARY)
                    .strong(),
                );
                ui.label(
                    egui::RichText::new(
                        "• 本工具仅在本地生成并校验 atk_dso.bin，不自动擦写或刷写设备；官方底包版权归原厂所有。",
                    )
                    .color(TEXT_PRIMARY),
                );
            });

        ui.add_space(10.0);

        ui.columns(2, |cols| {
            // Left: Patch generator
            card_frame().show(&mut cols[0], |ui| {
                section_heading(ui, "1. 生成远程控制补丁固件 (atk_dso.bin)");
                ui.label(egui::RichText::new("补丁清单 (patch.json):").size(12.0).color(TEXT_MUTED));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.patch_manifest_path)
                            .desired_width(ui.available_width() - 90.0),
                    );
                    if ui.button("浏览...").clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("Patch JSON", &["json"])
                            .pick_file()
                        {
                            st.patch_manifest_path = p.to_string_lossy().into_owned();
                        }
                    }
                });

                ui.horizontal(|ui| {
                    if ui.button("使用 V4.8 rle7").clicked() {
                        st.patch_manifest_path = st.v48_patch_path.clone();
                        st.auto_download_v48 = true;
                    }
                    if let Some(v54_path) = &st.v54_patch_path {
                        if ui.button("使用 V5.4 rle7").clicked() {
                            st.patch_manifest_path = v54_path.clone();
                            st.auto_download_v48 = false;
                        }
                    }
                });

                ui.add_space(6.0);
                ui.checkbox(
                    &mut st.auto_download_v48,
                    "自动下载并校验官方 V4.8 底包 (SHA-256 固定锁定)",
                );
                if !st.auto_download_v48 {
                    ui.label(egui::RichText::new("本地官方底包 (.bin):").size(12.0).color(TEXT_MUTED));
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut st.base_firmware_path)
                                .desired_width(ui.available_width() - 90.0),
                        );
                        if ui.button("选择文件").clicked() {
                            if let Some(p) = rfd::FileDialog::new()
                                .add_filter("DS100 固件", &["bin"])
                                .pick_file()
                            {
                                st.base_firmware_path = p.to_string_lossy().into_owned();
                            }
                        }
                    });
                }

                ui.add_space(6.0);
                ui.label(egui::RichText::new("输出固件路径:").size(12.0).color(TEXT_MUTED));
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.output_firmware_path)
                            .desired_width(ui.available_width() - 90.0),
                    );
                    if ui.button("另存为...").clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .set_file_name("atk_dso.bin")
                            .save_file()
                        {
                            st.output_firmware_path = p.to_string_lossy().into_owned();
                        }
                    }
                });

                ui.add_space(8.0);
                let busy = *st.building.lock().unwrap();
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(
                            egui::RichText::new(if busy {
                                "正在校验并生成..."
                            } else {
                                "⚙ 生成并校验 atk_dso.bin"
                            })
                            .strong()
                            .color(BG_MAIN),
                        )
                        .fill(ACCENT_BLUE)
                        .min_size(egui::vec2(ui.available_width(), 34.0)),
                    )
                    .clicked()
                {
                    let patch_p = PathBuf::from(&st.patch_manifest_path);
                    let base_p = PathBuf::from(&st.base_firmware_path);
                    let out_p = PathBuf::from(&st.output_firmware_path);
                    let auto_dl = st.auto_download_v48;
                    let status = Arc::clone(&st.build_status);
                    let flag = Arc::clone(&st.building);
                    let ctx_c = ctx.clone();
                    *flag.lock().unwrap() = true;
                    std::thread::spawn(move || {
                        let res = (|| -> Result<String, String> {
                            let base_bytes = if auto_dl {
                                download_official_v48().map_err(|e| e.to_string())?
                            } else {
                                std::fs::read(&base_p).map_err(|e| format!("读取本地底包失败: {e}"))?
                            };
                            let (manifest, sha) =
                                prepare_rle7_from_base(&base_bytes, &patch_p, &out_p)
                                    .map_err(|e| e.to_string())?;
                            Ok(format!(
                                "生成成功!\n路径: {}\n构建标识: {}\n大小: {} 字节\nSHA-256: {}",
                                out_p.display(),
                                manifest.build,
                                manifest.target_size,
                                sha
                            ))
                        })();
                        *status.lock().unwrap() = Some(res);
                        *flag.lock().unwrap() = false;
                        ctx_c.request_repaint();
                    });
                }

                if let Some(res) = st.build_status.lock().unwrap().as_ref() {
                    ui.add_space(6.0);
                    match res {
                        Ok(msg) => {
                            ui.label(egui::RichText::new(msg).monospace().size(11.5).color(STATUS_GREEN));
                        }
                        Err(e) => {
                            ui.label(egui::RichText::new(e).size(12.0).color(STATUS_RED));
                        }
                    }
                }
            });

            // Right: Firmware binary inspector + 6-step flashing guide
            card_frame().show(&mut cols[1], |ui| {
                section_heading(ui, "2. 固件镜像检测 (Codec 解码与向量表验证)");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.inspect_target_path)
                            .desired_width(ui.available_width() - 145.0),
                    );
                    if ui.button("选择 .bin").clicked() {
                        if let Some(p) = rfd::FileDialog::new()
                            .add_filter("DS100 固件", &["bin"])
                            .pick_file()
                        {
                            st.inspect_target_path = p.to_string_lossy().into_owned();
                            spawn_inspect_firmware(p, Arc::clone(&st.inspect_result), ctx);
                        }
                    }
                    if ui.button("检测").clicked() && !st.inspect_target_path.is_empty() {
                        spawn_inspect_firmware(
                            PathBuf::from(&st.inspect_target_path),
                            Arc::clone(&st.inspect_result),
                            ctx,
                        );
                    }
                });

                if let Some(res) = st.inspect_result.lock().unwrap().as_ref() {
                    ui.add_space(6.0);
                    match res {
                        Ok(rep) => {
                            ui.label(
                                egui::RichText::new(format!(
                                    "大小: {} B | 解码: {} | 向量表: {} | SP={} Reset={}",
                                    rep.size_bytes,
                                    rep.decoded_ok,
                                    rep.vector_table_plausible,
                                    rep.initial_sp.as_deref().unwrap_or("-"),
                                    rep.reset_handler.as_deref().unwrap_or("-")
                                ))
                                .monospace()
                                .size(11.5),
                            );
                            ui.label(
                                egui::RichText::new(format!("SHA256: {}", rep.sha256))
                                    .monospace()
                                    .size(11.0)
                                    .color(TEXT_MUTED),
                            );
                            ui.label(egui::RichText::new(&rep.compatibility_note).color(ACCENT_BLUE).size(12.0));
                        }
                        Err(e) => {
                            ui.label(egui::RichText::new(e).color(STATUS_RED));
                        }
                    }
                }

                ui.separator();
                section_heading(ui, "3. 实机升级与开启上位机模式步骤");
                for step in [
                    "1. 确保电量充足，提前备份 ATK-DSO 盘内个人波形文件并确认硬件/引导版本。",
                    "2. 关机后按住 A 键，再长按 P 键进入独立升级界面，用 USB 线连接电脑。",
                    "3. 将生成并校验通过的固件重命名为 atk_dso.bin 复制到升级盘根目录，安全弹出。",
                    "4. 拔掉 USB 线，按 M 键执行升级并等待设备提示完成。",
                    "5. 开机后进入 USB 菜单，将 PC Remote at startup 设为 ON，保存后关机重启。",
                    "6. 回到波形界面连接电脑，返回本软件「实时示波」页点击「连接设备」即可。",
                ] {
                    ui.label(egui::RichText::new(step).size(12.0).color(TEXT_PRIMARY));
                }
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(format!(
                        "V4.8 基准 SHA-256: {BASE_SHA256}\nV5.4 基准 SHA-256: {V54_BASE_SHA256}"
                    ))
                    .monospace()
                    .size(10.5)
                    .color(TEXT_MUTED),
                );
            });
        });

        let _ = avail;
    });
}
