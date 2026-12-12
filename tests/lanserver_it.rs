//! LAN 服务器集成测试——真实起服务器，raw TCP HTTP 断言（无新依赖）
use retrovid::ffmpeg::locate;
use retrovid::lanserver::{LanServer, ServeItem};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;

fn bins() -> Option<(PathBuf, PathBuf)> {
    locate(None).ok().map(|b| (b.ffmpeg, b.ffprobe))
}

/// 最小 HTTP/1.0 GET——返回 (status, headers_text, body)
fn http_get(port: u16, path: &str, ua: &str) -> (u16, String, Vec<u8>) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let req = format!("GET {path} HTTP/1.0\r\nHost: x\r\nUser-Agent: {ua}\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let text = String::from_utf8_lossy(&buf);
    let status: u16 = text.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
    let split = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4).unwrap_or(buf.len());
    let headers = String::from_utf8_lossy(&buf[..split]).to_string();
    (status, headers, buf[split..].to_vec())
}

fn http_get_range(port: u16, path: &str, range: &str) -> (u16, String, Vec<u8>) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let req = format!("GET {path} HTTP/1.0\r\nHost: x\r\nRange: {range}\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let text = String::from_utf8_lossy(&buf);
    let status: u16 = text.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
    let split = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4).unwrap_or(buf.len());
    let headers = String::from_utf8_lossy(&buf[..split]).to_string();
    (status, headers, buf[split..].to_vec())
}

fn start_with_items(items: Vec<ServeItem>) -> Option<(LanServer, u16)> {
    let (ff, fp) = bins()?;
    let srv = LanServer::start(ff, fp, 0);
    for _ in 0..30 {
        let st = srv.shared.status.read().unwrap();
        if st.running {
            break;
        }
        drop(st);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let st = srv.shared.status.read().unwrap();
    // 服务器启动失败必须显形——静默 None 会让路由 panic 类 bug 全部"假通过"
    // （v0.8.2 教训：axum 段内参数 panic 导致 6 个测试虚假全绿）
    assert!(st.running, "LAN 服务器启动失败——检查线程 panic/端口绑定");
    let port = st.port;
    drop(st);
    *srv.shared.library.write().unwrap() = items;
    Some((srv, port))
}

fn test_video() -> PathBuf {
    // 自举生成——不依赖 e2e 测试执行顺序
    let p = std::env::temp_dir().join("retrovid-e2e-assets").join("2d.mkv");
    if !p.exists()
        && let Some((ff, _)) = bins() {
        std::fs::create_dir_all(p.parent().unwrap()).ok();
        let st = std::process::Command::new(ff)
            .args([
                "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=5",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=5",
                "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
                p.to_str().unwrap(),
            ])
            .output().expect("gen asset");
        assert!(st.status.success(), "素材生成失败: {}", String::from_utf8_lossy(&st.stderr));
    }
    p
}

#[test]
fn healthz_and_index() {
    let Some((mut srv, port)) = start_with_items(vec![]) else { return };
    let (st, _, body) = http_get(port, "/healthz", "test");
    assert_eq!(st, 200);
    assert_eq!(body, b"ok");
    // 索引页——桌面 UA
    let (st, _, body) = http_get(port, "/", "Mozilla/5.0");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("RetroVid"), "索引页品牌: {html}");
    // 3DS UA——应得 3DS 页（含手动入口）
    let (st, _, body) = http_get(port, "/", "Mozilla/5.0 (Nintendo 3DS; U; ; en)");
    assert_eq!(st, 200);
    assert!(String::from_utf8_lossy(&body).contains("3DS"));
    // 手动路径
    let (st, _, _) = http_get(port, "/psp", "x");
    assert_eq!(st, 200);
    let (st, _, _) = http_get(port, "/bogus", "x");
    assert_eq!(st, 404);
    srv.stop();
}

#[test]
fn file_serve_range_semantics() {
    // 造一个小文件当 item——直接喂 input 路径（decide 会因 probe 失败走转码，
    // 但 file 路由兜底直发原文件——正好测 Range）
    let dir = std::env::temp_dir().join(format!("lanserver-it-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("blob.bin");
    let data: Vec<u8> = (0..10000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&f, &data).unwrap();
    let items = vec![ServeItem { id: 1, name: "blob".into(), input_path: f.clone(), output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // 全量
    let (st, hd, body) = http_get(port, "/file/1", "x");
    assert_eq!(st, 200, "全量 200: {hd}");
    assert_eq!(body.len(), 10000);
    assert_eq!(body, data);
    // Range——206 语义是 seek 生命线
    let (st, hd, body) = http_get_range(port, "/file/1", "bytes=100-199");
    assert!(st == 206 || st == 200, "range 状态: {st}\n{hd}");
    if st == 206 {
        assert_eq!(body.len(), 100, "range 长度: {}", body.len());
        assert_eq!(body, data[100..200].to_vec(), "range 内容偏移正确");
    } else {
        panic!("tower-http 必须支持 Range——无 206 则掌机 seek 死路: {hd}");
    }
    // 中文名 URL 编码路径——player 页存在性
    let (st, _, _) = http_get(port, "/player/1", "x");
    assert_eq!(st, 200);
    // 不存在 item
    let (st, _, _) = http_get(port, "/file/99", "x");
    assert_eq!(st, 404);
    srv.stop();
}

#[test]
fn hls_live_transcode_end_to_end() {
    let input = test_video();
    if !input.exists() {
        eprintln!("e2e 资产缺失——跳过（先跑 e2e 资产生成）");
        return;
    }
    let items = vec![ServeItem { id: 7, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // 请求 playlist——触发转码会话，最多等 12s（服务器内部等待）
    let (st, hd, body) = http_get(port, "/live/7/psp/index.m3u8", "Tilefinch/0.1 (PSP)");
    assert_eq!(st, 200, "playlist 200: {st}\n{hd}\n{}", String::from_utf8_lossy(&body));
    let pl = String::from_utf8_lossy(&body);
    assert!(pl.contains("#EXTM3U"), "合法 m3u8: {pl}");
    assert!(pl.contains("seg"), "含分片引用: {pl}");
    // no-cache 头——直播语义核心
    assert!(hd.to_lowercase().contains("no-cache"), "m3u8 禁缓存头: {hd}");
    // 分片可下载
    let (st, _, seg) = http_get(port, "/live/7/psp/seg00000.ts", "Tilefinch/0.1");
    assert_eq!(st, 200, "分片 200");
    assert!(!seg.is_empty(), "分片非空");
    // TS 魔数 0x47 同步字节
    assert_eq!(seg[0], 0x47, "MPEG-TS 同步字节");
    // 路径穿越防线
    let (st, _, _) = http_get(port, "/live/7/psp/..%2F..%2Fetc", "x");
    assert!(st == 400 || st == 404, "穿越必须拒绝: {st}");
    // 播放状态推断——segment 访问后应有记录
    let plays = retrovid::lanserver::infer_playback(&srv.shared);
    assert!(!plays.is_empty(), "播放状态推断应有条目");
    assert_eq!(plays[0].item, 7);
    srv.stop();
}

/// 转码完成→vod.mp4 自动 remux+faststart+/vod Range 服务（v0.8.2 seek 修复核心证据链）
#[test]
fn vod_remux_end_to_end() {
    let input = test_video();
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 9, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // 触发转码
    let (st, _, _) = http_get(port, "/live/9/psp/index.m3u8", "Tilefinch/0.1");
    assert_eq!(st, 200);
    // 等转码+remux 完成——vod 出现（5s 素材转码+remux 应 <30s）
    let mut vod_ready = false;
    for _ in 0..150 {
        if srv.shared.transcoder.vod_of(9, retrovid::lanserver::device::DeviceKind::Psp).is_some() {
            vod_ready = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(vod_ready, "vod.mp4 应在转码完成后自动 remux 产出");
    // vod 必须 faststart——这是整个修复的存在意义
    let vod = srv.shared.transcoder.vod_of(9, retrovid::lanserver::device::DeviceKind::Psp).unwrap();
    assert!(retrovid::lanserver::mp4fast::is_faststart(&vod), "vod 必须 faststart（moov 前置）");
    // decide 应已切换到 progressive——player 页 src 必须是 /vod
    let (st, _, body) = http_get(port, "/player/9", "Tilefinch/0.1");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("/vod/9/psp"), "player 页应切 vod 源: {html}");
    assert!(!html.contains("index.m3u8"), "vod 就绪后不应再用 HLS: {html}");
    // /vod Range 语义——seek 生命线
    let (st, hd, body) = http_get_range(port, "/vod/9/psp", "bytes=0-99");
    assert_eq!(st, 206, "vod 必须 206: {hd}");
    assert_eq!(body.len(), 100);
    srv.stop();
}

/// 字幕 vtt 全链——外挂 srt 转换+track 注入+内容正确性
#[test]
fn subtitle_vtt_end_to_end() {
    let input = test_video();
    if !input.exists() {
        return;
    }
    // 造外挂 srt
    let dir = std::env::temp_dir().join(format!("sub-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let srt = dir.join("ext.srt");
    std::fs::write(&srt, "1\n00:00:01,000 --> 00:00:03,000\n测试字幕内容\n").unwrap();
    let items = vec![ServeItem {
        id: 11,
        name: "2d".into(),
        input_path: input,
        output_path: None,
        subtitle: retrovid::lanserver::SubtitleProjection::External(srt),
    }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // vtt 服务
    let (st, hd, body) = http_get(port, "/sub/11", "x");
    assert_eq!(st, 200, "vtt 200: {}", String::from_utf8_lossy(&body));
    assert!(hd.to_lowercase().contains("text/vtt"), "content-type: {hd}");
    let vtt = String::from_utf8_lossy(&body);
    assert!(vtt.starts_with("WEBVTT"), "vtt 头: {vtt}");
    assert!(vtt.contains("00:00:01.000"), "时间码转点: {vtt}");
    assert!(vtt.contains("测试字幕内容"), "字幕正文: {vtt}");
    // player 页必须含 track 引用
    let (st, _, body) = http_get(port, "/player/11", "Mozilla/5.0 (Nintendo 3DS)");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("<track"), "player 页必须有 track: {html}");
    assert!(html.contains("/sub/11"), "track 引用正确: {html}");
    assert!(html.contains("default"), "track 默认开启: {html}");
    // 无字幕 item 不得有 track——负面对照
    let (st, _, _) = http_get(port, "/sub/99", "x");
    assert_eq!(st, 404);
    srv.stop();
}

/// 内嵌字幕轨提取——ffmpeg 从 mkv 抽轨转 vtt
#[test]
fn embedded_subtitle_extraction() {
    // 用 e2e 的带字幕资产——没有则跳过
    let with_subs = std::env::temp_dir().join("retrovid-e2e-assets").join("with_subs.mkv");
    if !with_subs.exists() {
        eprintln!("with_subs.mkv 缺失——跳过内嵌提取测试");
        return;
    }
    let items = vec![ServeItem {
        id: 13,
        name: "ws".into(),
        input_path: with_subs,
        output_path: None,
        subtitle: retrovid::lanserver::SubtitleProjection::Embedded(0),
    }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    let (st, _, body) = http_get(port, "/sub/13", "x");
    assert_eq!(st, 200, "内嵌提取 200: {}", String::from_utf8_lossy(&body));
    assert!(String::from_utf8_lossy(&body).starts_with("WEBVTT"), "合法 vtt");
    srv.stop();
}
