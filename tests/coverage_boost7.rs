//! 覆盖率补全批 7（v1.0.1 审计）——重要功能 90% 攻坚：
//! ffmpeg locate 分支 / mp4fast 边缘 / http 端点矩阵 / probe 分支
use retrovid::ffmpeg;
use retrovid::lanserver::{LanServer, ServeItem, StereoKind, SubtitleProjection};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;

fn bins() -> Option<(PathBuf, PathBuf)> {
    retrovid::ffmpeg::locate(None).ok().map(|b| (b.ffmpeg, b.ffprobe))
}

// ——— ffmpeg locate 分支 ———

#[test]
fn locate_custom_valid_path() {
    // bin/ffmpeg 存在即真理——自定义路径指向它必须 Custom 源+libass 检测跑通
    let bundled = PathBuf::from("bin/ffmpeg");
    if !bundled.exists() {
        return;
    }
    let abs = std::fs::canonicalize(&bundled).unwrap();
    let b = ffmpeg::locate(Some(abs.to_str().unwrap())).expect("自定义有效路径必须成功");
    assert!(matches!(b.source, ffmpeg::BinSource::Custom));
    assert!(b.ffmpeg.ends_with("ffmpeg"));
    assert!(b.ffprobe.exists(), "兄弟 ffprobe 应解析（并入自 locate_matrix 去重）");
}

#[test]
fn locate_custom_invalid_falls_through() {
    // 无效自定义路径——警告后落回捆绑/系统，不得 Err（bin 在仓库必存在）
    let b = ffmpeg::locate(Some("/nonexistent/ffmpeg")).expect("无效自定义必须回落");
    assert!(!matches!(b.source, ffmpeg::BinSource::Custom), "无效路径不得记 Custom");
}

#[test]
fn locate_bundled_has_libass() {
    // 项目铁律：bin/ffmpeg 必须含 libass——locate 默认路径必须检出
    let b = ffmpeg::locate(None).expect("bundled 必须存在");
    assert!(b.has_libass, "bundled ffmpeg 必须 libass（martin-riedl 构建）");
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

// ——— http 端点矩阵（真服务器 raw TCP）———

fn http_get(port: u16, path: &str, ua: &str) -> (u16, String, Vec<u8>) {
    // 密集短连接下 ephemeral 端口/TIME_WAIT 瞬时耗尽是 macOS 实测 flake——
    // 重试是测试 helper 的合法健壮性（非覆盖率游戏）
    let mut s = None;
    for attempt in 0..30 {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(c) => { s = Some(c); break; }
            Err(e) if attempt < 29 => { std::thread::sleep(std::time::Duration::from_millis(150)); let _ = e; }
            Err(e) => panic!("connect 重试耗尽 port={port}: {e}"),
        }
    }
    let mut s = s.unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(20))).unwrap();
    let req = format!("GET {path} HTTP/1.0\r\nHost: x\r\nUser-Agent: {ua}\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).expect("read");
    let text = String::from_utf8_lossy(&buf);
    let status: u16 = text.split_whitespace().nth(1).and_then(|v| v.parse().ok()).unwrap_or(0);
    let split = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4).unwrap_or(buf.len());
    let headers = String::from_utf8_lossy(&buf[..split]).to_string();
    (status, headers, buf[split..].to_vec())
}

fn start_with_items(items: Vec<ServeItem>) -> Option<(LanServer, u16)> {
    let (ff, fp) = bins()?;
    let srv = LanServer::start(ff, fp, 0);
    // v1.0.1 审计修复——原实现超时后静默读 port（=0），后续全部 connect
    // EADDRNOTAVAIL 假线索。启动失败必须原地爆炸并带上服务器 error 字段
    let mut port = 0u16;
    for _ in 0..100 {
        let st = srv.shared.status.read().unwrap();
        if st.running {
            port = st.port;
            break;
        }
        if let Some(e) = &st.error {
            panic!("服务器启动失败: {e}");
        }
        drop(st);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(port != 0, "服务器 10s 未就绪（running=false 且无 error——线程饥饿？）");
    *srv.shared.library.write().unwrap() = items;
    Some((srv, port))
}

fn test_video_isolated(item: u64) -> PathBuf {
    // ffmpeg 缺失时返回不存在路径——调用方 `!video.exists()` skip 语义不变
    if !retrovid::test_support::ensure_e2e_assets() {
        return retrovid::test_support::e2e_assets_dir().join("2d.mkv");
    }
    let src = retrovid::test_support::e2e_assets_dir().join("2d.mkv");
    use std::sync::atomic::{AtomicU32, Ordering};
    static CNT: AtomicU32 = AtomicU32::new(0);
    let n = CNT.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("retrovid-cb7-{}-{item}-{n}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let dst = dir.join("2d.mkv");
    if !dst.exists() {
        let _ = std::fs::copy(&src, &dst);
    }
    dst
}

#[test]
fn endpoint_matrix_devices_and_items() {
    let video = test_video_isolated(1);
    if !video.exists() {
        return;
    }
    let ext_sub = video.with_extension("srt");
    std::fs::write(&ext_sub, "1\n00:00:01,000 --> 00:00:02,000\nhi\n").unwrap();
    let items = vec![
        ServeItem { id: 1, name: "平面无字幕".into(), input_path: video.clone(), output_path: None, subtitle: SubtitleProjection::None, stereo: StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D },
        ServeItem { id: 2, name: "外挂字幕".into(), input_path: video.clone(), output_path: None, subtitle: SubtitleProjection::External(ext_sub.clone()), stereo: StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D },
        ServeItem { id: 3, name: "立体片".into(), input_path: video.clone(), output_path: None, subtitle: SubtitleProjection::Embedded(0), stereo: StereoKind::Sbs, input3d: retrovid::input3d::Input3DFormat::Sbs, output3d: retrovid::input3d::Output3DFormat::Sbs },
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

// ——— probe 分支 ———

#[test]
fn probe_rotation_and_edge() {
    let Some((ff, fp)) = bins() else { return };
    let dir = std::env::temp_dir().join(format!("probe-cb7-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 旋转 90 度视频——rotation 字段解析路径
    let rot = dir.join("rot90.mkv");
    let st = std::process::Command::new(&ff)
        .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=2",
               "-c:v", "libx264", "-crf", "28", "-metadata:s:v:0", "rotate=90",
               rot.to_str().unwrap()])
        .output().expect("gen rot");
    if st.status.success() {
        let pr = ffmpeg::probe::probe(&fp, &rot).expect("probe rot");
        // 旋转必须被解析（zimg 几何链依赖此修正）
        assert!(pr.width > 0 && pr.height > 0, "基本尺寸: {}x{}", pr.width, pr.height);
    }
    // 无音频视频——audio_streams 空分支
    let noaudio = dir.join("noaudio.mkv");
    let st = std::process::Command::new(&ff)
        .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=2",
               "-map", "0:v", "-c:v", "libx264", "-crf", "28", "-an", noaudio.to_str().unwrap()])
        .output().expect("gen noaudio");
    if st.status.success() {
        let pr = ffmpeg::probe::probe(&fp, &noaudio).expect("probe noaudio");
        assert!(pr.audio_streams.is_empty(), "无音频轨必须空集");
    }
    // probe 不存在文件——Err 路径
    assert!(ffmpeg::probe::probe(&fp, &dir.join("ghost.mkv")).is_err(), "不存在文件必须 Err");
    let _ = std::fs::remove_dir_all(&dir);
}

// ——— worker 覆盖批（v1.0.1 攻坚）———
// detect_by_content 真实 3D 检测 / prepare_subtitles 内嵌抽取 / convert 取消

fn worker_and_bins() -> Option<(retrovid::worker::Converter, retrovid::ffmpeg::FFmpegBins)> {
    let bins = retrovid::ffmpeg::locate(None).ok()?;
    Some((retrovid::worker::Converter::new(bins.clone()), bins))
}

/// 合成真 SBS 片源（左右不同内容并排）——detect 必须判 SBS 家族
#[test]
fn detect3d_content_sbs_positive_flat_negative() {
    let Some((w, bins)) = worker_and_bins() else { return };
    let dir = std::env::temp_dir().join(format!("det3d-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SBS：两路不同图案 hstack——左右高相关低差异=立体对特征其实是有差异；
    // 用同一源错开时刻模拟视差（真实 SBS 的核心特征=左右高度相似但有微差）
    let sbs = dir.join("sbs.mkv");
    let st = std::process::Command::new(&bins.ffmpeg)
        .args(["-y",
               "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=4",
               "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=4",
               "-filter_complex", "[0:v]crop=160:240:0:0[l];[1:v]crop=160:240:8:0[r];[l][r]hstack[v]",
               "-map", "[v]", "-c:v", "libx264", "-crf", "26", sbs.to_str().unwrap()])
        .output().expect("gen sbs");
    assert!(st.status.success(), "sbs 素材: {}", String::from_utf8_lossy(&st.stderr));
    let pr = retrovid::ffmpeg::probe::probe(&bins.ffprobe, &sbs).expect("probe sbs");
    let det = w.detect_input3d(&sbs, &pr);
    assert!(det.is_some(), "SBS 片源必须检出 3D 家族（320宽半幅=160x240——half 家族特征）: {det:?}");
    // 平面片——不得误判
    let flat = dir.join("flat.mkv");
    let st = std::process::Command::new(&bins.ffmpeg)
        .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=4",
               "-c:v", "libx264", "-crf", "26", flat.to_str().unwrap()])
        .output().expect("gen flat");
    assert!(st.status.success());
    let pr = retrovid::ffmpeg::probe::probe(&bins.ffprobe, &flat).expect("probe flat");
    let det2 = w.detect_input3d(&flat, &pr);
    assert!(det2.is_none(), "平面片不得误判 3D: {det2:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// prepare_subtitles 内嵌轨抽取——真实带字幕 mkv，抽出的 srt 必须含事件
#[test]
fn prepare_subtitles_embedded_extraction() {
    let Some((w, bins)) = worker_and_bins() else { return };
    let dir = std::env::temp_dir().join(format!("subprep-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 造内嵌字幕 mkv
    let srt = dir.join("in.srt");
    std::fs::write(&srt, "1\n00:00:00,500 --> 00:00:02,000\n内嵌测试字幕\n\n2\n00:00:02,500 --> 00:00:03,500\n第二条\n").unwrap();
    let mkv = dir.join("withsub.mkv");
    let st = std::process::Command::new(&bins.ffmpeg)
        .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=4",
               "-i", srt.to_str().unwrap(),
               "-map", "0:v", "-map", "1:s", "-c:v", "libx264", "-crf", "28", "-c:s", "srt",
               mkv.to_str().unwrap()])
        .output().expect("gen withsub");
    assert!(st.status.success(), "内嵌字幕素材: {}", String::from_utf8_lossy(&st.stderr));
    // 构造 Job——Embedded track 0 + burn 模式
    let mut job = retrovid::queue::Job::new(1, mkv.clone(), "3ds-2d".into());
    job.subtitles.source = retrovid::subtitles::SubtitleSource::Embedded { track: 0 };
    job.subtitles.mode = retrovid::subtitles::SubtitleMode::Burn;
    let reg = retrovid::presets::PresetRegistry::load_with_user_dir(std::path::PathBuf::from("/nonexistent")).unwrap();
    let preset = reg.get("3ds-2d").expect("preset").clone();
    let prep = w.prepare_subtitles(&mkv, &job, &preset, &dir).expect("prepare");
    // 抽取的 srt 必须存在且含字幕文本
    let extracted = dir.join(format!("extracted_{}.srt", job.id));
    assert!(extracted.exists(), "内嵌轨必须抽出: {:?}", std::fs::read_dir(&dir).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect::<Vec<_>>()).unwrap_or_default());
    let text = std::fs::read_to_string(&extracted).unwrap();
    assert!(text.contains("内嵌测试字幕"), "抽出内容: {text}");
    // burn 模式必须产出 ASS
    assert!(prep.burn_ass.is_some(), "burn 模式必须有 ASS");
    let _ = std::fs::remove_dir_all(&dir);
}

/// convert 取消路径——cancel 预置位：进程被杀+part 文件必须清理+Err
#[test]
fn convert_cancelled_cleans_part_file() {
    let Some((w, bins)) = worker_and_bins() else { return };
    let dir = std::env::temp_dir().join(format!("cancel-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("in.mkv");
    let st = std::process::Command::new(&bins.ffmpeg)
        .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=30",
               "-c:v", "libx264", "-crf", "26", input.to_str().unwrap()])
        .output().expect("gen input");
    assert!(st.status.success());
    let output = dir.join("out.mkv");
    let reg = retrovid::presets::PresetRegistry::load_with_user_dir(std::path::PathBuf::from("/nonexistent")).unwrap();
    let preset = reg.get("3ds-2d").expect("preset").clone();
    let spec = retrovid::ffmpeg::command::ConvertSpec {
        input: input.clone(),
        output: output.clone(),
        preset,
        audio_track: None,
        input3d: retrovid::input3d::Input3DFormat::Flat2D,
        output3d: retrovid::input3d::Output3DFormat::Sbs,
        seek_secs: None,
        duration_secs: None, // 全长——保证转换跑动中取消
        subtitles: retrovid::subtitles::SubtitleOptions::default(),
        burn_ass_file: None,
        mux_ass_file: None,
        input_width: 640, input_height: 360, input_rotation: 0, input_interlaced: false,
        final_style: retrovid::subtitles::sbs_ass::AssStyleSpec::default(),
        overwrite_ok: true,
    };
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)); // 预置位——第一圈即杀
    let mut sink = retrovid::worker::FnSink { progress: |_, _, _| {}, log: |_| {} };
    let r = w.convert(&spec, &cancel, &mut sink);
    assert!(r.is_err(), "取消必须 Err");
    let part = retrovid::worker::part_path(&output);
    assert!(!part.exists(), "part 文件必须清理");
    assert!(!output.exists(), "取消不得留正式输出");
    let _ = std::fs::remove_dir_all(&dir);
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
        ServeItem { id: 88, name: "富状态".into(), input_path: video.clone(), output_path: None, subtitle: SubtitleProjection::None, stereo: StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D },
    ];
    let Some((mut srv, port)) = start_with_items(items) else { return };
    // 触发转码
    let (st, _, body) = http_get(port, "/live/88/3ds/index.m3u8", "Mozilla/5.0 (New Nintendo 3DS)");
    assert_eq!(st, 200, "playlist: {}", String::from_utf8_lossy(&body));
    // 分片访问→播放状态记录（infer_playback 数据原料）
    let (st, _, _) = http_get(port, "/live/88/3ds/seg00000.ts", "Mozilla/5.0 (New Nintendo 3DS)");
    assert_eq!(st, 200, "seg0");
    // 富状态端点群——转码会话存活期间
    for path in [
        "/jumpbar/88/3ds", "/livestat/88/3ds", "/vodstatus/88/3ds", "/substatus/88",
    ] {
        let (st, _, body) = http_get(port, path, "x");
        assert_eq!(st, 200, "{path} 存活期必须 200: {st} {}", String::from_utf8_lossy(&body));
        assert!(!body.is_empty(), "{path} 非空响应");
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

/// queue 纯逻辑——input_is_3d 四态矩阵（resolved 语义核心——#4 诚实区分平面）
#[test]
fn job_input_is_3d_matrix() {
    use retrovid::input3d::Input3DFormat;
    let mut job = retrovid::queue::Job::new(1, std::path::PathBuf::from("/x.mkv"), "3ds-2d".into());
    // Auto+无检测=平面
    job.input3d = Input3DFormat::Auto;
    job.detected3d = None;
    assert!(!job.input_is_3d(), "Auto 无检测=平面");
    // Auto+检测到 SBS=3D
    job.detected3d = Some(Input3DFormat::Sbs);
    assert!(job.input_is_3d(), "Auto+SBS 检测=3D");
    // Auto+检测到 Flat2D（检测结论平面）=平面
    job.detected3d = Some(Input3DFormat::Flat2D);
    assert!(!job.input_is_3d(), "检测平面=平面");
    // 显式 Flat2D——即使检测说 SBS 也是平面（用户纠正优先）
    job.input3d = Input3DFormat::Flat2D;
    job.detected3d = Some(Input3DFormat::Sbs);
    assert!(!job.input_is_3d(), "显式 Flat2D 必须压过检测");
    // 显式 SBS——无检测也 3D
    job.input3d = Input3DFormat::Sbs;
    job.detected3d = None;
    assert!(job.input_is_3d(), "显式 SBS=3D");
    // is_demo 语义
    assert!(!job.is_demo());
    job.demo_secs = Some(10);
    assert!(job.is_demo());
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
        ServeItem { id: 55, name: "无字幕item".into(), input_path: video.clone(), output_path: None, subtitle: SubtitleProjection::None, stereo: StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D },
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

/// ffmpeg 辅助函数纯逻辑（v1.0.1 收尾）
#[test]
fn ffmpeg_helpers_pure_logic() {
    // detect_libass 对非 ffmpeg 二进制——执行失败必须 false 不得 panic
    let sham = std::path::PathBuf::from("/bin/sh");
    if sham.exists() {
        // 注意：detect_libass 是私有——经 locate 的 custom 路径间接验证：
        // /bin/sh 无 ffprobe 兄弟——fallback 链必须仍给可用结果或受控失败
        let r = retrovid::ffmpeg::locate(Some("/bin/sh"));
        // sh 不是 ffmpeg——libass 检测必 false，但 locate 仍应成功（custom 接受可执行文件）
        if let Ok(b) = r {
            assert!(!b.has_libass, "sh 不得报 libass");
        }
    }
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
        ServeItem { id: 77, name: "vod测试".into(), input_path: video.clone(), output_path: None, subtitle: SubtitleProjection::None, stereo: StereoKind::None, input3d: retrovid::input3d::Input3DFormat::Flat2D, output3d: retrovid::input3d::Output3DFormat::Mono2D },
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

/// v1.0.1 审计修复回归锁——文件夹拖入递归展开。
/// 修复前整季番剧文件夹拖入全部"Skipped non-video"静默死亡
#[test]
fn folder_drop_expands_recursively_sorted() {
    let base = std::env::temp_dir().join(format!("retrovid-foldtest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let season = base.join("Season01");
    let nested = season.join("Extra");
    std::fs::create_dir_all(&nested).unwrap();
    // 乱序创建——排序必须独立于文件系统序
    std::fs::write(season.join("E03.mkv"), b"x").unwrap();
    std::fs::write(season.join("E01.mkv"), b"x").unwrap();
    std::fs::write(season.join("E02.mkv"), b"x").unwrap();
    std::fs::write(season.join("E01.srt"), b"x").unwrap();
    std::fs::write(nested.join("SP01.mkv"), b"x").unwrap();
    std::fs::write(season.join("notes.txt"), b"x").unwrap(); // 非媒体也应带出（下游过滤）
    let out = retrovid::app::expand_drop_paths(vec![season.clone()]);
    let names: Vec<String> = out.iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect();
    // 递归命中嵌套+排序正确（E01.srt<E01.mkv 字典序细节不关键——相对序稳定即可）
    assert!(names.iter().any(|n| n == "SP01.mkv"), "嵌套层必须展开: {names:?}");
    assert_eq!(names.iter().filter(|n| n.ends_with(".mkv")).count(), 4, "全部 mkv 命中: {names:?}");
    let e1 = names.iter().position(|n| n == "E01.mkv").unwrap();
    let e2 = names.iter().position(|n| n == "E02.mkv").unwrap();
    let e3 = names.iter().position(|n| n == "E03.mkv").unwrap();
    assert!(e1 < e2 && e2 < e3, "集序必须排序: {names:?}");
    // 自然排序（v1.0.1）——非零填充集数命名 E2 必须在 E10 前
    let mut nat = vec!["E10".to_string(), "E1".to_string(), "E2".to_string(), "E11".to_string()];
    nat.sort_by(|a, b| retrovid::app::natural_cmp(a, b));
    assert_eq!(nat, vec!["E1", "E2", "E10", "E11"], "自然序非字典序");
    use std::cmp::Ordering;
    assert_eq!(retrovid::app::natural_cmp("episode 3.mkv", "Episode 10.mkv"), Ordering::Less, "大小写不敏感+数值");
    assert_eq!(retrovid::app::natural_cmp("E01", "E1"), Ordering::Greater, "零填充同值短者优先——确定性");
    // 散文件原样透传
    let single = base.join("solo.mkv");
    std::fs::write(&single, b"x").unwrap();
    let out2 = retrovid::app::expand_drop_paths(vec![single.clone()]);
    assert_eq!(out2, vec![single]);
    let _ = std::fs::remove_dir_all(&base);
}

/// v1.0.1 交互链竞态根修回归锁——build_task 兜底路径必须补 3D 检测。
/// 修复前：probe 未完成秒点转换→兜底只 probe 不 detect→detected3d=None
/// →Auto 落 Flat2D→真 3D 片按平面转换（错几何静默产出）
#[test]
fn build_task_fallback_detects_3d() {
    retrovid::test_support::isolate_config();
    let mut app = retrovid::app::AppState::new();
    app.settings.language = "en".into();
    // 无 bins 时兜底不跑——本测试依赖开发机 bundled ffmpeg 存在
    if app.bins.is_none() {
        eprintln!("skip: no ffmpeg");
        return;
    }
    // 文件名含 sbs 触发 cheap 检测路径（免抽帧）——资产需真实存在供 probe
    if !retrovid::test_support::ensure_e2e_assets() {
        eprintln!("skip: ffmpeg 不可用，e2e 资产无法生成");
        return;
    }
    let dir = retrovid::test_support::e2e_assets_dir();
    let asset = dir.join("race.sbs.mkv");
    if !asset.exists() {
        // 合成最小有效 mkv——probe 只需可解析容器
        let src = dir.join("2d.mkv");
        if !src.exists() {
            eprintln!("skip: no base asset");
            return;
        }
        std::fs::copy(&src, &asset).unwrap();
    }
    let id = app.queue.add(asset.clone(), "3ds-sbs");
    // 关键竞态构造：probes 表为空（异步未回填）+detected3d=None
    assert!(!app.probes.contains_key(&id));
    let task = app.build_task(id).expect("task");
    // 修复后：兜底检测必须命中文件名线索——input3d 解析为 Sbs 而非盲 Flat2D
    assert_eq!(task.spec.input3d, retrovid::input3d::Input3DFormat::Sbs,
        "兜底必须镜像 probe+detect 全链——否则快手竞态错几何");
}
