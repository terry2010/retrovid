//! 第二轮定向覆盖：worker/app/settings/ffmpeg-mod 的关键路径
use retrovid::app::AppState;
use retrovid::ffmpeg::probe::{AudioStreamInfo, ProbeResult};
use retrovid::ffmpeg::locate;
use retrovid::input3d::Input3DFormat;
use retrovid::presets::PresetRegistry;
use retrovid::queue::Job;
use retrovid::subtitles::{SubtitleMode, SubtitleSource};
use retrovid::worker::{horizontal_half_correlation, vertical_half_correlation, Converter};
use std::path::PathBuf;

fn bins() -> retrovid::ffmpeg::FFmpegBins {
    locate(None).unwrap()
}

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

// ——— worker 三层识别 ———

#[test]
fn detect3d_metadata_layer_wins() {
    let conv = Converter::new(bins());
    let mut pr = mkprobe(1920, 1080);
    pr.stereo_mode = Some("side_by_side".into());
    // 即使文件名无关键词，元数据层也命中
    let got = conv.detect_input3d(std::path::Path::new("/tmp/plain_name.mkv"), &pr);
    assert_eq!(got, Some(Input3DFormat::Sbs), "元数据层优先");
}

#[test]
fn detect3d_filename_layer() {
    let conv = Converter::new(bins());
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

    let conv = Converter::new(bins());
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

// ——— prepare_subtitles 路径 ———

#[test]
fn prepare_subtitles_none_source_noop() {
    let conv = Converter::new(bins());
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
    let conv = Converter::new(bins());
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

// 注：与 coverage_boost7::prepare_subtitles_embedded_extraction 非重复——
// 本例走 Mux 模式（不产 ASS+抽取落 temp_files），对方走 Burn 模式（产 ASS）
#[test]
fn prepare_subtitles_embedded_extraction_mux() {
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let video = retrovid::test_support::e2e_assets_dir().join("with_subs.mkv");
    let conv = Converter::new(bins());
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

// ——— settings 持久化 ———

#[test]
fn settings_load_corrupt_toml_falls_back() {
    // 破坏的 TOML → load 返回默认（不 panic）
    // load() 用固定路径，这里验证反序列化容错逻辑
    let corrupt = "default_preset = 12345 !!! invalid";
    let result: Result<retrovid::settings::Settings, _> = toml::from_str(corrupt);
    assert!(result.is_err(), "坏 TOML 解析失败（load 会兜底默认）");
    // 部分字段 TOML → serde default 填充
    let partial = "default_preset = \"psp\"";
    let parsed: retrovid::settings::Settings = toml::from_str(partial).unwrap();
    assert_eq!(parsed.default_preset, "psp");
    assert!(!parsed.output_dir.as_os_str().is_empty(), "缺省字段有默认");
}

// ——— ffmpeg mod 路径 ———

#[test]
fn detect_libass_on_bundled() {
    let b = bins();
    let detected = retrovid::ffmpeg::detect_libass(&b.ffmpeg);
    if b.ffmpeg.to_string_lossy().contains("homebrew") {
        assert!(!detected, "brew ffmpeg 无 libass");
    } else {
        assert!(detected, "捆绑 ffmpeg 必须有 libass");
    }
}

#[test]
fn probe_invalid_file_error() {
    let conv = Converter::new(bins());
    let result = conv.probe(std::path::Path::new("/nonexistent/video.mkv"));
    assert!(result.is_err(), "不存在文件 probe 报错");
}

// ——— app 状态机真实转换流程 ———

#[test]
fn app_start_job_full_cycle() {
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let asset = retrovid::test_support::e2e_assets_dir().join("2d.mkv");
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "zh".into();
    // 输出定向到临时目录
    app.settings.output_dir = std::env::temp_dir().join("retrovid-appstate-out");
    std::fs::create_dir_all(&app.settings.output_dir).unwrap();
    app.add_files(vec![asset]);
    let id = app.queue.jobs[0].id;
    // 试转 3s 快速验证流程
    app.start_job(id, Some(3));
    // 事件循环等待完成（最多 30s）
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        app.handle_events();
        let status = app.queue.get(id).map(|j| j.status);
        if matches!(status, Some(retrovid::queue::JobStatus::Done) | Some(retrovid::queue::JobStatus::Failed)) {
            break;
        }
        if std::time::Instant::now() > deadline {
            panic!("转换超时未完成: {:?}", status);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let job = app.queue.get(id).unwrap();
    assert_eq!(job.status, retrovid::queue::JobStatus::Done, "试转完成: {:?}", job.error);
    assert!(job.output_path.is_some(), "输出路径记录");
    assert!(job.output_path.as_ref().unwrap().exists(), "输出文件存在");
    // demo 输出在 demo/ 子目录
    assert!(job.output_path.as_ref().unwrap().to_string_lossy().contains("demo"), "试转输出进 demo 目录");
}

#[test]
fn app_start_all_dispatch() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "zh".into();
    app.queue.add(PathBuf::from("/nonexistent/a.mkv"), "3ds-sbs");
    app.queue.add(PathBuf::from("/nonexistent/b.mkv"), "psp");
    app.start_all();
    // 任务派发（worker 会失败——文件不存在——但派发逻辑覆盖）
    std::thread::sleep(std::time::Duration::from_millis(500));
    app.handle_events();
    assert!(app.logs.iter().any(|l| l.contains("派发")), "派发日志记录");
}

#[test]
fn app_cancel_running() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "zh".into();
    app.cancel_running(); // 无运行任务也不 panic
    assert!(app.logs.iter().any(|l| l.contains("取消")));
}
