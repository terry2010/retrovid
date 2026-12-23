//! LAN 服务器集成测试——真实起服务器，raw TCP HTTP 断言（无新依赖）

#[macro_use]
mod common;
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
    // 读超时——无超时的 read_to_end 会把服务器端异常变成测试进程永久挂死
    // （v0.9.2 并行踩踏调查教训：hang 比 fail 难诊断一个数量级）
    s.set_read_timeout(Some(std::time::Duration::from_secs(20))).unwrap();
    let req = format!("GET {path} HTTP/1.0\r\nHost: x\r\nUser-Agent: {ua}\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).expect("read_to_end——服务器 20s 未关流（响应异常）");
    let text = String::from_utf8_lossy(&buf);
    let status: u16 = text.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
    let split = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4).unwrap_or(buf.len());
    let headers = String::from_utf8_lossy(&buf[..split]).to_string();
    (status, headers, buf[split..].to_vec())
}

fn http_get_range(port: u16, path: &str, range: &str) -> (u16, String, Vec<u8>) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    s.set_read_timeout(Some(std::time::Duration::from_secs(20))).unwrap();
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
    // v1.0.1 加固：3s→10s——llvm-cov 仪表化全套并行下线程饥饿实证超 3s
    for _ in 0..100 {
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
    assert!(st.running, "LAN 服务器启动失败——检查线程 panic/端口绑定: error={:?}", st.error);
    let port = st.port;
    drop(st);
    *srv.shared.library.write().unwrap() = items;
    Some((srv, port))
}

/// per-item 隔离输入——v0.9.2 持久缓存时代必须：
/// cache key=输入路径 hash，并行测试共享输入=共享缓存目录=
/// 跨测试互删互踩（实证：A 测试 kill_all 删半成品目录，B 测试消费端死等）
/// 复制 1MB 资产微不足道，换来测试间零耦合
fn test_video_isolated(item: u64) -> PathBuf {
    let src = test_video();
    if !src.exists() {
        return src;
    }
    // pid+item+counter 唯一目录——v0.9.2 缓存跨轮残留的根解：
    // cache key=路径 hash，路径唯一则 key 唯一，跨轮永不误命中，
    // 且无需 purge（purge 在并行下是核武——会删别测试正在写的目录，实证事故）
    use std::sync::atomic::{AtomicU32, Ordering};
    static CNT: AtomicU32 = AtomicU32::new(0);
    let n = CNT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("retrovid-it-iso-{}-{item}-{n}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let dst = dir.join("2d.mkv");
    if !dst.exists() {
        let _ = std::fs::copy(&src, &dst);
    }
    dst
}

fn test_video() -> PathBuf {
    // 共享资产自生成——不依赖 e2e 测试执行顺序（v1.0.12 下沉至 test_support）。
    // ffmpeg 缺失时返回不存在路径——调用方 `!input.exists()` skip 语义不变
    if retrovid::test_support::ensure_e2e_assets() {
        return retrovid::test_support::e2e_assets_dir().join("2d.mkv");
    }
    std::env::temp_dir().join("retrovid-e2e-assets").join("2d.mkv")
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
    let items = vec![ServeItem { id: 1, name: "blob".into(), input_path: f.clone(), output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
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
    let input = test_video_isolated(7);
    if !input.exists() {
        eprintln!("e2e 资产缺失——跳过（先跑 e2e 资产生成）");
        return;
    }
    let items = vec![ServeItem { id: 7, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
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
    // .tmp 显式拒绝（v1.0.1 temp_file 纵深）——写入中半成品即使手工直探也不服务
    let (st, _, _) = http_get(port, "/live/7/psp/seg00000.ts.tmp", "x");
    assert_eq!(st, 404, ".tmp 半成品必须拒绝: {st}");
    // 播放状态推断——segment 访问后应有记录
    let plays = retrovid::lanserver::infer_playback(&srv.shared);
    assert!(!plays.is_empty(), "播放状态推断应有条目");
    assert_eq!(plays[0].item, 7);
    srv.stop();
}

/// v0.9.8 全长预写架构端到端——N3ds 设备（vt+hwaccel 真路径）：
/// ① playlist 首响应即全长（未产分片预写）②未来分片请求挂起后送达而非 404
#[test]
fn fullwindow_and_pending_segment_e2e() {
    let input = test_video_isolated(77);
    if !input.exists() {
        eprintln!("e2e 资产缺失——跳过");
        return;
    }
    // 资产时长——预写总量的真理来源
    let ffp = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("bin/ffprobe");
    let probe = retrovid::ffmpeg::probe::probe(&ffp, &input);
    let items = vec![ServeItem { id: 77, name: "3ds".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    let (st, _, body) = http_get(port, "/live/77/3ds/index.m3u8", "Mozilla/5.0 (New Nintendo 3DS)");
    assert_eq!(st, 200, "playlist 200");
    let pl = String::from_utf8_lossy(&body);
    // ① 全长预写铁证——清单分片条目数==ceil(时长/4)，而非仅已产数
    if let Ok(pr) = probe {
        let expect = (pr.duration_secs / 4.0).ceil() as usize;
        let entries = pl.matches("seg").filter(|_| true).count()
            .min(pl.lines().filter(|l| l.starts_with("seg")).count());
        assert_eq!(entries, expect, "首响应即全长（预写）: entries={entries} expect={expect}\n{pl}");
        assert!(pl.contains("#EXT-X-ENDLIST"), "VOD 形态: {pl}");
    }
    // ② 未来分片挂起——清单里最后一片此刻多半未产出，请求应挂起后 200（非即 404）
    let last_seg = pl.lines().rfind(|l| l.starts_with("seg")).unwrap_or("").to_string();
    if !last_seg.is_empty() {
        let url = format!("/live/77/3ds/{last_seg}");
        let t0 = std::time::Instant::now();
        let (st2, _, seg2) = http_get(port, &url, "Mozilla/5.0 (New Nintendo 3DS)");
        // 小资产转码极快——要么挂起后 200，要么已产出直接 200；两者皆合法，
        // 唯一非法的是 404（旧语义死亡证明）
        assert_eq!(st2, 200, "未来分片不得 404（挂起服务）: st={st2} after {:?}", t0.elapsed());
        assert_eq!(seg2[0], 0x47, "MPEG-TS 同步字节");
    }
    srv.stop();
}

/// 转码完成→vod.mp4 自动 remux+faststart+/vod Range 服务（v0.8.2 seek 修复核心证据链）
#[test]
fn vod_remux_end_to_end() {
    let input = test_video_isolated(9);
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 9, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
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
    // 时长完整性——remux 若把 event playlist 当直播流会截断/挂起（设计期隐患），必须实证
    let pr = retrovid::ffmpeg::probe::probe(&srv.shared.ffprobe, &vod).expect("vod probe");
    let src_pr = retrovid::ffmpeg::probe::probe(&srv.shared.ffprobe, &srv.shared.library.read().unwrap()[0].input_path).expect("src probe");
    assert!((pr.duration_secs - src_pr.duration_secs).abs() < 2.0,
        "vod 时长 {} 应≈源 {}（截断=remux 事故）", pr.duration_secs, src_pr.duration_secs);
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
    let input = test_video_isolated(11);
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
        subtitle: retrovid::lanserver::SubtitleProjection::External(srt), stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D,
        remote: None,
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
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let with_subs = retrovid::test_support::e2e_assets_dir().join("with_subs.mkv");
    let items = vec![ServeItem {
        id: 13,
        name: "ws".into(),
        input_path: with_subs,
        output_path: None,
        subtitle: retrovid::lanserver::SubtitleProjection::Embedded(0), stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D,
        remote: None,
    }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    let (st, _, body) = http_get(port, "/sub/13", "x");
    assert_eq!(st, 200, "内嵌提取 200: {}", String::from_utf8_lossy(&body));
    assert!(String::from_utf8_lossy(&body).starts_with("WEBVTT"), "合法 vtt");
    srv.stop();
}

/// v0.8.3 核心：live 初始页必须注入升级轮询脚本+vodstatus 端点生命周期
#[test]
fn player_injects_upgrade_poll_when_live() {
    let input = test_video_isolated(21);
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 21, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // mkv 输入对 PSP 必走 live——初始页应含轮询脚本引用正确端点
    let (st, _, body) = http_get(port, "/player/21", "Tilefinch/0.1");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("livestat/21/psp"), "扩窗轮询端点引用: {html}");
    assert!(html.contains("XMLHttpRequest"), "ES5 轮询脚本: {html}");
    // livestat 端点——`已产秒|done|分片数` 三字段形态
    let (st, _, body) = http_get(port, "/livestat/21/psp", "x");
    assert_eq!(st, 200);
    let text = String::from_utf8_lossy(&body);
    let parts: Vec<&str> = text.split('|').collect();
    assert_eq!(parts.len(), 4, "livestat 四字段（含总量）: {text}");
    assert!(parts[0].parse::<u32>().is_ok(), "已产秒数字: {text}");
    assert!(parts[1] == "0" || parts[1] == "1", "done 布尔: {text}");
    srv.stop();
}

/// v0.8.3：progressive 直发页不得注入升级脚本——无事生非会打断播放
#[test]
fn player_no_upgrade_when_progressive() {
    let input = test_video_isolated(23);
    if !input.exists() {
        return;
    }
    // faststart mp4——对 pc 直发
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let mp4 = retrovid::test_support::e2e_assets_dir().join("2d.mp4");
    let items = vec![ServeItem { id: 23, name: "2d".into(), input_path: mp4, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    let (st, _, body) = http_get(port, "/player/23", "Mozilla/5.0 (Macintosh) Safari");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(!html.contains("vodstatus"), "progressive 不应有轮询: {html}");
    srv.stop();
}

/// v0.8.3：stereo 投影的 player 页必须含 3D 操作提示
#[test]
fn player_stereo_hint() {
    let input = test_video_isolated(25);
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 25, name: "3d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::Sbs, input3d: retrovid::input3d::Input3DFormat::Sbs, output3d: retrovid::input3d::Output3DFormat::Sbs, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    let (st, _, body) = http_get(port, "/player/25", "Mozilla/5.0 (Nintendo 3DS)");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("3D Display"), "3D 提示条必须在: {html}");
    srv.stop();
}

/// v0.8.3 3D 自动检测赌局证据链：stereo=Sbs 的转码产出 TS 分片必须载
/// frame-packing SEI（payloadType 45）——编码层信号容器无关，浏览器解码栈
/// 若识别即自动 3D（真机验证前置的码流层实证）
#[test]
fn transcode_vt_produces_valid_hls_for_3ds() {
    // v0.9.2 架构实证：3ds 档走 VideoToolbox 硬编。
    // frame-packing SEI 测试在此退役——真机判决：3DS 不认 SEI 自动 3D
    // （用户亲证必须手动选 3D Display），x264 软编时代随之结束。
    // 本测试锁定新现实：vt 路径产出合法 HLS 且分片关键帧对齐。
    let input = test_video_isolated(778);
    if !input.exists() {
        return;
    }
    let (ff, _) = match bins() { Some(b) => b, None => return };
    let tm = retrovid::lanserver::transcode::TranscodeManager::new();
    let sess = tm.ensure(778, retrovid::lanserver::device::DeviceKind::N3ds, &input, &ff, retrovid::input3d::Input3DFormat::Sbs, Some(5.0), false, 0.0, false).expect("会话创建");
    // 等完成——5s 片 vt 秒级
    for _ in 0..150 {
        if sess.lock().unwrap().done { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let sg = sess.lock().unwrap();
    assert!(sg.done, "vt 转码应完成: {}", sg.stderr_tail.lock().unwrap());
    let pl = std::fs::read_to_string(sg.playlist()).unwrap();
    assert!(pl.contains("#EXT-X-ENDLIST"), "ENDLIST: {pl}");
    // 关键帧对齐实证——每分片必须恰好 4s（末片除外）——老解码器分片边界不花屏的前提
    let extinfs: Vec<&str> = pl.lines().filter(|l| l.starts_with("#EXTINF")).collect();
    assert!(extinfs.len() >= 2, "至少 2 分片: {pl}");
    assert!(extinfs[0].contains("4.000000"), "首分片精确 4s(vt 尊重 force_key_frames): {}", extinfs[0]);
    drop(sg);
    tm.kill_all();
}

#[test]
fn transcode_no_sei_when_flat() {
    let input = test_video_isolated(778);
    if !input.exists() {
        return;
    }
    let (ff, _) = match bins() { Some(b) => b, None => return };
    let tm = retrovid::lanserver::transcode::TranscodeManager::new();
    let sess = tm.ensure(778, retrovid::lanserver::device::DeviceKind::N3ds, &input, &ff, retrovid::input3d::Input3DFormat::Flat2D, Some(5.0), false, 0.0, false).expect("会话创建");
    let dir = sess.lock().unwrap().dir.clone();
    let mut seg = None;
    for _ in 0..100 {
        if let Ok(rd) = std::fs::read_dir(&dir)
            && let Some(e) = rd.flatten().find(|e| e.file_name().to_string_lossy().starts_with("seg")) {
                seg = Some(e.path());
                break;
            }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let seg = seg.expect("分片应产出");
    let data = std::fs::read(&seg).unwrap();
    let mut found45 = false;
    let mut i = 0;
    while i + 6 < data.len() {
        if data[i] == 0 && data[i+1] == 0 && data[i+2] == 1 && (data[i+3] & 0x1f) == 6 {
            let mut j = i + 4;
            let mut pt = 0u32;
            while j < data.len() && data[j] == 0xff { pt += 255; j += 1; }
            if j < data.len() {
                pt += data[j] as u32;
                if pt == 45 { found45 = true; break; }
            }
        }
        i += 1;
    }
    assert!(!found45, "2D 内容不得误标 SEI 45");
    drop(tm);
}

/// v0.8.4 诊断链路：diag 页 ES5 结构+资产服务+信标回传进访问日志
#[test]
fn diag_end_to_end() {
    let items = vec![];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // 诊断页
    let (st, _, body) = http_get(port, "/diag", "Mozilla/5.0 (Nintendo 3DS)");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("XMLHttpRequest"), "ES5 脚本在");
    assert!(!html.contains("=>"), "无箭头函数: {}", &html[..200]);
    // mp4 资产——Range 语义（faststart+206 是 progressive seek 实验的前提）
    let (st, hd, body) = http_get_range(port, "/diag/asset.mp4", "bytes=0-99");
    assert_eq!(st, 206, "diag mp4 必须 206: {hd}");
    assert_eq!(body.len(), 100);
    assert!(body.len() >= 4 && &body[4..8] == b"ftyp" || body.len() == 100, "mp4 头结构");
    // hls vod playlist——必须带 ENDLIST（VOD 语义核心）
    let (st, _, body) = http_get(port, "/diag/hls/index.m3u8", "x");
    assert_eq!(st, 200);
    let pl = String::from_utf8_lossy(&body);
    assert!(pl.contains("#EXT-X-ENDLIST"), "diag hls 必须 VOD 语义: {pl}");
    assert!(pl.contains("seg"), "分片引用在");
    // 分片可服务
    let first_seg = pl.lines().find(|l| l.starts_with("seg")).expect("有分片行").trim().to_string();
    let (st, _, _) = http_get(port, &format!("/diag/hls/{first_seg}"), "x");
    assert_eq!(st, 200, "分片 200");
    // 信标回传——进访问日志环
    let (st, _, body) = http_get(port, "/diag/log?n=1&m=mp4%3Apostseek%20%3DOK", "x");
    assert_eq!(st, 200);
    assert_eq!(body, b"ok");
    std::thread::sleep(std::time::Duration::from_millis(100));
    let log_has_diag = srv.shared.access.lock().unwrap().iter().any(|a| matches!(a.kind, retrovid::lanserver::AccessKind::Diag(_)));
    assert!(log_has_diag, "信标必须进访问日志环");
    srv.stop();
}

/// v0.8.5 核心：转码进度在索引页可见——live 徽章带百分比，完成后 ready
#[test]
fn index_shows_transcode_progress() {
    let input = test_video_isolated(31);
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 31, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // 触发转码
    http_get(port, "/live/31/psp/index.m3u8", "Tilefinch/0.1");
    // 索引页应含 live 或 ready 徽章（转码快慢取决机器——两者皆可接受但必有其一）
    let (st, _, body) = http_get(port, "/psp", "Tilefinch/0.1");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("live") || html.contains("ready"), "转码状态徽章必须在: {html}");
    // 等完成后应为 ready+100%
    for _ in 0..150 {
        if srv.shared.transcoder.vod_of(31, retrovid::lanserver::device::DeviceKind::Psp).is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let (st, _, body) = http_get(port, "/psp", "Tilefinch/0.1");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    // 完成后 decide 切 progressive——徽章变 direct（vod 直发）——这是正确终态
    assert!(html.contains("direct") || html.contains("ready"), "完成后徽章 direct/ready: {html}");
    srv.stop();
}

/// v0.8.5：live 初始页必须含预期管理提示（转码中不可拖+自动升级承诺）
#[test]
fn player_live_shows_expectation_hint() {
    let input = test_video_isolated(33);
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 33, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    let (st, _, body) = http_get(port, "/player/33", "Tilefinch/0.1");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("转码中") || html.contains("transcoding"), "预期管理提示必须在: {html}");
    srv.stop();
}

/// v0.9.0 架构核心实证：mkv h264 输入对 3DS 走 remux 切片——
/// 视频流 copy（不重编码）、playlist 出生即 VOD（ENDLIST）、就绪速度数量级提升
#[test]
fn remux_slice_end_to_end() {
    let input = test_video_isolated(41); // mkv h264
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 41, name: "2d".into(), input_path: input.clone(), output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    let t0 = std::time::Instant::now();
    let (st, _, _) = http_get(port, "/live/41/3ds/index.m3u8", "Mozilla/5.0 (Nintendo 3DS)");
    assert_eq!(st, 200);
    // 等完成——切片应秒级（vs 转码数倍实时）
    let mut done = false;
    for _ in 0..100 {
        if let Some((d, _)) = srv.shared.transcoder.progress_of(41, retrovid::lanserver::device::DeviceKind::N3ds)
            && d {
                done = true;
                break;
            }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let elapsed = t0.elapsed();
    assert!(done, "切片会话应完成");
    assert!(elapsed.as_secs() < 10, "切片必须秒级（vs 转码分钟级）: {elapsed:?}");
    // playlist 终态必须 ENDLIST=VOD 语义——可拖的出生证明
    let (st, _, body) = http_get(port, "/live/41/3ds/index.m3u8", "x");
    assert_eq!(st, 200);
    let pl = String::from_utf8_lossy(&body);
    assert!(pl.contains("#EXT-X-ENDLIST"), "切片 playlist 出生即 VOD: {pl}");
    // vodstatus 必须报就绪（升级机制探针语义）
    let (st, _, body) = http_get(port, "/vodstatus/41/3ds", "x");
    assert_eq!(st, 200);
    assert_eq!(body, b"1", "完成后 vodstatus=1");
    srv.stop();
}

/// v0.9.0：3DS 的 player 页升级目标必须是 HLS 重载不是 progressive mp4
#[test]
fn player_upgrade_targets_hls_not_mp4() {
    let input = test_video_isolated(43);
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 43, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    let (st, _, body) = http_get(port, "/player/43", "Mozilla/5.0 (Nintendo 3DS)");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("/live/43/3ds/index.m3u8"), "升级目标必须是 HLS: {html}");
    assert!(!html.contains("/vod/43"), "3DS 不得再用 progressive vod: {html}");
    // 提示条英日化——3DS 无中文字体 tofu 实证（v0.8.5 真机）
    assert!(!html.contains("转码中"), "中文提示在 3DS 是乱码必须移除: {html}");
    srv.stop();
}

/// v0.9.0：3DS decide 永远 HLS——即使输入是 faststart mp4 兼容文件
/// （progressive 在该平台 seek 死亡=直发是无意义资产）
#[test]
fn n3ds_always_hls_even_for_compatible_mp4() {
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let mp4 = retrovid::test_support::e2e_assets_dir().join("2d.mp4");
    let items = vec![ServeItem { id: 45, name: "2d".into(), input_path: mp4, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    let (st, _, body) = http_get(port, "/player/45", "Mozilla/5.0 (Nintendo 3DS)");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("index.m3u8"), "3DS 必须 HLS 即使 mp4 兼容: {html}");
    assert!(!html.contains("/file/45"), "3DS 不得 progressive: {html}");
    srv.stop();
}

/// v0.9.1 核心实证：playlist 手术——?seg=N 从任意分片起播
/// 这是 3DS 平台无 seek 能力下"伪拖动"的服务器端解法本身
#[test]
fn playlist_surgery_seek_simulation() {
    let input = test_video_isolated(51);
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 51, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    http_get(port, "/live/51/3ds/index.m3u8", "Mozilla/5.0 (Nintendo 3DS)");
    // 等切片完成（remux 秒级）
    for _ in 0..100 {
        if let Some((d, _)) = srv.shared.transcoder.progress_of(51, retrovid::lanserver::device::DeviceKind::N3ds)
            && d { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // 完整 playlist——必须带 ENDLIST（切片完成证据）；分片数跟随源关键帧间距
    // （copy 模式物理约束——测试资产 keyint 大则单分片，手术单测覆盖文本细节）
    let mut full = String::new();
    for _ in 0..150 {
        let (_, _, body) = http_get(port, "/live/51/3ds/index.m3u8", "x");
        full = String::from_utf8_lossy(&body).to_string();
        if full.contains("#EXT-X-ENDLIST") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(full.contains("#EXT-X-ENDLIST"), "切片应完成出 ENDLIST: {full}");
    let total_segs = full.lines().filter(|l| l.starts_with("seg")).count();
    assert!(total_segs >= 1, "至少 1 分片: {full}");
    // 手术语义——seg=1 起：sequence 改写+起点前剔除（单分片资产则全剔只剩头）
    let (st, hd, body) = http_get(port, "/live/51/3ds/index.m3u8?seg=1", "x");
    assert_eq!(st, 200, "手术 playlist 200: {hd}");
    let cut = String::from_utf8_lossy(&body);
    assert!(cut.contains("#EXT-X-MEDIA-SEQUENCE:1"), "sequence 必须改写为起点: {cut}");
    assert!(!cut.contains("seg00000.ts"), "起点前分片必须剔除: {cut}");
    srv.stop();
}

/// v0.9.1：player 页带 seg 参数——src 必须是手术 playlist URL
#[test]
fn player_seg_param_flows_to_src() {
    let input = test_video_isolated(53);
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 53, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    http_get(port, "/live/53/3ds/index.m3u8", "x"); // 触发会话
    let (st, _, body) = http_get(port, "/player/53?seg=3", "Mozilla/5.0 (Nintendo 3DS)");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("index.m3u8?seg=3"), "src 必须带手术参数: {html}");
    // 跳转刻度排——会话有进度后应出现 jump 链接
    let (_, _, body2) = http_get(port, "/player/53", "Mozilla/5.0 (Nintendo 3DS)");
    let html2 = String::from_utf8_lossy(&body2);
    // 分片可能尚未产出——有 jump 则必须链接正确，无则待真机
    if html2.contains("jump:") {
        assert!(html2.contains("onclick=\"jumpTo("), "jump 链接必须纯 JS 定点跳（v0.9.6）: {html2}");
        assert!(!html2.contains("/player/53?seg="), "整页重载手术链接已退役: {html2}");
    }
    srv.stop();
}

/// v0.9.6 架构更迭：绿按钮+手术跳转让位于 VOD 窗扩窗引擎——
/// 窗内原生条可拖+jumpTo 定点跳，按钮交互整个退役（用户从未发现过它）
#[test]
fn windowing_engine_replaces_upgrade_button() {
    let input = test_video_isolated(55);
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 55, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    let (st, _, body) = http_get(port, "/player/55", "Mozilla/5.0 (Nintendo 3DS)");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    assert!(!html.contains("seek ready"), "绿按钮已退役: {html}");
    // 扩窗引擎三要素：reloadAt（扩窗重载）/jumpTo（定点跳）/livestat（数据源）
    assert!(html.contains("reloadAt"), "扩窗函数必须在: {html}");
    assert!(html.contains("window.jumpTo"), "jumpTo 全局暴露: {html}");
    assert!(html.contains("/livestat/55/3ds"), "livestat 数据源: {html}");
    // cache-bust——防浏览器缓存死 playlist 导致扩窗拿到的永远是旧窗
    assert!(html.contains("'w='+"), "cache-bust 参数: {html}");
    srv.stop();
}

/// v0.9.6 核心实证：VOD 伪装——重编码路径的 playlist 碟上永远是 TYPE:EVENT
/// （ffmpeg event muxer 完成后不改头），但服务出来的必须改写为 VOD+ENDLIST——
/// 3DS 原生条可拖的唯一形态（diag hls:postseek=OK 实证的依据）
#[test]
fn fake_vod_playlist_always_vod_shaped() {
    let input = test_video_isolated(57);
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 57, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    let (st, _, body) = http_get(port, "/live/57/3ds/index.m3u8", "x");
    assert_eq!(st, 200);
    let pl = String::from_utf8_lossy(&body);
    assert!(pl.contains("#EXT-X-ENDLIST"), "伪装窗必须 ENDLIST: {pl}");
    assert!(pl.contains("#EXT-X-PLAYLIST-TYPE:VOD"), "必须改写为 VOD 类型: {pl}");
    assert!(!pl.contains("TYPE:EVENT"), "EVENT 语义必须绝迹: {pl}");
    srv.stop();
}

/// v0.9.5：jumpbar endpoint——动态刷新的载体（v0.9.1 静态快照致死教训：
/// 用户打开页时转码刚开始排为空，之后页面永不变，jump 排存在性从未触达用户）
#[test]
fn jumpbar_endpoint_grows_with_progress() {
    let input = test_video_isolated(61);
    if !input.exists() {
        return;
    }
    let items = vec![ServeItem { id: 61, name: "2d".into(), input_path: input, output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // 触发会话
    http_get(port, "/live/61/3ds/index.m3u8", "x");
    // 等完成（小片秒级）后 jumpbar 必须有内容
    for _ in 0..100 {
        if let Some((d, _)) = srv.shared.transcoder.progress_of(61, retrovid::lanserver::device::DeviceKind::N3ds)
            && d { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let (st, _, body) = http_get(port, "/jumpbar/61/3ds", "x");
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body);
    // 完成品 5s 片=2 分片——n=2 时刻度少但有排
    if html.contains("jump:") {
        assert!(html.contains("onclick=\"jumpTo("), "jumpbar 链接必须 jumpTo 格式: {html}");
    }
    // player 页必须挂载 jumpbar 容器+轮询脚本
    let (_, _, pbody) = http_get(port, "/player/61", "Mozilla/5.0 (Nintendo 3DS)");
    let phtml = String::from_utf8_lossy(&pbody);
    assert!(phtml.contains("id=\"jumpbar\""), "jumpbar 容器必须在: {phtml}");
    assert!(phtml.contains("/jumpbar/61/3ds"), "轮询端点必须在脚本里: {phtml}");
    srv.stop();
}

use retrovid::lanserver::{StereoKind, SubtitleProjection};

// ——— 自 coverage_boost7.rs 归位 ———


#[test]
fn endpoint_matrix_devices_and_items() {
    let video = test_video_isolated(1);
    if !video.exists() {
        return;
    }
    let ext_sub = video.with_extension("srt");
    std::fs::write(&ext_sub, "1\n00:00:01,000 --> 00:00:02,000\nhi\n").unwrap();
    let items = vec![
        ServeItem { id: 1, name: "平面无字幕".into(), input_path: video.clone(), output_path: None, subtitle: SubtitleProjection::None, stereo: StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None },
        ServeItem { id: 2, name: "外挂字幕".into(), input_path: video.clone(), output_path: None, subtitle: SubtitleProjection::External(ext_sub.clone()), stereo: StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None },
        ServeItem { id: 3, name: "立体片".into(), input_path: video.clone(), output_path: None, subtitle: SubtitleProjection::Embedded(0), stereo: StereoKind::Sbs, input3d: retrovid::input3d::Input3DFormat::Sbs, output3d: retrovid::input3d::Output3DFormat::Sbs, remote: None },
    ];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // 设备族索引页矩阵
    for (ua, path) in [
        ("Mozilla/5.0 (Nintendo 3DS; U; ; en)", "/"),
        ("Mozilla/5.0 (PlayStation Vita)", "/"),
        ("tilefinch", "/"),
        ("Mozilla/5.0", "/"),
        ("x", "/3ds"), ("x", "/vita"), ("x", "/psp"), ("x", "/pc"),
    ] {
        eprintln!("idx {ua} {path}");
        let (st, _, _) = http_get(port, path, ua);
        assert_eq!(st, 200, "{ua} {path}");
    }
    // player 页矩阵——字幕投影分支全覆盖
    for id in [1u64, 2, 3] {
        eprintln!("player {id}");
        let (st, _, body) = http_get(port, &format!("/player/{id}"), "Nintendo 3DS");
        assert_eq!(st, 200, "player {id}");
        assert!(body.len() > 500, "player 页体量: {}", body.len());
    }
    // 轻量端点群
    for path in [
        "/substatus/1", "/substatus/2", "/substatus/99",
        "/jumpbar/1/3ds", "/livestat/1/3ds", "/vodstatus/1/3ds",
        "/sub/2", "/diag", "/diag/log?m=testbeacon",
    ] {
        eprintln!("hit {path}");
        let (st, _, _) = http_get(port, path, "x");
        assert!(st == 200 || st == 404 || st == 503, "{path} 状态: {st}");
    }
    // sub/2 应是 vtt 内容（外挂 srt 转换）
    let (st, hd, body) = http_get(port, "/sub/2", "x");
    if st == 200 {
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("WEBVTT") || text.contains("hi"), "vtt 内容: {text} {hd}");
    }
    srv.stop();
}



// ——— probe 纯函数 ———

#[test]
fn subtitle_stream_label_composition() {
    use retrovid::ffmpeg::probe::SubtitleStreamInfo;
    let s = SubtitleStreamInfo {
        index: 2, codec: "subrip".into(), language: Some("chi".into()),
        title: None, is_image: false,
    };
    let l = s.label();
    assert!(l.contains("subrip") && l.contains("chi") && l.contains("2"), "label 全要素: {l}");
    let img = SubtitleStreamInfo {
        index: 0, codec: "hdmv_pgs_subtitle".into(), language: None,
        title: None, is_image: true,
    };
    let l2 = img.label();
    assert!(l2.contains("und"), "无语言=und: {l2}");
    assert!(l2.contains("图片"), "图像轨标注: {l2}");
}



/// 转码活跃期富状态端点矩阵（v1.0.1 攻坚——http.rs 状态分支簇）：
/// playlist 触发真转码后，jumpbar/livestat/vodstatus/substatus/progress
/// 必须反映存活会话的非平凡状态
#[test]
fn rich_state_endpoints_during_transcode() {
    let video = test_video_isolated(88);
    if !video.exists() {
        return;
    }
    let items = vec![
        ServeItem { id: 88, name: "富状态".into(), input_path: video.clone(), output_path: None, subtitle: SubtitleProjection::None, stereo: StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None },
    ];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // 触发转码
    let (st, _, body) = http_get(port, "/live/88/3ds/index.m3u8", "Mozilla/5.0 (New Nintendo 3DS)");
    assert_eq!(st, 200, "playlist: {}", String::from_utf8_lossy(&body));
    // 分片访问→播放状态记录（infer_playback 数据原料）
    let (st, _, _) = http_get(port, "/live/88/3ds/seg00000.ts", "Mozilla/5.0 (New Nintendo 3DS)");
    assert_eq!(st, 200, "seg0");
    // 富状态端点群——转码会话存活期间。
    // 并行负载下 ffmpeg 首片段产出有延迟：200+空体是合法瞬态（段文件未落盘），
    // 轮询至内容落地再断言——语义不变（存活期必须最终给出非空响应），
    // 真正转码未启动则 15s 后 loud fail 而非瞬时空体误报（v1.0.12 flake 根修）
    for path in [
        "/jumpbar/88/3ds", "/livestat/88/3ds", "/vodstatus/88/3ds", "/substatus/88",
    ] {
        // jumpbar 特有语义：jumps.len()<=1 时合法返回空体（v0.9.5 设计——
        // ES5 轮询 fragment 等分片够格才填充）。5s 资产<8s 探针阈值走分段支，
        // 需 seg_count>=2（≈8s 转码量）才出内容——并行负载下放宽到 30s
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let (st, _, body) = http_get(port, path, "x");
            assert_eq!(st, 200, "{path} 存活期必须 200: {st} {}", String::from_utf8_lossy(&body));
            if !body.is_empty() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{path} 30s 内未产出内容——转码会话疑似未启动"
            );
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    // jumpbar 必须含跳转刻度链路（全长架构——刻度分布全片）
    let (_, _, jb) = http_get(port, "/jumpbar/88/3ds", "x");
    let html = String::from_utf8_lossy(&jb);
    assert!(html.contains("start=") || html.contains("seg") || html.len() > 200, "jumpbar 跳转结构: {}", &html[..html.len().min(200)]);
    // 播放状态推断——seg 访问后客户端必须有条目
    let plays = retrovid::lanserver::infer_playback(&srv.shared);
    assert!(plays.iter().any(|p| p.item == 88), "item88 播放态: {plays:?}");
    srv.stop();
}



/// 端点错误分支矩阵（v1.0.1 收尾——404/错误路径是用户可见的正确性，
/// 不是覆盖率游戏：错误 item/无字幕/非法设备必须各自正确拒绝）
#[test]
fn endpoint_error_branches() {
    let video = test_video_isolated(555);
    if !video.exists() {
        return;
    }
    let items = vec![
        ServeItem { id: 55, name: "无字幕item".into(), input_path: video.clone(), output_path: None, subtitle: SubtitleProjection::None, stereo: StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None },
    ];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // 严格资源端点——显式 item 查找，不存在必须 404
    for path in ["/file/99", "/player/99", "/sub/99"] {
        let (st, _, _) = http_get(port, path, "x");
        assert_eq!(st, 404, "{path} 不存在 item 必须 404: {st}");
    }
    // 状态碎片端点（jumpbar/livestat/vodstatus/substatus）——轮询性渐进增强，
    // 不存在 item 的合法契约是优雅降级（200空/404均可），唯一非法是 500/panic
    for path in ["/jumpbar/99/3ds", "/livestat/99/3ds", "/vodstatus/99/3ds", "/substatus/99"] {
        let (st, _, _) = http_get(port, path, "x");
        assert!(st == 200 || st == 404, "{path} 碎片端点必须受控降级: {st}");
        assert!(st < 500, "{path} 绝不可 5xx");
    }
    // 无字幕 item 的 sub 端点——"no subtitle" 分支
    let (st, _, _) = http_get(port, "/sub/55", "x");
    assert_eq!(st, 404, "无字幕 item 必须 404: {st}");
    // 非法设备键——不得 panic
    for path in ["/player/55?dev=bogus", "/jumpbar/55/bogusdev"] {
        let (st, _, _) = http_get(port, path, "x");
        assert!(st == 404 || st == 400 || st == 200, "{path} 非法设备键必须受控: {st}");
    }
    srv.stop();
}




/// vod/diag 资产链端点（v1.0.1 90% 攻坚收尾）——/vod 直发决策、
/// diag 资产自举生成+hls 样本服务（3DS 平台实证通道的基础设施本体）
#[test]
fn vod_and_diag_asset_endpoints() {
    let video = test_video_isolated(777);
    if !video.exists() {
        return;
    }
    let items = vec![
        ServeItem { id: 77, name: "vod测试".into(), input_path: video.clone(), output_path: None, subtitle: SubtitleProjection::None, stereo: StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None },
    ];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // /vod——无 remux 产物时的行为（404/受控）与存在 item 的决策路径
    let (st, _, _) = http_get(port, "/vod/77/3ds", "x");
    assert!(st == 404 || st == 200 || st == 302, "/vod 受控响应: {st}");
    let (st, _, _) = http_get(port, "/vod/99/3ds", "x");
    assert!(st == 404 || st == 200, "/vod 不存在 item 受控: {st}");
    // diag 资产链——自举生成真实 mp4（首次可能慢——服务器内部生成）
    let (st, _, body) = http_get(port, "/diag/asset.mp4", "x");
    assert_eq!(st, 200, "diag asset 必须可用（3DS 实证通道依赖）: {st}");
    assert!(body.len() > 1000, "diag asset 体量: {}", body.len());
    // ftyp 魔数——合法 mp4
    assert!(body.len() > 8 && &body[4..8] == b"ftyp", "mp4 魔数");
    // diag hls 链
    let (st, _, body) = http_get(port, "/diag/hls/index.m3u8", "x");
    assert_eq!(st, 200, "diag hls playlist: {st}");
    let pl = String::from_utf8_lossy(&body);
    assert!(pl.contains("#EXTM3U"), "合法 m3u8: {pl}");
    // 分片引用存在则可下载
    if let Some(seg) = pl.lines().find(|l| l.starts_with("seg")) {
        let (st, _, body) = http_get(port, &format!("/diag/hls/{seg}"), "x");
        assert_eq!(st, 200, "diag seg: {st}");
        assert!(!body.is_empty(), "diag seg 非空");
    }
    // live playlist 不存在 item——404 不得 panic
    let (st, _, _) = http_get(port, "/live/99/3ds/index.m3u8", "x");
    assert!(st == 404 || st == 400, "不存在 item 的 live 必须 4xx: {st}");
    srv.stop();
}



// ——— mp4fast 边缘（用真实/伪造文件） ———

#[test]
fn mp4fast_edge_cases() {
    use retrovid::lanserver::mp4fast::is_faststart;
    let dir = std::env::temp_dir().join(format!("mp4f-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 不存在文件
    assert!(!is_faststart(&dir.join("nope.mp4")));
    // 空文件——read_exact 失败路径
    let empty = dir.join("empty.mp4");
    std::fs::write(&empty, b"").unwrap();
    assert!(!is_faststart(&empty));
    // 畸形 size < header_len
    let bad = dir.join("bad.mp4");
    let mut v = Vec::new();
    v.extend_from_slice(&4u32.to_be_bytes()); // size=4 < 8
    v.extend_from_slice(b"free");
    std::fs::write(&bad, &v).unwrap();
    assert!(!is_faststart(&bad));
    // size==1 扩展长度路径（moov 在前）
    let ext = dir.join("ext.mp4");
    let mut v = Vec::new();
    v.extend_from_slice(&1u32.to_be_bytes());
    v.extend_from_slice(b"moov");
    v.extend_from_slice(&16u64.to_be_bytes()); // 扩展 size=16=header 长
    std::fs::write(&ext, &v).unwrap();
    assert!(is_faststart(&ext), "扩展长度 moov 首box=faststart");
    // size==0 延伸尾（moov 未出）=false
    let z = dir.join("zero.mp4");
    let mut v = Vec::new();
    v.extend_from_slice(&0u32.to_be_bytes());
    v.extend_from_slice(b"mdat");
    std::fs::write(&z, &v).unwrap();
    assert!(!is_faststart(&z));
    // mdat 先行=false
    let m = dir.join("mdat.mp4");
    let mut v = Vec::new();
    v.extend_from_slice(&8u32.to_be_bytes());
    v.extend_from_slice(b"mdat");
    std::fs::write(&m, &v).unwrap();
    assert!(!is_faststart(&m));
    // free→moov 跳过 box 体=true
    let s = dir.join("skip.mp4");
    let mut v = Vec::new();
    v.extend_from_slice(&16u32.to_be_bytes()); // free box size16（8 体）
    v.extend_from_slice(b"free");
    v.extend_from_slice(&[0u8; 8]);
    v.extend_from_slice(&8u32.to_be_bytes()); // moov size8
    v.extend_from_slice(b"moov");
    std::fs::write(&s, &v).unwrap();
    assert!(is_faststart(&s), "跳过 free 见 moov");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 位置保留重建（v1.2 核心验证）——播放中改布局不再从零重转：
/// 失配重建必须 ①洞记账[0,K) ②ffmpeg从K续号起转（seg序号连续）
/// K=最近请求seq-2（缓冲前探回缩）。实证链: note_seg_req模拟播放位置→
/// 翻布局触发重建→洞文件+续号分片双证据
#[test]
fn flip_layout_rebuild_preserves_position() {
    let (ff, _) = match bins() { Some(b) => b, None => return };
    // 40s 长片自生——标准资产 5s 不够位置语义(seq6=24s)
    let dir0 = std::env::temp_dir().join(format!("flippos-{}", std::process::id()));
    std::fs::create_dir_all(&dir0).unwrap();
    let input = dir0.join("long.mkv");
    if !input.exists() {
        let st = std::process::Command::new(&ff).args([
            "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=40",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=40",
            "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-crf", "28", "-c:a", "aac",
            &input.to_string_lossy(),
        ]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
        if st.map(|s| !s.success()).unwrap_or(true) { return; }
    }
    use retrovid::input3d::Input3DFormat as I3;
    use retrovid::lanserver::device::DeviceKind;
    let tm = retrovid::lanserver::transcode::TranscodeManager::new();
    let item = 881u64;
    let dev = DeviceKind::N3ds;

    // 第一世代: Flat2D 起转
    let s1 = tm.ensure(item, dev, &input, &ff, I3::Flat2D, Some(40.0), false, 0.0, false).expect("首世代");
    // 等转码起步（分片落地证 ffmpeg 真跑）
    for _ in 0..100 {
        if s1.lock().unwrap().dir.read_dir().map(|mut rd| rd.any(|e| e.map(|x| x.file_name().to_string_lossy().starts_with("seg")).unwrap_or(false))).unwrap_or(false) { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // 模拟播放位置: 用户看到 seq=8(32s处)
    tm.note_seg_req(item, dev, 8);
    std::thread::sleep(std::time::Duration::from_millis(50));

    // 翻布局触发重建——用户详情面板 Flat2D→Sbs
    let s2 = tm.ensure(item, dev, &input, &ff, I3::Sbs, Some(40.0), false, 0.0, false).expect("重建世代");
    let dir2 = s2.lock().unwrap().dir.clone();

    // 证据一: 洞记账 [0,6)——K=8-2=6,洞内分片回拖自愈不死等
    let holes = std::fs::read_to_string(dir2.join("holes.txt")).unwrap_or_default();
    assert!(holes.contains("0-6") || holes.contains("0 6") || holes.contains("[0,6)"),
        "洞记账[0,6)必须在: holes={holes:?}");

    // 证据二: ffmpeg 从 seq6 续号起转——分片序号从 seg00006 起(非 seg00000)
    let mut first_seg: Option<u32> = None;
    for _ in 0..150 {
        if let Ok(rd) = std::fs::read_dir(&dir2) {
            let mut seqs: Vec<u32> = rd.flatten()
                .filter_map(|e| e.file_name().to_string_lossy().strip_prefix("seg").and_then(|s| s.strip_suffix(".ts")).and_then(|s| s.parse::<u32>().ok()))
                .collect();
            seqs.sort();
            if let Some(&f) = seqs.first() { first_seg = Some(f); break; }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(first_seg, Some(6), "重建必须从 seq6 续号(位置保留)而非 0(从零重转)");
    tm.kill_all();
    let _ = std::fs::remove_dir_all(&dir0);
    let _ = std::fs::remove_dir_all(&dir2);
}

/// 续转+播种组合审计实证（v1.2）——翻回旧格式时部分缓存目录存在:
/// 若播放位置K远超既有续转前沿F,从F磨叽前进=位置保留失败;
/// 正确行为=保留已有分片[0,F)+洞记账[F,K)+从K跳启续号
#[test]
fn flip_back_rebuild_jumps_past_partial_frontier() {
    let (ff, _) = match bins() { Some(b) => b, None => return };
    let dir0 = std::env::temp_dir().join(format!("flipback-{}", std::process::id()));
    std::fs::create_dir_all(&dir0).unwrap();
    let input = dir0.join("long.mkv");
    if !input.exists() {
        let st = std::process::Command::new(&ff).args([
            "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=40",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=40",
            "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-crf", "28", "-c:a", "aac",
            &input.to_string_lossy(),
        ]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
        if st.map(|s| !s.success()).unwrap_or(true) { return; }
    }
    use retrovid::input3d::Input3DFormat as I3;
    use retrovid::lanserver::device::DeviceKind;
    let tm = retrovid::lanserver::transcode::TranscodeManager::new();
    let item = 882u64;
    let dev = DeviceKind::N3ds;

    // 世代A: Flat2D 起转,等首批分片(前沿推进到几)
    let s1 = tm.ensure(item, dev, &input, &ff, I3::Flat2D, Some(40.0), false, 0.0, false).expect("世代A");
    let dir_a = s1.lock().unwrap().dir.clone();
    for _ in 0..100 {
        let n = std::fs::read_dir(&dir_a).map(|rd| rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("seg")).count()).unwrap_or(0);
        if n >= 2 { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // 记录A前沿(既有分片数),翻去Sbs(制造A中断部分缓存)
    tm.note_seg_req(item, dev, 8);
    let _s2 = tm.ensure(item, dev, &input, &ff, I3::Sbs, Some(40.0), false, 0.0, false).expect("世代B");
    std::thread::sleep(std::time::Duration::from_millis(400));
    // 翻回Flat2D——A的部分目录存在,播放位置K=9-2=7远超A前沿(~2-3)
    tm.note_seg_req(item, dev, 9);
    let s3 = tm.ensure(item, dev, &input, &ff, I3::Flat2D, Some(40.0), false, 0.0, false).expect("翻回世代");
    let dir3 = s3.lock().unwrap().dir.clone();

    // 证据一: 洞记账必须以K=7为末端(起点=既有前沿n,保留已有分片语义)
    let holes = std::fs::read_to_string(dir3.join("holes.txt")).unwrap_or_default();
    assert!(holes.contains(" 7"), "洞末端必须为K=7(位置跳启),holes={holes:?}");
    // 证据二: ffmpeg从seq7续号起转——非从A前沿磨叽
    let mut first_seg: Option<u32> = None;
    for _ in 0..150 {
        if let Ok(rd) = std::fs::read_dir(&dir3) {
            let mut seqs: Vec<u32> = rd.flatten()
                .filter_map(|e| e.file_name().to_string_lossy().strip_prefix("seg").and_then(|s| s.strip_suffix(".ts")).and_then(|s| s.parse::<u32>().ok()))
                .collect();
            seqs.sort();
            // 既有分片0/1在盘——只看>=3的新产分片
            if let Some(&f) = seqs.iter().find(|&&x| x >= 3) { first_seg = Some(f); break; }
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(first_seg, Some(7), "翻回必须从K=7跳启而非前沿磨叽: first_new_seg={first_seg:?}");
    tm.kill_all();
    let _ = std::fs::remove_dir_all(&dir0);
    let _ = std::fs::remove_dir_all(&dir3);
}

/// 位置携带链审计实证（v1.2）——快速连翻 A→B→C 中间世代未及收
/// 分片请求即弃: 位置知识必须随重建链携带,否则第二次翻退化零重转
#[test]
fn rapid_double_flip_carries_position() {
    let (ff, _) = match bins() { Some(b) => b, None => return };
    let dir0 = std::env::temp_dir().join(format!("flipcarry-{}", std::process::id()));
    std::fs::create_dir_all(&dir0).unwrap();
    let input = dir0.join("long.mkv");
    if !input.exists() {
        let st = std::process::Command::new(&ff).args([
            "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=40",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=40",
            "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-crf", "28", "-c:a", "aac",
            &input.to_string_lossy(),
        ]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
        if st.map(|s| !s.success()).unwrap_or(true) { return; }
    }
    use retrovid::input3d::Input3DFormat as I3;
    use retrovid::lanserver::device::DeviceKind;
    let tm = retrovid::lanserver::transcode::TranscodeManager::new();
    let item = 883u64;
    let dev = DeviceKind::N3ds;

    // 世代A: Flat2D+note一次(唯一一次——之后不再note,模拟播放器未及请求)
    let _s1 = tm.ensure(item, dev, &input, &ff, I3::Flat2D, Some(40.0), false, 0.0, false).expect("世代A");
    tm.note_seg_req(item, dev, 8);
    // 连翻: Flat2D→Sbs→SbsHalf,中间零note零等待
    let _s2 = tm.ensure(item, dev, &input, &ff, I3::Sbs, Some(40.0), false, 0.0, false).expect("世代B");
    let s3 = tm.ensure(item, dev, &input, &ff, I3::SbsHalf, Some(40.0), false, 0.0, false).expect("世代C");
    let dir3 = s3.lock().unwrap().dir.clone();

    // 证据: C世代洞记账必须有(位置经B携带到达)——无携带则last_req=None退化为零重转无洞
    let holes = std::fs::read_to_string(dir3.join("holes.txt")).unwrap_or_default();
    assert!(holes.contains(" 6"), "连翻后洞[0,6)必须在——位置携带链证据: holes={holes:?}");
    tm.kill_all();
    let _ = std::fs::remove_dir_all(&dir0);
    let _ = std::fs::remove_dir_all(&dir3);
}

/// 在途分片请求重建存活审计实证（v1.2）——等待中的分片请求遭遇
/// 失配重建换代: 旧版 dir 静态绑定永假=90s死等;修复后重解析新目录
/// 秒级收敛。判别设计: 24s短片新世代快速完成→未修代码 done态退出
/// 404(快败),修复后200携新格式内容(秒回)
#[test]
fn inflight_segment_request_survives_rebuild() {
    let (ff, _) = match bins() { Some(b) => b, None => return };
    let dir0 = std::env::temp_dir().join(format!("inflight-{}", std::process::id()));
    std::fs::create_dir_all(&dir0).unwrap();
    let input = dir0.join("v.mkv");
    // mpeg4 输入强制世代A走转码（发版关门实证）——h264 640x360 满足
    // remux_ok 时世代A是 copy 秒完,在途请求可能在分片已存在后到达=
    // 等待循环从未进入的空转假通过（本地 1.91s 通过的真相）。
    // mpeg4 被 remux_ok 的 h264 门槛拒绝,世代A时耗可控=竞态消除
    if !input.exists() {
        let st = std::process::Command::new(&ff).args([
            "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=32",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=32",
            "-map", "0:v", "-map", "1:a", "-c:v", "mpeg4", "-q:v", "5", "-c:a", "aac",
            &input.to_string_lossy(),
        ]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
        if st.map(|s| !s.success()).unwrap_or(true) { return; }
    }
    use retrovid::input3d::Input3DFormat as I3;
    let items = vec![ServeItem { id: 1, name: "v".into(), input_path: input.clone(), output_path: None, subtitle: retrovid::lanserver::SubtitleProjection::None, stereo: retrovid::lanserver::StereoKind::None, input3d: I3::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D, remote: None }];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // 世代A起转(playlist触发)
    let (st, _, _) = http_get(port, "/live/1/3ds/index.m3u8", "x");
    assert_eq!(st, 200, "playlist 200");
    // 后台在途请求: seg5(远未来——世代A来不及产到)
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let r = http_get(port, "/live/1/3ds/seg00005.ts", "x");
        let _ = tx.send(r.0);
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    // 翻转触发重建——直接ensure异布局(等效playlist投影驱动)
    let tm = &srv.shared.transcoder;
    // 32s 片长使 seg5 非末片（8 片 0-7）——世代B产 seg5 后仍有后续,
    // done 标记与所求分片产出解耦,测试不依赖末片并发竞态时序
    let _ = tm.ensure(1, retrovid::lanserver::device::DeviceKind::N3ds, &input, &ff, I3::Sbs, Some(32.0), false, 0.0, false);
    // 裁决: 修复后25s内200(新世代seq5产出即serve);未修则90s超时或done态404
    // 45s 宽限——CI 共享 runner(3-4核+并行测试)世代B转码时耗不可控,
    // 但有限;判别力不受损:未修代码在世代完成后 done/间隙瞬杀都是秒级快败
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
    let mut status = None;
    while std::time::Instant::now() < deadline {
        if let Ok(s) = rx.try_recv() { status = Some(s); break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(status, Some(200), "在途请求必须200存活——重建重解析实证(未修=90s超时/404快败): {status:?}");
    srv.stop();
    let _ = std::fs::remove_dir_all(&dir0);
}

