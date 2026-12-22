//! URL Relay 集成测试——在线观看服务端链路
//! 分层：
//! - 离线层（CI 跑）：注册表/id 空间/页面结构/路由分流形状
//! - 真网络层（--ignored 手动门）：B站端到端——解析→转码→分片服务
//!   （docs/URL_RELAY.md 纪律：真网络测试不进 CI——flaky+CI IP 被平台记恨）

mod common;

use retrovid::lanserver::remote::{self, RemoteEntry, Site};
use retrovid::lanserver::{self, LanServer};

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


// ═══ 窗口化桥：mock 上游行为级验证（docs/URL_RELAY.md 规格核心）═══

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::{Arc, Mutex as StdMutex};

/// mock googlevideo/CDN 行为的上游——行为契约：
/// 闭窗 range（≤1MB）→206 正确切片+Content-Range；**开放/大窗/无 range 一律 403**
/// （比真实更严苛的对抗性上游——桥若对其正确，真实 CDNs 必然正确）。
/// 内容=位置确定性字节模式（每 1MB 块内 byte = (pos/997)%251 哈希混合），
/// 全片 2.5MB——跨窗重组正确性必须字节级吻合
struct MockUpstream {
    port: u16,
    content: Arc<Vec<u8>>,
    ranges: Arc<StdMutex<Vec<(u64, u64)>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

fn mock_content(len: usize) -> Vec<u8> {
    (0..len).map(|i| ((i / 997 + i % 251) % 256) as u8).collect()
}

impl MockUpstream {
    fn spawn(len: usize) -> Self {
        let content = Arc::new(mock_content(len));
        let ranges = Arc::new(StdMutex::new(Vec::new()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let (c2, r2, s2) = (content.clone(), ranges.clone(), stop.clone());
        std::thread::spawn(move || {
            l.set_nonblocking(true).unwrap();
            while !s2.load(std::sync::atomic::Ordering::Relaxed) {
                let Ok((mut conn, _)) = l.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                };
                conn.set_nonblocking(false).unwrap();
                let mut buf = vec![0u8; 4096];
                let n = conn.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                // range 解析
                let range_line = req.lines().find(|ln| ln.to_ascii_lowercase().starts_with("range:"));
                let resp = match range_line {
                    None => "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".to_string().into_bytes(),
                    Some(ln) => {
                        let spec = ln.split('=').nth(1).unwrap_or("").trim();
                        let mut it = spec.split('-');
                        let a: u64 = it.next().and_then(|x| x.trim().parse().ok()).unwrap_or(0);
                        let bstr = it.next().unwrap_or("").trim();
                        if bstr.is_empty() {
                            // 开放 range——对抗性拒绝
                            "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".to_string().into_bytes()
                        } else {
                            let b: u64 = bstr.parse().unwrap_or(0);
                            if b - a + 1 > 1024 * 1024 {
                                "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".to_string().into_bytes()
                            } else {
                                r2.lock().unwrap().push((a, b));
                                let bb = (b as usize).min(c2.len() - 1);
                                let slice = &c2[a as usize..=bb];
                                let mut h = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{bb}/{}\r\nContent-Length: {}\r\n\r\n",
                                    c2.len(), slice.len()
                                ).into_bytes();
                                h.extend_from_slice(slice);
                                h
                            }
                        }
                    }
                };
                let _ = conn.write_all(&resp);
                let _ = conn.flush();
            }
        });
        Self { port, content, ranges, stop }
    }
}

impl Drop for MockUpstream {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

fn http_get(port: u16, path: &str, range: Option<&str>) -> (u16, Vec<(String, String)>, Vec<u8>) {
    let mut conn = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n");
    if let Some(r) = range {
        req.push_str(&format!("Range: {r}\r\n"));
    }
    req.push_str("\r\n");
    conn.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    conn.read_to_end(&mut raw).unwrap();
    let text_end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&raw[..text_end]).to_string();
    let status: u16 = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    let headers = head.lines().skip(1).filter_map(|ln| {
        ln.split_once(':').map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
    }).collect();
    (status, headers, raw[text_end + 4..].to_vec())
}

/// 全流正确性——2.5MB 跨 3 窗重组字节级吻合+上游只见闭窗
#[test]
fn bridge_reassembles_windows_byte_exact() {
    let mock = MockUpstream::spawn(2_500_000);
    let ff = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffmpeg");
    let srv = LanServer::start(ff.clone(), ff, 18741);
    std::thread::sleep(std::time::Duration::from_millis(400));
    let port = srv.shared.status.read().unwrap().port;
    let key = srv.shared.bridge.register(retrovid::lanserver::relaybridge::UpstreamTarget {
        url: format!("http://127.0.0.1:{}/x", mock.port),
        headers: vec![],
        proxy: None,
    });
    let (status, hdrs, body) = http_get(port, &format!("/relay/up/{key}"), None);
    assert_eq!(status, 200, "裸 GET 必须 200");
    assert_eq!(body.len(), mock.content.len(), "全长重组 len 吻合");
    assert_eq!(body, *mock.content, "跨窗重组字节级必须吻合");
    let rs = mock.ranges.lock().unwrap();
    assert!(rs.len() >= 3, "2.5MB 必须≥3窗: {rs:?}");
    for (a, b) in rs.iter() {
        assert!(b - a + 1 <= 1024 * 1024, "窗口不得超 1MB: {a}-{b}");
    }
    assert_eq!(rs[0].0, 0);
    assert!(hdrs.iter().any(|(k, _)| k == "accept-ranges"));
    drop(srv);
}


/// 生产路径全真 e2e——HTTP 层驱动：/live 触发→yt-dlp 解析→桥注册→
/// ffmpeg 经 localhost 桥拉流→HLS 产出。与 bilibili_end_to_end_live 的
/// 差异：后者直测 ensure_relay 机制（直连 CDN 路径），本测试走生产
/// 实际桥接路径全链。手动门同前
#[test]
#[ignore]
fn bilibili_bridge_path_live() {
    let ff = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffmpeg");
    let fp = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffprobe");
    let srv = LanServer::start(ff, fp, 18743);
    // 测试二进制非 .app 布局——locate 找不到 bin/yt-dlp，显式播种
    let ytdlp = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/yt-dlp");
    assert!(ytdlp.exists(), "bin/yt-dlp 必须在");
    *srv.shared.online.ytdlp.lock().unwrap() = Some(ytdlp);
    std::thread::sleep(std::time::Duration::from_millis(400));
    let port = srv.shared.status.read().unwrap().port;
    let entry = srv.shared.online.register(remote::RemoteEntry {
        site: remote::Site::Bilibili,
        vid: "170001".into(),
        url: "https://www.bilibili.com/video/av170001".into(),
        title: "e2e".into(),
        duration_secs: 199,
        uploader: "x".into(),
    }, true);
    // /live 触发——处理器内部：解析(数秒)+桥注册+转码起+播放列表等待
    let (status, _h, body) = http_get(port, &format!("/live/{}/3ds/index.m3u8", entry.id), None);
    let text = String::from_utf8_lossy(&body).to_string();
    println!("status={status} body head: {}", &text[..text.len().min(200)]);
    if status != 200 {
        // 失败诊断——会话 stderr 全尾
        if let Some(sess) = srv.shared.transcoder.session_of(entry.id, lanserver::device::DeviceKind::N3ds) {
            let tail = sess.lock().unwrap().stderr_tail.lock().unwrap().clone();
            println!("STDERR TAIL:\n{tail}");
        }
    }
    assert_eq!(status, 200, "播放列表必须 200");
    assert!(text.contains("#EXTM3U"), "必须是合法 m3u8");
    srv.shared.transcoder.kill_all();
    drop(srv);
}


/// YouTube 生产路径全真 e2e——桥+代理自动探测+ip 绑定容错全链。
/// 手动门；需要本机 YouTube 可达（直连/TUN/系统代理/env 任一）
#[test]
#[ignore]
fn youtube_bridge_path_live() {
    let ff = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffmpeg");
    let fp = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffprobe");
    let srv = LanServer::start(ff, fp, 18745);
    let ytdlp = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/yt-dlp");
    assert!(ytdlp.exists());
    *srv.shared.online.ytdlp.lock().unwrap() = Some(ytdlp);
    std::thread::sleep(std::time::Duration::from_millis(400));
    let port = srv.shared.status.read().unwrap().port;
    // Me at the zoo——YouTube 史上第一部片，19s 稳定存在
    let entry = srv.shared.online.register(remote::RemoteEntry {
        site: remote::Site::YouTube,
        vid: "jNQXAC9IVRw".into(),
        url: "https://www.youtube.com/watch?v=jNQXAC9IVRw".into(),
        title: "Me at the zoo".into(),
        duration_secs: 19,
        uploader: "jawed".into(),
    }, true);
    let (status, _h, body) = http_get(port, &format!("/live/{}/3ds/index.m3u8", entry.id), None);
    let text = String::from_utf8_lossy(&body).to_string();
    println!("status={status} head: {}", &text[..text.len().min(150)]);
    if status != 200 {
        if let Some(sess) = srv.shared.transcoder.session_of(entry.id, lanserver::device::DeviceKind::N3ds) {
            let tail = sess.lock().unwrap().stderr_tail.lock().unwrap().clone();
            println!("STDERR TAIL:\n{tail}");
        }
    }
    assert_eq!(status, 200, "YouTube 全链播放列表必须 200: {text}");
    assert!(text.contains("#EXTM3U"));
    srv.shared.transcoder.kill_all();
    drop(srv);
}


/// SSR 页面链冒烟——首页在线区/站内页/搜索路由的结构断言（离线快测）
#[test]
fn ssr_online_pages_render() {
    let ff = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffmpeg");
    let srv = LanServer::start(ff.clone(), ff, 18747);
    std::thread::sleep(std::time::Duration::from_millis(400));
    let port = srv.shared.status.read().unwrap().port;
    // 推送一条——首页/站内页必须出现
    srv.shared.online.register(remote::RemoteEntry {
        site: remote::Site::Bilibili,
        vid: "170001".into(),
        url: "https://www.bilibili.com/video/av170001".into(),
        title: "TestVideo".into(),
        duration_secs: 199,
        uploader: "up1".into(),
    }, true);
    let (s1, _h, idx) = http_get(port, "/", None);
    let idx = String::from_utf8_lossy(&idx).to_string();
    assert_eq!(s1, 200);
    assert!(idx.contains("/online/bilibili"), "首页必须有 B站卡链接: {}", &idx[..idx.len().min(400)]);
    assert!(idx.contains("/online/youtube"), "首页必须有 YT卡链接");
    let (s2, _h, site) = http_get(port, "/online/bilibili", None);
    let site = String::from_utf8_lossy(&site).to_string();
    assert_eq!(s2, 200);
    assert!(site.contains("TestVideo"), "站内页必须渲染推送标题");
    assert!(site.contains("search"), "站内页必须有搜索表单");
    // 播放页路由——relay 条目 player 必须 200（不触发转码，仅页面）
    let entry = srv.shared.online.pinned_entries()[0].id;
    let (s3, _h, play) = http_get(port, &format!("/online/play/{entry}"), None);
    assert_eq!(s3, 200, "播放页必须渲染: {}", String::from_utf8_lossy(&play)[..play.len().min(200)].to_string());
    drop(srv);
}
