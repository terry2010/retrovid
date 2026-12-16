//! 定向覆盖率提升——无头模块边界路径
use retrovid::app::AppState;
use retrovid::ffmpeg::{locate, FFmpegBins};
use retrovid::input3d::Input3DFormat;
use retrovid::presets::PresetRegistry;
use retrovid::queue::{Job, JobStatus};
use retrovid::settings::Settings;
use retrovid::subtitles::{SubtitleMode, SubtitleSource};
use std::path::PathBuf;

// ——— settings 路径 ———

#[test]
fn settings_ffmpeg_modes() {
    let mut s = Settings::default();
    for mode in ["auto", "bundled", "system", "custom"] {
        s.ffmpeg_mode = mode.into();
        let toml_str = toml::to_string(&s).unwrap();
        let parsed: Settings = toml::from_str(&toml_str).unwrap();
        assert_eq!(parsed.ffmpeg_mode, mode);
    }
}

#[test]
fn settings_custom_path_persist() {
    let s = Settings {
        ffmpeg_custom_path: "/opt/custom/ffmpeg".into(),
        ..Default::default()
    };
    let toml_str = toml::to_string(&s).unwrap();
    let parsed: Settings = toml::from_str(&toml_str).unwrap();
    assert_eq!(parsed.ffmpeg_custom_path, "/opt/custom/ffmpeg");
}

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

#[test]
fn job_demo_output_paths() {
    let job = Job::new(1, PathBuf::from("/movies/film name.mkv"), "3ds-sbs".into());
    assert!(!job.is_demo());
    assert_eq!(job.file_name(), "film name.mkv");
}

// ——— ffmpeg locate 路径 ———

#[test]
fn locate_custom_valid() {
    let bins = locate(None).expect("系统应有 ffmpeg");
    let custom = bins.ffmpeg.to_string_lossy().to_string();
    let bins2 = locate(Some(&custom)).expect("自定义有效路径");
    assert_eq!(bins2.ffmpeg.to_string_lossy(), custom);
}

#[test]
fn locate_custom_invalid_falls_back() {
    let bins = locate(Some("/nonexistent/ffmpeg")).expect("无效自定义回退");
    assert!(bins.ffmpeg.exists());
}

#[test]
fn ffmpeg_bins_clone_and_debug() {
    let bins = locate(None).unwrap();
    let cloned: FFmpegBins = bins.clone();
    assert_eq!(cloned.ffmpeg, bins.ffmpeg);
    let dbg = format!("{:?}", cloned.source);
    assert!(!dbg.is_empty());
}

// ——— app 状态机扩展 ———

#[test]
fn app_clear_finished_logic() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    let id1 = app.queue.add(PathBuf::from("/a.mkv"), "3ds-sbs");
    let id2 = app.queue.add(PathBuf::from("/b.mkv"), "psp");
    if let Some(j) = app.queue.get_mut(id1) {
        j.status = JobStatus::Done;
    }
    if let Some(j) = app.queue.get_mut(id2) {
        j.status = JobStatus::Queued;
    }
    app.clear_finished();
    assert_eq!(app.queue.jobs.len(), 1, "仅清除完成态");
    assert_eq!(app.queue.jobs[0].id, id2);
}

#[test]
fn app_remove_running_rejected() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    let id = app.queue.add(PathBuf::from("/a.mkv"), "3ds-sbs");
    if let Some(j) = app.queue.get_mut(id) {
        j.status = JobStatus::Running;
    }
    app.remove_job(id);
    // 模型层铁律实证钉死（2026-12-16 七轮审计——原为 println 两可的 vacuous
    // 测试）：queue.remove 的 retain 条件+UI 双层门控=运行中拒绝删除是
    // 故意行为——worker 簿记完整性依赖（删了运行中任务=转换完成事件无处
    // 投递+取消语义蒸发）
    assert!(app.queue.get(id).is_some(), "运行中任务必须拒绝删除");
    // 对照组——非运行态可删（防矫枉过正成全禁删）
    if let Some(j) = app.queue.get_mut(id) {
        j.status = JobStatus::Queued;
    }
    app.remove_job(id);
    assert!(app.queue.get(id).is_none(), "排队中任务必须可删");
}

#[test]
fn app_log_ring_buffer() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    for i in 0..600 {
        app.log(format!("消息{i}"));
    }
    assert!(app.logs.len() <= 500, "日志环形缓冲上限 500");
}

// ——— preset 注册表边界 ———

#[test]
fn preset_registry_all_builtin_valid() {
    let reg = PresetRegistry::load().unwrap();
    let ids = reg.ids();
    assert!(ids.len() >= 4, "至少 4 个内置预设");
    for id in &ids {
        let p = reg.get(id).unwrap();
        assert!(!p.meta.name.is_empty());
        if p.meta.id == "3d-convert" {
            // 3d-convert：零尺寸/零 fps=跟随源（build_task/测试弹窗单点解析为 probe 尺寸）
            assert_eq!(p.video.width, 0, "3d-convert 宽度=0（跟随源）");
            assert_eq!(p.video.height, 0, "3d-convert 高度=0（跟随源）");
            assert_eq!(p.video.fps, 0, "3d-convert fps=0（跟随源）");
            assert_eq!(p.audio.codec, "copy", "3d-convert 音频直通保质量");
        } else {
            assert!(p.video.width > 0, "{id} 宽度>0");
            assert!(p.video.height > 0, "{id} 高度>0");
            assert!(p.video.fps > 0);
        }
    }
    // SBS 预设验证
    let sbs = reg.get("3ds-sbs").unwrap();
    assert!(sbs.meta.requires_sbs);
    assert!(sbs.video.filter_complex.as_deref().unwrap_or("").contains("{SPLIT_TO_EYES}"), "SBS 预设含拆分占位符");
    assert!(sbs.video.filter_complex.as_deref().unwrap_or("").contains("{SUBS}"), "SBS 预设含字幕占位符");
}

#[test]
fn subtitle_options_defaults() {
    let opts = retrovid::subtitles::SubtitleOptions::default();
    assert!(matches!(opts.source, SubtitleSource::None));
    // 模式标签完整
    for m in SubtitleMode::ALL {
        assert!(!m.label().is_empty());
    }
}
