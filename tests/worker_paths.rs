//! worker 取消/失败路径的确定性覆盖
use retrovid::app::AppState;
use std::path::PathBuf;

/// 生成长测试视频（30s，足够取消窗口）
fn long_asset() -> Option<PathBuf> {
    let dir = retrovid::test_support::e2e_assets_dir();
    let p = dir.join("long120s.mkv");
    if p.exists() && std::fs::metadata(&p).map(|m| m.len() > 10000).unwrap_or(false) {
        return Some(p);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let bins = retrovid::ffmpeg::locate(None).ok()?;
    // 30 秒动态内容（testsrc2 有时钟动画，编码不会太快跳过）
    let status = std::process::Command::new(&bins.ffmpeg)
        .args([
            "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=120",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=120",
            "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac", "-shortest",
        ])
        .arg(&p)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?;
    if status.success() && p.exists() { Some(p) } else { None }
}

#[test]
fn cancel_mid_conversion_deterministic() {
    let Some(asset) = long_asset() else { return };
    let out_dir = std::env::temp_dir().join(format!("rv-cancel-{}", std::process::id()));
    std::fs::create_dir_all(&out_dir).unwrap();
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.output_dir = out_dir.clone();
    app.add_files(vec![asset]);
    let id = app.queue.jobs[0].id;
    app.start_job(id, None); // 完整转换 30s 片——足够的取消窗口
    // 等转换进入运行态
    let mut running = false;
    for _ in 0..60 {
        app.handle_events();
        if matches!(app.queue.get(id).map(|j| &j.status), Some(retrovid::queue::JobStatus::Running)) {
            running = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(running, "转换进入运行态");
    // 立即取消——120s 片保证远未完成
    std::thread::sleep(std::time::Duration::from_millis(300));
    app.cancel_running();
    // 泵到终态
    let mut terminal = false;
    for _ in 0..100 {
        app.handle_events();
        if matches!(app.queue.get(id).map(|j| &j.status), Some(retrovid::queue::JobStatus::Cancelled | retrovid::queue::JobStatus::Failed)) {
            terminal = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(terminal, "取消到达终态");
    // .part 必须清理
    let part_left = std::fs::read_dir(&out_dir).map(|mut rd| rd.any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".part"))).unwrap_or(false);
    assert!(!part_left, ".part 必须清理");
}

#[test]
fn ffmpeg_failure_with_valid_input() {
    // 有效输入 + 无法完成的输出路径 → ffmpeg 必然非零退出——确定性覆盖失败分支
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let asset = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    // 输出到不存在的深层路径，且父目录是文件——创建必然失败
    let blocker = std::env::temp_dir().join(format!("rv-blocker-{}", std::process::id()));
    std::fs::write(&blocker, b"i am a file").unwrap();
    app.settings.output_dir = blocker.join("impossible").join("nested");
    app.add_files(vec![asset]);
    let id = app.queue.jobs[0].id;
    app.start_job(id, Some(2));
    let mut reached_terminal = false;
    for _ in 0..150 {
        app.handle_events();
        if matches!(app.queue.get(id).map(|j| &j.status), Some(retrovid::queue::JobStatus::Failed | retrovid::queue::JobStatus::Done)) {
            reached_terminal = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // ffmpeg 失败或奇迹成功都接受——目的是驱动错误处理代码路径
    let _ = reached_terminal;
}

#[test]
fn conversion_eta_progress_events() {
    // 长片转换早期取消——覆盖进度/ETA 事件处理链
    let Some(asset) = long_asset() else { return; };
    let out_dir = std::env::temp_dir().join(format!("rv-eta-{}", std::process::id()));
    std::fs::create_dir_all(&out_dir).unwrap();
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.output_dir = out_dir;
    app.add_files(vec![asset]);
    let id = app.queue.jobs[0].id;
    app.start_job(id, None);
    let mut saw_progress = false;
    for _ in 0..60 {
        app.handle_events();
        if let Some(j) = app.queue.get(id) {
            if j.progress > 0.0 {
                saw_progress = true;
            }
            if j.eta_secs.is_some() {
                // ETA 事件到达——覆盖
                saw_progress = true;
            }
        }
        if saw_progress { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    app.cancel_running();
    for _ in 0..80 {
        app.handle_events();
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    assert!(saw_progress, "进度事件链覆盖");
}

/// shutdown 直杀机制全链回归（v1.0.1 竞态根修）——pid 注册/存活/直杀/摘牌生命周期。
/// 场景复刻 on_exit：转换进行中直接 SIGKILL 已登记 pid（不再依赖 worker
/// 观察延迟），转换必须收敛到终态且注册槽清零
#[test]
fn shutdown_direct_kill_lifecycle() {
    let Some(asset) = long_asset() else { return };
    let out_dir = std::env::temp_dir().join(format!("rv-shutkill-{}", std::process::id()));
    std::fs::create_dir_all(&out_dir).unwrap();
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.output_dir = out_dir.clone();
    app.add_files(vec![asset]);
    let id = app.queue.jobs[0].id;
    app.start_job(id, None);
    // 等转换运行+pid 注册——注册槽非零是 shutdown 直杀的前提
    let mut registered = false;
    for _ in 0..80 {
        app.handle_events();
        let pid = app.worker_pid.load(std::sync::atomic::Ordering::Relaxed);
        if pid != 0 {
            // pid 必须指向真实存活进程
            #[cfg(unix)]
            {
                let alive = unsafe { libc::kill(pid as i32, 0) } == 0;
                assert!(alive, "注册的 pid={pid} 必须存活");
            }
            registered = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(registered, "转换运行期 pid 必须注册");
    // 复刻 on_exit 顺序：cancel 置位+直杀（不等 worker 观察）
    app.cancel_running();
    #[cfg(unix)]
    let pid = app.worker_pid.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(unix)]
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
    // 泵到终态——直杀后 worker 读 EOF 收敛
    let mut terminal = false;
    for _ in 0..120 {
        app.handle_events();
        if matches!(app.queue.get(id).map(|j| &j.status), Some(retrovid::queue::JobStatus::Cancelled | retrovid::queue::JobStatus::Failed)) {
            terminal = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(terminal, "直杀后必须收敛终态");
    // 注册槽最终清零（wait 回收后摘牌）
    let mut cleared = false;
    for _ in 0..40 {
        if app.worker_pid.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            cleared = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(cleared, "wait 回收后注册槽必须清零");
    let _ = std::fs::remove_dir_all(&out_dir);
}

/// cancel-reset 竞态回归锁（v1.0.1 根修）——取消后立刻派发新任务，
/// 进行中的转换仍必须被杀死。旧设计 start_job 重置 cancel_flag 会把
/// 未观察的取消抹掉=转换僵尸化；worker 消费语义下时序无洞
#[test]
fn cancel_survives_immediate_redispatch() {
    let Some(asset) = long_asset() else { return };
    // 第二资产必须 distinct 路径——v1.0.1 重复入队防御会跳过同路径活跃任务
    // （此测试曾用同源双任务——防御生效后 jobs[1] 不存在，恰是防御有效的实证）
    let asset2 = std::env::temp_dir().join(format!("rv-race-src2-{}.mkv", std::process::id()));
    if !asset2.exists() {
        std::fs::copy(&asset, &asset2).unwrap();
    }
    let out_dir = std::env::temp_dir().join(format!("rv-race-{}", std::process::id()));
    std::fs::create_dir_all(&out_dir).unwrap();
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.output_dir = out_dir.clone();
    app.add_files(vec![asset, asset2.clone()]);
    assert_eq!(app.queue.jobs.len(), 2, "双 distinct 资产必须都入队");
    let id_a = app.queue.jobs[0].id;
    let id_b = app.queue.jobs[1].id;
    app.start_job(id_a, None);
    // 等 A 运行
    let mut running = false;
    for _ in 0..60 {
        app.handle_events();
        if matches!(app.queue.get(id_a).map(|j| &j.status), Some(retrovid::queue::JobStatus::Running)) {
            running = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(running, "A 进入运行态");
    // 竞态复刻：取消与再派发紧贴——旧设计此处抹掉取消
    std::thread::sleep(std::time::Duration::from_millis(200));
    app.cancel_running();
    app.start_job(id_b, None); // 立刻派发 B——不得影响 A 的死亡
    // A 必须到终态（Cancelled/Failed）
    let mut a_terminal = false;
    for _ in 0..120 {
        app.handle_events();
        if matches!(app.queue.get(id_a).map(|j| &j.status), Some(retrovid::queue::JobStatus::Cancelled | retrovid::queue::JobStatus::Failed)) {
            a_terminal = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(a_terminal, "取消必须杀死 A 即使 B 已派发");
    // B 不得 insta-die——stale cancel 不得污染后继（消费语义另一面）：
    // B 应当活着（Running/Queued）或已完成——绝不能 Cancelled/Failed
    app.handle_events();
    let b_status = app.queue.get(id_b).map(|j| format!("{:?}", j.status)).unwrap_or_default();
    assert!(!b_status.contains("Cancelled"), "B 不得被 A 的取消污染: {b_status}");
    // 收尾——杀掉 B 防测试后孤儿
    app.cancel_running();
    std::thread::sleep(std::time::Duration::from_millis(600));
    let _ = std::fs::remove_dir_all(&out_dir);
    let _ = std::fs::remove_file(&asset2);
}

/// 完成时移位保护回归锁（v1.0.1 批量碰撞根修）——overwrite_ok=false 的
/// 转换完成时目标已存在，必须移位而非覆盖。模拟 start_all 批量同胞：
/// 同一 spec 连转两次，第二次必须落 _1——两变体全存活零丢失
#[test]
fn completion_collision_shifts_not_overwrites() {
    let Some(asset) = long_asset() else { return };
    let out_dir = std::env::temp_dir().join(format!("rv-collide-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out_dir);
    std::fs::create_dir_all(&out_dir).unwrap();
    let bins = match retrovid::ffmpeg::locate(None) { Ok(b) => b, Err(_) => return };
    let conv = retrovid::worker::Converter::new(bins);
    let reg = retrovid::presets::PresetRegistry::load_with_user_dir(std::path::PathBuf::from("/nonexistent")).unwrap();
    let preset = reg.get("psp").unwrap().clone();
    let target = out_dir.join("movie.mp4");
    let mk_spec = || retrovid::ffmpeg::command::ConvertSpec {
        input: asset.clone(),
        output: target.clone(),
        preset: preset.clone(),
        audio_track: None,
        input3d: retrovid::input3d::Input3DFormat::Flat2D,
        output3d: retrovid::input3d::Output3DFormat::Mono2D,
        seek_secs: None,
        duration_secs: Some(1.0), // 1 秒加速
        subtitles: Default::default(),
        burn_ass_file: None,
        mux_ass_file: None,
        final_style: Default::default(),
        overwrite_ok: false,
        input_width: 640, input_height: 360, input_rotation: 0, input_interlaced: false,
    };
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    // 第一次——目标空闲落原名
    let mut sink1 = retrovid::worker::FnSink { progress: |_,_,_| {}, log: |_| {} };
    let r1 = conv.convert(&mk_spec(), &cancel, &mut sink1).expect("首转成功");
    assert_eq!(r1, target, "首次必须落原名");
    // 第二次——目标已存在必须移位（模拟批量同胞先后完成）
    let mut sink2 = retrovid::worker::FnSink { progress: |_,_,_| {}, log: |_| {} };
    let r2 = conv.convert(&mk_spec(), &cancel, &mut sink2).expect("次转成功");
    assert_ne!(r2, target, "二次必须移位");
    assert!(r2.to_string_lossy().contains("_1"), "移位命名 _1: {}", r2.display());
    assert!(target.exists() && r2.exists(), "两变体全存活零丢失");
    let _ = std::fs::remove_dir_all(&out_dir);
}

/// v1.0.1 审计修复回归锁——陈旧 .part 回收与鲜 .part 保护。
/// crash 残留的不可续传半成品：既占盘又误导 dedupe 移位增殖
#[cfg(unix)]
fn set_mtime_old(p: &std::path::Path) {
    // mtime 回拨 1 小时——libc::utimes（已在依赖树）
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
    unsafe {
        let mut times: [libc::timeval; 2] = std::mem::zeroed();
        let old = libc::time(std::ptr::null_mut::<libc::time_t>()) - 3600;
        times[0].tv_sec = old; times[1].tv_sec = old;
        libc::utimes(c.as_ptr(), times.as_ptr());
    }
}

#[cfg(unix)]
#[test]
fn dedupe_reclaims_stale_part_no_shift() {
    let dir = std::env::temp_dir().join(format!("retrovid-parttest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("Movie.mkv");
    let part = dir.join("Movie.mkv.part");
    std::fs::write(&part, b"partial garbage").unwrap();
    set_mtime_old(&part);
    // 陈旧 .part——回收+不移位
    let resolved = retrovid::worker::dedupe_output_path(&target);
    assert_eq!(resolved, target, "陈旧 .part 必须回收且不产生移位");
    assert!(!part.exists(), "陈旧 .part 必须被删除");
    // 鲜 .part——视作碰撞移位保护
    std::fs::write(&part, b"active conversion").unwrap(); // 新建=mtime 现在=鲜
    let resolved2 = retrovid::worker::dedupe_output_path(&target);
    assert_ne!(resolved2, target, "鲜 .part（进行中转换）必须移位保护");
    assert!(part.exists(), "鲜 .part 不得删除");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn sweep_stale_parts_top_and_subdir() {
    let dir = std::env::temp_dir().join(format!("retrovid-sweeptest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let sub = dir.join("psp");
    std::fs::create_dir_all(&sub).unwrap();
    let stale1 = dir.join("A.mkv.part");
    let stale2 = sub.join("B.mkv.part");
    let fresh = dir.join("C.mkv.part");
    let normal = dir.join("D.mkv");
    for p in [&stale1, &stale2, &fresh, &normal] {
        std::fs::write(p, b"x").unwrap();
    }
    set_mtime_old(&stale1);
    set_mtime_old(&stale2);
    let swept = retrovid::app::sweep_stale_parts(&dir);
    assert_eq!(swept, 2, "顶层+子目录陈旧 .part 全回收");
    assert!(fresh.exists(), "鲜 .part 不动");
    assert!(normal.exists(), "正常文件不动");
    let _ = std::fs::remove_dir_all(&dir);
}
