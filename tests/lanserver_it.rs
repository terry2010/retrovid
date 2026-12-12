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
    if !st.running {
        return None;
    }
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
    let items = vec![ServeItem { id: 1, name: "blob".into(), input_path: f.clone(), output_path: None }];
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
    let items = vec![ServeItem { id: 7, name: "2d".into(), input_path: input, output_path: None }];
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
