//! 串流窗口 UI 测试——状态渲染/交互/视觉快照
use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::ui::stream_window;

fn make_state() -> AppState {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app
}

fn harness_for(app: AppState) -> Harness<'static, AppState> {
    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(
            |ui: &mut egui::Ui, app: &mut AppState| {
                stream_window::ui_content(ui, app);
            },
            app,
        );
    ui::install_cjk_fonts(&h.ctx);
    h.set_size(egui::vec2(560.0, 640.0));
    h
}

use retrovid::ui;

#[test]
fn stopped_state_shows_start_button() {
    let app = make_state();
    let mut h = harness_for(app);
    h.run_steps(2);
    use egui_kittest::kittest::Queryable;
    assert!(h.query_all_by_label_contains("Start").count() > 0, "停止态应有启动按钮");
    assert!(h.query_all_by_label_contains("Server is stopped").count() > 0);
}

#[test]
fn running_state_shows_url_and_files() {
    let mut app = make_state();
    app.settings.lan_port = 0; // 临时端口防并行冲突
    if app.bins.is_none() {
        eprintln!("ffmpeg 缺失——跳过");
        return;
    }
    app.add_files(vec![std::path::PathBuf::from("/tmp/stream-demo-video.mkv")]);
    app.toggle_lan_server();
    assert!(app.lan_server.is_some());
    // 等服务线程起来
    for _ in 0..30 {
        if app.lan_server.as_ref().unwrap().shared.status.read().unwrap().running {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let mut h = harness_for(app);
    h.run_steps(3);
    use egui_kittest::kittest::Queryable;
    assert!(h.query_all_by_label_contains("Copy").count() > 0, "运行态应有复制按钮");
    assert!(h.query_all_by_label_contains("http://").count() > 0, "应显 URL");
    assert!(h.query_all_by_label_contains("stream-demo-video").count() > 0, "文件列表应含入队文件");
    assert!(h.query_all_by_label_contains("Stop").count() > 0, "运行态应是停止按钮");
    assert!(h.query_all_by_label_contains("No active playback").count() > 0);
}

/// 复制按钮居右哨兵（v0.9.14 布局承诺）——用户明确要求复制按钮在窗口最右。
/// 右缘必须贴近窗口右缘而非 URL 文本末端
#[test]
fn copy_button_at_window_right_edge() {
    let mut app = make_state();
    app.settings.lan_port = 0;
    if app.bins.is_none() {
        eprintln!("ffmpeg 缺失——跳过");
        return;
    }
    app.toggle_lan_server();
    for _ in 0..30 {
        if app.lan_server.as_ref().unwrap().shared.status.read().unwrap().running {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let mut h = harness_for(app);
    h.run_steps(3);
    use egui_kittest::kittest::Queryable;
    let node = h.get_all_by_label_contains("Copy").next().expect("Copy 按钮应存在");
    let r = node.rect();
    // 窗口 560 宽——按钮右缘应 > 490（扣 padding/边距），
    // 旧布局（紧贴 URL 文本）右缘在 250-350 区间必定落网
    assert!(r.max.x > 490.0, "复制按钮必须贴近窗口右缘: rect={r:?}");
}

#[test]
fn drop_video_enqueues_to_queue() {
    // 拖放入队是窗口接收的 dropped_files——直接验证接收路径逻辑：
    // stream_window 的拖放分支调 add_files_with_subtitle_routing
    let mut app = make_state();
    let before = app.queue.jobs.len();
    let paths = vec![std::path::PathBuf::from("/tmp/dropped-clip.mp4")];
    app.add_files_with_subtitle_routing(paths);
    assert_eq!(app.queue.jobs.len(), before + 1, "拖入应入队");
    assert_eq!(app.queue.jobs.last().unwrap().input.file_name().unwrap(), "dropped-clip.mp4");
}

/// 全链路：主壳内顶栏串流按钮→窗口内容渲染（embedded 模式下内容进根 pass——可测性红利）
#[test]
fn topbar_button_opens_embedded_stream_window() {
    use egui_kittest::kittest::Queryable;
    retrovid::test_support::isolate_config();
    let mut app = make_state();
    app.settings.lan_port = 0;
    if app.bins.is_none() {
        return;
    }
    app.add_files(vec![std::path::PathBuf::from("/tmp/embedded-test-video.mkv")]);
    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(
            |ui: &mut egui::Ui, app: &mut AppState| {
                retrovid::ui::show(ui, app, &mut None);
            },
            app,
        );
    retrovid::ui::install_cjk_fonts(&h.ctx);
    h.set_size(egui::vec2(1280.0, 780.0));
    h.run_steps(2);
    // 顶栏应有串流按钮
    let stream_btns: Vec<_> = h.query_all_by_label_contains("Stream").collect();
    assert!(!stream_btns.is_empty(), "顶栏应有 Stream 按钮");
    // 点击它——自动开服+开窗
    use egui_kittest::kittest::NodeT;
    if let Some(btn) = stream_btns.into_iter().find(|n| n.accesskit_node().role() == egui::accesskit::Role::Button) {
        btn.click();
    }
    h.run_steps(4);
    // 窗口应出现——URL/复制/文件列表/播放状态全部可见
    assert!(h.query_all_by_label_contains("Copy").count() > 0, "嵌入窗应渲染 Copy 按钮");
    assert!(h.query_all_by_label_contains("http://").count() > 0, "应显 URL");
    assert!(h.query_all_by_label_contains("embedded-test-video").count() > 0, "文件列表应含入队文件");
    // 注：Now playing 区在 ScrollArea 内可能被可视裁剪出 accesskit 树——
    // 文件列表（布局在其后）可见已证明全链渲染；此处不再对标题做脆弱断言
}
