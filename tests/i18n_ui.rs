//! 三语切换端到端测试——UI 真实渲染三语验证
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::ui;
use std::path::PathBuf;

fn app_with_job(lang: &str) -> AppState {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = lang.into();
    let id = app.queue.add(PathBuf::from("/tmp/demo.mkv"), "3ds-sbs");
    app.probes.insert(id, retrovid::ffmpeg::probe::ProbeResult {
        duration_secs: 120.0,
        width: 1920, height: 1080, fps: 24.0,
        video_codec: "h264".into(),
video_pix_fmt: "yuv420p".into(),
video_profile: "High".into(),
        audio_streams: vec![],
        subtitle_streams: vec![],
        size_bytes: 1_000_000,
        format_name: "matroska".into(),
        stereo_mode: None,
        rotation: 0,
        interlaced: false,
    });
    app.selected = Some(id);
    app
}

fn fonts<State>(h: &mut Harness<'_, State>) {
    let ctx = h.ctx.clone();
    retrovid::ui::install_cjk_fonts(&ctx);
}

fn harness_for(app: AppState) -> Harness<'static, AppState> {
    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(
            |ui: &mut egui::Ui, app: &mut AppState| {
                let mut td = None;
                ui::show(ui, app, &mut td);
            },
            app,
        );
    fonts(&mut h);
    h.set_size(egui::vec2(1100.0, 800.0));
    h
}

#[test]
fn english_ui_renders() {
    let mut h = harness_for(app_with_job("en"));
    h.run_steps(3);
    assert!(h.get_all_by_label_contains("Conversion Queue").count() > 0, "英文队列标题");
    assert!(h.get_all_by_label_contains("Start Conversion").count() > 0, "英文按钮");
    assert!(h.get_all_by_label_contains("Details").count() > 0, "英文详情");
}

#[test]
fn chinese_ui_renders() {
    let mut h = harness_for(app_with_job("zh"));
    h.run_steps(3);
    assert!(h.get_all_by_label_contains("转换队列").count() > 0, "中文队列标题");
    assert!(h.get_all_by_label_contains("开始转换").count() > 0, "中文按钮");
    assert!(h.get_all_by_label_contains("详情").count() > 0, "中文详情");
}

#[test]
fn japanese_ui_renders() {
    let mut h = harness_for(app_with_job("ja"));
    h.run_steps(3);
    assert!(h.get_all_by_label_contains("変換キュー").count() > 0, "日文队列标题");
    assert!(h.get_all_by_label_contains("変換開始").count() > 0, "日文按钮");
    assert!(h.get_all_by_label_contains("詳細").count() > 0, "日文详情");
}

#[test]
fn language_switch_via_settings_segmented() {
    // v0.4.3 #1：顶部语言按钮已删——语言切换在设置弹窗 segmented 控件
    let mut h = harness_for(app_with_job("en"));
    h.run_steps(2);
    // 打开设置
    {
        let btn = h.get_all_by_label_contains("Settings").find(|n| {
            n.accesskit_node().role() == egui::accesskit::Role::Button
        });
        if let Some(btn) = btn {
            btn.click();
        }
    }
    h.run_steps(3);
    assert!(h.state().show_settings, "设置弹窗打开");
    // 点中文段
    let clicked = {
        let node = h.get_all_by_label_contains("中文").find(|n| {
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
    assert!(clicked, "中文语言段可点");
    h.run_steps(2);
    assert_eq!(h.state().settings.language, "zh", "设置弹窗切语言生效");
}


#[test]
fn detail_panel_trilingual_strings() {
    for (lang, detail_label, convert_label) in [
        ("en", "Details", "Full Conversion"),
        ("zh", "详情", "完整转换"),
        ("ja", "詳細", "完全変換"),
    ] {
        let mut h = harness_for(app_with_job(lang));
        h.run_steps(2);
        assert!(h.get_all_by_label_contains(detail_label).count() > 0, "{lang} 详情标题");
        assert!(h.get_all_by_label_contains(convert_label).count() > 0, "{lang} 完整转换按钮");
    }
}

#[test]
fn format_template_substitution_works() {
    // 模板占位符替换在 UI 真实渲染中正确（regression: {quality} 曾未替换）
    use retrovid::i18n::{trf, Lang};
    let s = trf(Lang::En, "Quality: {}   Audio: {} {}", &[&"CRF 16", &"aac", &"128k"]);
    assert_eq!(s, "Quality: CRF 16   Audio: aac 128k");
    let zh = trf(Lang::Zh, "Quality: {}   Audio: {} {}", &[&"CRF 16", &"aac", &"128k"]);
    assert!(zh.contains("CRF 16"), "中文模板也应替换: {zh}");
    assert!(!zh.contains("{quality}"), "不应残留未替换占位符");
}
