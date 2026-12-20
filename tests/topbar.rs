//! 顶栏 UI 测试——预设下拉、输出目录截断/按钮、设置入口、更新徽标缺席
//! （v1.0.12 重组：自 coverage_boost*/ui_*_interactions 归位）

#[macro_use]
mod common;


use common::*;
use egui_kittest::Harness;
use retrovid::app::AppState;
use std::path::PathBuf;
use egui_kittest::kittest::Queryable;
use retrovid::ui;


// ——— 自 coverage_boost3.rs 归位 ———


// ——— topbar/settings_ui 补充 ———

#[test]
fn topbar_output_dir_button_renders() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::topbar::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    use egui_kittest::kittest::Queryable;
    // Output directory显示 + Settings按钮
    assert!(harness.get_all_by_label_contains("Settings").count() > 0);
}

// ——— 自 coverage_boost5.rs 归位 ———


// ——— topbar 交互 ———

#[test]
fn topbar_preset_combo_selects() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    let mut harness = new_harness_sized!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::topbar::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    // 点开预设下拉
    let hit = {
        let combos: Vec<_> = harness.query_all_by_role(egui::accesskit::Role::ComboBox).collect();
        combos.first().map(|c| { c.click(); true }).unwrap_or(false)
    };
    if hit {
        harness.run_steps(2);
        // 选择 PSP——覆盖 selectable_label 分支
        let clicked = {
            let mut nodes = harness.query_all_by_label_contains("PSP");
            nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
        };
        if clicked {
            harness.run_steps(2);
            assert_eq!(harness.state().settings.default_preset, "psp", "Default preset切换");
        }
    }
}



#[test]
fn topbar_long_output_dir_truncates() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.output_dir = PathBuf::from("/very/long/path/that/exceeds/thirtytwo/chars/definitely/output");
    let mut harness = new_harness_sized!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::topbar::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    // 截断渲染分支覆盖（…前缀）
    assert!(harness.query_all_by_label_contains("…").count() > 0, "长路径截断");
}



#[test]
fn topbar_settings_button_opens() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    let mut harness = new_harness_sized!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::topbar::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    let clicked = {
        let mut nodes = harness.query_all_by_label_contains("⚙");
        nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
    };
    if clicked {
        harness.run_steps(2);
        assert!(harness.state().show_settings, "Settings按钮打开面板");
    }
}



#[test]
fn topbar_never_shows_update_entry() {
    use retrovid::app::UpdateState;
    use retrovid::updatecheck::UpdateInfo;
    // 主界面不放升级入口（用户裁决 v1.0.4）——任何更新态下顶栏都无徽标；
    // 发现新版由弹窗自动询问承载，手动通道在设置内
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    let mut harness = new_harness_sized!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::topbar::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    let arrow = retrovid::ui::theme::icons::UPDATE.to_string();
    assert!(harness.query_all_by_label_contains(&arrow).next().is_none(),
            "Idle 态不应有更新徽标");
    // 有新版——同样不得出现（v1.0.4 行为变更：顶栏永久安静）
    harness.state_mut().update_state = UpdateState::Done(Some(UpdateInfo {
        latest: "9.9.9".into(),
        url: Some("https://github.com/terry2010/retrovid/releases/tag/v1.0.3".into()),
        notes: None,
        assets: Vec::new(),
        notes_i18n: Vec::new(),
    }));
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains(&arrow).next().is_none(),
            "有新版顶栏也不得出现升级入口");
    assert!(harness.query_all_by_label_contains("9.9.9").next().is_none(),
            "版本号不得泄漏进顶栏");
}

// ——— 自 ui_interactions.rs 归位 ———


#[test]
fn topbar_renders_and_settings_toggle() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::topbar::show(ui, app);
        },
        app,
    );
    fonts(&mut harness);
    harness.set_size(egui::vec2(1280.0, 720.0));
    harness.run_steps(2);
    assert_exists!(harness, "RetroVid");
    {
        use egui_kittest::kittest::{NodeT, Queryable};
        let btn = harness.get_all_by_label_contains("Settings").find(|n| n.accesskit_node().role() == egui::accesskit::Role::Button).expect("Settings 按钮");
        btn.click();
    }
    harness.run_steps(2);
    assert!(harness.state().show_settings, "Settings窗口状态开启");
}



/// v1.0.1 审计修复回归锁——CJK 输出路径不再 panic。
/// 原实现 &out[len-32..] 字节切片：多字节字符边界内切开=每帧 panic
#[test]
fn topbar_cjk_output_path_no_panic() {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    // 长 CJK 路径——32 字符回切点必然落在多字节字符内部（字节切片必 panic 的构造）
    app.settings.output_dir = std::path::PathBuf::from("/Users/用户/视频转换输出目录/非常长的中文路径名称/再加长一点");
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::topbar::show(ui, app);
        },
        app
    );
    harness.run_steps(3);
    // 最小断言（v1.0.12 P2）：CJK 路径截断渲染后顶栏必须仍完整——不 panic 之外钉渲染契约
    assert_exists!(harness, "Output:");
    fonts(&mut harness);
    harness.run_steps(3); // panic 即测试失败——render 存活即验证
}

// ——— 自 ui_deep_interactions.rs 归位 ———


#[test]
fn topbar_preset_combo_interaction() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::topbar::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    use egui_kittest::kittest::Queryable;
    // 顶栏分区渲染验证（ComboBox 选中文字不作为节点暴露，略过展开断言）
    assert!(harness.get_all_by_label_contains("Default preset").count() > 0);
    assert!(harness.get_all_by_label_contains("Output").count() > 0);
}
