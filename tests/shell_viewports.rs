//! 主壳 viewport 宿主代码的执行覆盖——show_viewport_immediate 在 harness 中执行即计入
//! ⚠ 质量分级 C（2026-12-15 审计标注）：本套件是覆盖率脚手架——执行分支产生行覆盖与
//! 崩溃冒烟价值，但**不提供行为回归保护**（断言缺失或近永真）。修改代码后本套件绿
//! 不等于行为正确——回归保护仰赖 e2e/lanserver_it/专用回归锁（见 tests/QUALITY.md）

#[macro_use]
mod common;
use common::*;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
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
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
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
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    // 制造日志条目覆盖状态栏日志分支
    app.logs.push_back("[test] hello".to_string());
    let mut h = make_harness(app);
    h.run_steps(3);
    // 最小断言（v1.0.12 P2）：主壳必须渲染出应用标题
    use egui_kittest::kittest::Queryable;
    assert!(h.query_all_by_label_contains("RetroVid").count() > 0, "主壳未渲染 RetroVid 标题");
}

#[test]
fn queue_with_running_job_full_shell() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    let f = std::path::PathBuf::from("/tmp/demo.mkv");
    app.add_files(vec![f]);
    if let Some(j) = app.queue.jobs.first_mut() {
        j.status = retrovid::queue::JobStatus::Running;
        j.progress = 0.42;
    }
    let mut h = make_harness(app);
    h.run_steps(3);
    // 最小断言（v1.0.12 P2）：运行中任务的队列面板必须渲染
    use egui_kittest::kittest::Queryable;
    assert!(h.query_all_by_label_contains("Conversion Queue").count() > 0, "运行中任务队列面板未渲染");
}

// ——— 自 coverage_boost3.rs 归位 ———


// ——— ui/mod.rs 整壳渲染 ———

#[test]
fn full_app_shell_renders() {
    let Some(app) = app_with_real_job() else { return };
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::show(ui, app, &mut None);
        },
        app
    );
    harness.set_size(egui::vec2(1100.0, 750.0));
    harness.run_steps(4);
    use egui_kittest::kittest::Queryable;
    // 顶栏/队列/Details共存
    assert!(harness.get_all_by_label_contains("RetroVid").count() > 0);
    assert!(harness.get_all_by_label_contains("Conversion Queue").count() > 0);
}



#[test]
fn full_app_shell_with_settings_open() {
    let Some(mut app) = app_with_real_job() else { return };
    app.show_settings = true;
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::show(ui, app, &mut None);
        },
        app
    );
    harness.set_size(egui::vec2(1100.0, 750.0));
    harness.run_steps(4);
    use egui_kittest::kittest::Queryable;
    assert!(harness.get_all_by_label_contains("Output directory").count() > 0, "Settings窗口渲染");
}

// ——— 补迁 ui_interactions.rs ———


#[test]
fn full_app_shell_smoke() {
    let app = app_with_job();
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::topbar::show(ui, app);
            ui::queue_panel::show(ui, app);
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app,
    );
    fonts(&mut harness);
    harness.set_size(egui::vec2(1200.0, 800.0));
    harness.run_steps(3);
    assert_exists!(harness, "RetroVid");
    assert_exists!(harness, "Conversion Queue");
    assert_exists!(harness, "Details");
}
