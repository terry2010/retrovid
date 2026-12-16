//! 字幕管线测试——SubtitleOptions 默认值、prepare_subtitles 三模式
//! （None 直通/External 烧录/Embedded 抽取 Mux 与 Burn）、内嵌抽取失败路径
//! （v1.0.12 重组：自 coverage_boost*/coverage_wave 归位）

#[macro_use]
mod common;


use common::*;
use retrovid::queue::Job;
use retrovid::input3d::Input3DFormat;
use retrovid::subtitles::SubtitleMode;
use retrovid::subtitles::SubtitleSource;
use retrovid::presets::PresetRegistry;
use retrovid::worker::Converter;
use std::path::PathBuf;


// ——— worker 覆盖批（v1.0.1 攻坚）———
// detect_by_content 真实 3D 检测 / prepare_subtitles 内嵌抽取 / convert 取消

fn worker_and_bins() -> Option<(retrovid::worker::Converter, retrovid::ffmpeg::FFmpegBins)> {
    let bins = retrovid::ffmpeg::locate(None).ok()?;
    Some((retrovid::worker::Converter::new(bins.clone()), bins))
}


// ——— 自 coverage_boost2.rs 归位 ———


// ——— prepare_subtitles 路径 ———

#[test]
fn prepare_subtitles_none_source_noop() {
    let conv = Converter::new(ffmpeg_bins());
    let reg = PresetRegistry::load().unwrap();
    let preset = reg.get("3ds-sbs").unwrap();
    let job = Job::new(1, PathBuf::from("/x.mkv"), "3ds-sbs".into());
    let dir = std::env::temp_dir().join("retrovid-prep-test");
    let prep = conv.prepare_subtitles(std::path::Path::new("/x.mkv"), &job, preset, &dir).unwrap();
    assert!(prep.burn_ass.is_none(), "无字幕源不产生 ASS");
}



#[test]
fn prepare_subtitles_external_burn() {
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let asset = retrovid::test_support::e2e_assets_dir().join("ext_utf8.srt");
    let conv = Converter::new(ffmpeg_bins());
    let reg = PresetRegistry::load().unwrap();
    let preset = reg.get("3ds-sbs").unwrap();
    let mut job = Job::new(42, PathBuf::from("/x.mkv"), "3ds-sbs".into());
    job.input3d = Input3DFormat::Sbs;
    job.subtitles.source = SubtitleSource::External(asset);
    job.subtitles.mode = SubtitleMode::Burn;
    let dir = std::env::temp_dir().join("retrovid-prep-burn");
    let prep = conv.prepare_subtitles(std::path::Path::new("/x.mkv"), &job, preset, &dir).unwrap();
    assert!(prep.burn_ass.is_some(), "burn 模式生成 ASS");
    let ass = prep.burn_ass.unwrap();
    assert!(ass.exists());
    let content = std::fs::read_to_string(&ass).unwrap();
    assert!(content.contains("Dialogue:"));
}



// 注：与 prepare_subtitles_embedded_extraction（本文件 Burn 模式）非重复——
// 本例走 Mux 模式（不产 ASS+抽取落 temp_files），对方走 Burn 模式（产 ASS）
#[test]
fn prepare_subtitles_embedded_extraction_mux() {
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let video = retrovid::test_support::e2e_assets_dir().join("with_subs.mkv");
    let conv = Converter::new(ffmpeg_bins());
    let reg = PresetRegistry::load().unwrap();
    let preset = reg.get("psvita").unwrap();
    let mut job = Job::new(7, video.clone(), "psvita".into());
    job.subtitles.source = SubtitleSource::Embedded { track: 0 };
    job.subtitles.mode = SubtitleMode::Mux;
    let dir = std::env::temp_dir().join("retrovid-prep-emb");
    let prep = conv.prepare_subtitles(&video, &job, preset, &dir).unwrap();
    // mux 模式不生成 burn ass，但抽取发生
    assert!(prep.burn_ass.is_none());
    assert!(!prep.temp_files.is_empty(), "内嵌轨抽取产生临时文件");
    let extracted = dir.join("extracted_7.srt");
    assert!(extracted.exists(), "抽取文件存在");
    let content = std::fs::read_to_string(&extracted).unwrap();
    assert!(content.contains("内嵌字幕测试"));
}

// ——— 自 coverage_boost7.rs 归位 ———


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

// ——— 自 coverage_boost.rs 归位 ———


#[test]
fn subtitle_options_defaults() {
    let opts = retrovid::subtitles::SubtitleOptions::default();
    assert!(matches!(opts.source, SubtitleSource::None));
    // 模式标签完整
    for m in SubtitleMode::ALL {
        assert!(!m.label().is_empty());
    }
}
