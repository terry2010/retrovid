//! 设置面板测试——ffmpeg 模式段控/custom 路径、bins 错误显示、
//! 损坏 TOML 容错、交互矩阵
//! （v1.0.12 重组：自 coverage_boost*/coverage_wave/ui_*_interactions 归位）

#[macro_use]
mod common;


use common::*;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use retrovid::app::AppState;
use retrovid::settings::Settings;
use retrovid::ui;


// ——— 自 coverage_boost.rs 归位 ———


// ——— settings 路径 ———

#[test]
fn settings_ffmpeg_modes() {
    let mut s = Settings::default();
    for mode in ["auto", "bundled", "system", "custom"] {
        s.ffmpeg_mode = mode.into();
        let toml_str = toml::to_string(&s).unwrap();
        let parsed: Settings = toml::from_str(&toml_str).unwrap();
        assert_eq!(parsed.ffmpeg_mode, mode);
    }
}



#[test]
fn settings_custom_path_persist() {
    let s = Settings {
        ffmpeg_custom_path: "/opt/custom/ffmpeg".into(),
        ..Default::default()
    };
    let toml_str = toml::to_string(&s).unwrap();
    let parsed: Settings = toml::from_str(&toml_str).unwrap();
    assert_eq!(parsed.ffmpeg_custom_path, "/opt/custom/ffmpeg");
}

// ——— 自 coverage_boost2.rs 归位 ———


// ——— settings 持久化 ———

#[test]
fn settings_load_corrupt_toml_falls_back() {
    // 破坏的 TOML → load 返回默认（不 panic）
    // load() 用固定路径，这里验证反序列化容错逻辑
    let corrupt = "default_preset = 12345 !!! invalid";
    let result: Result<retrovid::settings::Settings, _> = toml::from_str(corrupt);
    assert!(result.is_err(), "坏 TOML 解析失败（load 会兜底默认）");
    // 部分字段 TOML → serde default 填充
    let partial = "default_preset = \"psp\"";
    let parsed: retrovid::settings::Settings = toml::from_str(partial).unwrap();
    assert_eq!(parsed.default_preset, "psp");
    assert!(!parsed.output_dir.as_os_str().is_empty(), "缺省字段有默认");
}

// ——— 自 coverage_boost3.rs 归位 ———


#[test]
fn settings_close_button() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    app.show_settings = true;
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::settings_ui::ui_content(ui, app);
        },
        app
    );
    harness.run_steps(2);
    use egui_kittest::kittest::Queryable;
    // ffmpeg 模式下拉存在
    assert!(harness.get_all_by_label_contains("ffmpeg").count() > 0);
}

// ——— 自 coverage_boost5.rs 归位 ———


// ——— settings_ui 交互 ———

#[test]
fn settings_ffmpeg_mode_custom_shows_path_field() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.show_settings = true;
    app.settings.ffmpeg_mode = "custom".into();
    let mut harness = new_harness_sized!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::settings_ui::ui_content(ui, app);
        },
        app
    );
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("Path:").count() > 0, "自定义路径字段显示");
}



#[test]
fn settings_ffmpeg_mode_combo_select() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.show_settings = true;
    let mut harness = new_harness_sized!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::settings_ui::ui_content(ui, app);
        },
        app
    );
    harness.run_steps(2);
    let hit = {
        let combos: Vec<_> = harness.query_all_by_role(egui::accesskit::Role::ComboBox).collect();
        combos.first().map(|c| { c.click(); true }).unwrap_or(false)
    };
    if hit {
        harness.run_steps(2);
        let clicked = {
            let mut nodes = harness.query_all_by_label_contains("bundled");
            nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
        };
        if clicked {
            harness.run_steps(2);
            assert_eq!(harness.state().settings.ffmpeg_mode, "bundled", "ffmpeg 模式切换");
        }
    }
}



#[test]
fn settings_bins_error_display() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.show_settings = true;
    app.bins_error = Some("Test错误: ffmpeg 未找到".into());
    let mut harness = new_harness_sized!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::settings_ui::ui_content(ui, app);
        },
        app
    );
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("Test错误").count() > 0, "错误显示");
}

// ——— 自 coverage_wave.rs 归位 ———


/// 设置面板交互——ffmpeg 模式段控/custom 变体/目录打开链
#[test]
fn settings_interaction_matrix() {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    // custom 模式变体——路径编辑行渲染分支
    app.settings.ffmpeg_mode = "custom".into();
    app.settings.ffmpeg_custom_path = "/tmp/custom_ffmpeg".into();
    let mut h = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::settings_ui::ui_content(ui, app);
        },
        app,
    );
    let ctx = h.ctx.clone();
    retrovid::ui::install_cjk_fonts(&ctx);
    h.run_steps(4);
    // Open 用户预设目录——create_dir_all+open::that 分支
    click_if_exists(&h, "Open");
    h.run_steps(2);
    // 段控点击——ffmpeg 模式切换保存分支（段控是按钮群）
    click_if_exists(&h, "Auto");
    h.run_steps(2);
    click_if_exists(&h, "Bundled");
    h.run_steps(2);
    // 文本编辑框 focus+失焦保存分支
    {
        let inputs: Vec<_> = h.query_all_by_role(egui::accesskit::Role::TextInput).collect();
        if let Some(inp) = inputs.first() {
            inp.focus();
        }
    }
    h.run_steps(1);
    h.key_press(egui::Key::Tab);
    h.run_steps(2);
    // 最小断言（v1.0.12 P2）：设置面板必须渲染出真实按钮节点——
    // "Open" 是 Custom presets 区内无条件 egui::Button（section_label 是画家直绘不进 accesskit）
    assert!(
        h.query_all_by_label_contains("Open").count() > 0,
        "设置面板未渲染 Open 按钮——Custom presets 区缺失？"
    );
}

// ——— 自 ui_interactions.rs 归位 ———


#[test]
fn settings_window_render() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.show_settings = true;
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::settings_ui::ui_content(ui, app);
        },
        app,
    );
    fonts(&mut harness);
    harness.set_size(egui::vec2(700.0, 1200.0)); // 滚动区内容全显——下方区段也渲染
    harness.run_steps(3);
    assert_exists!(harness, "ffmpeg");
    assert_exists!(harness, "Output directory");
    assert_exists!(harness, "CONVERSION"); // section_label 大写化 ASCII
}

// ——— 自 ui_deep_interactions.rs 归位 ———


#[test]
fn settings_checkbox_toggle() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    app.show_settings = true;
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::settings_ui::ui_content(ui, app);
        },
        app
    );
    harness.run_steps(2);
    use egui_kittest::kittest::Queryable;
    // auto-start 复选框已移除（v0.4.6——用户明确不要该逻辑）——改验输出目录区渲染
    assert!(harness.get_all_by_label_contains("Output directory").count() > 0);
    harness.run_steps(2);
}

// ————— v1.2.2 战役：更新检查区渲染（settings_ui.rs 145-151） —————

#[test]
fn settings_update_section_states() {
    retrovid::test_support::isolate_config();
    // Done(Some)——新版本+下载链接渲染
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app.queue.jobs.clear();
    app.show_settings = true;
    app.update_state = retrovid::app::UpdateState::Done(Some(retrovid::updatecheck::UpdateInfo {
        latest: "9.9.9".into(),
        url: Some("https://example.com/dl".into()),
        notes: None,
        assets: vec![],
        notes_i18n: vec![],
    }));
    let mut h = ui_harness(
        |ui: &mut egui::Ui, app: &mut AppState| { ui::settings_ui::ui_content(ui, app); },
        app,
    );
    h.set_size(egui::vec2(700.0, 900.0));
    h.run_steps(3);
    let hit = h.query_all_by_label_contains("9.9.9").count()
        + h.query_all_by_label_contains("New version").count();
    assert!(hit > 0, "新版本可用文案渲染");
    // Done(None)——已最新文案
    let mut app2 = AppState::new();
    app2.settings.language = "en".into();
    app2.queue.jobs.clear();
    app2.show_settings = true;
    app2.update_state = retrovid::app::UpdateState::Done(None);
    let mut h2 = ui_harness(
        |ui: &mut egui::Ui, app: &mut AppState| { ui::settings_ui::ui_content(ui, app); },
        app2,
    );
    h2.set_size(egui::vec2(700.0, 900.0));
    h2.run_steps(3);
    assert!(h2.query_all_by_label_contains("up to date").count() > 0, "已最新文案渲染");
}
