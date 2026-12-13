#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
use retrovid::ui::RetroVidApp;

/// 崩溃日志：windows_subsystem=windows 下 panic/启动错误完全不可见——
/// 用户双击只会"什么都没发生"。落盘是唯一的诊断通道。
/// 写 exe 同目录（zip 绿色软件布局可写）；失败退 temp 目录
fn crash_log_path() -> std::path::PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent() {
            let p = dir.join("retrovid-crash.log");
            // 探测可写性（Program Files 类只读目录回退 temp）
            if std::fs::OpenOptions::new().create(true).append(true).open(&p).is_ok() {
                return p;
            }
        }
    std::env::temp_dir().join("retrovid-crash.log")
}

fn write_crash(msg: &str) {
    let path = crash_log_path();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{ts}] {msg}");
    }
    eprintln!("retrovid crash: {msg}");
}

fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info.location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let payload = info.payload().downcast_ref::<&str>().copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(|s| s.as_str()))
            .unwrap_or("<non-string payload>");
        write_crash(&format!("PANIC at {loc}: {payload}\nbacktrace: {:?}", std::backtrace::Backtrace::capture()));
        default_hook(info);
    }));
}

fn main() -> eframe::Result<()> {
    install_panic_hook();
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
    let result = eframe::run_native(
        "RetroVid",
        native_options,
        Box::new(|cc| Ok(Box::new(RetroVidApp::new(cc)))),
    );
    if let Err(e) = &result {
        write_crash(&format!("eframe startup failed: {e}"));
    }
    result
}

