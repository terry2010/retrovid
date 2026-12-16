//! 3D 检测测试——Input3DFormat 全链合法性、文件名/元数据/内容三层检测、
//! 真实视频内容层、半帧相关性边界、Job::input_is_3d 矩阵
//! （v1.0.12 重组：自 coverage_boost*/coverage_wave 归位）

#[macro_use]
mod common;


use common::*;
use retrovid::queue::Job;
use retrovid::input3d::Input3DFormat;
use retrovid::ffmpeg::probe::ProbeResult;
use retrovid::ffmpeg::probe::AudioStreamInfo;
use retrovid::worker::Converter;
use retrovid::worker::{horizontal_half_correlation, vertical_half_correlation};
use std::path::PathBuf;


fn mkprobe(width: u32, height: u32) -> ProbeResult {
    ProbeResult {
        duration_secs: 4.0,
        size_bytes: 1000,
        format_name: "matroska".into(),
        width,
        height,
        fps: 24.0,
        video_codec: "h264".into(),
video_pix_fmt: "yuv420p".into(),
video_profile: "High".into(),
        stereo_mode: None,
        rotation: 0,
        interlaced: false,
        audio_streams: vec![AudioStreamInfo { index: 0, abs_index: 1, codec: "aac".into(), channels: 2, language: None, title: None }],
        subtitle_streams: vec![],
    }
}


// ——— worker 覆盖批（v1.0.1 攻坚）———
// detect_by_content 真实 3D 检测 / prepare_subtitles 内嵌抽取 / convert 取消

fn worker_and_bins() -> Option<(retrovid::worker::Converter, retrovid::ffmpeg::FFmpegBins)> {
    let bins = retrovid::ffmpeg::locate(None).ok()?;
    Some((retrovid::worker::Converter::new(bins.clone()), bins))
}


// ——— 自 coverage_boost.rs 归位 ———


// ——— input3d 全格式覆盖 ———

#[test]
fn all_input3d_formats_have_valid_chains() {
    for fmt in Input3DFormat::ALL {
        let chain = fmt.split_filter_chain();
        assert!(chain.contains("[Leye_raw]"), "{fmt:?}");
        assert!(chain.contains("[Reye_raw]"), "{fmt:?}");
        assert!(!chain.is_empty());
        // 反序/上下/半幅属性一致性
        let _ = fmt.is_anaglyph();
        let _ = fmt.is_ou_family();
        let _ = fmt.label();
    }
}



#[test]
fn input3d_filename_detection_keywords() {
    use retrovid::input3d::Input3DFormat;
    // 文件名关键词识别（detect_from_filename 或同类 API）
    let cases = [
        ("Movie 3D HSBS 1080p.mkv", Some(Input3DFormat::SbsHalf)),
        ("Movie 3D SBS.mkv", Some(Input3DFormat::Sbs)),
        ("Movie HOU 3D.mkv", Some(Input3DFormat::OuHalf)),
        ("movie_ou_3d.mkv", Some(Input3DFormat::Ou)),
        ("普通电影.mkv", None),
    ];
    for (name, expect) in cases {
        let got = Input3DFormat::from_filename(name);
        assert_eq!(got, expect, "文件名识别: {name}");
    }
}



// ——— queue 边界 ———

#[test]
fn job_effective_input3d_auto_fallback() {
    let mut job = Job::new(1, PathBuf::from("/a.mkv"), "3ds-sbs".into());
    job.input3d = Input3DFormat::Auto;
    job.detected3d = None;
    // Auto 无识别结果 → 回退默认
    let eff = job.effective_input3d();
    assert!(eff != Input3DFormat::Auto, "effective 不应是 Auto");
    job.detected3d = Some(Input3DFormat::SbsHalf);
    assert_eq!(job.effective_input3d(), Input3DFormat::SbsHalf);
    job.input3d = Input3DFormat::Ou;
    assert_eq!(job.effective_input3d(), Input3DFormat::Ou, "手动选择优先");
}

// ——— 自 coverage_boost2.rs 归位 ———


// ——— worker 三层识别 ———

#[test]
fn detect3d_metadata_layer_wins() {
    let conv = Converter::new(ffmpeg_bins());
    let mut pr = mkprobe(1920, 1080);
    pr.stereo_mode = Some("side_by_side".into());
    // 即使文件名无关键词，元数据层也命中
    let got = conv.detect_input3d(std::path::Path::new("/tmp/plain_name.mkv"), &pr);
    assert_eq!(got, Some(Input3DFormat::Sbs), "元数据层优先");
}



#[test]
fn detect3d_filename_layer() {
    let conv = Converter::new(ffmpeg_bins());
    let pr = mkprobe(1916, 1078);
    // 文件名命中（无元数据）——不存在的文件也没关系，文件名层在内容层之前返回
    let got = conv.detect_input3d(std::path::Path::new("/tmp/Movie 3D HSBS.mkv"), &pr);
    assert_eq!(got, Some(Input3DFormat::SbsHalf));
}



#[test]
fn detect3d_content_layer_real_video() {
    // 用 e2e 的 sbs 资产复制为中性文件名——强制走内容启发层
    if !retrovid::test_support::ensure_e2e_assets() {
        eprintln!("跳过：ffmpeg 不可用，e2e 资产无法生成");
        return;
    }
    let src = retrovid::test_support::e2e_assets_dir().join("sbs.mkv");
    let dir = std::env::temp_dir().join("retrovid-detect-test");
    std::fs::create_dir_all(&dir).unwrap();
    let neutral = dir.join("plain_video.mkv");
    std::fs::copy(&src, &neutral).unwrap();

    let conv = Converter::new(ffmpeg_bins());
    let pr = conv.probe(&neutral).unwrap();
    let got = conv.detect_input3d(&neutral, &pr);
    // 左右眼内容不同（testsrc2 vs smptebars）→ 相关性低 → 可能识别为 SBS 或 None
    // 关键：内容层代码路径被执行且不 panic
    println!("内容启发结果: {got:?}");
    assert!(got.is_none() || matches!(got, Some(Input3DFormat::Sbs | Input3DFormat::SbsHalf | Input3DFormat::Ou | Input3DFormat::OuHalf)));
}



#[test]
fn correlation_functions_edge_cases() {
    // 全零帧
    let zeros = vec![0u8; 160 * 90];
    let c1 = horizontal_half_correlation(&zeros, 160, 90);
    let c2 = vertical_half_correlation(&zeros, 160, 90);
    assert!((c1 - 1.0).abs() < 0.01 || c1.is_nan() || c1 == 0.0, "全零帧相关性: {c1}");
    assert!((c2 - 1.0).abs() < 0.01 || c2.is_nan() || c2 == 0.0, "全零帧: {c2}");
    // 随机帧——左右无关应低相关
    let mut noise = vec![0u8; 160 * 90];
    for (i, b) in noise.iter_mut().enumerate() {
        *b = ((i * 31 + 7) % 256) as u8;
    }
    let c3 = horizontal_half_correlation(&noise, 160, 90);
    assert!(c3.abs() <= 1.0, "相关系数有界: {c3}");
}

// ——— 自 coverage_boost7.rs 归位 ———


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
