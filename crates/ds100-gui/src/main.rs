#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod theme;
mod views;

use app::Ds100StudioApp;
use ds100_bridge::http_api::start_http_bridge;
use ds100_bridge::BridgeController;
use std::sync::Arc;

fn main() -> eframe::Result<()> {
    // Preload system font files on a background thread in parallel with runtime and window init.
    let font_loader = std::thread::spawn(theme::preload_fonts);

    let args: Vec<String> = std::env::args().collect();
    let demo_mode = args.iter().any(|a| a == "--demo" || a == "--simulator");

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Failed to start Tokio runtime");

    let ctrl = BridgeController::start();
    let bridge_port = rt.block_on(async {
        if demo_mode {
            let _ = ctrl.connect("simulator", None, "gui-startup").await;
        }
        match start_http_bridge(Arc::clone(&ctrl), None).await {
            Ok((port, _handle)) => Some(port),
            Err(_) => None,
        }
    });

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1340.0, 840.0])
            .with_min_inner_size([1020.0, 680.0])
            .with_title("DS100 Studio — 正点原子数字示波器上位机"),
        ..Default::default()
    };

    let ctrl_for_app = Arc::clone(&ctrl);
    let handle_rt = rt.handle().clone();
    let mut font_loader = Some(font_loader);
    let res = eframe::run_native(
        "DS100 Studio",
        options,
        Box::new(move |cc| {
            let preloaded = font_loader
                .take()
                .and_then(|h| h.join().ok())
                .unwrap_or_default();
            theme::install_fonts_and_style(&cc.egui_ctx, preloaded);
            Ok(Box::new(Ds100StudioApp::new(
                ctrl_for_app,
                handle_rt,
                bridge_port,
                &cc.egui_ctx,
            )))
        }),
    );

    ctrl.shutdown();
    res
}
