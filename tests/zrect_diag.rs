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

/// 动作区几何回归——两类事故合一的回归锁：
/// ① centered_and_justified 垂直拉伸英雄按钮吃光剩余空间（93px），次要排挤出面板剪裁
/// ② 第二排左工具按钮+右主角总宽超行宽时 right_to_left 不防重叠（实测重叠 55px），
///    英文长标签是约束情形——Open Folder/Remove 简写即由此而来
/// 布局规格（v0.9.21 用户裁决）：第一排试转动作，第二排工具按钮在左/主角右对齐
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
    let find = |key: &str| rects.iter().find(|(l, _)| l.contains(key)).unwrap_or_else(|| panic!("按钮 {key} 必须存在"));
    let primary = find("Full Conversion");
    let test_conv = find("Test Conversion");
    let test10 = find("Test 10s");
    let open = find("Open Folder");
    let remove = find("Remove");
    // ① 主角不被垂直拉伸（正常按钮 h≈20，被拉伸会 >40）
    let h = primary.1.y1 - primary.1.y0;
    assert!(h < 40.0, "主角按钮高 {h:.1}px——被 cross_justify 垂直拉伸");
    // ② 第一排：两个试转按钮同 y 且相邻
    assert!((test_conv.1.y0 - test10.1.y0).abs() < 2.0, "试转排两按钮应同行");
    // ③ 第二排：工具按钮与主角同 y（±3——主角稍高有纵向偏移）
    assert!((open.1.y0 - primary.1.y0).abs() < 4.0, "工具按钮与主角应同排");
    // ④ 零重叠：主角左缘必须在最右工具按钮右缘之右
    assert!(primary.1.x0 > remove.1.x1, "主角 x0={:.1} 与 Remove x1={:.1} 重叠", primary.1.x0, remove.1.x1);
    assert!(primary.1.x0 > open.1.x1, "主角 x0={:.1} 与 Open x1={:.1} 重叠", primary.1.x0, open.1.x1);
}

/// DEMO 徽章不重叠回归锁（v0.9.21 用户实证事故——徽章与 preset 下拉
/// 第一行撞车被压。修复=挪第二行结构性避让。锁：徽章与下拉必须分行）
#[test]
fn demo_badge_on_separate_row_from_combo() {
    let mut app = mk_app();
    // 排队态+DEMO 标记——事故现场复现条件
    if let Some(j) = app.queue.jobs.get_mut(0) {
        j.demo_secs = Some(10);
    }
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app,
    );
    harness.run_steps(3);
    // dump 全部带 bounds 节点——探明暴露结构
    let nodes: Vec<(String, egui::accesskit::Rect, String)> = harness.query_all_by_role(egui::accesskit::Role::Unknown).chain(harness.query_all_by_role(egui::accesskit::Role::Label)).chain(harness.query_all_by_role(egui::accesskit::Role::ComboBox)).filter_map(|n| {
        let d = n.accesskit_node().data();
        // 静态文本在 egui 0.38 accesskit 走 value 通道（label 全空实证）
        let text = d.label().map(|s| s.to_string()).filter(|s| !s.is_empty())
            .or_else(|| d.value().map(|s| s.to_string()))
            .unwrap_or_default();
        d.bounds().map(|b| (text, b, format!("{:?}", d.role())))
    }).collect();
    eprintln!("NODES:");
    for (l, r, role) in &nodes {
        eprintln!("  {role:?} '{}' x0={:.1} x1={:.1} y0={:.1} y1={:.1}", l.chars().take(30).collect::<String>(), r.x0, r.x1, r.y0, r.y1);
    }
    let demo = nodes.iter().find(|(l, _, _)| l == "DEMO");
    let Some((_, dr, _)) = demo else {
        panic!("DEMO 徽章节点必须暴露");
    };
    // 预设下拉——ComboBox 在 accesskit 的角色
    let combo = nodes.iter().find(|(_, _, role)| role.to_lowercase().contains("combo"));
    let (_, cr, _) = combo.unwrap_or_else(|| panic!("预设下拉节点必须暴露"));
    // 核心断言①抗重叠：徽章右缘必须远在下拉左缘之左（事故=徽章深入下拉区）
    assert!(dr.x1 < cr.x0, "DEMO 徽章 x1={:.1} 侵入下拉 x0={:.1}——重叠事故回潮", dr.x1, cr.x0);
    // ②结构锁定：徽章必须在文件名行之下（第二行——修复的设计形态）
    let filename = nodes.iter().find(|(l, _, _)| l.contains("demo.hsbs"));
    if let Some((_, fr, _)) = filename {
        assert!(dr.y0 >= fr.y1 - 1.0, "DEMO 徽章 y0={:.1} 必须在文件名行 y1={:.1} 之下（第二行设计）", dr.y0, fr.y1);
    }
    eprintln!("DEMO 徽章 x1={:.1} vs 下拉 x0={:.1}——净隙 {:.1}px", dr.x1, cr.x0, cr.x0 - dr.x1);
}

/// xdg-open 静默死根修回归锁（2026-12-15）——linux 无 xdg-open/gio 时
/// Open Folder 必须灰显而非假动作按钮。阴阳双对照：
/// opener 可用+目录非空=可点（阳性对照防"永远 disabled"假修复）；
/// opener 缺失=disabled（灰显链本体）。is_disabled 经 accesskit 树实证
/// （egui 正确设置 Disabled flag——probe 验证）
#[test]
fn open_folder_grays_out_when_opener_missing() {
    // 确定性输出目录——非空（dir_nonempty 前提满足，隔离 opener 单变量）
    let outdir = std::env::temp_dir().join(format!("retrovid-opener-test-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    std::fs::create_dir_all(&outdir).unwrap();
    std::fs::write(outdir.join("placeholder"), b"x").unwrap();

    let render = |app: AppState| {
        let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
            |ui: &mut egui::Ui, app: &mut AppState| {
                let mut td = None;
                ui::detail::show(ui, app, &mut td);
            },
            app,
        );
        harness.run_steps(3);
        let btns: Vec<_> = harness.query_all_by_role(egui::accesskit::Role::Button).collect();
        let open = btns.iter().find(|n| {
            n.accesskit_node().data().label().map(|l| l.contains("Open Folder")).unwrap_or(false)
        }).expect("Open Folder 按钮必须存在");
        open.accesskit_node().data().is_disabled()
    };

    let case = |opener_ok: bool| {
        let mut app = mk_app();
        app.settings.output_dir = outdir.clone();
        app.file_opener_available = opener_ok;
        render(app)
    };
    // 阳性对照：opener 可用+目录非空——必须可点
    assert!(!case(true), "opener 可用+目录非空时按钮必须可点——阳性对照失败=测试测的是空气");
    // 阴性本体：opener 缺失——必须灰显
    assert!(case(false), "opener 缺失时按钮必须 disabled——否则 linux 无 xdg-open 用户点假动作按钮");

    let _ = std::fs::remove_dir_all(&outdir);
}
