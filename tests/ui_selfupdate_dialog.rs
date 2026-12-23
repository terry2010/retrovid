//! 自升级弹窗四形态渲染覆盖（v1.2.2 战役）——
//! Prompt/Downloading/Preparing/Failed 全 stage+error 文案矩阵
#[macro_use]
mod common;
use common::*;
use egui_kittest::kittest::Queryable;
use retrovid::app::{AppState, SelfUpdateStage, UpdateState};

fn app_with_update(stage: SelfUpdateStage) -> AppState {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app.update_state = UpdateState::Done(Some(retrovid::updatecheck::UpdateInfo {
        latest: "9.9.9".into(),
        url: Some("https://example.com/dl".into()),
        notes: Some("notes".into()),
        assets: vec![],
        notes_i18n: vec![],
    }));
    app.selfupdate_open = true;
    app.selfupdate_stage = Some(stage);
    app
}

fn dialog_harness(app: AppState) -> egui_kittest::Harness<'static, AppState> {
    let mut h = ui_harness(
        |ui: &mut egui::Ui, app: &mut AppState| {
            retrovid::ui::selfupdate_dialog::ui(ui, app);
        },
        app,
    );
    h.set_size(egui::vec2(700.0, 600.0));
    h
}

#[test]
fn prompt_stage_renders_version_and_actions() {
    let app = app_with_update(SelfUpdateStage::Prompt);
    let mut h = dialog_harness(app);
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("9.9.9").count() > 0, "版本号渲染");
    let has_action = h.query_all_by_label_contains("Update").count()
        + h.query_all_by_label_contains("Later").count();
    assert!(has_action > 0, "问询动作钮渲染");
}

#[test]
fn downloading_stage_progress_variants() {
    // 有总长——进度条定比
    let app = app_with_update(SelfUpdateStage::Downloading {
        downloaded: 500, total: 1000, bps: 100.0, elapsed_secs: 5.0,
    });
    let mut h = dialog_harness(app);
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("Cancel").count() > 0, "取消钮渲染");
    // 零总长——spinner 形态
    let app2 = app_with_update(SelfUpdateStage::Downloading {
        downloaded: 0, total: 0, bps: 0.0, elapsed_secs: 0.0,
    });
    let mut h2 = dialog_harness(app2);
    h2.run_steps(3);
}

#[test]
fn preparing_stage_renders_spinner_text() {
    let app = app_with_update(SelfUpdateStage::Preparing);
    let mut h = dialog_harness(app);
    h.run_steps(3);
    assert!(h.query_all_by_label_contains("Preparing").count() > 0, "准备文案渲染");
}

#[test]
fn failed_stage_error_matrix() {
    use retrovid::selfupdate::SelfUpdateError as E;
    for err in [
        E::NoAsset,
        E::HashMismatch,
        E::Download("network timeout detail".into()),
        E::Cancelled,
    ] {
        let app = app_with_update(SelfUpdateStage::Failed(err));
        let mut h = dialog_harness(app);
        h.run_steps(2);
        assert!(h.query_all_by_label_contains("Update failed").count() > 0, "失败标题渲染");
    }
    // detail 原文附渲验证
    let app = app_with_update(SelfUpdateStage::Failed(E::Download("network timeout detail".into())));
    let mut h = dialog_harness(app);
    h.run_steps(2);
    assert!(h.query_all_by_label_contains("network timeout detail").count() > 0, "detail 原文附渲");
}
