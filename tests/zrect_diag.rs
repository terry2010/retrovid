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

/// 动作区几何回归（v0.9.21 精炼事故）——centered_and_justified 会垂直拉伸英雄按钮
/// 吃光剩余空间（实测 93px），次要动作排被挤出面板底缘整排剪裁消失。
/// 回归锁：英雄按钮高度必须 ≈34（deliberate hero），次要排紧贴其下。
#[test]
fn detail_action_row_not_clipped() {
    let app = mk_app();
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app,
    );
    harness.run_steps(3);
    let buttons: Vec<_> = harness.query_all_by_role(egui::accesskit::Role::Button).collect();
    let rects: Vec<(String, egui::accesskit::Rect)> = buttons.iter().filter_map(|n| {
        let d = n.accesskit_node().data();
        d.bounds().map(|b| (d.label().unwrap_or_default().to_string(), b))
    }).collect();
    let hero = rects.iter().find(|(l, _)| l.contains("Full Conversion")).expect("英雄按钮必须存在");
    let hero_h = hero.1.y1 - hero.1.y0;
    assert!(hero_h < 40.0, "英雄按钮高 {hero_h:.1}px——被 cross_justify 垂直拉伸（应≈34）");
    // 次要动作排：Test Conversion 必须存在且紧贴英雄下方（间隙 <20px）
    let test_btn = rects.iter().find(|(l, _)| l.contains("Test Conversion")).expect("次要排测试转换按钮必须存在");
    let gap = test_btn.1.y0 - hero.1.y1;
    assert!((0.0..20.0).contains(&gap), "次要排与英雄间隙 {gap:.1}px 异常——排被挤走或重叠");
}
