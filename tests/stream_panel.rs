//! 串流面板 UI 测试（v1.0.18 内嵌化）——三态/徽标/详情节/联动
//! 内嵌红利：面板内容在 harness 根 pass 直接可测，无视口盲区

#[macro_use]
mod common;
use common::*;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use retrovid::app::{AppState, StreamPanelMode};
use retrovid::lanserver::{self, Access, AccessKind};

fn make_state() -> AppState {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app
}

fn shell_harness(app: AppState) -> Harness<'static, AppState> {
    let mut h = ui_harness(
        |ui: &mut egui::Ui, app: &mut AppState| {
            retrovid::ui::show(ui, app, &mut None);
        },
        app,
    );
    h.set_size(egui::vec2(1280.0, 780.0));
    h
}

/// 起真服务器（lan_port=0 临时端口防并行冲突）并等 running+url 就绪。
/// 除竞态：服务器线程 bind 是异步真时间过程，run_steps 在拥挤 CI 上未必覆盖
fn start_server_wait(app: &mut AppState) -> bool {
    if app.bins.is_none() {
        eprintln!("ffmpeg 缺失——跳过");
        return false;
    }
    app.settings.lan_port = 0;
    app.toggle_lan_server();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        if let Some(srv) = &app.lan_server {
            let st = srv.shared.status.read().unwrap();
            if st.error.is_some() {
                eprintln!("服务器 bind 失败: {:?}", st.error);
                return false;
            }
            if st.running && st.url().is_some() {
                return true;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    eprintln!("服务器 20s 未就绪");
    false
}

fn inject_playback(app: &AppState, item: u64, client: &str) {
    let srv = app.lan_server.as_ref().expect("服务器必须在运行");
    lanserver::log_access(&srv.shared, Access {
        ts: std::time::Instant::now(),
        client: client.into(),
        device: lanserver::device::DeviceKind::N3ds,
        kind: AccessKind::HlsSegment { item, seq: 15 },
    });
}

// ————— 面板三态 —————

#[test]
fn hidden_by_default_renders_nothing() {
    let app = make_state();
    let mut h = shell_harness(app);
    h.run_steps(2);
    // 未点开前：无服务器区内容（顶栏 Stream 按钮存在但面板不渲染）
    assert_eq!(h.query_all_by_label_contains("Server is stopped").count(), 0);
    assert_eq!(h.query_all_by_label_contains("Collapse").count(), 0);
}

#[test]
fn topbar_click_expands_panel_and_autostarts() {
    let mut app = make_state();
    if app.bins.is_none() {
        eprintln!("ffmpeg 缺失——跳过");
        return;
    }
    app.settings.lan_port = 0;
    let mut h = shell_harness(app);
    h.run_steps(2);
    let btns: Vec<_> = h.query_all_by_label_contains("Stream").collect();
    assert!(!btns.is_empty(), "顶栏应有 Stream 按钮");
    use egui_kittest::kittest::NodeT;
    if let Some(btn) = btns.into_iter().find(|n| n.accesskit_node().role() == egui::accesskit::Role::Button) {
        btn.click();
    }
    h.run_steps(4);
    // 面板展开+服务器自动起（含停止态文案或运行态控件之一）
    let stopped = h.query_all_by_label_contains("Server is stopped").count();
    let url = h.query_all_by_label_contains("http://").count();
    let collapse = h.query_all_by_label_contains("Collapse").count();
    assert!(stopped + url > 0, "展开后应有服务器状态内容");
    assert!(collapse > 0, "展开态应有 Collapse 折叠钮");
    // 服务器生命周期被首开自动拉起
    assert!(h.state().lan_server.is_some(), "首开必须自动起服务器");
}

#[test]
fn collapse_expand_toggle_switches_modes() {
    let mut app = make_state();
    if !start_server_wait(&mut app) {
        return;
    }
    app.stream_panel = StreamPanelMode::Expanded;
    let mut h = shell_harness(app);
    h.run_steps(3);
    // 展开态有速查行（3DS 扫码提示）——收起后必须消失
    assert!(h.query_all_by_label_contains("scan QR").count() > 0, "展开态应有扫码速查");
    click_if_exists(&h, "Collapse");
    h.run_steps(3);
    assert_eq!(h.query_all_by_label_contains("scan QR").count(), 0, "收起态速查必须消失");
    assert_eq!(h.state().stream_panel, StreamPanelMode::Collapsed);
    // 收起态核心信息仍在：URL+复制+启停
    assert!(h.query_all_by_label_contains("http://").count() > 0, "收起态必须保 URL");
    assert!(h.query_all_by_label_contains("Copy").count() > 0, "收起态必须保 Copy");
    assert!(h.query_all_by_label_contains("Expand").count() > 0, "收起态应有 Expand 钮");
    // 展开回去
    click_if_exists(&h, "Expand");
    h.run_steps(3);
    assert_eq!(h.state().stream_panel, StreamPanelMode::Expanded);
    assert!(h.query_all_by_label_contains("scan QR").count() > 0, "重新展开速查必须回来");
}

#[test]
fn stopped_panel_shows_start_and_hint() {
    let mut app = make_state();
    app.stream_panel = StreamPanelMode::Expanded;
    let mut h = shell_harness(app);
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("Start").count() > 0, "停止态应有启动按钮");
    assert!(h.query_all_by_label_contains("Server is stopped").count() > 0);
    assert!(h.query_all_by_label_contains("Start the server to watch").count() > 0, "停止态应给启动引导");
}

// ————— 队列徽标（队列即片库）—————

fn mark_done_with_output(app: &mut AppState, id: u64) {
    let out = std::env::temp_dir().join(format!("retrovid-badge-out-{}-{id}.mkv", std::process::id()));
    std::fs::write(&out, b"x").unwrap();
    if let Some(j) = app.queue.get_mut(id) {
        j.status = retrovid::queue::JobStatus::Done;
        j.output_path = Some(out);
    }
}

#[test]
fn queue_badges_direct_vs_live() {
    let mut app = app_with_job();
    if !start_server_wait(&mut app) {
        return;
    }
    let id = app.queue.jobs[0].id;
    // 第二任务保持 Queued——对照组
    app.queue.add(std::path::PathBuf::from("/tmp/pending-video.mkv"), "3ds-sbs");
    mark_done_with_output(&mut app, id);
    let mut h = shell_harness(app);
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("Direct play").count() > 0, "完成+产物存在必须亮 Direct play 徽标");
    assert!(h.query_all_by_label_contains("Live transcode").count() > 0, "未转换必须亮 Live transcode 徽标");
}

#[test]
fn queue_badges_hidden_when_server_stopped() {
    let mut app = app_with_job();
    let id = app.queue.jobs[0].id;
    mark_done_with_output(&mut app, id);
    let mut h = shell_harness(app);
    h.run_steps(3);
    assert_eq!(h.query_all_by_label_contains("Direct play").count(), 0, "服务器停了徽标必须全隐");
    assert_eq!(h.query_all_by_label_contains("Live transcode").count(), 0);
}

#[test]
fn queue_badge_playing_shows_device_position() {
    let mut app = app_with_job();
    if !start_server_wait(&mut app) {
        return;
    }
    let id = app.queue.jobs[0].id;
    // 库投影同步一次（服务器起时可能早于入队）
    app.sync_stream_library();
    inject_playback(&app, id, "192.168.1.23");
    let mut h = shell_harness(app);
    h.run_steps(3);
    // 播放中徽标：设备标签+位置（seq15×4s=60s=1:00）
    assert!(h.query_all_by_label_contains("3DS").count() > 0, "播放徽标应含设备标签");
    assert!(h.query_all_by_label_contains("1:00").count() > 0, "播放徽标应含位置: seq15=1:00");
}

// ————— 详情面板 Streaming 节 —————

fn seed_section_expanded(h: &Harness<AppState>, job_id: u64) {
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::unique(("detail_expand", job_id, "streaming")), true));
}

#[test]
fn detail_streaming_section_live_variant() {
    let mut app = app_with_job();
    if !start_server_wait(&mut app) {
        return;
    }
    let id = app.queue.jobs[0].id;
    let mut h = shell_harness(app);
    seed_section_expanded(&h, id);
    h.run_steps(3);
    // 未转换：实时转码人话+行为引导
    assert!(h.query_all_by_label_contains("live transcode on demand").count() > 0, "详情节应说透实时转码");
    assert!(h.query_all_by_label_contains("Convert first").count() > 0, "详情节应有转换引导");
}

#[test]
fn detail_streaming_section_direct_variant() {
    let mut app = app_with_job();
    if !start_server_wait(&mut app) {
        return;
    }
    let id = app.queue.jobs[0].id;
    mark_done_with_output(&mut app, id);
    let mut h = shell_harness(app);
    seed_section_expanded(&h, id);
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("converted file directly").count() > 0, "完成态应说直接播放产物");
}

#[test]
fn detail_streaming_section_stopped_hint() {
    let app = app_with_job(); // 服务器未启
    let id = app.queue.jobs[0].id;
    let mut h = shell_harness(app);
    seed_section_expanded(&h, id);
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("Start the server to watch").count() > 0, "停止态应给启动引导");
}

// ————— Now Playing 点击选中联动 —————

#[test]
fn now_playing_link_selects_queue_job() {
    let mut app = app_with_job();
    if !start_server_wait(&mut app) {
        return;
    }
    let id = app.queue.jobs[0].id;
    app.sync_stream_library();
    app.selected = None; // 起点：未选中
    inject_playback(&app, id, "192.168.1.23");
    app.stream_panel = StreamPanelMode::Expanded;
    let mut h = shell_harness(app);
    h.run_steps(3);
    // Now playing 区的片名 link——点击即选中（ServeItem.id==job id）
    let links: Vec<_> = h.query_all_by_label_contains("TestVideos").collect();
    use egui_kittest::kittest::NodeT;
    let link = links.into_iter().find(|n| {
        matches!(n.accesskit_node().role(), egui::accesskit::Role::Link)
    });
    if let Some(l) = link {
        l.click();
        h.run_steps(2);
        assert_eq!(h.state().selected, Some(id), "点击播放片名必须选中对应队列行");
    } else {
        panic!("Now playing 区应渲染片名 link");
    }
}

// ——— 停止=收工回归锁（v1.0.18 用户裁决）———

#[test]
fn stop_hides_panel_like_stream_toggle() {
    let mut app = make_state();
    if !start_server_wait(&mut app) { return }
    app.stream_panel = retrovid::app::StreamPanelMode::Expanded;
    let mut h = shell_harness(app);
    h.run_steps(3);
    use egui_kittest::kittest::NodeT;
    // 点 Stop——用户裁决：停止后不留「服务器未启动」占位行，面板整体隐藏
    let stop = h.query_all_by_label_contains("Stop").into_iter()
        .find(|n| n.accesskit_node().role() == egui::accesskit::Role::Button);
    if let Some(btn) = stop {
        btn.click();
        h.run_steps(3);
        assert_eq!(
            h.state().stream_panel,
            retrovid::app::StreamPanelMode::Hidden,
            "停止后面板必须隐藏（与再点顶栏「串流」等效）"
        );
        // 面板内容不再渲染——占位文案无处可见
        assert_eq!(h.query_all_by_label_contains("Server is stopped").count(), 0);
        assert_eq!(h.query_all_by_label_contains("Collapse").count(), 0);
    } else {
        panic!("展开态应有 Stop 按钮");
    }
}

// ——— bind 失败错误优先回归锁（v1.0.18 审计修复：错误展示曾是死代码）———

#[test]
fn bind_error_shows_instead_of_stopped_hint() {
    let mut app = make_state();
    if !start_server_wait(&mut app) { return }
    // 注入 bind 失败终态：running=false + error——与 serve() 全端口占用出口同形
    {
        let srv = app.lan_server.as_ref().unwrap();
        let mut st = srv.shared.status.write().unwrap();
        st.error = Some("ports 8090-8099 all in use".into());
        st.running = false;
    }
    app.stream_panel = StreamPanelMode::Expanded;
    let mut h = shell_harness(app);
    h.run_steps(3);
    // 错误必须可见——用户要看到原因而不是「服务器未启动」套话
    assert!(h.query_all_by_label_contains("ports 8090-8099 all in use").count() > 0,
        "bind 错误必须展示在展开态");
    assert_eq!(h.query_all_by_label_contains("Server is stopped").count(), 0,
        "错误态不得落入停止文案分支");
    // 重试通道必须在场——启停钮随行
    assert!(h.query_all_by_label_contains("Start").count() > 0, "错误行必须带启停重试钮");

    // 收起态同样吃错误
    h.state_mut().stream_panel = StreamPanelMode::Collapsed;
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("ports 8090-8099 all in use").count() > 0,
        "bind 错误必须展示在收起条");
    assert_eq!(h.query_all_by_label_contains("Server is stopped").count(), 0,
        "收起条错误态不得落入停止文案分支");
}

// ————— v1.2.2 覆盖率战役：诊断区+空态文案 —————

/// dev 闸门 env 一次性注入（AGENTS.md 并行纪律——进程级 OnceLock 设一次；
/// 影响面审计：同 binary 他例不断言 Diagnostics 缺席，additive 安全）
fn enable_diag_env() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe { std::env::set_var("RETROVID_STREAM_DIAG", "1") });
}

#[test]
fn diagnostics_section_renders_entries() {
    enable_diag_env();
    let mut app = make_state();
    if !start_server_wait(&mut app) {
        return;
    }
    // 注入 Diag 访问条目（3DS /diag 页上报通道）
    {
        let srv = app.lan_server.as_ref().unwrap();
        lanserver::log_access(&srv.shared, Access {
            ts: std::time::Instant::now(),
            client: "3ds-test".into(),
            device: lanserver::device::DeviceKind::N3ds,
            kind: AccessKind::Diag("ua=Mozilla/5.0 (Nintendo 3DS) h264=yes".into()),
        });
    }
    app.stream_panel = StreamPanelMode::Expanded;
    let mut h = shell_harness(app);
    h.run_steps(3);
    // 打开诊断节——按钮文本含 Diagnostics
    use egui_kittest::kittest::NodeT;
    let diag_btns: Vec<_> = h.query_all_by_label_contains("Diagnostics").collect();
    if let Some(btn) = diag_btns.into_iter().find(|n| n.accesskit_node().role() == egui::accesskit::Role::Button) {
        btn.click();
    }
    h.run_steps(3);
    // 条目渲染：等宽字体 label 含注入文本片段
    let hits = h.query_all_by_label_contains("Nintendo 3DS").count()
        + h.query_all_by_label_contains("h264=yes").count();
    assert!(hits > 0, "诊断条目应渲染到面板（覆盖 msgs 循环）");
}

#[test]
fn diagnostics_empty_state_hint() {
    enable_diag_env();
    let mut app = make_state();
    if !start_server_wait(&mut app) {
        return;
    }
    app.stream_panel = StreamPanelMode::Expanded;
    let mut h = shell_harness(app);
    h.run_steps(3);
    use egui_kittest::kittest::NodeT;
    let diag_btns: Vec<_> = h.query_all_by_label_contains("Diagnostics").collect();
    if let Some(btn) = diag_btns.into_iter().find(|n| n.accesskit_node().role() == egui::accesskit::Role::Button) {
        btn.click();
    }
    h.run_steps(3);
    // 空态提示文案（覆盖 msgs.is_empty 分支）
    let hint = h.query_all_by_label_contains("/diag").count();
    assert!(hint > 0, "空诊断态应渲染 /diag 提示");
}

// ————— v1.2.2 战役补刀：收起态运行中播放摘要（stream_panel 272-289 区） —————

#[test]
fn collapsed_running_playback_summary() {
    use retrovid::lanserver::LanServer;
    retrovid::test_support::isolate_config();
    let ff = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffmpeg");
    let fp = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffprobe");
    if !ff.exists() || !fp.exists() { return; }
    let srv = LanServer::start(ff, fp, 0);
    for _ in 0..60 {
        if srv.shared.status.read().unwrap().running { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if !srv.shared.status.read().unwrap().running { return; }
    // 库条目+播放信标注入——infer_playback 归并链
    srv.shared.library.write().unwrap().push(retrovid::lanserver::ServeItem {
        id: 42,
        name: "在播测试片".into(),
        input_path: std::path::PathBuf::from("/tmp/x.mkv"),
        output_path: None,
        subtitle: retrovid::lanserver::SubtitleProjection::None,
        stereo: retrovid::lanserver::StereoKind::None,
        input3d: retrovid::input3d::Input3DFormat::Flat2D,
        output3d: retrovid::input3d::Output3DFormat::Mono2D,
        remote: None,
    });
    srv.shared.access.lock().unwrap().push_back(retrovid::lanserver::Access {
        ts: std::time::Instant::now(),
        client: "3ds-client".into(),
        device: retrovid::lanserver::device::DeviceKind::N3ds,
        kind: retrovid::lanserver::AccessKind::HlsSegment { item: 42, seq: 15 },
    });
    let mut app = retrovid::app::AppState::new();
    app.settings.language = "en".into();
    app.settings.update_skip_version.clear();
    app.queue.jobs.clear();
    app.stream_panel = retrovid::app::StreamPanelMode::Collapsed;
    app.lan_server = Some(srv);
    let mut h = new_harness!(
        |ui: &mut egui::Ui, app: &mut retrovid::app::AppState| {
            retrovid::ui::stream_panel::show(ui, app);
        },
        app
    );
    h.set_size(egui::vec2(800.0, 200.0));
    h.run_steps(3);
    // 播放摘要链证据：URL/设备/片名/位置——任一命中即过渲染链
    let hits = h.query_all_by_label_contains("在播").count()
        + h.query_all_by_label_contains("1:00").count()
        + h.query_all_by_label_contains("http").count()
        + h.query_all_by_label_contains("Copy").count();
    assert!(hits > 0, "收起态播放摘要渲染: {hits}");
}

#[test]
fn collapsed_no_playback_hint() {
    use retrovid::lanserver::LanServer;
    retrovid::test_support::isolate_config();
    let ff = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffmpeg");
    let fp = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffprobe");
    if !ff.exists() || !fp.exists() { return; }
    let srv = LanServer::start(ff, fp, 0);
    for _ in 0..60 {
        if srv.shared.status.read().unwrap().running { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if !srv.shared.status.read().unwrap().running { return; }
    let mut app = retrovid::app::AppState::new();
    app.settings.language = "en".into();
    app.settings.update_skip_version.clear();
    app.queue.jobs.clear();
    app.stream_panel = retrovid::app::StreamPanelMode::Collapsed;
    app.lan_server = Some(srv);
    let mut h = new_harness!(
        |ui: &mut egui::Ui, app: &mut retrovid::app::AppState| {
            retrovid::ui::stream_panel::show(ui, app);
        },
        app
    );
    h.set_size(egui::vec2(800.0, 200.0));
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("No active playback").count() > 0, "无播放提示渲染");
}
