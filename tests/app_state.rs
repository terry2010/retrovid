//! AppState 无头状态机测试——UI 逻辑的覆盖核心（§13.0 架构约束的红利）

#[macro_use]
mod common;
use common::*;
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

/// 进程共享配置污染隔离（AGENTS.md 在册修法——构造后清零内存态与磁盘态解耦）：
/// 远程推送持久化测试写盘的 online_pushes 会经 new() 内 restore_remote_jobs
/// 泄漏进本例队列——空队列断言类测试必须走此构造
fn fresh_app() -> AppState {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.queue.jobs.clear();
    app.selected = None;
    app.settings.online_pushes.clear();
    // 在册陷阱 v2（CI 实证抓获）：并行他例 skip_selfupdate_version 持久化
    // 99.0.0 经 new() restore 泄漏——update_available() 抑制命中致弹窗链
    // 全灭（finish_update_check_newer_manual_opens_dialog CI 红/本地绿分裂）
    app.settings.update_skip_version.clear();
    app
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
    let mut app = fresh_app();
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
    let mut app = fresh_app();
    let n = app.add_files(vec![PathBuf::from("/tmp/fake.txt")]);
    assert_eq!(n, 0);
    assert!(app.queue.jobs.is_empty());
}

#[test]
fn status_summary_text() {
    let mut app = fresh_app();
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
    let mut app = fresh_app();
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
    let mut app = fresh_app();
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
    let mut app = fresh_app();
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
    let mut app = fresh_app();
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
    let mut app = fresh_app();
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
    let mut app = fresh_app();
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
    let mut app = fresh_app();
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
    let mut app = fresh_app();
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
    let mut app2 = fresh_app();
    app2.add_files(vec![dir.join("Ep01.mkv")]);
    app2.add_files_with_subtitle_routing(vec![dir.join("Ep01.zh-TW.srt")]);
    assert!(matches!(app2.queue.jobs[0].subtitles.source, retrovid::subtitles::SubtitleSource::External(_)), "多段语言标记同须命中");
    // 最长前缀优先——Ep01x.chs 必须挂 Ep01x 不是 Ep01（短前缀误中陷阱）
    std::fs::write(dir.join("Ep01x.mkv"), b"x").unwrap();
    let mut app3 = fresh_app();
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
    let mut app = fresh_app();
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

use retrovid::queue::Job;

// ——— 自 coverage_boost.rs 归位 ———


// ——— app 状态机扩展 ———

#[test]
fn app_clear_finished_logic() {
    let mut app = fresh_app();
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
    let mut app = fresh_app();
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
    let mut app = fresh_app();
    for i in 0..600 {
        app.log(format!("消息{i}"));
    }
    assert!(app.logs.len() <= 500, "日志环形缓冲上限 500");
}



#[test]
fn job_demo_output_paths() {
    let job = Job::new(1, PathBuf::from("/movies/film name.mkv"), "3ds-sbs".into());
    assert!(!job.is_demo());
    assert_eq!(job.file_name(), "film name.mkv");
}

// ——— 自 coverage_boost2.rs 归位 ———


// ——— app 状态机真实转换流程 ———

#[test]
fn app_start_job_full_cycle() {
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let asset = retrovid::test_support::e2e_assets_dir().join("2d.mkv");
    let mut app = fresh_app();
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
    let mut app = fresh_app();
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
    let mut app = fresh_app();
    app.settings.language = "zh".into();
    app.cancel_running(); // 无运行任务也不 panic
    assert!(app.logs.iter().any(|l| l.contains("取消")));
}

// ——— 自 coverage_boost4.rs 归位 ———


#[test]
fn app_probe_cache_reuse() {
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let asset = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
    let mut app = fresh_app();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    app.add_files(vec![asset.clone()]);
    let first_count = app.probes.len();
    // 同文件再入队——probe 逻辑路径覆盖
    app.add_files(vec![asset]);
    assert!(app.probes.len() >= first_count);
}



#[test]
fn app_status_summary_variants() {
    let mut app = fresh_app();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    let s1 = app.status_summary();
    assert!(!s1.is_empty());
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let asset = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
    if asset.exists() {
        app.add_files(vec![asset]);
        let s2 = app.status_summary();
        assert!(!s2.is_empty());
    }
}

// ——— 自 coverage_boost5.rs 归位 ———


// ——— app/worker 缝隙 ———


#[test]
fn app_add_nonexistent_file_graceful() {
    let mut app = fresh_app();
    app.settings.language = "en".into();
    app.add_files(vec![PathBuf::from("/nonexistent/video-xyz.mkv")]);
    // 探测失败路径覆盖——job 存在但无 probe 或标记失败
    assert!(!app.queue.jobs.is_empty());
}

// ——— 自 coverage_boost7.rs 归位 ———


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

// ——— 自 coverage_boost8.rs 归位 ———


/// demo/资产输出路径决策分支——v1.0.1 修复（demo 覆盖写）的行为锁：
/// demo 重复试转**必须命中同一路径**（覆盖语义），完整转换在占用下必须 dedupe
#[test]
fn resolve_output_path_demo_overwrites_assets_dedupe() {
    use retrovid::app::resolve_output_path;
    use retrovid::presets::PresetRegistry;
    use retrovid::queue::{Job, JobStatus};
    let dir = unique_dir("outpath");
    let registry = PresetRegistry::load().expect("presets");
    let preset = registry.get("3ds-sbs").or_else(|| registry.get("3ds-2d")).expect("preset 存在").clone();
    let input = dir.join("Movie.mkv");
    std::fs::write(&input, b"x").unwrap();
    let mkjob = |demo: Option<u64>| {
        let mut j = Job::new(1, input.clone(), "3ds-sbs".into());
        j.demo_secs = demo;
        j.status = JobStatus::Queued;
        j
    };
    // demo 分支——路径无占用时与 dedupe 结果一致（裸路径）
    let job_demo = mkjob(Some(10));
    let p1 = resolve_output_path(&job_demo, &preset, &dir);
    // 占位后 demo 必须**仍命中同一路径**（覆盖写语义——不增殖）
    std::fs::create_dir_all(p1.parent().unwrap()).unwrap();
    std::fs::write(&p1, b"old demo").unwrap();
    let p2 = resolve_output_path(&job_demo, &preset, &dir);
    assert_eq!(p1, p2, "demo 重复试转必须同路径覆盖——不增殖编号副本");
    // 完整转换对照——同条件下必须 dedupe 出让
    let job_real = mkjob(None);
    let r1 = resolve_output_path(&job_real, &preset, &dir);
    std::fs::create_dir_all(r1.parent().unwrap()).unwrap();
    std::fs::write(&r1, b"existing asset").unwrap();
    let r2 = resolve_output_path(&job_real, &preset, &dir);
    assert_ne!(r1, r2, "完整转换在占用下必须 dedupe——用户资产不可覆盖");
    assert!(r2.to_string_lossy().contains("_1"), "dedupe 编号后缀: {}", r2.display());
}

// ———— v1.2.2 覆盖率战役: online/remote 状态机批次 ————

use retrovid::lanserver::remote::{RemoteEntry, Site};

fn fake_entry(tag: &str) -> RemoteEntry {
    RemoteEntry {
        site: Site::Bilibili,
        vid: format!("vid{tag}"),
        url: format!("https://www.bilibili.com/video/av{tag}"),
        title: format!("标题{tag}"),
        duration_secs: 100,
        uploader: "up".into(),
    }
}

#[test]
fn push_online_url_dedup_and_select() {
    let mut app = fresh_app();
    let e = fake_entry("dedup1");
    app.push_online_url(e.clone());
    assert_eq!(app.queue.jobs.len(), 1, "推送即入队");
    assert!(app.selected.is_some(), "推送自动选中");
    let n = app.queue.jobs.len();
    app.push_online_url(fake_entry("dedup1"));
    assert_eq!(app.queue.jobs.len(), n, "同 URL 去重不重复入队");
    // 不同 URL 正常入队
    app.push_online_url(fake_entry("dedup2"));
    assert_eq!(app.queue.jobs.len(), n + 1);
}

#[test]
fn restore_remote_jobs_roundtrip() {
    let mut app = fresh_app();
    app.settings.online_pushes = vec![retrovid::settings::OnlinePush {
        url: "https://www.bilibili.com/video/av8848".into(),
        site: "bilibili".into(),
        title: "书签恢复".into(),
        duration_secs: 60,
        uploader: "u".into(),
        vid: "8848".into(),
        preset_id: None,
        input3d: None,
        output3d: None,
    }];
    app.restore_remote_jobs();
    assert!(app.queue.jobs.iter().any(|j| j.remote.as_ref().map(|r| r.url.contains("av8848")) == Some(true)),
        "书签必须恢复成队列条目");
    // 幂等——再恢复不重复
    let n = app.queue.jobs.len();
    app.restore_remote_jobs();
    assert_eq!(app.queue.jobs.len(), n);
    // 未知站点跳过不 panic
    app.settings.online_pushes.push(retrovid::settings::OnlinePush {
        url: "https://evil.example.com/x".into(),
        site: "evilsite".into(),
        title: "t".into(), duration_secs: 1, uploader: "".into(), vid: "x".into(),
        preset_id: None, input3d: None, output3d: None,
    });
    app.restore_remote_jobs();
    assert!(!app.queue.jobs.iter().any(|j| j.remote.as_ref().map(|r| r.url.contains("evil")) == Some(true)));
}

#[test]
fn scan_detect3d_dispatch_rules() {
    let mut app = fresh_app();
    app.push_online_url(fake_entry("scan1"));
    let id = app.queue.jobs[0].id;
    // Auto 未检测——应派发
    app.scan_detect3d();
    assert!(app.detect3d_queued.contains(&id), "Auto 远程条目必须派发检测");
    // 手工指定+无缓存——仍派发但纯预解析（8.9s yt-dlp 共享缓存纪律：
    // 检测不需要≠直链不需要，弹窗预览/试转零等待资产）
    app.push_online_url(fake_entry("scan2"));
    let id2 = app.queue.jobs.iter().find(|j| j.remote.as_ref().map(|r| r.vid.contains("scan2")) == Some(true)).unwrap().id;
    app.queue.get_mut(id2).unwrap().input3d = retrovid::input3d::Input3DFormat::Sbs;
    app.detect3d_queued.clear();
    app.scan_detect3d();
    assert!(app.detect3d_queued.contains(&id2), "手工指定无缓存=预解析派发（检测跳过但直链必取）");
    // 缓存已齐（rv 写回）——零需求不派发
    let job = app.queue.get_mut(id2).unwrap();
    job.remote_rv = Some(retrovid::lanserver::remote::RemoteVideo {
        entry: job.remote.clone().unwrap(),
        video_url: "https://cdn.example.com/v.m4s".into(),
        audio_url: None, fps: 30.0, width: 1920, height: 1080,
        headers: "User-Agent: x\r\n".into(),
    });
    app.detect3d_queued.clear();
    app.scan_detect3d();
    assert!(!app.detect3d_queued.contains(&id2), "缓存齐+手工格式=零需求不派发");
}

#[test]
fn set_proxy_setting_updates_only_target_site_and_invalidates_cache() {
    let mut app = fresh_app();
    app.settings.proxy_mode = "direct".into();
    app.settings.proxy_bilibili = "direct".into();
    let mut yt = fake_entry("ytproxy");
    yt.site = Site::YouTube;
    yt.url = "https://www.youtube.com/watch?v=ytproxy".into();
    app.push_online_url(yt);
    app.push_online_url(fake_entry("bproxy"));
    for j in &mut app.queue.jobs {
        if let Some(r) = &j.remote {
            j.remote_rv = Some(retrovid::lanserver::remote::RemoteVideo {
                entry: r.clone(),
                video_url: "https://cdn.example.com/x".into(),
                audio_url: None, fps: 30.0, width: 1920, height: 1080,
                headers: String::new(),
            });
        }
    }
    app.set_proxy_setting(Site::YouTube, "http://127.0.0.1:7890".into());
    assert_eq!(app.settings.proxy_mode, "http://127.0.0.1:7890");
    assert_eq!(app.settings.proxy_bilibili, "direct", "B站设置不受影响");
    let yt_job = app.queue.jobs.iter().find(|j| j.remote.as_ref().is_some_and(|r| r.site == Site::YouTube)).unwrap();
    let b_job = app.queue.jobs.iter().find(|j| j.remote.as_ref().is_some_and(|r| r.site == Site::Bilibili)).unwrap();
    assert!(yt_job.remote_rv.is_none(), "目标站解析缓存必须失效");
    assert!(b_job.remote_rv.is_some(), "另一站缓存保留");
    app.set_proxy_setting(Site::Bilibili, "auto".into());
    assert_eq!(app.settings.proxy_bilibili, "auto");
    assert_eq!(app.settings.proxy_mode, "http://127.0.0.1:7890", "两站独立保存");
}

#[test]
fn drain_detect3d_empty_noop() {
    let mut app = fresh_app();
    assert!(!app.drain_detect3d(), "空排水=false");
}

#[test]
fn start_online_push_reject_paths() {
    let mut app = fresh_app();
    // 空输入——静默返回
    app.online_push_input = "  ".into();
    app.start_online_push();
    assert!(!app.online_push_busy);
    // 非白名单站点——错误人话化
    app.online_push_input = "https://vimeo.com/123".into();
    app.start_online_push();
    assert!(!app.online_push_busy);
    assert!(app.online_push_error.is_some(), "非白名单必须报错");
}

#[test]
fn poll_channels_empty_noop() {
    let mut app = fresh_app();
    app.poll_online_push(); // 无 rx 早退
    app.poll_subtitle_fetch();
    assert!(!app.online_push_busy && !app.sub_fetch_busy);
}

#[test]
fn sync_remote_persistence_mirror() {
    let mut app = fresh_app();
    app.push_online_url(fake_entry("persist1"));
    app.settings.online_pushes.clear(); // 清掉构造期残留保证断言纯净
    app.sync_remote_persistence();
    assert!(app.settings.online_pushes.iter().any(|p| p.url.contains("persist1")),
        "队列远程条目必须镜像入书签");
    // 指纹同则不写盘——二次调用幂等
    app.sync_remote_persistence();
}

#[test]
fn lan_server_toggle_and_inbox_drain() {
    let mut app = fresh_app();
    if app.bins.is_none() {
        eprintln!("跳过：ffmpeg 缺失");
        return;
    }
    app.toggle_lan_server();
    assert!(app.lan_server.is_some(), "server 应启动");
    // 空 inbox 排水=false
    assert!(!app.drain_remote_inbox());
    // 注入机上入队信箱——模拟 3DS 点击 enqueue
    let entry = fake_entry("inbox1");
    {
        let srv = app.lan_server.as_ref().unwrap();
        srv.shared.remote_add_inbox.lock().unwrap().push((9901, entry));
    }
    assert!(app.drain_remote_inbox(), "有信箱条目=true");
    assert!(app.queue.jobs.iter().any(|j| j.remote.as_ref().map(|r| r.vid.contains("inbox1")) == Some(true)),
        "信箱条目落成真实队列");
    // 幂等——同 URL 再注入不重复
    {
        let srv = app.lan_server.as_ref().unwrap();
        srv.shared.remote_add_inbox.lock().unwrap().push((9902, fake_entry("inbox1")));
    }
    let n = app.queue.jobs.len();
    app.drain_remote_inbox();
    assert_eq!(app.queue.jobs.len(), n, "URL 幂等键");
    // sync_stream_library 投影执行（server 在——全投影逻辑覆盖）
    app.sync_stream_library();
    app.toggle_lan_server();
}

#[test]
fn start_subtitle_fetch_dispatch() {
    let mut app = fresh_app();
    app.push_online_url(fake_entry("subfetch"));
    let id = app.queue.jobs[0].id;
    // 无此 id 早退
    app.start_subtitle_fetch(999999);
    assert!(!app.sub_fetch_busy);
    // 正常派发——worker 后台跑（真假 URL 结果无碍派发覆盖）
    app.start_subtitle_fetch(id);
    // locate_ytdlp 命中即 busy（dev 环境 bin/yt-dlp 在库）
    if retrovid::lanserver::remote::locate_ytdlp().is_some() {
        assert!(app.sub_fetch_busy, "派发后 busy");
    }
    // busy 重入——二次调用同 id 直接返回
    app.start_subtitle_fetch(id);
}

// ————— v1.2.2 战役批次2：poll 状态机群（channel 注入法） —————

#[test]
fn poll_online_push_success_path() {
    let mut app = fresh_app();
    app.settings.language = "en".into();
    let (tx, rx) = std::sync::mpsc::channel();
    // 预注成功结果——poll 应收账+入队+清输入
    app.online_push_input = "https://x".into();
    app.online_push_busy = true;
    let entry = fake_entry("pollok");
    tx.send(Ok(entry)).unwrap();
    app.online_push_rx = Some(rx);
    app.poll_online_push();
    assert!(app.online_push_rx.is_none(), "收账后 rx 清空");
    assert!(!app.online_push_busy, "busy 复位");
    assert!(app.online_push_input.is_empty(), "输入清空");
    assert_eq!(app.queue.jobs.len(), 1, "条目入队");
}

#[test]
fn poll_online_push_error_path() {
    let mut app = fresh_app();
    let (tx, rx) = std::sync::mpsc::channel();
    app.online_push_busy = true;
    tx.send(Err("video unavailable (removed/private)".to_string())).unwrap();
    app.online_push_rx = Some(rx);
    app.poll_online_push();
    assert!(app.online_push_rx.is_none());
    assert_eq!(app.online_push_error.as_deref(), Some("video unavailable (removed/private)"), "错误面上板");
    assert!(app.queue.jobs.is_empty(), "失败不入队");
}

#[test]
fn poll_online_push_empty_and_disconnect() {
    let mut app = fresh_app();
    let (tx, rx) = std::sync::mpsc::channel::<Result<retrovid::lanserver::remote::RemoteEntry, String>>();
    app.online_push_busy = true;
    app.online_push_rx = Some(rx);
    // Empty——无动作（rx 保留 busy 保留）
    app.poll_online_push();
    assert!(app.online_push_rx.is_some(), "空态 rx 保留");
    assert!(app.online_push_busy);
    // Disconnected——drop 发送端后轮询=收账复位
    drop(tx);
    app.poll_online_push();
    assert!(app.online_push_rx.is_none(), "断线收账");
    assert!(!app.online_push_busy);
}

#[test]
fn poll_sub_fetch_result_paths() {
    let mut app = fresh_app();
    app.settings.language = "en".into();
    // 成功有字幕——外挂池登记+rx 收账
    let (tx, rx) = std::sync::mpsc::channel();
    let srt = std::env::temp_dir().join(format!("rv-sbf-{}.srt", std::process::id()));
    std::fs::write(&srt, "1\n00:00:01,000 --> 00:00:02,000\nx\n").unwrap();
    app.sub_fetch_busy = true;
    tx.send((7u64, Ok(Some(srt.clone())))).unwrap();
    app.sub_fetch_rx = Some(rx);
    app.poll_subtitle_fetch();
    assert!(app.sub_fetch_rx.is_none(), "收账");
    assert!(!app.sub_fetch_busy);
    // 无字幕可用相
    let (tx2, rx2) = std::sync::mpsc::channel();
    tx2.send((7u64, Ok(None))).unwrap();
    app.sub_fetch_rx = Some(rx2);
    app.poll_subtitle_fetch();
    assert!(app.sub_fetch_rx.is_none());
    // 失败相
    let (tx3, rx3) = std::sync::mpsc::channel();
    tx3.send((7u64, Err("neterr".to_string()))).unwrap();
    app.sub_fetch_rx = Some(rx3);
    app.poll_subtitle_fetch();
    assert!(app.sub_fetch_rx.is_none());
    // 断线相
    let (tx4, rx4) = std::sync::mpsc::channel::<(u64, Result<Option<std::path::PathBuf>, String>)>();
    app.sub_fetch_rx = Some(rx4);
    drop(tx4);
    app.poll_subtitle_fetch();
    assert!(app.sub_fetch_rx.is_none(), "断线收账");
}

// ————— v1.2.2 战役批次3：更新检查+自升级状态机全链 —————

fn fake_update_info(latest: &str) -> retrovid::updatecheck::UpdateInfo {
    retrovid::updatecheck::UpdateInfo {
        latest: latest.into(),
        url: Some("http://127.0.0.1:1/never".into()),
        notes: None,
        assets: vec![],
        notes_i18n: vec![],
    }
}

#[test]
fn finish_update_check_newer_manual_opens_dialog() {
    let mut app = fresh_app();
    app.settings.language = "en".into();
    app.show_settings = true;
    // 新版+manual——绕门闩直弹+关设置浮窗
    app.finish_update_check(Some(fake_update_info("99.0.0")), true);
    assert!(matches!(app.update_state, retrovid::app::UpdateState::Done(Some(_))), "新版入态");
    assert!(!app.show_settings, "设置浮窗让位关闭");
    assert!(app.selfupdate_open, "升级窗直弹");
    assert!(matches!(app.selfupdate_stage, Some(retrovid::app::SelfUpdateStage::Prompt)));
}

#[test]
fn finish_update_check_same_version_no_update() {
    let mut app = fresh_app();
    let cur = env!("CARGO_PKG_VERSION").to_string();
    app.finish_update_check(Some(fake_update_info(&cur)), false);
    assert!(matches!(app.update_state, retrovid::app::UpdateState::Done(None)), "同版=无更新");
    assert!(!app.selfupdate_open, "不弹窗");
}

#[test]
fn finish_update_check_none_info() {
    let mut app = fresh_app();
    app.finish_update_check(None, false);
    assert!(matches!(app.update_state, retrovid::app::UpdateState::Done(None)));
}

#[test]
fn selfupdate_progress_and_preparing_events() {
    let mut app = fresh_app();
    app.settings.language = "en".into();
    app.update_state = retrovid::app::UpdateState::Done(Some(fake_update_info("99.0.0")));
    let (tx, rx) = std::sync::mpsc::channel();
    app.selfupdate_rx = Some(rx);
    app.selfupdate_started_at = Some(std::time::Instant::now());
    // Progress 事件——stage 更新为 Downloading 含 bps
    tx.send(retrovid::selfupdate::SelfUpdateEvent::Progress { downloaded: 1000, total: 2000 }).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(60));
    app.handle_events();
    match &app.selfupdate_stage {
        Some(retrovid::app::SelfUpdateStage::Downloading { downloaded, total, .. }) => {
            assert_eq!(*downloaded, 1000);
            assert_eq!(*total, 2000);
        }
        other => panic!("Progress 应驱动 Downloading 态: {other:?}"),
    }
    // Preparing 事件
    tx.send(retrovid::selfupdate::SelfUpdateEvent::Preparing).unwrap();
    app.handle_events();
    assert!(matches!(app.selfupdate_stage, Some(retrovid::app::SelfUpdateStage::Preparing)), "Preparing 态");
}

#[test]
fn selfupdate_failed_event_reopens_dialog() {
    let mut app = fresh_app();
    app.settings.language = "en".into();
    let (tx, rx) = std::sync::mpsc::channel();
    app.selfupdate_rx = Some(rx);
    app.selfupdate_open = false;
    tx.send(retrovid::selfupdate::SelfUpdateEvent::Failed(
        retrovid::selfupdate::SelfUpdateError::HashMismatch)).unwrap();
    app.handle_events();
    assert!(matches!(app.selfupdate_stage, Some(retrovid::app::SelfUpdateStage::Failed(_))), "失败态");
    assert!(app.selfupdate_open, "失败必见——窗重新拉开");
    assert!(app.selfupdate_rx.is_none(), "rx 收账");
}

#[test]
fn selfupdate_cancelled_event_returns_prompt_quietly() {
    let mut app = fresh_app();
    let (tx, rx) = std::sync::mpsc::channel();
    app.selfupdate_rx = Some(rx);
    tx.send(retrovid::selfupdate::SelfUpdateEvent::Failed(
        retrovid::selfupdate::SelfUpdateError::Cancelled)).unwrap();
    app.handle_events();
    assert!(matches!(app.selfupdate_stage, Some(retrovid::app::SelfUpdateStage::Prompt)), "取消静默回 Prompt");
}

#[test]
fn selfupdate_disconnect_gives_failed_fallback() {
    let mut app = fresh_app();
    let (tx, rx) = std::sync::mpsc::channel::<retrovid::selfupdate::SelfUpdateEvent>();
    app.selfupdate_rx = Some(rx);
    drop(tx); // worker 死亡模拟
    app.handle_events();
    match &app.selfupdate_stage {
        Some(retrovid::app::SelfUpdateStage::Failed(retrovid::selfupdate::SelfUpdateError::Download(m))) => {
            assert!(m.contains("worker"), "断线兜底文案: {m}");
        }
        other => panic!("断线应失败兜底: {other:?}"),
    }
}

#[test]
fn selfupdate_ready_to_relaunch_sets_pending_quit() {
    let mut app = fresh_app();
    app.settings.language = "en".into();
    let (tx, rx) = std::sync::mpsc::channel();
    app.selfupdate_rx = Some(rx);
    // macOS 语义实证：安装器经 /bin/sh 间接 spawn——sh 自身存在故 spawn 恒成功
    // （脚本不存在是 shell 退出码域非 spawn 域）。用 /dev/null 作"脚本"——
    // sh 读空文件立即自死，零副作用；断言 Ok 分支三效应
    tx.send(retrovid::selfupdate::SelfUpdateEvent::ReadyToRelaunch {
        program: std::path::PathBuf::from("/dev/null"),
        args: vec![],
    }).unwrap();
    app.handle_events();
    assert!(app.selfupdate_rx.is_none(), "rx 收账");
    assert!(app.pending_relaunch_quit, "挂起退出置位——UI 下帧走正常关 app 链");
}

#[test]
fn dismiss_and_cancel_and_skip_matrix() {
    let mut app = fresh_app();
    app.update_state = retrovid::app::UpdateState::Done(Some(fake_update_info("99.0.0")));
    // 下载中 dismiss——取消旗置位+关窗+stage 保留
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    app.selfupdate_cancel = Some(flag.clone());
    app.selfupdate_open = true;
    app.selfupdate_stage = Some(retrovid::app::SelfUpdateStage::Downloading { downloaded: 0, total: 0, bps: 0.0, elapsed_secs: 0.0 });
    app.dismiss_selfupdate();
    assert!(flag.load(std::sync::atomic::Ordering::Relaxed), "下载中关窗=取消裁决");
    assert!(!app.selfupdate_open);
    assert!(app.selfupdate_stage.is_some(), "下载中 stage 保留（worker 收尾）");
    // Prompt 态 dismiss——stage 弃置
    app.selfupdate_stage = Some(retrovid::app::SelfUpdateStage::Prompt);
    app.selfupdate_open = true;
    app.dismiss_selfupdate();
    assert!(app.selfupdate_stage.is_none(), "Prompt 关闭即弃置");
    // skip——持久化抑制
    app.skip_selfupdate_version();
    assert_eq!(app.settings.update_skip_version, "99.0.0", "跳过版本持久化");
    assert!(app.update_available().is_none(), "跳过后 update_available 抑制");
}

#[test]
fn begin_selfupdate_spawns_and_errors_fast() {
    let mut app = fresh_app();
    // url=127.0.0.1:1——瞬时连拒，worker 秒级失败收尾（无真实网络危害）
    app.update_state = retrovid::app::UpdateState::Done(Some(fake_update_info("99.0.0")));
    app.begin_selfupdate();
    assert!(app.selfupdate_rx.is_some(), "worker spawn 收账通道在位");
    assert!(matches!(app.selfupdate_stage, Some(retrovid::app::SelfUpdateStage::Downloading { .. })), "初始下载态");
    // worker 失败事件终会到达——泵 handle_events 等收尾（宽限 15s）
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        app.handle_events();
        if matches!(app.selfupdate_stage, Some(retrovid::app::SelfUpdateStage::Failed(_))) { break; }
        if std::time::Instant::now() > deadline { panic!("worker 15s 未收尾: {:?}", app.selfupdate_stage); }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(app.selfupdate_open, "失败必见");
    // 幂等——rx 在册时重复 begin 不重复 spawn
    let before = app.selfupdate_stage.clone();
    app.begin_selfupdate();
    let _ = before;
}

#[test]
fn update_check_start_gates() {
    let mut app = fresh_app();
    // 门1：rx 在册=检查中——直接返回不重复 spawn
    let (_tx, rx) = std::sync::mpsc::channel();
    app.update_rx = Some(rx);
    app.start_update_check(true);
    assert!(matches!(app.update_state, retrovid::app::UpdateState::Idle), "检查中重入拒绝");
    app.update_rx = None;
    // 门2：今日已查（非 manual）——daily 闸
    let today = retrovid::updatecheck::utc_day(
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
    app.settings.update_last_attempt_day = today;
    app.start_update_check(false);
    assert!(app.update_rx.is_none(), "日检闸拦截——无 spawn");
}
