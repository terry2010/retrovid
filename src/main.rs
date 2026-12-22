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
    // 容错写 stderr（v1.0.1 真实崩溃报告根修）——eprintln! 写入失败会
    // panic，而此处已在 panic 钩子链上：stdout/stderr 被管道截断（app | head
    // 是最常见 shell 用法）时首次 panic 正是 EPIPE，此处再 panic=double-panic
    // abort——崩溃报告通道自身必须不可失败，writeln! 返回 Result 可吞
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr().lock(), "retrovid crash: {msg}");
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(move |info| {
        let loc = info.location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let payload = info.payload().downcast_ref::<&str>().copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(|s| s.as_str()))
            .unwrap_or("<non-string payload>");
        write_crash(&format!("PANIC at {loc}: {payload}\nbacktrace: {:?}", std::backtrace::Backtrace::capture()));
        // 不链 default_hook——其 panic 消息打印走 std eprint 机器，stderr 断裂
        // 时钩子内再 panic=double-panic abort。write_crash 的文件+容错 stderr
        // 已覆盖可观测性，管道死掉时反正无人看得见终端输出

    }));
}

/// GPU 探针模式（`--gpu-probe` 隐藏入口）：以与 egui-wgpu 相同的偏好逻辑
/// 初始化 wgpu 实例→请求适配器→创建设备——复现真实启动的驱动调用序列。
/// 成功 exit(0)，失败 exit(3)。**段错误杀的是子进程**——父进程据此判定
/// 该后端在此机器上不可用（崩溃进程不可捕捉，自探针是唯一正确姿势）
fn gpu_probe_mode() -> ! {
    let backends = wgpu::Backends::from_env()
        .unwrap_or(wgpu::Backends::PRIMARY | wgpu::Backends::GL);
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        flags: wgpu::InstanceFlags::from_build_config().with_env(),
        backend_options: wgpu::BackendOptions::from_env_or_default(),
        memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
        display: None,
    });
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(_) => std::process::exit(3),
    };
    let ok = rt.block_on(async {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: None,
                force_fallback_adapter: false,
                apply_limit_buckets: true,
            })
            .await;
        match adapter {
            Ok(a) => a.request_device(&wgpu::DeviceDescriptor::default()).await.is_ok(),
            Err(_) => false,
        }
    });
    std::process::exit(if ok { 0 } else { 3 });
}

/// 启动期 GPU 后端自探：按优先级派生自身 `--gpu-probe` 子进程逐个试，
/// 第一个存活的后端写入 WGPU_BACKEND 供本次启动使用。
/// 用户显式设置的 WGPU_BACKEND 永远优先（不探测）。
/// 全部失败则什么都不做——按默认链试最后一次（探测本身可能有盲区，
/// 设备创建成功但 swapchain 失败的极端情况覆盖不到，这是近似不是完备）
fn resolve_gpu_backend() {
    if std::env::var_os("WGPU_BACKEND").is_some() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    // 平台适配候选序——dx12 优先（健康 win 机器最佳路径）→ gl（老驱动/Boot Camp
    // 最稳）兜底；macOS metal 原生唯一现实解；linux vulkan/gl 递进
    #[cfg(target_os = "windows")]
    const CANDIDATES: &[&str] = &["dx12", "gl", "vulkan"];
    #[cfg(target_os = "macos")]
    const CANDIDATES: &[&str] = &["metal", "gl"];
    #[cfg(target_os = "linux")]
    const CANDIDATES: &[&str] = &["vulkan", "gl"];
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    const CANDIDATES: &[&str] = &["gl"];
    for candidate in CANDIDATES {
        let child = std::process::Command::new(&exe)
            .arg("--gpu-probe")
            .env("WGPU_BACKEND", candidate)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        let Ok(mut child) = child else { continue };
        // 8s 超时守护——驱动卡死视同失败
        let mut verdict = None;
        for _ in 0..80 {
            match child.try_wait() {
                Ok(Some(status)) => {
                    verdict = Some(status.success());
                    break;
                }
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
                Err(_) => break,
            }
        }
        if verdict.is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if verdict == Some(true) {
            tracing::info!("GPU 后端探针选定: {candidate}");
            // SAFETY: 启动早期单线程——此刻尚无任何线程 spawn，env 写安全
            unsafe { std::env::set_var("WGPU_BACKEND", candidate) };
            return;
        }
        tracing::warn!("GPU 后端探针失败: {candidate}——尝试下一个");
    }
    write_crash("all GPU backend probes failed (dx12/gl/vulkan)——按默认链最后尝试");
}

fn main() -> eframe::Result<()> {
    install_panic_hook();
    // GPU 探针模式优先于一切初始化——子进程使命独立，不得进入完整启动路径
    if std::env::args().any(|a| a == "--gpu-probe") {
        gpu_probe_mode();
    }
    // 日志——容错 writer（v1.0.1 真实崩溃报告根修）：tracing fmt 层写事件
    // 走 std eprint 机器——stderr 管道断裂（app | head 类用法）时每次日志
    // 写入都是 panic 点，panic 位置甚至在 resolve_gpu_backend 的业务代码里。
    // 包装写者吞错——管道死掉时日志静默丢失远优于整个 app 崩溃
    struct TolerantStderr;
    impl std::io::Write for TolerantStderr {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            match std::io::stderr().lock().write(buf) {
                Ok(n) => Ok(n),
                Err(_) => Ok(buf.len()), // 谎称全写——日志通道失败不得升级
            }
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(|| TolerantStderr)
        .init();
    // Windows 自升级 updater 模式（--apply-update 隐藏入口）——交换树外
    // helper 副本执行：等宿主退出→目录交换→拉起新版。必须在 GPU 探针/
    // tempclean/eframe 之前早退——updater 无 GUI 无探测面
    #[cfg(target_os = "windows")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--apply-update")) {
        std::process::exit(retrovid::selfupdate::apply_update_main());
    }
    resolve_gpu_backend();

    // v0.5.2：启动清扫历史遗留临时目录（死 PID 的试转输出/字幕缓存）
    let swept = retrovid::tempclean::sweep_temp_dirs();
    if swept > 0 {
        tracing::info!("启动清扫：移除 {swept} 个遗留临时目录");
    }
    // v1.0.18 审计：启动清扫孤儿转码 ffmpeg——SIGKILL/崩溃绕过 Drop 清理链
    // 时转码进程 reparent 到 init 空转烧 CPU（正常退出走 kill_all 无此问题）
    let procs = retrovid::tempclean::sweep_orphan_stream_procs();
    if procs > 0 {
        tracing::info!("启动清扫：终结 {procs} 个孤儿转码进程");
    }

    // CLI 冒烟测试出口（CI 用）
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version") {
        // 容错打印——println! 遇断裂管道（| head / | grep 提前退出）会 panic
        // =用户 shell 管道习惯动作即可崩掉 app（v1.0.1 真实崩溃报告实证）
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "retrovid {}", env!("CARGO_PKG_VERSION"));
        match retrovid::ffmpeg::locate(None) {
            Ok(bins) => { let _ = writeln!(out, "ffmpeg: {} ({})", bins.ffmpeg.display(), bins.source); }
            Err(e) => { let _ = writeln!(out, "ffmpeg: 未找到 ({e})"); }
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

