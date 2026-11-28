//! Modern dark-theme palette, typography setup, and reusable widget helpers for DS100 Studio.

use eframe::egui;
use std::path::Path;

pub const BG_MAIN: egui::Color32 = egui::Color32::from_rgb(11, 15, 23); // #0B0F17
pub const BG_CARD: egui::Color32 = egui::Color32::from_rgb(19, 26, 38); // #131A26
pub const BG_CONTROL: egui::Color32 = egui::Color32::from_rgb(27, 36, 52); // #1B2434
pub const BG_CONTROL_HOVER: egui::Color32 = egui::Color32::from_rgb(38, 50, 72);
pub const BORDER_SUBTLE: egui::Color32 = egui::Color32::from_rgb(39, 50, 71); // #273247
pub const ACCENT_BLUE: egui::Color32 = egui::Color32::from_rgb(56, 189, 248); // #38BDF8
pub const CHA_COLOR: egui::Color32 = egui::Color32::from_rgb(251, 191, 36); // #FBBF24
pub const CHB_COLOR: egui::Color32 = egui::Color32::from_rgb(45, 212, 191); // #2DD4BF
pub const STATUS_GREEN: egui::Color32 = egui::Color32::from_rgb(34, 197, 94); // #22C55E
pub const STATUS_AMBER: egui::Color32 = egui::Color32::from_rgb(245, 158, 11); // #F59E0B
pub const STATUS_RED: egui::Color32 = egui::Color32::from_rgb(239, 68, 68); // #EF4444
pub const TEXT_PRIMARY: egui::Color32 = egui::Color32::from_rgb(235, 241, 250);
pub const TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(174, 188, 208);

#[derive(Default)]
pub struct PreloadedFonts {
    pub cjk: Option<Vec<u8>>,
    pub mono: Option<Vec<u8>>,
}

pub fn preload_fonts() -> PreloadedFonts {
    #[cfg(windows)]
    let cjk_candidates: &[&str] = &[
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyhl.ttc",
        r"C:\Windows\Fonts\simhei.ttf",
    ];
    #[cfg(target_os = "macos")]
    let cjk_candidates: &[&str] = &[
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/Library/Fonts/Arial Unicode.ttf",
    ];
    #[cfg(all(unix, not(target_os = "macos")))]
    let cjk_candidates: &[&str] = &[
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
    ];

    let cjk = cjk_candidates.iter().find_map(|p| {
        let path = Path::new(p);
        path.exists().then(|| std::fs::read(path).ok()).flatten()
    });

    #[cfg(windows)]
    let mono_candidates: &[&str] = &[
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
    ];
    #[cfg(target_os = "macos")]
    let mono_candidates: &[&str] = &[
        "/System/Library/Fonts/SFNSMono.ttf",
        "/System/Library/Fonts/Menlo.ttc",
        "/System/Library/Fonts/Monaco.ttf",
    ];
    #[cfg(all(unix, not(target_os = "macos")))]
    let mono_candidates: &[&str] = &[
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    ];

    let mono = mono_candidates.iter().find_map(|p| {
        let path = Path::new(p);
        path.exists().then(|| std::fs::read(path).ok()).flatten()
    });

    PreloadedFonts { cjk, mono }
}

pub fn install_fonts_and_style(ctx: &egui::Context, preloaded: PreloadedFonts) {
    let mut fonts = egui::FontDefinitions::default();

    if let Some(data) = preloaded.cjk {
        fonts
            .font_data
            .insert("cjk".into(), egui::FontData::from_owned(data));
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "cjk".into());
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push("cjk".into());
    }

    if let Some(data) = preloaded.mono {
        fonts
            .font_data
            .insert("win_mono".into(), egui::FontData::from_owned(data));
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .insert(0, "win_mono".into());
    }
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);

    let mut style = egui::Style::default();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.window_margin = egui::Margin::same(12.0);
    style.visuals = egui::Visuals::dark();
    style.visuals.dark_mode = true;
    style.visuals.override_text_color = Some(TEXT_PRIMARY);
    style.visuals.panel_fill = BG_MAIN;
    style.visuals.window_fill = BG_CARD;
    style.visuals.extreme_bg_color = egui::Color32::from_rgb(13, 18, 28);
    style.visuals.faint_bg_color = BG_CONTROL;
    style.visuals.selection.bg_fill = ACCENT_BLUE.linear_multiply(0.32);
    style.visuals.selection.stroke = egui::Stroke::new(1.0_f32, ACCENT_BLUE);

    let rounding = egui::Rounding::same(8.0);
    style.visuals.window_rounding = rounding;

    style.visuals.widgets.noninteractive.bg_fill = BG_CARD;
    style.visuals.widgets.noninteractive.weak_bg_fill = BG_CARD;
    style.visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, BORDER_SUBTLE);
    style.visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, TEXT_PRIMARY);
    style.visuals.widgets.noninteractive.rounding = rounding;

    style.visuals.widgets.inactive.bg_fill = BG_CONTROL;
    style.visuals.widgets.inactive.weak_bg_fill = BG_CONTROL;
    style.visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, BORDER_SUBTLE);
    style.visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, TEXT_PRIMARY);
    style.visuals.widgets.inactive.rounding = rounding;

    style.visuals.widgets.hovered.bg_fill = BG_CONTROL_HOVER;
    style.visuals.widgets.hovered.weak_bg_fill = BG_CONTROL_HOVER;
    style.visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, ACCENT_BLUE);
    style.visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.2_f32, TEXT_PRIMARY);
    style.visuals.widgets.hovered.rounding = rounding;

    style.visuals.widgets.active.bg_fill = ACCENT_BLUE.linear_multiply(0.30);
    style.visuals.widgets.active.weak_bg_fill = ACCENT_BLUE.linear_multiply(0.30);
    style.visuals.widgets.active.bg_stroke = egui::Stroke::new(1.2_f32, ACCENT_BLUE);
    style.visuals.widgets.active.fg_stroke = egui::Stroke::new(1.5_f32, egui::Color32::WHITE);
    style.visuals.widgets.active.rounding = rounding;

    style.visuals.widgets.open.bg_fill = BG_CONTROL_HOVER;
    style.visuals.widgets.open.weak_bg_fill = BG_CONTROL_HOVER;
    style.visuals.widgets.open.bg_stroke = egui::Stroke::new(1.0_f32, ACCENT_BLUE);
    style.visuals.widgets.open.fg_stroke = egui::Stroke::new(1.0_f32, TEXT_PRIMARY);
    style.visuals.widgets.open.rounding = rounding;

    ctx.set_style_of(egui::Theme::Dark, style.clone());
    ctx.set_style_of(egui::Theme::Light, style);
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::none()
        .fill(BG_CARD)
        .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
        .rounding(egui::Rounding::same(10.0))
        .inner_margin(egui::Margin::same(12.0))
}

pub fn section_heading(ui: &mut egui::Ui, title: &str) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(title)
                .size(14.5)
                .strong()
                .color(TEXT_PRIMARY),
        );
    });
    ui.add_space(2.0);
}

pub fn status_pill(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    egui::Frame::none()
        .fill(color.linear_multiply(0.16))
        .stroke(egui::Stroke::new(1.0_f32, color.linear_multiply(0.55)))
        .rounding(egui::Rounding::same(12.0))
        .inner_margin(egui::Margin::symmetric(9.0, 3.5))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (rect, _) = ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 3.5, color);
                ui.label(egui::RichText::new(text).size(12.0).color(color).strong());
            });
        });
}
