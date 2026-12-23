//! theme 渲染助手+queue_panel 远程徽章行覆盖（v1.2.2 战役）
#[macro_use]
mod common;
use common::*;
use egui_kittest::kittest::Queryable;
use retrovid::app::AppState;

#[test]
fn theme_helper_buttons_render() {
    let mut h = ui_harness(
        |ui: &mut egui::Ui, _s: &mut ()| {
            // 英雄全宽钮+危险钮+文字徽章——渲染路径直覆盖
            retrovid::ui::theme::primary_button_full_width(ui, true, "Hero");
            retrovid::ui::theme::primary_button_full_width(ui, false, "HeroOff");
            retrovid::ui::theme::text_badge(ui, "3D");
        },
        (),
    );
    h.set_size(egui::vec2(500.0, 300.0));
    h.run_steps(2);
    assert!(h.query_all_by_label_contains("Hero").count() > 0, "英雄钮渲染");
    // 徽章 text 在 label 内
    assert!(h.query_all_by_label_contains("3D").count() > 0, "徽章渲染");
}

#[test]
fn queue_remote_job_badge_rows() {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app.queue.jobs.clear();
    // 远程条目入队——B站+YouTube 双站点徽章色分支
    for (vid, site) in [("av1", retrovid::lanserver::remote::Site::Bilibili), ("x", retrovid::lanserver::remote::Site::YouTube)] {
        let entry = retrovid::lanserver::remote::RemoteEntry {
            site,
            vid: vid.into(),
            url: format!("https://example.com/{vid}"),
            title: format!("远程片{vid}"),
            duration_secs: 600,
            uploader: "某UP主".into(),
        };
        app.push_online_url(entry);
    }
    let mut h = ui_harness(
        |ui: &mut egui::Ui, app: &mut AppState| {
            retrovid::ui::queue_panel::show(ui, app);
        },
        app,
    );
    h.set_size(egui::vec2(1000.0, 700.0));
    h.run_steps(3);
    // 远程行渲染——时长+UP主组合文本证据（徽章是 painted 不可查询）
    let hits = h.query_all_by_label_contains("远程片").count();
    assert!(hits >= 1, "远程条目行渲染: {hits}");
}
