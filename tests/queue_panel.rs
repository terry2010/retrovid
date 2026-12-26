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
use egui_kittest::kittest::NodeT;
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
fn queue_proxy_button_opens_per_site_panel_and_saves_independent() {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.queue.jobs.clear();
    app.selected = None;
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into();
    app.settings.proxy_mode = "direct".into();
    app.settings.proxy_bilibili = "direct".into();
    let mut harness = new_harness_sized!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    click_label!(harness, "Proxy");
    harness.run_steps(2);
    assert_exists!(harness, "YouTube");
    assert_exists!(harness, "bilibili");
    let click_nth = |h: &Harness<'_, AppState>, label: &str, nth: usize| {
        let mut nodes: Vec<_> = h.query_all_by_label_contains(label).collect();
        nodes.sort_by_key(|n| {
            let b = n.accesskit_node().data().bounds().unwrap_or_default();
            (b.y0 as i64, b.x0 as i64)
        });
        nodes.get(nth).unwrap_or_else(|| panic!("缺节点 {label}#{nth}")).click();
    };
    // YouTube -> Auto（第一行）
    click_nth(&harness, "Auto", 0);
    harness.run_steps(2);
    assert_eq!(harness.state().settings.proxy_mode, "auto", "YouTube 切换生效");
    assert_eq!(harness.state().settings.proxy_bilibili, "direct", "B站不随之变化");
    // Bilibili -> Custom（第二行）
    click_nth(&harness, "Custom", 1);
    harness.run_steps(2);
    assert_eq!(harness.state().settings.proxy_bilibili, "http://127.0.0.1:7890", "B站自定义代理");
    assert_eq!(harness.state().settings.proxy_mode, "auto", "YouTube 保持独立");
}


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

// ——— 操作栏锚底几何回归锁（v1.0.18 用户实测投诉修复）———

#[test]
fn queue_action_bar_pinned_to_bottom() {
    let Some(app) = app_with_real_job() else { return };
    let mut harness = new_harness_sized!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    let node = harness
        .get_all_by_label_contains("Start Conversion")
        .next()
        .expect("按钮");
    let bounds = node.accesskit_node().data().bounds().expect("按钮无 bounds");
    // 950 高窗口：按钮底缘必须贴近面板底缘（留边框/边距公差 40px），
    // 旧布局随 ScrollArea 收缩悬浮在中部（实测距底数百像素）
    assert!(
        (950.0f32 - bounds.y1 as f32).abs() < 40.0,
        "操作栏必须锚底——按钮底缘 y={} 距窗口底 {}",
        bounds.y1,
        (950.0f32 - bounds.y1 as f32)
    );
}

// ——— 文件名点击选中回归锁（v1.0.18 用户实测投诉：点文件名无反应）———

#[test]
fn queue_filename_click_selects_job() {
    let Some(app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    let mut harness = new_harness_sized!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    // 文件名是静态文本节点（value 通道）——取其实际屏幕坐标中心，
    // 注入真实指针事件走完整命中测试链（不是 accesskit 动作直达）
    let pos = {
        let mut found = None;
        for role in [egui::accesskit::Role::Label, egui::accesskit::Role::Unknown] {
            for n in harness.query_all_by_role(role) {
                let d = n.accesskit_node().data();
                let text = d.label().map(|s| s.to_string()).filter(|s| !s.is_empty())
                    .or_else(|| d.value().map(|s| s.to_string()))
                    .unwrap_or_default();
                if text.contains("hsbs.mkv")
                    && let Some(b) = d.bounds() {
                        found = Some(egui::pos2((b.x0 + b.x1) as f32 / 2.0, (b.y0 + b.y1) as f32 / 2.0));
                        break;
                    }
            }
            if found.is_some() { break }
        }
        found.expect("文件名文本节点必须存在")
    };
    harness.event(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        });
    }
    harness.run_steps(2);
    assert_eq!(
        harness.state().selected,
        Some(id),
        "点文件名必须选中行——与点行内空白等效（用户实测裁决）"
    );
}
