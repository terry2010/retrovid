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
        retrovid::input3d::Input3DFormat::Flat2D,
        Some(60.0),
        30.0,
        false,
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


/// relay 目录布局作用域回归锁（v1.1.x 真机事故根修）——
/// 事故链:完成品TTL内合法复用+目录不含布局 → 布局失配弃旧重建后
/// 冷命中错捞旧布局分片,用户看到字节级同一份错版转码。
/// 修复后同 item/dev 不同布局必须落到不同目录
#[test]
fn relay_dir_scoped_by_layout() {
    let Some((ff, _fp)) = bins() else {
        eprintln!("skip: bin/ffmpeg missing");
        return;
    };
    let tm = lanserver::transcode::TranscodeManager::new();
    let item = lanserver::online::ONLINE_ID_BASE + 77;
    // 同 item/dev 先 Flat2D 后 Sbs——第二发触发失配弃旧重建
    let s1 = tm.ensure_relay(item, lanserver::device::DeviceKind::N3ds, "http://127.0.0.1:1/nothing.mp4", None, "", &ff,
        retrovid::input3d::Input3DFormat::Flat2D, Some(60.0), 30.0, false).expect("s1");
    let s2 = tm.ensure_relay(item, lanserver::device::DeviceKind::N3ds, "http://127.0.0.1:1/nothing.mp4", None, "", &ff,
        retrovid::input3d::Input3DFormat::Sbs, Some(60.0), 30.0, false).expect("s2");
    let d1 = s1.lock().unwrap().dir.clone();
    let d2 = s2.lock().unwrap().dir.clone();
    assert_ne!(d1, d2, "不同布局必须不同目录——否则冷命中错捞旧布局分片");
    assert!(d2.to_string_lossy().contains("Sbs"), "目录必须含布局判据: {}", d2.display());
    assert!(d1.to_string_lossy().contains("Flat2D"), "目录必须含布局判据: {}", d1.display());
    // 毒化场景:在 Flat2D 目录里造完成品标记,再以 Flat2D 重进——合法命中同布局缓存;
    // 关键是不影响其他布局的冷路径独立性(已由目录分离结构性保证)
    tm.kill_all();
    let _ = std::fs::remove_dir_all(&d1);
    let _ = std::fs::remove_dir_all(&d2);
}

/// 远程条目播种助手（v1.1.0 队列合并）——构造携带书签的 ServeItem
/// 直入库投影，等价于桌面端队列条目的串流镜像
fn seed_remote_item(srv: &LanServer, id: u64, entry: remote::RemoteEntry) {
    srv.shared.library.write().unwrap().push(retrovid::lanserver::ServeItem {
        id,
        name: entry.title.clone(),
        input_path: std::path::PathBuf::from(&entry.url),
        output_path: None,
        subtitle: retrovid::lanserver::SubtitleProjection::None,
        stereo: retrovid::lanserver::StereoKind::None,
        input3d: retrovid::input3d::Input3DFormat::Flat2D,
        output3d: retrovid::input3d::Output3DFormat::Auto,
        remote: Some(entry),
    });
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
/// ffmpeg 经 localhost 桥拉流→HLS 产出——覆盖解析/桥/转码/播放列表
/// 全链，废弃的直连 CDN 通路不在生产使用故不测。手动门同前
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
    seed_remote_item(&srv, 42, remote::RemoteEntry {
        site: remote::Site::Bilibili,
        vid: "170001".into(),
        url: "https://www.bilibili.com/video/av170001".into(),
        title: "e2e".into(),
        duration_secs: 199,
        uploader: "x".into(),
    });
    // /live 触发——处理器内部：解析(数秒)+桥注册+转码起+播放列表等待
    let (status, _h, body) = http_get(port, "/live/42/3ds/index.m3u8", None);
    let text = String::from_utf8_lossy(&body).to_string();
    println!("status={status} body head: {}", &text[..text.len().min(200)]);
    if status != 200 {
        // 失败诊断——会话 stderr 全尾
        if let Some(sess) = srv.shared.transcoder.session_of(42, lanserver::device::DeviceKind::N3ds) {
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
    seed_remote_item(&srv, 43, remote::RemoteEntry {
        site: remote::Site::YouTube,
        vid: "jNQXAC9IVRw".into(),
        url: "https://www.youtube.com/watch?v=jNQXAC9IVRw".into(),
        title: "Me at the zoo".into(),
        duration_secs: 19,
        uploader: "jawed".into(),
    });
    let (status, _h, body) = http_get(port, "/live/43/3ds/index.m3u8", None);
    let text = String::from_utf8_lossy(&body).to_string();
    println!("status={status} head: {}", &text[..text.len().min(150)]);
    if status != 200 {
        if let Some(sess) = srv.shared.transcoder.session_of(43, lanserver::device::DeviceKind::N3ds) {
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
    // 推送一条（队列合并形态——库内远程条目）——首页/站内页必须出现
    seed_remote_item(&srv, 7, remote::RemoteEntry {
        site: remote::Site::Bilibili,
        vid: "170001".into(),
        url: "https://www.bilibili.com/video/av170001".into(),
        title: "TestVideo".into(),
        duration_secs: 199,
        uploader: "up1".into(),
    });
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
    // 入队重定向（队列合并统一通路）——注册表瞬态条目经 enqueue
    // 预分配高位 id 入信箱+302 到标准播放页；已在库条目幂等直跳
    let reg = srv.shared.online.register(remote::RemoteEntry {
        site: remote::Site::Bilibili,
        vid: "999999".into(),
        url: "https://www.bilibili.com/video/av999999".into(),
        title: "Fresh".into(),
        duration_secs: 100,
        uploader: "up2".into(),
    }, false);
    let (s3, h3, _b) = http_get(port, &format!("/online/enqueue/{}", reg.id), None);
    assert!(matches!(s3, 302 | 303), "enqueue 必须重定向: {s3}");
    let loc = h3.iter().find(|(k, _)| k.eq_ignore_ascii_case("location")).map(|(_, v)| v.clone()).unwrap_or_default();
    assert!(loc.starts_with("/player/"), "必须跳标准播放页: {loc}");
    assert!(!srv.shared.remote_add_inbox.lock().unwrap().is_empty(), "信箱必须有预分配条目");
    // 幂等——URL 已在库的条目不再入箱，直跳既有 id
    let reg2 = srv.shared.online.register(remote::RemoteEntry {
        site: remote::Site::Bilibili,
        vid: "170001".into(),
        url: "https://www.bilibili.com/video/av170001".into(),
        title: "TestVideo".into(),
        duration_secs: 199,
        uploader: "up1".into(),
    }, false);
    let inbox_before = srv.shared.remote_add_inbox.lock().unwrap().len();
    let (s4, h4, _b) = http_get(port, &format!("/online/enqueue/{}", reg2.id), None);
    assert!(matches!(s4, 302 | 303));
    let loc4 = h4.iter().find(|(k, _)| k.eq_ignore_ascii_case("location")).map(|(_, v)| v.clone()).unwrap_or_default();
    assert_eq!(loc4, "/player/7", "已入库 URL 必须幂等直跳既有条目: {loc4}");
    assert_eq!(srv.shared.remote_add_inbox.lock().unwrap().len(), inbox_before, "幂等命中不得再入箱");
    drop(srv);
}

/// 立体串流真链验证（v1.1.0 队列合并核心修复的实证锁）——
/// 用户事故片（VR SBS 标题片）以 SbsHalf 布局播种：转码命令必须
/// ①整帧强拉伸+setsar=1/2（homebrew 通行信令）②frame-packing SEI 注入——
/// 两者齐备 3DS 才能自动 3D+正确几何。手动门。
#[test]
#[ignore]
fn bilibili_stereo_layout_live() {
    let ff = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffmpeg");
    let fp = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffprobe");
    let srv = LanServer::start(ff, fp, 18749);
    let ytdlp = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/yt-dlp");
    assert!(ytdlp.exists());
    *srv.shared.online.ytdlp.lock().unwrap() = Some(ytdlp);
    std::thread::sleep(std::time::Duration::from_millis(400));
    let port = srv.shared.status.read().unwrap().port;
    // 用户事故片——【VR 3D】深海探险 SBS，923s
    let entry = remote::RemoteEntry {
        site: remote::Site::Bilibili,
        vid: "BV1YusZ6UENh".into(),
        url: "https://www.bilibili.com/video/BV1YusZ6UENh/".into(),
        title: "VR Ocean".into(),
        duration_secs: 923,
        uploader: "x".into(),
    };
    srv.shared.library.write().unwrap().push(retrovid::lanserver::ServeItem {
        id: 55,
        name: entry.title.clone(),
        input_path: std::path::PathBuf::from(&entry.url),
        output_path: None,
        subtitle: retrovid::lanserver::SubtitleProjection::None,
        stereo: retrovid::lanserver::StereoKind::Sbs,
        input3d: retrovid::input3d::Input3DFormat::SbsHalf,
        output3d: retrovid::input3d::Output3DFormat::Auto,
        remote: Some(entry),
    });
    let (status, _h, body) = http_get(port, "/live/55/3ds/index.m3u8", None);
    let text = String::from_utf8_lossy(&body).to_string();
    println!("status={status} head: {}", &text[..text.len().min(150)]);
    // 转码命令取证——ffmpeg 命令行进 server.log/slog，这里从会话 stderr 不行
    // （stderr 是 ffmpeg 输出非命令行）——但立体几何的直接证据在分片：
    // 起播后 ffprobe 分片——宽必须是设备满宽 800（SBS 整帧强拉伸），
    // 平面装盒则不是这个形状
    if status != 200 {
        if let Some(sess) = srv.shared.transcoder.session_of(55, lanserver::device::DeviceKind::N3ds) {
            let tail = sess.lock().unwrap().stderr_tail.lock().unwrap().clone();
            println!("STDERR TAIL:\n{tail}");
        }
        panic!("立体链播放列表必须 200: {text}");
    }
    assert!(text.contains("#EXTM3U"));
    // 分片几何取证——等首个分片落盘 probe 宽度
    if let Some(sess) = srv.shared.transcoder.session_of(55, lanserver::device::DeviceKind::N3ds) {
        let dir = sess.lock().unwrap().dir.clone();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut seg = None;
        while std::time::Instant::now() < deadline {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                if let Some(f) = rd.flatten().find(|f| f.file_name().to_string_lossy().starts_with("seg") && f.file_name().to_string_lossy().ends_with(".ts")) {
                    seg = Some(f.path());
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        if let Some(seg) = seg {
            let probe = retrovid::ffmpeg::probe::probe(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("bin/ffprobe"), &seg);
            if let Ok(pr) = probe {
                println!("seg dims: {}x{}", pr.width, pr.height);
                assert_eq!(pr.width, 800, "SBS 整帧强拉伸必须满宽 800（3DS 双眼各 400）——{} 说明几何链断", pr.width);
                assert_eq!(pr.height, 240);
            }
        }
    }
    srv.shared.transcoder.kill_all();
    drop(srv);
}

// ————— v1.2.2 战役：在线 handler 全链集成（http.rs 1142-1339 区） —————

fn http_get_text(port: u16, path: &str) -> (u16, String) {
    let (status, _headers, body) = http_get(port, path, None);
    (status, String::from_utf8_lossy(&body).to_string())
}

fn start_server() -> Option<(LanServer, u16)> {
    let (ff, fp) = bins()?;
    let srv = LanServer::start(ff, fp, 0);
    for _ in 0..100 {
        if srv.shared.status.read().unwrap().running { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let st = srv.shared.status.read().unwrap();
    assert!(st.running, "LAN 服务器启动失败: {:?}", st.error);
    let port = st.port;
    drop(st);
    Some((srv, port))
}

fn online_entry(url: &str, vid: &str) -> RemoteEntry {
    RemoteEntry {
        site: Site::Bilibili,
        vid: vid.into(),
        url: url.into(),
        title: format!("片{vid}"),
        duration_secs: 120,
        uploader: "UP主".into(),
    }
}

/// 假 yt-dlp——无视参数输出罐装 flat-playlist JSON 行
fn fake_ytdlp() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fakeytdlp-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join("yt-dlp");
    let body = r#"#!/bin/bash
# flat 形态——bilisearch id 行
for a in "$@"; do
  if [ "$a" = "--flat-playlist" ]; then
    echo '{"id":"111"}'
    echo '{"id":"222"}'
    exit 0
  fi
done
# 全量解析形态（富化）——单条大 JSON
echo '{"id":"x","title":"罐装搜索片","duration":100.0,"uploader":"u","channel":"c","formats":[{"url":"u480","height":480,"vcodec":"avc1.4d","acodec":"none","fps":30.0,"abr":0.0,"tbr":800.0,"protocol":"https"},{"url":"au","height":0,"vcodec":"none","acodec":"mp4a","fps":0.0,"abr":128.0,"tbr":128.0,"protocol":"https","http_headers":{"User-Agent":"test","Referer":"https://x"}}]}'
exit 0
"#;
    if !p.exists() {
        std::fs::write(&p, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    p
}

#[test]
fn online_site_page_with_entries() {
    let Some((srv, port)) = start_server() else { return };
    // 推送区真相源=库内远程条目（URL Relay 队列合并语义在册）
    let e = online_entry("https://www.bilibili.com/video/av111", "111");
    srv.shared.library.write().unwrap().push(retrovid::lanserver::ServeItem {
        id: 777,
        name: "片111".into(),
        input_path: std::path::PathBuf::from("https://www.bilibili.com/video/av111"),
        output_path: None,
        subtitle: retrovid::lanserver::SubtitleProjection::None,
        stereo: retrovid::lanserver::StereoKind::None,
        input3d: retrovid::input3d::Input3DFormat::Flat2D,
        output3d: retrovid::input3d::Output3DFormat::Mono2D,
        remote: Some(e),
    });
    let (status, body) = http_get_text(port, "/online/bilibili");
    assert_eq!(status, 200, "在线站点页 200: {}", &body[..body.len().min(200)]);
    assert!(body.contains("片111"), "条目行渲染");
}

#[test]
fn online_site_page_unknown_site_404() {
    let Some((_srv, port)) = start_server() else { return };
    let (status, _) = http_get_text(port, "/online/nope");
    assert_eq!(status, 404, "未知站点 404");
}

#[test]
fn online_search_empty_query_renders() {
    let Some((_srv, port)) = start_server() else { return };
    let (status, _) = http_get_text(port, "/online/bilibili/search?q=");
    assert_eq!(status, 200, "空查询早返 200");
}

#[test]
fn online_search_missing_ytdlp_error_page() {
    let Some((srv, port)) = start_server() else { return };
    // yt-dlp 缺席——错误页渲染链（默认 None 态）
    *srv.shared.online.ytdlp.lock().unwrap() = None;
    let (status, body) = http_get_text(port, "/online/bilibili/search?q=test");
    assert_eq!(status, 200);
    assert!(body.contains("yt-dlp") || body.contains("unavailable"), "缺失提示渲染");
}

#[test]
fn online_search_happy_path_with_stub() {
    let Some((srv, port)) = start_server() else { return };
    *srv.shared.online.ytdlp.lock().unwrap() = Some(fake_ytdlp());
    let (status, body) = http_get_text(port, "/online/bilibili/search?q=hello");
    assert_eq!(status, 200, "搜索 200");
    assert!(body.contains("罐装搜索片"), "桩结果渲染+注册: len={}", body.len());
}

#[test]
fn online_enqueue_redirects_and_inboxes() {
    let Some((srv, port)) = start_server() else { return };
    let e = online_entry("https://www.bilibili.com/video/av222", "222");
    let reg = srv.shared.online.register(e, false);
    let (status, _body) = http_get_text(port, &format!("/online/enqueue/{}", reg.id));
    assert!(status == 303 || status == 302 || status == 301, "入队重定向: {status}");
    assert!(!srv.shared.remote_add_inbox.lock().unwrap().is_empty(), "inbox 落账");
}

#[test]
fn online_enqueue_unknown_404() {
    let Some((_srv, port)) = start_server() else { return };
    let (status, _) = http_get_text(port, "/online/enqueue/99999999");
    assert_eq!(status, 404);
}

#[test]
fn online_related_wrong_site_404() {
    let Some((srv, port)) = start_server() else { return };
    let mut e = online_entry("https://www.youtube.com/watch?v=x", "x");
    e.site = Site::YouTube;
    let reg = srv.shared.online.register(e, false);
    let (status, _) = http_get_text(port, &format!("/online/related/{}", reg.id));
    assert_eq!(status, 404, "YouTube 无相关推荐");
}

#[test]
fn online_related_unknown_entry_404() {
    let Some((_srv, port)) = start_server() else { return };
    let (status, _) = http_get_text(port, "/online/related/99999999");
    assert_eq!(status, 404);
}

/// 在线操作并发闸（2026-12-31 审计根修）——满员时搜索必须 503 拒绝而非
/// 无限派生 yt-dlp 子进程；释放后恢复正常
#[test]
fn online_search_rejects_when_gate_full_then_recovers() {
    let Some((srv, port)) = start_server() else { return };
    *srv.shared.online.ytdlp.lock().unwrap() = Some(fake_ytdlp());
    let mut permits = Vec::new();
    loop {
        match srv.shared.online_slots.clone().try_acquire_owned() {
            Ok(p) => permits.push(p),
            Err(_) => break,
        }
    }
    assert!(!permits.is_empty(), "至少一个准入槽");
    let (status, _) = http_get_text(port, "/online/bilibili/search?q=hello");
    assert_eq!(status, 503, "满员必须拒绝");
    drop(permits);
    let (status2, body) = http_get_text(port, "/online/bilibili/search?q=hello");
    assert_eq!(status2, 200, "释放后恢复: {body}");
}

/// 入队信箱有界（2026-12-31 审计根修）——满箱 503 可重试，不再无界增长
#[test]
fn online_enqueue_rejects_when_inbox_full() {
    let Some((srv, port)) = start_server() else { return };
    let e = online_entry("https://www.bilibili.com/video/av333", "333");
    let reg = srv.shared.online.register(e.clone(), false);
    {
        let mut inbox = srv.shared.remote_add_inbox.lock().unwrap();
        for i in 0..256u64 {
            inbox.push((retrovid::lanserver::online::ONLINE_ID_BASE + 9000 + i, e.clone()));
        }
    }
    let (status, _) = http_get_text(port, &format!("/online/enqueue/{}", reg.id));
    assert_eq!(status, 503, "满箱必须拒绝");
}
