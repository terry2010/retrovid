//! URL Relay 集成测试——在线观看服务端链路
//! 分层：
//! - 离线层（CI 跑）：注册表/id 空间/页面结构/路由分流形状
//! - 真网络层（--ignored 手动门）：B站端到端——解析→转码→分片服务
//!   （docs/URL_RELAY.md 纪律：真网络测试不进 CI——flaky+CI IP 被平台记恨）

mod common;

use retrovid::lanserver::remote::{self, RemoteEntry, Site};
use retrovid::lanserver;

fn bins() -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let ff = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffmpeg");
    let fp = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffprobe");
    if ff.exists() && fp.exists() { Some((ff, fp)) } else { None }
}

/// 注册表幂等——同 URL 复用同 id，pinned 升级语义
#[test]
fn online_register_idempotent() {
    let state = lanserver::online::OnlineState::default();
    let meta = RemoteEntry {
        site: Site::Bilibili,
        vid: "123".into(),
        url: "https://www.bilibili.com/video/av123".into(),
        title: "t".into(),
        duration_secs: 60,
        uploader: "u".into(),
    };
    let a = state.register(meta.clone(), false);
    let b = state.register(meta.clone(), false);
    assert_eq!(a.id, b.id, "同 URL 必须复用同 id");
    assert!(state.pinned_entries().is_empty(), "未 pin 不上推送列表");
    let c = state.register(meta, true);
    assert_eq!(c.id, a.id);
    assert_eq!(state.pinned_entries().len(), 1, "pin 升级后入列");
    // unpin 后出列但实体在册
    state.unpin(a.id);
    assert!(state.pinned_entries().is_empty());
    assert!(state.get(a.id).is_some());
}

/// id 空间——在线 id 高位，与队列低位永不碰撞
#[test]
fn online_id_high_space() {
    let state = lanserver::online::OnlineState::default();
    let e = state.register(RemoteEntry {
        site: Site::YouTube,
        vid: "x".into(),
        url: "https://www.youtube.com/watch?v=x".into(),
        title: "t".into(),
        duration_secs: 1,
        uploader: String::new(),
    }, false);
    assert!(e.id >= lanserver::online::ONLINE_ID_BASE);
}

/// relay 会话蒸发——TTL 清扫杀会话删目录（合规回归锁）
#[test]
fn relay_sweep_evaporates_ephemeral() {
    let Some((ff, _fp)) = bins() else {
        eprintln!("skip: bin/ffmpeg missing");
        return;
    };
    let tm = lanserver::transcode::TranscodeManager::new();
    // 直接造 ephemeral 会话用本地输入假冒——relay 语义验证的是清扫不是输入：
    // 借 ensure_relay 通道需要真 URL，这里用不可达 localhost 快速失败亦可——
    // 但会话建立即入册，清扫逻辑只看 ephemeral+last_touch
    let sess = tm.ensure_relay(
        lanserver::online::ONLINE_ID_BASE + 1,
        lanserver::device::DeviceKind::N3ds,
        "http://127.0.0.1:1/nothing.mp4",
        None,
        "",
        &ff,
        Some(60.0),
        30.0,
    );
    let Ok(sess) = sess else { return };
    let dir = sess.lock().unwrap().dir.clone();
    assert!(dir.to_string_lossy().contains("retrovid-relay") || std::env::var_os("RETROVID_RELAY_CACHE").is_some(),
        "relay 目录必须在独立根: {}", dir.display());
    // 老化 last_touch 触发 TTL——直接篡改（测试特权）
    sess.lock().unwrap().last_touch = std::time::Instant::now() - std::time::Duration::from_secs(20 * 60);
    tm.relay_sweep();
    assert!(tm.session_of(lanserver::online::ONLINE_ID_BASE + 1, lanserver::device::DeviceKind::N3ds).is_none(),
        "TTL 过期会话必须出册");
    assert!(!dir.exists(), "目录必须蒸发（合规红线）");
    tm.kill_all();
}

/// B 站端到端真链——解析→注册→转码→播放列表产出。
/// 手动门：`cargo test --test online_relay -- --ignored --nocapture`
/// 前置：bin/yt-dlp 就位+直连可达 bilibili（国内网络）
#[test]
#[ignore]
fn bilibili_end_to_end_live() {
    let (ff, _fp) = bins().expect("bin/ffmpeg 必须在");
    let ytdlp = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/yt-dlp");
    assert!(ytdlp.exists(), "bin/yt-dlp 必须在");
    // 固定测试片——短小而稳定（B站官方账号内容变动风险自担，失败换片重试）
    let url = "https://www.bilibili.com/video/av170001";
    let rv = remote::resolve(&ytdlp, url, None).expect("解析必须成功");
    println!("resolved: {} dur={} fps={} audio={}", rv.entry.title, rv.entry.duration_secs, rv.fps, rv.audio_url.is_some());
    assert!(!rv.video_url.is_empty());
    // 转码会话建立——ephemeral 形态+目录正确
    let tm = lanserver::transcode::TranscodeManager::new();
    let sess = tm.ensure_relay(1 << 40, lanserver::device::DeviceKind::N3ds, &rv.video_url, rv.audio_url.as_deref(), &rv.headers, &ff, Some(rv.entry.duration_secs as f64), rv.fps).expect("ensure");
    // 等首分片（网络链放宽 40s）
    let pl = sess.lock().unwrap().playlist();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(40);
    while !pl.exists() && std::time::Instant::now() < deadline {
        if sess.lock().unwrap().failed {
            let tail = sess.lock().unwrap().stderr_tail.lock().unwrap().clone();
            panic!("转码失败: {}", tail.chars().rev().take(400).collect::<String>().chars().rev().collect::<String>());
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    assert!(pl.exists(), "playlist 必须在限时内产出");
    println!("playlist produced OK");
    tm.kill_all();
}
