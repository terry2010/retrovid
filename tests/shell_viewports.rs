//! 主壳 viewport 宿主代码的执行覆盖——show_viewport_immediate 在 harness 中执行即计入
use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::ui;

fn make_harness(app: AppState) -> Harness<'static, AppState> {
    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(
            |ui: &mut egui::Ui, app: &mut AppState| {
                ui::show(ui, app, &mut None);
            },
            app,
        );
    ui::install_cjk_fonts(&h.ctx);
    h.set_size(egui::vec2(1280.0, 760.0));
    h
}

#[test]
fn settings_viewport_branch_executes() {
    let mut app = AppState::new();
    app.settings.auto_start = false; // 测试隔离：防持久化配置自动派发干扰
    app.settings.language = "en".into();
    app.show_settings = true; // 直接开启设置窗口分支
    let mut h = make_harness(app);
    h.run_steps(4);
    // viewport 宿主代码已执行；主窗口内容仍应渲染
    use egui_kittest::kittest::Queryable;
    assert!(h.query_all_by_label_contains("Conversion Queue").count() > 0 || h.query_all_by_label_contains("RetroVid").count() > 0);
}

#[test]
fn statusbar_and_log_lines_render() {
    let mut app = AppState::new();
    app.settings.auto_start = false; // 测试隔离：防持久化配置自动派发干扰
    app.settings.language = "en".into();
    // 制造日志条目覆盖状态栏日志分支
    app.logs.push_back("[test] hello".to_string());
    let mut h = make_harness(app);
    h.run_steps(3);
}

#[test]
fn queue_with_running_job_full_shell() {
    let mut app = AppState::new();
    app.settings.auto_start = false; // 测试隔离：防持久化配置自动派发干扰
    app.settings.language = "en".into();
    let f = std::path::PathBuf::from("/tmp/demo.mkv");
    app.add_files(vec![f]);
    if let Some(j) = app.queue.jobs.first_mut() {
        j.status = retrovid::queue::JobStatus::Running;
        j.progress = 0.42;
    }
    let mut h = make_harness(app);
    h.run_steps(3);
}
