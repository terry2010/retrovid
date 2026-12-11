//! PreviewPlayer 生命周期测试（preview/mod.rs 覆盖）
use retrovid::ffmpeg::locate;
use retrovid::preview::PreviewPlayer;
use std::path::PathBuf;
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
    let input = make_input();
    let bins = locate(None).unwrap();
    let mut player = PreviewPlayer::new();
    // audio_track None → 仅视频
    player.open(&bins, &input, 0.0, None, 640, 360).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    player.stop();
}
