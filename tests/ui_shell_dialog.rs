//! ui/mod.rs 壳层测试转换浮窗管理链覆盖（v1.2.2 战役——276-289 区）：
//! ui::show 全装渲染+test_dialog Some 态的浮动窗创建/关闭语义
#[macro_use]
mod common;
use common::*;
use egui_kittest::kittest::Queryable;
use retrovid::app::AppState;
use retrovid::ui::test_dialog::TestDialogState;

type ShellPair = (AppState, Option<TestDialogState>);

#[test]
fn shell_renders_test_dialog_floating_window() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    let pair: ShellPair = (app, Some(TestDialogState::new(id)));
    let mut h = new_harness!(
        |ui: &mut egui::Ui, (app, td): &mut ShellPair| {
            retrovid::ui::show(ui, app, td);
        },
        pair
    );
    h.set_size(egui::vec2(1280.0, 900.0));
    h.run_steps(4);
    // 浮窗渲染证据——Test Conversion 窗标题/控件出现（floating_window 管理链执行）
    let hits = h.query_all_by_label_contains("Test Conversion").count()
        + h.query_all_by_label_contains("Test Range").count()
        + h.query_all_by_label_contains("Start").count();
    assert!(hits > 0, "浮窗内容渲染——ui::show 窗口管理链覆盖");
    // 状态持久——drop 语义未触发
    assert!(h.state().1.is_some(), "dialog 存留");
}

#[test]
fn shell_dialog_close_by_job_removal() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    let pair: ShellPair = (app, Some(TestDialogState::new(id)));
    let mut h = new_harness!(
        |ui: &mut egui::Ui, (app, td): &mut ShellPair| {
            retrovid::ui::show(ui, app, td);
        },
        pair
    );
    h.set_size(egui::vec2(1280.0, 900.0));
    h.run_steps(3);
    // 移除 job——dialog.ui 返回 false 触发 close 链（276-289 收尾覆盖）
    h.state_mut().0.queue.jobs.clear();
    h.run_steps(3);
    assert!(h.state().1.is_none(), "job 消失 dialog 自动关闭释放");
}
