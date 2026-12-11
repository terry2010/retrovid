//! AppState 无头状态机测试——UI 逻辑的覆盖核心（§13.0 架构约束的红利）
use retrovid::app::{human_duration, human_size, is_video_file, AppState};
use retrovid::queue::JobStatus;
use std::path::PathBuf;

#[test]
fn appstate_constructs_with_bundled_ffmpeg() {
    let app = AppState::new();
    assert!(app.bins.is_some(), "开发环境必须有 ffmpeg: {:?}", app.bins_error);
    assert!(app.bins.as_ref().unwrap().has_libass, "捆绑版必须有 libass");
}

#[test]
fn add_files_probes_and_detects() {
    // 用 e2e 合成资产（若存在）——否则跳过
    let asset = std::env::temp_dir().join("retrovid-e2e-assets/hsbs.mkv");
    if !asset.exists() {
        eprintln!("跳过：e2e 资产未生成（先跑 cargo test --test e2e）");
        return;
    }
    let mut app = AppState::new();
    let n = app.add_files(vec![asset.clone()]);
    assert_eq!(n, 1);
    assert_eq!(app.queue.jobs.len(), 1);
    let job = &app.queue.jobs[0];
    assert!(job.duration_us > 0, "probe 填充时长");
    // hsbs.mkv 文件名无 3D 关键词、无元数据——走内容启发或 None
    assert!(app.probes.contains_key(&job.id), "probe 结果入缓存");
    assert!(app.selected.is_some(), "自动选中首个");
}

#[test]
fn add_files_skips_non_video() {
    let mut app = AppState::new();
    let n = app.add_files(vec![PathBuf::from("/tmp/fake.txt")]);
    assert_eq!(n, 0);
    assert!(app.queue.jobs.is_empty());
}

#[test]
fn status_summary_text() {
    let app = AppState::new();
    assert!(app.status_summary().contains("就绪"));
}

#[test]
fn build_task_composes_spec() {
    let asset = std::env::temp_dir().join("retrovid-e2e-assets/2d.mkv");
    if !asset.exists() {
        return;
    }
    let mut app = AppState::new();
    app.add_files(vec![asset]);
    let id = app.queue.jobs[0].id;
    let task = app.build_task(id).expect("任务构建");
    assert_eq!(task.job_id, id);
    assert_eq!(task.spec.preset.meta.id, "3ds-sbs");
    assert!(task.spec.output.to_string_lossy().ends_with(".mkv"), "输出为 mkv: {}", task.spec.output.display());
}

#[test]
fn job_lifecycle_via_events() {
    // 不真跑 ffmpeg，直接验证事件处理逻辑——用队列 API 模拟
    let mut app = AppState::new();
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
