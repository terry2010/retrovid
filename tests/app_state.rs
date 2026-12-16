//! AppState 无头状态机测试——UI 逻辑的覆盖核心（§13.0 架构约束的红利）
use retrovid::app::{human_duration, human_size, is_video_file, AppState};
use retrovid::queue::JobStatus;
use std::path::PathBuf;

/// v0.5.0 异步 probe 时代：等待 probe 事件回填（轮询排水+超时保底）
fn wait_probe(app: &mut AppState, id: u64) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !app.probes.contains_key(&id) && std::time::Instant::now() < deadline {
        app.handle_events();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn appstate_constructs_with_bundled_ffmpeg() {
    retrovid::test_support::isolate_config(); let app = AppState::new();
    assert!(app.bins.is_some(), "开发环境必须有 ffmpeg: {:?}", app.bins_error);
    assert!(app.bins.as_ref().unwrap().has_libass, "捆绑版必须有 libass");
}

#[test]
fn add_files_probes_and_detects() {
    // e2e 标准资产共享生成（v1.0.12——不再依赖 e2e 先跑；仅 ffmpeg 缺失才 skip）
    if !retrovid::test_support::ensure_e2e_assets() {
        eprintln!("跳过：ffmpeg 不可用，e2e 资产无法生成");
        return;
    }
    let asset = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    let n = app.add_files(vec![asset.clone()]);
    assert_eq!(n, 1);
    assert_eq!(app.queue.jobs.len(), 1);
    let id = app.queue.jobs[0].id;
    wait_probe(&mut app, id); // v0.5.0——probe 异步，须等回填
    let job = &app.queue.jobs[0];
    assert!(job.duration_us > 0, "probe 填充时长");
    // hsbs.mkv 文件名无 3D 关键词、无元数据——走内容启发或 None
    assert!(app.probes.contains_key(&job.id), "probe 结果入缓存");
    assert!(app.selected.is_some(), "自动选中首个");
}

#[test]
fn add_files_skips_non_video() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    let n = app.add_files(vec![PathBuf::from("/tmp/fake.txt")]);
    assert_eq!(n, 0);
    assert!(app.queue.jobs.is_empty());
}

#[test]
fn status_summary_text() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "zh".into();
    assert!(app.status_summary().contains("就绪"));
    // 英文模式
    app.settings.language = "en".into();
    assert!(app.status_summary().contains("Ready"));
}

#[test]
fn build_task_composes_spec() {
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let asset = retrovid::test_support::e2e_assets_dir().join("2d.mkv");
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    app.add_files(vec![asset]);
    let id = app.queue.jobs[0].id;
    let task = app.build_task(id).expect("任务构建");
    assert_eq!(task.job_id, id);
    assert_eq!(task.spec.preset.meta.id, "3ds-sbs");
    assert!(task.spec.output.to_string_lossy().ends_with(".mkv"), "3ds-sbs 输出为 mkv（v0.7.1 stereo 元数据载体）: {}", task.spec.output.display());
}

#[test]
fn test10s_defaults_seek_to_61_percent() {
    // 用户需求：主窗口"试转10s"默认起点=片长 61%（跳过片头非代表性内容）
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let asset = retrovid::test_support::e2e_assets_dir().join("2d.mkv");
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.default_preset = "3ds-sbs".into();
    app.add_files(vec![asset]);
    let id = app.queue.jobs[0].id;
    wait_probe(&mut app, id);
    let duration = app.probes.get(&id).expect("probe").duration_secs;
    assert!(duration > 1.0, "资源有时长");
    // 试转模式：seek=61% 钳制在 [0, duration-demo-1]
    if let Some(j) = app.queue.get_mut(id) {
        j.demo_secs = Some(10);
    }
    let task = app.build_task(id).expect("任务构建");
    let seek = task.spec.seek_secs.expect("试转必须有起点");
    let expect = (duration * 0.61).clamp(0.0, (duration - 11.0).max(0.0));
    assert!((seek - expect).abs() < 0.01, "seek={seek} 期望={expect} (duration={duration})");
    // 完整转换：无 seek（从头）
    if let Some(j) = app.queue.get_mut(id) {
        j.demo_secs = None;
    }
    let task2 = app.build_task(id).expect("任务构建");
    assert!(task2.spec.seek_secs.is_none(), "完整转换从头开始");
}

#[test]
fn job_lifecycle_via_events() {
    // 不真跑 ffmpeg，直接验证事件处理逻辑——用队列 API 模拟
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.queue.add(PathBuf::from("/fake/a.mkv"), "3ds-2d");
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.status = JobStatus::Queued;
    }
    assert_eq!(app.queue.active_count(), 1);
    app.remove_job(id);
    assert!(app.queue.jobs.is_empty());
}

#[test]
fn utility_functions() {
    assert!(is_video_file(std::path::Path::new("/a.mkv")));
    assert_eq!(human_size(0), "0 B");
    assert_eq!(human_duration(0.0), "00:00");
}

#[test]
fn subtitle_drop_routes_to_selected_job() {
    // 修复验证：拖入字幕文件 → 挂到选中视频的外挂字幕源
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    // v0.5.1：pending 挂载前做存在性检查——测试必须用真实文件
    let srt = std::env::temp_dir().join(format!("rv-test-sub-{}.srt", std::process::id()));
    std::fs::write(&srt, "1\n00:00:01,000 --> 00:00:02,000\n测试\n").unwrap();
    // 无视频时拖字幕 → pending
    app.add_files_with_subtitle_routing(vec![srt.clone()]);
    assert!(!app.pending_subtitles.is_empty(), "空队列字幕应 pending");
    // 入队视频 → pending 字幕自动挂载（v1.0.12：资产自生成——此前 exists 包裹
    // 的断言在无资产机器上整体静默失效）
    if retrovid::test_support::ensure_e2e_assets() {
        let video = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
        app.add_files_with_subtitle_routing(vec![video]);
        let job = app.queue.jobs.last().expect("有任务");
        assert!(matches!(job.subtitles.source, retrovid::subtitles::SubtitleSource::External(_)), "字幕应挂载到第一个入队视频");
    }
}

#[test]
fn subtitle_drop_with_existing_queue() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let video = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
    app.add_files(vec![video]);
    let id = app.queue.jobs[0].id;
    app.selected = Some(id);
    // 有选中任务时拖字幕 → 直接挂载
    app.add_files_with_subtitle_routing(vec![PathBuf::from("/tmp/movie.zh.srt")]);
    let job = app.queue.get(id).expect("任务在");
    match &job.subtitles.source {
        retrovid::subtitles::SubtitleSource::External(p) => {
            assert!(p.to_string_lossy().contains("movie.zh.srt"), "外挂路径正确");
        }
        other => panic!("应为外挂字幕: {other:?}"),
    }
    // 视频不被误判为字幕
    assert!(retrovid::app::is_subtitle_file(std::path::Path::new("a.srt")));
    assert!(retrovid::app::is_subtitle_file(std::path::Path::new("b.ASS")));
    assert!(!retrovid::app::is_subtitle_file(std::path::Path::new("c.mkv")));
}

/// 回归#7：拖入第二个字幕不应挤掉第一个
#[test]
fn multiple_subtitle_drops_dont_clobber() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let video = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
    // 场景1：队列只有一个视频，批量拖入两个字幕——第一个挂视频，第二个进 pending 而不是覆盖
    app.add_files(vec![video.clone()]);
    app.add_files_with_subtitle_routing(vec![PathBuf::from("/tmp/a.srt"), PathBuf::from("/tmp/b.srt")]);
    let job = &app.queue.jobs[0];
    match &job.subtitles.source {
        retrovid::subtitles::SubtitleSource::External(p) => {
            assert!(p.to_string_lossy().contains("a.srt"), "第一个挂任务: {p:?}");
        }
        other => panic!("应为外挂: {other:?}"),
    }
    assert_eq!(app.pending_subtitles.len(), 1, "第二个进 pending 不丢失");
    assert!(app.pending_subtitles[0].to_string_lossy().contains("b.srt"));
}

/// 文件名匹配：movie.srt 挂 movie.mkv 而不是选中任务
#[test]
fn subtitle_filename_matching() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let video = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
    app.add_files(vec![video.clone()]);
    // 文件名匹配 hsbs.mkv 的字幕
    app.add_files_with_subtitle_routing(vec![PathBuf::from("/tmp/hsbs.srt")]);
    let job = &app.queue.jobs[0];
    assert!(matches!(job.subtitles.source, retrovid::subtitles::SubtitleSource::External(_)), "stem 匹配挂载");
}

/// 语言标记字幕挂载回归锁（2026-12-16 审计实证修复）——修复前 stem 精确
/// 匹配对 `Movie.chs.srt` 类语言标记字幕永不命中（stem 含 .chs 尾巴），
/// 批量场景落"首个无字幕任务"分支=错挂级联（Ep04.chs 挂到 Ep03 头上一类）。
/// 正确语义：视频 stem 是字幕 stem 的点分前缀即命中，最长前缀优先
#[test]
fn language_tagged_subtitle_matches_video() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    // 三集连排——Ep02 有字幕 Ep01/03 无（错位陷阱：错逻辑会把 Ep02 的字幕挂 Ep01）
    let dir = std::env::temp_dir().join(format!("retrovid-submatch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for ep in ["Ep01", "Ep02", "Ep03"] {
        std::fs::write(dir.join(format!("{ep}.mkv")), b"x").unwrap();
    }
    app.add_files(vec![
        dir.join("Ep01.mkv"), dir.join("Ep02.mkv"), dir.join("Ep03.mkv"),
    ]);
    // 语言标记字幕——必须挂 Ep02 不是 Ep01
    app.add_files_with_subtitle_routing(vec![dir.join("Ep02.chs.srt")]);
    let ep02 = app.queue.jobs.iter().find(|j| j.input.file_stem().unwrap() == "Ep02").unwrap();
    assert!(
        matches!(ep02.subtitles.source, retrovid::subtitles::SubtitleSource::External(_)),
        "语言标记字幕必须挂同名视频 Ep02（而非落到 Ep01）"
    );
    // Ep01/Ep03 不得被染指
    let ep01 = app.queue.jobs.iter().find(|j| j.input.file_stem().unwrap() == "Ep01").unwrap();
    assert!(matches!(ep01.subtitles.source, retrovid::subtitles::SubtitleSource::None), "Ep01 不得误挂");
    // 多段标记 zh-TW 同语义
    let mut app2 = AppState::new();
    app2.add_files(vec![dir.join("Ep01.mkv")]);
    app2.add_files_with_subtitle_routing(vec![dir.join("Ep01.zh-TW.srt")]);
    assert!(matches!(app2.queue.jobs[0].subtitles.source, retrovid::subtitles::SubtitleSource::External(_)), "多段语言标记同须命中");
    // 最长前缀优先——Ep01x.chs 必须挂 Ep01x 不是 Ep01（短前缀误中陷阱）
    std::fs::write(dir.join("Ep01x.mkv"), b"x").unwrap();
    let mut app3 = AppState::new();
    app3.add_files(vec![dir.join("Ep01.mkv"), dir.join("Ep01x.mkv")]);
    app3.add_files_with_subtitle_routing(vec![dir.join("Ep01x.chs.srt")]);
    let ep01x = app3.queue.jobs.iter().find(|j| j.input.file_stem().unwrap() == "Ep01x").unwrap();
    assert!(matches!(ep01x.subtitles.source, retrovid::subtitles::SubtitleSource::External(_)),
        "最长前缀必须胜（Ep01x.chs→Ep01x）");
    let ep01_in3 = app3.queue.jobs.iter().find(|j| j.input.file_stem().unwrap() == "Ep01").unwrap();
    assert!(matches!(ep01_in3.subtitles.source, retrovid::subtitles::SubtitleSource::None), "短前缀不得抢挂");
    let _ = std::fs::remove_dir_all(&dir);
}

/// pending 队列 FIFO：多个 pending 字幕按序挂到后续入队视频
#[test]
fn pending_queue_fifo_distribution() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    // 空队列连拖两个字幕——都进 pending
    // （历史上此处仅以资产存在性作门，资产本身从未被使用——门已移除，
    //   本测试不依赖 ffmpeg/资产，恒跑）
    app.add_files_with_subtitle_routing(vec![PathBuf::from("/tmp/first.srt")]);
    app.add_files_with_subtitle_routing(vec![PathBuf::from("/tmp/second.srt")]);
    assert_eq!(app.pending_subtitles.len(), 2, "两个字幕都保留");
    assert!(app.pending_subtitles[0].to_string_lossy().contains("first.srt"), "FIFO 顺序");
    assert!(app.pending_subtitles[1].to_string_lossy().contains("second.srt"));
}
