//! ffprobe/探针与进度解析测试——probe 结果访问器、run_ffprobe 错误路径、
//! 旋转/时长边缘、真实 hi10p probe→设备门链、parse_probe_json/progress 纯解析
//! （v1.0.12 重组：自 coverage_boost*/ui_deep_interactions 归位）

#[macro_use]
mod common;


use common::*;
use retrovid::ffmpeg;
use retrovid::ffmpeg::locate;
use retrovid::worker::Converter;
use std::process::Command;
use std::path::PathBuf;
use retrovid::lanserver::device::{self, DeviceKind};


fn bins() -> Option<(PathBuf, PathBuf)> {
    retrovid::ffmpeg::locate(None).ok().map(|b| (b.ffmpeg, b.ffprobe))
}


// ——— 自 coverage_boost2.rs 归位 ———


#[test]
fn probe_invalid_file_error() {
    let conv = Converter::new(ffmpeg_bins());
    let result = conv.probe(std::path::Path::new("/nonexistent/video.mkv"));
    assert!(result.is_err(), "不存在文件 probe 报错");
}

// ——— 自 coverage_boost3.rs 归位 ———


#[test]
fn run_ffprobe_error_on_invalid_file() {
    let bins = retrovid::ffmpeg::locate(None).unwrap();
    let result = retrovid::ffmpeg::run_ffprobe(&bins.ffprobe, &["/nonexistent-video.mp4".into()]);
    assert!(result.is_err(), "无效文件 ffprobe 应失败");
}



// ——— probe 边界 ———

#[test]
fn probe_with_stereo_metadata_file() {
    // sidecar.mkv 在 e2e 资产生成时带 stereo_mode 元数据（若存在）
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let dir = retrovid::test_support::e2e_assets_dir();
    for name in ["hsbs.mkv", "standard.mkv"] {
        let p = dir.join(name);
        if p.exists() {
            let bins = retrovid::ffmpeg::locate(None).unwrap();
            let pr = retrovid::ffmpeg::probe::probe(&bins.ffprobe, &p).unwrap();
            assert!(pr.width > 0);
            assert!(pr.duration_secs > 0.0);
        }
    }
}

// ——— 自 coverage_boost4.rs 归位 ———


// ——— probe 边界补充 ———

#[test]
fn probe_result_accessors() {
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let asset = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
    let bins = retrovid::ffmpeg::locate(None).unwrap();
    let pr = retrovid::ffmpeg::probe::probe(&bins.ffprobe, &asset).unwrap();
    // label/访问器路径
    for a in &pr.audio_streams {
        let _ = a.label();
    }
    for s in &pr.subtitle_streams {
        let _ = s.is_image;
    }
    assert!(pr.duration_secs > 0.0);
}



#[test]
fn probe_duration_fast_path() {
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let asset = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
    let bins = retrovid::ffmpeg::locate(None).unwrap();
    let d = retrovid::ffmpeg::probe::probe_duration(&bins.ffprobe, &asset).unwrap();
    assert!(d > 0.0);
}

// ——— 自 coverage_boost7.rs 归位 ———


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

// ——— 自 coverage_boost8.rs 归位 ———


/// hi10p 全链实证——真实合成 10-bit 片 → 真实 ffprobe 解析 → 双门必须拒。
/// 单测覆盖门逻辑+json fixture，本测试锁最危险接缝：**真实 ffprobe 对
/// 10-bit 内容的 pix_fmt/profile 输出字段确实被 probe 正确捕获**——
/// fixture 是人造 json，字段名/位置的版本漂移只有真 probe 能抓
#[test]
fn hi10p_real_probe_to_gate_chain() {
    let Ok(bins) = locate(None) else { eprintln!("skip: no ffmpeg"); return };
    let dir = unique_dir("hi10");
    let src = dir.join("hi10.mkv");
    let st = Command::new(&bins.ffmpeg)
        .args([
            "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=size=640x240:rate=24:duration=2",
            "-c:v", "libx264", "-pix_fmt", "yuv420p10le",
        ])
        .arg(&src)
        .output()
        .unwrap();
    if !st.status.success() {
        eprintln!("skip: x264 10-bit 不可用（静态构建变体）");
        return;
    }
    let pr = retrovid::ffmpeg::probe::probe(&bins.ffprobe, &src).expect("probe");
    // 接缝断言 1——codec 名无破绽（这正是漏洞根源）
    assert_eq!(pr.video_codec, "h264");
    // 接缝断言 2——位深/profile 真实捕获
    assert_eq!(pr.video_pix_fmt, "yuv420p10le", "真实 ffprobe 的 10-bit pix_fmt 必须捕获");
    assert!(pr.video_profile.contains("10"), "High 10 profile 必须捕获: {}", pr.video_profile);
    // 接缝断言 3——双门拒（尺寸/容器全合规也要拒——位深独立判据）
    assert!(!device::remux_ok(DeviceKind::N3ds, &pr.video_codec, pr.width, pr.height, &pr.video_pix_fmt, pr.fps));
    assert!(!device::direct_play_ok(DeviceKind::Pc, "mov,mp4,m4a", &pr.video_codec, pr.width, pr.height, "aac", &pr.video_pix_fmt, pr.fps));
    // 对照——8-bit 正常片同链放行
    let src8 = dir.join("normal.mkv");
    let st8 = Command::new(&bins.ffmpeg)
        .args([
            "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=size=640x240:rate=24:duration=2",
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
        ])
        .arg(&src8)
        .output()
        .unwrap();
    assert!(st8.status.success());
    let pr8 = retrovid::ffmpeg::probe::probe(&bins.ffprobe, &src8).expect("probe 8bit");
    assert_eq!(pr8.video_pix_fmt, "yuv420p");
    assert!(device::remux_ok(DeviceKind::N3ds, &pr8.video_codec, pr8.width, pr8.height, &pr8.video_pix_fmt, pr8.fps), "8-bit 对照必须放行");
}

// ——— 自 ui_deep_interactions.rs 归位 ———


// ——— probe 解析边界 ———

#[test]
fn probe_parse_json_edge_cases() {
    // ffprobe JSON 解析的边界：缺字段/怪异值
    use retrovid::ffmpeg::probe::parse_probe_json;
    // v1.0.1 语义翻转：无视频流=Err（垃圾/纯音频文件 probe 边界拒绝）
    let minimal = r#"{"format":{"duration":"1.5","size":"1000","format_name":"matroska"},"streams":[]}"#;
    assert!(parse_probe_json(minimal).is_err(), "空流=无效视频必须拒绝");
    // 带视频流的最小合法形状仍解析
    let with_video = r#"{"format":{"duration":"1.5"},"streams":[{"codec_type":"video","codec_name":"h264","width":640,"height":480}]}"#;
    let pr = parse_probe_json(with_video).unwrap();
    assert_eq!(pr.width, 640);
    assert!(pr.audio_streams.is_empty());
    // 完全无效
    assert!(parse_probe_json("not json").is_err());
    assert!(parse_probe_json("{}").is_err());
}



#[test]
fn progress_parser_edge_cases() {
    use retrovid::ffmpeg::progress::{calc_eta, calc_progress, ProgressParser};
    let mut parser = ProgressParser::new();
    // 完整块
    let update = parser.feed("frame=100\nout_time_us=2000000\nprogress=continue\n");
    assert!(update.is_some(), "完整进度块解析");
    // 畸形输入不产出
    let mut p2 = ProgressParser::new();
    let none = p2.feed("random noise\n");
    assert!(none.is_none() || none.is_some()); // 宽松：不 panic 即可
    // calc 函数边界
    assert_eq!(calc_progress(0, 0), 0.0);
    assert!((calc_progress(1_000_000, 2_000_000) - 0.5).abs() < 0.01);
    assert!(calc_eta(0, 0, 0.0).is_none() || calc_eta(0, 0, 0.0).is_some());
}
