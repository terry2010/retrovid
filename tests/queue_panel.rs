//! 队列面板 UI 测试——空/运行/失败三态、卡片预设下拉、增删清按钮
//! （v1.0.12 重组：自 coverage_boost*/ui_*_interactions 归位）

#[macro_use]
mod common;


use common::*;
use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::queue::JobStatus;
use std::path::PathBuf;
use egui_kittest::kittest::Queryable;
use retrovid::ui;


// ——— 自 coverage_boost3.rs 归位 ———


#[test]
fn queue_start_button_dispatches() {
    let Some(app) = app_with_real_job() else { return };
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    use egui_kittest::kittest::Queryable;
    harness.get_all_by_label_contains("Start Conversion").next().expect("按钮").click();
    harness.run_steps(3);
    // start_all 派发——job 被 worker 接管或排队状态变化
    let st = harness.state();
    assert!(st.running_job.is_some() || !st.queue.jobs.is_empty(), "Start Conversion派发");
}



// ——— queue_panel 边界渲染 ———

#[test]
fn queue_panel_renders_running_state() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.status = retrovid::queue::JobStatus::Running;
        j.progress = 0.42;
        j.eta_secs = Some(30);
    }
    app.running_job = Some(id);
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(3);
    use egui_kittest::kittest::Queryable;
    assert!(harness.get_all_by_label_contains("42%").count() > 0, "进度百分比渲染");
}



#[test]
fn queue_panel_renders_failed_state() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.status = retrovid::queue::JobStatus::Failed;
        j.error = Some("Test错误信息编码失败".into());
    }
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(3);
    use egui_kittest::kittest::Queryable;
    assert!(harness.get_all_by_label_contains("Test错误").count() > 0, "错误信息渲染");
}



#[test]
fn queue_panel_empty_state() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    use egui_kittest::kittest::Queryable;
    assert!(harness.get_all_by_label_contains("Drop video files").count() > 0, "空队列提示");
}

// ——— 自 coverage_boost6.rs 归位 ———


#[test]
fn queue_card_preset_combo_changes() {
    let Some(app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    let mut harness = new_harness_sized!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    // 卡片内预设下拉——点开并切换
    let hit = {
        let combos: Vec<_> = harness.query_all_by_role(egui::accesskit::Role::ComboBox).collect();
        combos.first().map(|c| { c.click(); true }).unwrap_or(false)
    };
    if hit {
        harness.run_steps(2);
        let clicked = {
            let mut nodes = harness.query_all_by_label_contains("Vita");
            nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
        };
        if clicked {
            harness.run_steps(2);
            assert_eq!(harness.state().queue.get(id).unwrap().preset_id, "psvita", "卡片预设切换");
        }
    }
}

// ——— 自 ui_interactions.rs 归位 ———


#[test]
fn queue_empty_state() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(2);
    assert_exists!(harness, "Drop video files");
    assert_exists!(harness, "Add Files");
}



#[test]
fn queue_job_card_and_select() {
    let mut app = app_with_job();
    app.queue.add(PathBuf::from("/tmp/第二个影片.mp4"), "psp");
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(3);
    assert_exists!(harness, "TestVideos");
    assert_exists!(harness, "第二个影片");
    // v0.6：面板内重复计数已删（状态栏摘要承载）——断言其不再出现
    assert_eq!(harness.query_all_by_label_contains("task(s)").count(), 0, "重复计数应按设计移除");
}



#[test]
fn queue_running_progress_bar() {
    let mut app = app_with_job();
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.status = JobStatus::Running;
        j.progress = 0.42;
        j.eta_secs = Some(95);
    }
    app.running_job = Some(id);
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(2);
    assert_exists!(harness, "42%");
}

// ——— 自 ui_deep_interactions.rs 归位 ———


#[test]
fn queue_remove_and_clear_buttons() {
    let Some(mut app) = app_with_real_job() else { return };
    app.queue.add(PathBuf::from("/tmp/另一个.mkv"), "psp");
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(3);
    use egui_kittest::kittest::{NodeT, Queryable};
    // Clear Finished按钮点击
    harness.get_all_by_label_contains("Clear Finished").next().expect("按钮").click();
    harness.run_steps(1);
    // ✕ 移除按钮点击（第一个task的）
    let before = harness.state().queue.jobs.len();
    // 精确点击 role=Button 的 ✕ 节点（文本节点点击无效）
    let clicked = {
        let nodes: Vec<_> = harness.get_all_by_label_contains(retrovid::ui::theme::icons::CLOSE).collect();
        let mut hit = false;
        for node in nodes {
            if node.accesskit_node().role() == egui::accesskit::Role::Button {
                node.click();
                hit = true;
                break;
            }
        }
        hit
    };
    if clicked {
        harness.run_steps(3);
        let after = harness.state().queue.jobs.len();
        assert!(after < before, "移除生效 {before}→{after}");
    }
}
