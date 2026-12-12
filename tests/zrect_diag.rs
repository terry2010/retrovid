//! 表单对齐回归（v0.6.2）——详情面板所有下拉左缘/右缘必须像素级对齐。
//! 防止 egui 0.38 布局语义陷阱回潮：
//! - allocate_ui/scope 按"内容实际使用"空间回填，固定列必须用 allocate_exact_size+手绘
//! - ComboBox width 是 min_width，长文本撑宽需 truncate+预算余量吸收
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::queue::Job;
use retrovid::ui;
use std::path::PathBuf;

fn mk_app() -> AppState {
    retrovid::test_support::isolate_config();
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
fn detail_form_rows_aligned() {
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
    assert!(combos.len() >= 5, "输出/输入3D/输出3D/字幕/烧录五个下拉——probe 缺失时音轨可不渲染");
    let rects: Vec<_> = combos.iter().filter_map(|n| n.accesskit_node().data().bounds()).collect();

    // 分行：整行下拉 vs 3D 行两个半宽
    let full_rows: Vec<_> = rects.iter().filter(|r| r.width() > 150.0).collect();
    let half_row: Vec<_> = rects.iter().filter(|r| r.width() <= 150.0).collect();
    assert!(full_rows.len() >= 3, "至少三个整行下拉，实得 {}", full_rows.len());
    assert_eq!(half_row.len(), 2, "3D 行应有恰好两个半宽下拉");

    // ① 行首左缘一致（±0.5px）——整行+3D 第一个；3D 第二下拉不在行首豁免
    let left0 = rects[0].x0;
    for r in &full_rows {
        assert!((r.x0 - left0).abs() < 0.5, "整行下拉左缘 {} 偏离基准 {left0}", r.x0);
    }
    assert!((half_row[0].x0 - left0).abs() < 0.5, "3D 首下拉左缘 {} 偏离基准 {left0}", half_row[0].x0);

    // ② 整行右缘一致（±0.5px）
    let right0 = full_rows[0].x1;
    for r in &full_rows {
        assert!((r.x1 - right0).abs() < 0.5, "整行下拉右缘 {} 偏离基准 {right0}", r.x1);
    }

    // ③ 3D 第二下拉右缘贴齐整行（±1px——min_width 语义余量）
    let second_right = half_row[1].x1;
    assert!((second_right - right0).abs() < 1.0, "3D 第二下拉右缘 {second_right} 偏离整行基准 {right0}");
}
