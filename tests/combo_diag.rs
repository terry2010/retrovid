//! 诊断：input3d 下拉弹层内容枚举
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::queue::Job;
use retrovid::ui;
use std::path::PathBuf;

fn mk_app() -> AppState {
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into();
    let mut job = Job::new(1, PathBuf::from("/tmp/demo.hsbs.mkv"), "3ds-sbs".into());
    job.detected3d = Some(retrovid::input3d::Input3DFormat::SbsHalf);
    let id = job.id;
    app.queue.jobs.push(job);
    app.selected = Some(id);
    app
}

#[test]
fn input3d_dropdown_popup_lists_all_formats() {
    let app = mk_app();
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app,
    );
    harness.run_steps(3);
    let combos: Vec<_> = harness.query_all_by_role(egui::accesskit::Role::ComboBox).collect();
    println!("== combobox count: {}", combos.len());
    assert!(combos.len() >= 2, "需要至少两个下拉");
    // input3d 在 3D 行——音轨下拉之后。逐一点开并枚举出现的 label，打印诊断
    let ncombo = combos.len();
    drop(combos);
    for i in 0..ncombo {
        {
            let combos2: Vec<_> = harness.query_all_by_role(egui::accesskit::Role::ComboBox).collect();
            if i >= combos2.len() { break; }
            combos2[i].click();
        }
        harness.run_steps(2);
        let mut labels: Vec<String> = Vec::new();
        {
            let nodes: Vec<_> = harness.query_all_by_role(egui::accesskit::Role::Button)
                .chain(harness.query_all_by_role(egui::accesskit::Role::Label))
                .collect();
            for n in nodes {
                if let Some(l) = n.accesskit_node().data().label() { labels.push(l.to_string()); }
            }
        }
        println!("== combo[{}] opened — visible labels: {:?}", i, labels);
        harness.key_press(egui::Key::Escape);
        harness.run_steps(2);
    }
}
