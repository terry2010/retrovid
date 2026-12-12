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

    // v0.5.2：启动清扫历史遗留临时目录（死 PID 的试转输出/字幕缓存）
    let swept = retrovid::tempclean::sweep_temp_dirs();
    if swept > 0 {
        tracing::info!("启动清扫：移除 {swept} 个遗留临时目录");
    }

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

    // Dock/窗口图标（v0.4.2 修复）：eframe 无自定义图标时会用自带默认图标
    // （黑色八角风车）并 setApplicationIconImage 覆盖 bundle icns——必须 with_icon 提供
    let icon_data = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
        .expect("内嵌图标解码");
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 780.0])
            .with_min_inner_size([940.0, 600.0])
            .with_drag_and_drop(true)
            .with_icon(icon_data),
        ..Default::default()
    };
    eframe::run_native(
        "RetroVid",
        native_options,
        Box::new(|cc| Ok(Box::new(RetroVidApp::new(cc)))),
    )
}

