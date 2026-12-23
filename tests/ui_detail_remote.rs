//! 详情面板远程条目专属区覆盖（v1.2.2 战役补刀）——
//! detail.rs 320-325 复制链接点击链+远程来源行渲染
#[macro_use]
mod common;
use egui_kittest::kittest::Queryable;
use retrovid::app::AppState;

fn app_with_remote_job() -> AppState {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app.queue.jobs.clear();
    let entry = retrovid::lanserver::remote::RemoteEntry {
        site: retrovid::lanserver::remote::Site::Bilibili,
        vid: "av99".into(),
        url: "https://www.bilibili.com/video/av99".into(),
        title: "远程样片".into(),
        duration_secs: 600,
        uploader: "UP".into(),
    };
    app.push_online_url(entry);
    app
}

#[test]
fn remote_detail_copy_link_button() {
    let app = app_with_remote_job();
    let id = app.queue.jobs[0].id;
    let mut h = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            retrovid::ui::detail::show(ui, app, &mut td);
        },
        app
    );
    h.set_size(egui::vec2(1000.0, 1150.0));
    h.run_steps(3);
    // 展开输入区——动作行在展开态渲染（在册：折叠感应容器外）
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::unique(("detail_expand", id, "input")), true));
    h.run_steps(3);
    // Copy Link 按钮渲染+可点（点击写剪贴板——harness 无真板不炸即覆盖）
    let copy = h.query_all_by_label_contains("Copy Link").count();
    assert!(copy > 0, "远程条目 Copy Link 按钮渲染: {copy}");
    if let Some(btn) = h.get_all_by_label_contains("Copy Link").next() {
        btn.click();
    }
    h.run_steps(2);
    // URL 截断文本同行渲染证据
    assert!(h.query_all_by_label_contains("bilibili.com").count() > 0, "URL 行渲染");
}
