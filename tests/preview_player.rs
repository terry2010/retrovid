//! PreviewPlayer 生命周期测试（preview/mod.rs 覆盖）
use retrovid::ffmpeg::locate;
use retrovid::preview::PreviewPlayer;
use std::path::PathBuf;

/// headless CI 哨兵——preview 依赖真实音频输出设备（cpal 开流），
/// 无声卡 runner 上管道瘫痪帧永不到达。本地开发机全量跑
fn skip_on_headless_ci() -> bool {
    std::env::var("RETROVID_SKIP_HW_TESTS").as_deref() == Ok("1")
}
use std::process::Command;
use std::time::Duration;

fn make_input() -> PathBuf {
    let dir = std::env::temp_dir().join("retrovid-pvtest");
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("src.mkv");
    if out.exists() {
        return out;
    }
    let bins = locate(None).unwrap();
    let status = Command::new(&bins.ffmpeg)
        .args([
            "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=3",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=3",
            "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
            &out.to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(status.success());
    out
}

#[test]
fn preview_player_open_pause_resume_stop() {
    if skip_on_headless_ci() { eprintln!("skip: headless CI 无音频设备"); return; }
    let input = make_input();
    let bins = locate(None).unwrap();
    let mut player = PreviewPlayer::new();
    assert!(!player.is_open());
    assert!(!player.is_playing());

    // 打开
    let result = player.open(&bins, &input, 0.0, Some(0), 640, 360);
    assert!(result.is_ok(), "预览打开成功: {:?}", result.err());
    assert!(player.is_open());
    assert!(player.is_playing());

    // 等帧到达
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut got_frame = false;
    while std::time::Instant::now() < deadline {
        if player.latest_frame().is_some() {
            got_frame = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(got_frame, "收到预览帧");

    // 暂停/恢复
    player.pause();
    assert!(!player.is_playing());
    player.resume();
    assert!(player.is_playing());

    // 停止
    player.stop();
    assert!(!player.is_open());
    assert!(!player.is_playing());
}

#[test]
fn preview_player_reopen_replaces() {
    if skip_on_headless_ci() { eprintln!("skip: headless CI 无音频设备"); return; }
    let input = make_input();
    let bins = locate(None).unwrap();
    let mut player = PreviewPlayer::new();
    player.open(&bins, &input, 0.0, Some(0), 640, 360).unwrap();
    assert!(player.is_open());
    // 重新打开（不同 seek）——应无泄漏/panic
    player.open(&bins, &input, 1.0, Some(0), 640, 360).unwrap();
    assert!(player.is_open());
    player.stop();
}

#[test]
fn preview_player_invalid_input_degrades() {
    if skip_on_headless_ci() { eprintln!("skip: headless CI 无音频设备"); return; }
    let bins = locate(None).unwrap();
    let mut player = PreviewPlayer::new();
    // 不存在的文件——ffmpeg 启动成功但立刻退出，不应 panic
    let bogus = PathBuf::from("/nonexistent/video.mkv");
    let result = player.open(&bins, &bogus, 0.0, Some(0), 640, 360);
    // 实现可能 Ok（ffmpeg spawn 成功但无帧）或 Err——都不应 panic
    println!("无效输入结果: {:?}", result.is_ok());
    player.stop();
    assert!(!player.is_open());
}

#[test]
fn preview_player_drop_cleanup() {
    if skip_on_headless_ci() { eprintln!("skip: headless CI 无音频设备"); return; }
    let input = make_input();
    let bins = locate(None).unwrap();
    {
        let mut player = PreviewPlayer::new();
        player.open(&bins, &input, 0.0, None, 640, 360).unwrap();
        assert!(player.is_open());
        // drop 应自动 stop——不泄漏 ffmpeg 进程
    }
    // drop 后无 panic 即通过
}

#[test]
fn preview_no_audio_track() {
    if skip_on_headless_ci() { eprintln!("skip: headless CI 无音频设备"); return; }
    let input = make_input();
    let bins = locate(None).unwrap();
    let mut player = PreviewPlayer::new();
    // audio_track None → 仅视频
    player.open(&bins, &input, 0.0, None, 640, 360).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    player.stop();
}

/// v1.0.1 实证轮——preview 开合循环的资源泄漏验证。
/// 每次 open spawn 2 个 ffmpeg 子进程（视频+音频管道）+3-4 线程+
/// 多个管道 fd——泄漏即每轮累积。断言：N 轮后 fd 增量与子进程残留
/// 都收敛到零（垃圾回收点=drop 的 kill+wait+join 链）
#[cfg(unix)]
fn fd_count() -> usize {
    std::fs::read_dir("/dev/fd").map(|d| d.count()).unwrap_or(0)
}

#[cfg(unix)]
fn live_ffmpeg_children() -> usize {
    // pgrep -P 数本进程的直接子进程中的 ffmpeg——泄漏的子进程会被 init
    // 收养而非留存于此，故另一信号：僵尸态……简化——pgrep 全量 ffmpeg
    // 含他进程噪声，改用 /dev/fd 为主信号、本函数仅辅助（计数波动容忍）
    let out = std::process::Command::new("pgrep")
        .args(["-P", &std::process::id().to_string()])
        .output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).lines().count()).unwrap_or(0)
}

#[cfg(unix)]
#[test]
fn preview_open_close_cycles_no_fd_leak() {
    if skip_on_headless_ci() { return; }
    let input = make_input();
    let bins = locate(None).unwrap();
    // 预热一轮（lazy 初始化/字体缓存一次性成本不计入）
    {
        let mut p = PreviewPlayer::new();
        let _ = p.open(&bins, &input, 0.0, None, 640, 360);
        std::thread::sleep(Duration::from_millis(300));
    }
    std::thread::sleep(Duration::from_millis(500));
    let baseline = fd_count();
    for i in 0..6 {
        {
            let mut p = PreviewPlayer::new();
            p.open(&bins, &input, 0.0, None, 640, 360).expect("open");
            std::thread::sleep(Duration::from_millis(200));
            // drop 在此发生——kill+wait+join 链必须完整回收
        }
        std::thread::sleep(Duration::from_millis(150));
        if i == 5 {
            // 最终轮多等回收点
            std::thread::sleep(Duration::from_millis(600));
        }
    }
    let after = fd_count();
    let growth = after as i64 - baseline as i64;
    assert!(growth <= 2, "fd 泄漏：{baseline} → {after}（+{growth}，6 轮开合）");
    // 子进程计数轮询收敛（v1.0.1 flaky 根修）——本测试与同二进制兄弟测试并行，
    // 兄弟的 ffmpeg 子进程也在 pgrep -P 视野内：固定 600ms 窗口在负载/coverage
    // 构建下会误捕兄弟的活进程。轮询至零或 4s 上限——真泄漏永不收敛故仍捕获
    let mut leftover = live_ffmpeg_children();
    let deadline = std::time::Instant::now() + Duration::from_secs(4);
    while leftover > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(150));
        leftover = live_ffmpeg_children();
    }
    assert_eq!(leftover, 0, "ffmpeg 子进程残留——kill+wait 链断");
}
