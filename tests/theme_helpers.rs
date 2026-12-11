//! theme 设计系统辅助函数的渲染覆盖——每个 helper 都在 harness 里真实渲染
use egui_kittest::Harness;
use retrovid::ui;
use retrovid::ui::theme::*;

fn harness_with(render: impl Fn(&mut egui::Ui) + Send + Sync + 'static) -> Harness<'static, ()> {
    let mut h: Harness<'_, ()> = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(move |ui: &mut egui::Ui, _state: &mut ()| render(ui), ());
    ui::install_cjk_fonts(&harness_ctx(&h));
    h.set_size(egui::vec2(600.0, 500.0));
    h.run_steps(2);
    h
}

fn harness_ctx<T>(h: &Harness<'_, T>) -> egui::Context {
    h.ctx.clone()
}

#[test]
fn theme_install_and_helpers_render() {
    // install 在真实 ctx 上执行（幂等性+两套 style 写入路径）
    let ctx = egui::Context::default();
    install(&ctx);
    install(&ctx);

    let mut h = harness_with(|ui| {
        // 按钮族
        let _ = primary_button(ui, "Primary");
        let _ = primary_button_enabled(ui, true, "Enabled");
        let _ = primary_button_enabled(ui, false, "Disabled");
        let _ = danger_button(ui, "Danger");
        // 文字族
        section_label(ui, "SECTION");
        section_label(ui, "セクション"); // CJK 不大写化分支
        dim_text(ui, "dim");
        info_text(ui, "info");
        ui.label(semibold("semibold-test", 14.0));
        ui.label(icon_text(icons::PLAY, "with icon"));
        // 徽标+分隔线+卡片
        status_badge(ui, "Badge", colors::success());
        hairline(ui);
        card_frame(ui).show(ui, |ui| {
            ui.label("inside card");
        });
    });
    h.run_steps(3);
    // 渲染不 panic 即覆盖达成；顺便验证关键文本存在
    use egui_kittest::kittest::Queryable;
    assert!(h.query_all_by_label_contains("Primary").count() > 0);
    assert!(h.query_all_by_label_contains("Badge").count() > 0);
    assert!(h.query_all_by_label_contains("inside card").count() > 0);
}

#[test]
fn theme_colors_and_metrics_constants() {
    // 常量令牌的使用（编译期+运行时色彩运算分支）
    let _ = colors::accent().gamma_multiply(0.5);
    let _ = colors::surface_hover();
    let _ = colors::text_dim();
    let _ = metrics::FONT_MICRO;
    let _ = metrics::ROUNDING_CARD;
    const {
        assert!(metrics::FONT_HEADING > metrics::FONT_BODY);
        assert!(metrics::FONT_BODY > metrics::FONT_SMALL);
        assert!(metrics::FONT_SMALL > metrics::FONT_MICRO);
    }
}

#[test]
fn icon_text_format() {
    let s = icon_text(icons::SETTINGS, "Settings");
    assert!(s.contains("Settings"));
    assert!(s.len() > "Settings".len());
}

#[test]
fn theme_install_sets_dark_mode() {
    let ctx = egui::Context::default();
    install(&ctx);
    // 强制深色：theme preference 应解析为 Dark
    assert_eq!(ctx.theme(), egui::Theme::Dark);
}
