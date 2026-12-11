#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
use retrovid::ui::RetroVidApp;

fn main() -> eframe::Result<()> {
    // 日志
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    // CLI 冒烟测试出口（CI 用）
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version") {
        println!("retrovid {}", env!("CARGO_PKG_VERSION"));
        match retrovid::ffmpeg::locate(None) {
            Ok(bins) => println!("ffmpeg: {} ({})", bins.ffmpeg.display(), bins.source),
            Err(e) => println!("ffmpeg: 未找到 ({e})"),
        }
        return Ok(());
    }

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 780.0])
            .with_min_inner_size([940.0, 600.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "RetroVid",
        native_options,
        Box::new(|cc| Ok(Box::new(RetroVidApp::new(cc)))),
    )
}
