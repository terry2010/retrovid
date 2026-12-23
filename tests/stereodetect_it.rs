//! stereodetect 端到端验证——真 ffmpeg 取帧链+合成/真实语料。
//! 单元层 fixtures 在 src/stereodetect.rs 模块内;本文件验证视频文件级全链

#[macro_use]
mod common;

use retrovid::input3d::Input3DFormat;
use retrovid::worker::Converter;

fn conv() -> Option<Converter> {
    let bins = retrovid::ffmpeg::locate(None).ok()?;
    Some(Converter::new(bins))
}

/// 合成 SBS 视频——同一源错开裁剪模拟视差,正排/半幅两形态
fn synth_video(dir: &std::path::Path, name: &str, filter: &str, extra_inputs: usize) -> std::path::PathBuf {
    let bins = retrovid::ffmpeg::locate(None).expect("ffmpeg");
    let out = dir.join(name);
    let mut args: Vec<String> = vec!["-y".into()];
    for _ in 0..=extra_inputs {
        args.extend(["-f".into(), "lavfi".into(), "-i".into(),
                     "testsrc2=size=640x360:rate=24:duration=6".into()]);
    }
    args.extend(["-filter_complex".into(), filter.into(),
                 "-map".into(), "[v]".into(), "-c:v".into(), "libx264".into(), "-crf".into(), "26".into(),
                 out.to_string_lossy().to_string()]);
    let st = std::process::Command::new(&bins.ffmpeg).args(&args).output().expect("gen");
    assert!(st.status.success(), "合成 {name}: {}", String::from_utf8_lossy(&st.stderr));
    out
}

/// 960宽源变体——视差裁剪需要源宽>眼宽+位移
fn synth_video_wide(dir: &std::path::Path, name: &str, filter: &str) -> std::path::PathBuf {
    let bins = retrovid::ffmpeg::locate(None).expect("ffmpeg");
    let out = dir.join(name);
    let mut args: Vec<String> = vec!["-y".into()];
    for _ in 0..2 {
        args.extend(["-f".into(), "lavfi".into(), "-i".into(),
                     "testsrc2=size=960x360:rate=24:duration=6".into()]);
    }
    args.extend(["-filter_complex".into(), filter.into(),
                 "-map".into(), "[v]".into(), "-c:v".into(), "libx264".into(), "-crf".into(), "26".into(),
                 out.to_string_lossy().to_string()]);
    let st = std::process::Command::new(&bins.ffmpeg).args(&args).output().expect("gen");
    assert!(st.status.success(), "合成 {name}: {}", String::from_utf8_lossy(&st.stderr));
    out
}

/// 半幅SBS(640x360帧装两320x360压扁眼——野生主流形态)必须判SbsHalf
#[test]
fn e2e_half_sbs_detected() {
    let Some(w) = conv() else { eprintln!("skip: ffmpeg missing"); return };
    let dir = std::env::temp_dir().join(format!("sdit-hsbs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 左=crop320+水平压缩一半;右=同源x偏移24px模拟视差——hstack成640x360
    let v = synth_video(&dir, "hsbs.mkv",
        "[0:v]crop=320:360:0:0,scale=160:360[l];[1:v]crop=320:360:24:0,scale=160:360[r];[l][r]hstack[v]", 1);
    let pr = w.probe(&v).unwrap();
    let det = w.detect_input3d(&v, &pr);
    assert_eq!(det, Some(Input3DFormat::SbsHalf),
        "半幅SBS必须精确判SbsHalf(640x360 AR1.78→cost_half≈0确定性): {det:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 全幅SBS(1280x360帧装两640x360天然眼——Gee片同族异形)必须判Sbs
#[test]
fn e2e_full_sbs_detected() {
    let Some(w) = conv() else { eprintln!("skip: ffmpeg missing"); return };
    let dir = std::env::temp_dir().join(format!("sdit-fsbs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // ★源960宽:crop640@x=24必须留白否则crop静默钳制x=0→两眼全等零视差假阴性
    let v = synth_video_wide(&dir, "fsbs.mkv",
        "[0:v]crop=640:360:0:0[l];[1:v]crop=640:360:24:0[r];[l][r]hstack[v]");
    let pr = w.probe(&v).unwrap();
    let det = w.detect_input3d(&v, &pr);
    // 输入1280宽但probe宽高满足门——帧AR 3.56硬先验必须判全幅
    assert_eq!(det, Some(Input3DFormat::Sbs), "全幅SBS必须判Sbs(非half): {det:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// OU(640x720帧装两640x360堆叠眼,水平视差)必须判Ou家族
#[test]
fn e2e_ou_detected() {
    let Some(w) = conv() else { eprintln!("skip: ffmpeg missing"); return };
    let dir = std::env::temp_dir().join(format!("sdit-ou-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let v = synth_video_wide(&dir, "ou.mkv",
        "[0:v]crop=640:360:0:0[t];[1:v]crop=640:360:24:0[b];[t][b]vstack[v]");
    let pr = w.probe(&v).unwrap();
    let det = w.detect_input3d(&v, &pr);
    assert!(matches!(det, Some(Input3DFormat::Ou) | Some(Input3DFormat::OuHalf)),
        "OU必须检出Ou家族: {det:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 平片不得误判——阴性对照(testsrc2强纹理+居中对称元素俱全的攻击性内容)
#[test]
fn e2e_flat_not_detected() {
    let Some(w) = conv() else { eprintln!("skip: ffmpeg missing"); return };
    let dir = std::env::temp_dir().join(format!("sdit-flat-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bins = retrovid::ffmpeg::locate(None).unwrap();
    let v = dir.join("flat.mkv");
    let st = std::process::Command::new(&bins.ffmpeg)
        .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=24:duration=6",
               "-c:v", "libx264", "-crf", "26", v.to_str().unwrap()])
        .output().expect("gen flat");
    assert!(st.status.success());
    let pr = w.probe(&v).unwrap();
    let det = w.detect_input3d(&v, &pr);
    assert!(det.is_none(), "平片不得误判立体: {det:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 真实语料校准门(§7.2)——手动跑: cargo test --test stereodetect_it -- --ignored --nocapture
// 语料在docs/(gitignored本地存档),CI无此资产故ignored
// ---------------------------------------------------------------------------

/// 校准标本#1: BV1PdUNYDEiG Gee MV——全幅SBS低分辨率非常规尺寸(1280×360),
/// 必须判Sbs(全幅)不得判SbsHalf。AR判别线最有价值的边界守卫用例
#[test]
#[ignore]
fn calibration_gee_fullwidth_sbs() {
    let Some(w) = conv() else { eprintln!("skip: ffmpeg missing"); return };
    let seg = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs/code/letterbox-evidence/BV1PdUNYDEiG-seg-t120-124.mp4");
    if !seg.exists() {
        eprintln!("skip: 标本缺失(docs本地存档)");
        return;
    }
    let pr = w.probe(&seg).unwrap();
    let det = w.detect_input3d(&seg, &pr);
    println!("Gee标本判决: {det:?}");
    assert_eq!(det, Some(Input3DFormat::Sbs),
        "校准标本#1必须判全幅Sbs——实际{det:?}(1280×360全幅异形,AR3.556)");
}

/// 远程链live验证——Gee片真链: yt-dlp resolve→CDN直链+反爬headers→
/// ffmpeg range取帧→检测。这是生产远程路径的完整复刻(detect3d worker同链),
/// 预期Some(Sbs)——与本地分段标本同判决则跨链一致性闭环
#[test]
#[ignore]
fn live_remote_gee_detects_sbs() {
    let Some(w) = conv() else { eprintln!("skip: ffmpeg missing"); return };
    let Some(ytdlp) = retrovid::lanserver::remote::locate_ytdlp() else {
        eprintln!("skip: yt-dlp missing");
        return;
    };
    let rv = retrovid::lanserver::remote::resolve(
        &ytdlp, "https://www.bilibili.com/video/BV1PdUNYDEiG/", None,
    ).expect("resolve Gee");
    let dur = rv.entry.duration_secs as f64;
    println!("resolved: dur={dur:.0}s url_len={}", rv.video_url.len());
    let det = w.detect_content_stereo(&rv.video_url, dur, Some(&rv.headers));
    println!("远程链判决: {det:?}");
    assert_eq!(det, Some(Input3DFormat::Sbs),
        "Gee远程链必须判全幅Sbs——实际{det:?}");
}

/// v1.2.2 战役——远程 headers 装甲注入路径覆盖（worker.rs 162-166）：
/// 生产真实形态实证——headers 仅配 http 输入（file 协议无此选项 ffmpeg 硬拒，
/// 本机实证 "Option headers not found"）。本地 HTTP 服务喂片=远程最小复现
#[test]
fn detect_content_stereo_with_remote_headers() {
    let Some(w) = conv() else { return };
    use std::io::{Read, Write};
    let dir = std::env::temp_dir().join(format!("sdit-hdr-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let v = synth_video(&dir, "hsbs.mkv",
        "[0:v]crop=320:360:0:0,scale=160:360[l];[1:v]crop=320:360:24:0,scale=160:360[r];[l][r]hstack[v]", 1);
    let bytes = std::fs::read(&v).unwrap();
    // 一次请求回全片的迷你 HTTP 服务（检测多帧 seek=多请求——循环服务）
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop2 = stop.clone();
    std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
            let Ok((mut conn, _)) = listener.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(5));
                continue;
            };
            let mut buf = [0u8; 4096];
            let _ = conn.read(&mut buf);
            let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
            let _ = conn.write_all(resp.as_bytes());
            let _ = conn.write_all(&bytes);
            let _ = conn.flush();
        }
    });
    let url = format!("http://127.0.0.1:{port}/hsbs.mkv");
    let headers = "User-Agent: Mozilla/5.0\r\nReferer: https://www.bilibili.com/\r\n";
    let r = w.detect_content_stereo(&url, 6.0, Some(headers));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(r.is_some(), "headers 装甲下 http 视差片须检出（生产形态）: {r:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 无效 URL+headers——重连装甲路径下的失败优雅性（不得 panic/挂死）
#[test]
fn detect_content_stereo_bad_url_graceful() {
    let Some(c) = conv() else { return };
    let headers = "User-Agent: x\r\n";
    let r = c.detect_content_stereo("http://127.0.0.1:1/never.mp4", 8.0, Some(headers));
    assert!(r.is_none(), "无效输入不得检出（ None=优雅失败）: {r:?}");
}
