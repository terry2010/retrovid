//! 测试弹窗远程片源预览状态机（v1.2.2 用户实证 bug 根修回归锁）：
//! 页面 URL 裸喂 ffmpeg 永世"加载中"——修复后链=后台 yt-dlp 解析→
//! CDN 直链+反爬头开管/失败显形。桩 yt-dlp 双模态（成功/failme 失败），
//! 独立测试目标=进程级 env 隔离（OnceLock 纪律在册）。

use retrovid::app::AppState;
use retrovid::lanserver::remote::{RemoteEntry, Site};
use retrovid::queue::JobQueue;
use retrovid::ui::test_dialog::TestDialogState;

static ENV_ONCE: std::sync::OnceLock<()> = std::sync::OnceLock::new();

fn stub_ytdlp() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("retrovid-tdr-stub");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("yt-dlp-stub");
    // 双模态：URL 含 failme → 非零退出（解析失败链）；否则出直链 JSON
    let script = r#"#!/bin/bash
case "$*" in
  *failme*) echo "ERROR: stub unavailable" >&2; exit 1 ;;
esac
echo '{"id":"x","title":"远程片","duration":300.0,"uploader":"u","channel":"c","formats":[{"url":"http://127.0.0.1:19999/v.mp4","width":1280,"height":720,"vcodec":"avc1.4d","acodec":"none","fps":30.0,"abr":0.0,"tbr":500.0,"protocol":"https"},{"url":"http://127.0.0.1:19999/a.m4a","height":0,"vcodec":"none","acodec":"mp4a","fps":0.0,"abr":96.0,"tbr":96.0,"protocol":"https"}]}'
"#;
    std::fs::write(&p, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    p
}

fn env_setup() {
    let stub = stub_ytdlp();
    ENV_ONCE.get_or_init(|| unsafe { std::env::set_var("RETROVID_YTDLP_PATH", &stub) });
}

fn fresh_app() -> AppState {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.queue = JobQueue::new();
    app.settings.online_pushes.clear();
    app.settings.update_skip_version.clear();
    app
}

fn remote_job(url: &str) -> RemoteEntry {
    RemoteEntry {
        site: Site::Bilibili,
        vid: "BV1test".into(),
        url: url.into(),
        title: "测试远程片".into(),
        duration_secs: 300,
        uploader: "u".into(),
    }
}

/// 状态机驱动——解析线程异步,轮询至就绪/错误/超时
fn drive_until(td: &mut TestDialogState, app: &AppState, job: &retrovid::queue::Job, timeout_ms: u64) {
    let start = std::time::Instant::now();
    loop {
        td.test_poll_remote(app, job);
        if td.test_remote_ready() || td.test_remote_err().is_some() {
            return;
        }
        if start.elapsed().as_millis() as u64 > timeout_ms {
            panic!("解析状态机超时——既未就绪也未报错（永恒加载中=bug 复活）");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn remote_resolve_success_populates_direct_link() {
    env_setup();
    let app = fresh_app();
    let entry = remote_job("https://www.bilibili.com/video/BV1test/");
    let mut q = JobQueue::new();
    let id = q.add_remote(entry, "3ds-sbs", None);
    let job = q.get(id).unwrap().clone();
    let mut td = TestDialogState::new(id);
    drive_until(&mut td, &app, &job, 10_000);
    assert!(td.test_remote_ready(), "解析成功须就绪: err={:?}", td.test_remote_err());
    assert!(td.test_remote_err().is_none(), "成功链不得带错误");
    assert!(td.test_pending_reopen(), "解析到位必须置重建旗——否则第二种永恒加载中");
}

#[test]
fn remote_resolve_failure_surfaces_error_not_eternal_loading() {
    env_setup();
    let app = fresh_app();
    let entry = remote_job("https://www.bilibili.com/video/failme123/");
    let mut q = JobQueue::new();
    let id = q.add_remote(entry, "3ds-sbs", None);
    let job = q.get(id).unwrap().clone();
    let mut td = TestDialogState::new(id);
    drive_until(&mut td, &app, &job, 10_000);
    let err = td.test_remote_err().expect("解析失败必须显形错误——用户不得对着加载中猜");
    assert!(!err.is_empty(), "错误文本非空");
    assert!(!td.test_remote_ready(), "失败链不得就绪");
}

#[test]
fn local_job_never_triggers_remote_resolution() {
    env_setup();
    let app = fresh_app();
    let job = retrovid::queue::Job::new(1, std::path::PathBuf::from("/tmp/local.mkv"), "3ds-sbs".into());
    let mut td = TestDialogState::new(1);
    for _ in 0..5 {
        td.test_poll_remote(&app, &job);
    }
    assert!(!td.test_remote_ready() && td.test_remote_err().is_none(),
        "本地任务绝不进远程解析链——零分叉纪律");
}
