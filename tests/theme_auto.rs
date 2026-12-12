//! v0.7 主题跟随系统——Auto 解析/watcher/设置交互的 harness 验证
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use retrovid::app::AppState;
use retrovid::ui::theme::{install_theme, sync_system_theme, ThemeMode};

#[test]
fn theme_parse_and_as_str_roundtrip() {
    assert_eq!(ThemeMode::parse("auto"), ThemeMode::Auto);
    assert_eq!(ThemeMode::parse("dark"), ThemeMode::Dark);
    assert_eq!(ThemeMode::parse("light"), ThemeMode::Light);
    assert_eq!(ThemeMode::parse(""), ThemeMode::Dark); // 未知回退深色
    assert_eq!(ThemeMode::Auto.as_str(), "auto");
    assert_eq!(ThemeMode::Dark.as_str(), "dark");
    assert_eq!(ThemeMode::Light.as_str(), "light");
}

#[test]
fn auto_resolves_to_dark_when_system_unknown() {
    // harness 中 system_theme 通常 None——Auto 必须确定性回退 Dark（不 panic/不闪烁）
    let ctx = egui::Context::default();
    assert_eq!(ThemeMode::Auto.resolve(&ctx), ThemeMode::Dark);
    // 显式模式不受系统影响——穿透
    assert_eq!(ThemeMode::Light.resolve(&ctx), ThemeMode::Light);
    assert_eq!(ThemeMode::Dark.resolve(&ctx), ThemeMode::Dark);
}

#[test]
fn watcher_applies_explicit_light_regardless_of_system() {
    // watcher 对显式 light 设置必须安装浅色——验证 install 路径连通
    let ctx = egui::Context::default();
    install_theme(&ctx, ThemeMode::Dark);
    sync_system_theme(&ctx, "light");
    let p = retrovid::ui::theme::palette();
    // 浅色系 bg_deep 亮度远高于深色——用通道和粗判
    let lum = p.bg_deep.r() as u32 + p.bg_deep.g() as u32 + p.bg_deep.b() as u32;
    assert!(lum > 500, "light 主题 bg_deep 应为亮色系, got {lum}");
    // 切回 dark 还原，避免污染同进程其他测试
    sync_system_theme(&ctx, "dark");
    let p2 = retrovid::ui::theme::palette();
    let lum2 = p2.bg_deep.r() as u32 + p2.bg_deep.g() as u32 + p2.bg_deep.b() as u32;
    assert!(lum2 < 200, "dark 主题 bg_deep 应为暗色系, got {lum2}");
}

#[test]
fn settings_ui_shows_three_theme_options_and_auto_persists() {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(
            |ui: &mut egui::Ui, app: &mut AppState| {
                retrovid::ui::settings_ui::ui_content(ui, app);
            },
            app,
        );
    retrovid::ui::install_cjk_fonts(&h.ctx);
    h.set_size(egui::vec2(520.0, 720.0));
    h.run_steps(3);
    // 三选项全部存在
    assert!(h.query_all_by_label_contains("Auto").count() > 0, "Auto 选项缺失");
    assert!(h.query_all_by_label_contains("Dark").count() > 0, "Dark 选项缺失");
    assert!(h.query_all_by_label_contains("Light").count() > 0, "Light 选项缺失");
}

#[test]
fn settings_theme_click_auto_writes_auto_to_settings() {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.theme = "dark".into();
    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(
            |ui: &mut egui::Ui, app: &mut AppState| {
                retrovid::ui::settings_ui::ui_content(ui, app);
            },
            app,
        );
    retrovid::ui::install_cjk_fonts(&h.ctx);
    h.set_size(egui::vec2(520.0, 720.0));
    h.run_steps(3);
    // 点击 Auto 段——主题设置必须落盘为 "auto"（与语言段测试同款模式）
    let clicked = {
        let node = h.get_all_by_label_contains("Auto").find(|n| {
            n.accesskit_node().role() == egui::accesskit::Role::Button
                || n.accesskit_node().role() == egui::accesskit::Role::Label
        });
        if let Some(n) = node {
            n.click();
            true
        } else {
            false
        }
    };
    assert!(clicked, "Auto 主题段可点");
    h.run_steps(3);
    assert_eq!(h.state().settings.theme, "auto", "点击 Auto 后 settings.theme 应为 auto");
    drop(h);
    // 还原全局调色板，防污染
    install_theme(&egui::Context::default(), ThemeMode::Dark);
}
