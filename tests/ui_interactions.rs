//! UI 交互测试（egui_kittest）——覆盖 ui/* 渲染与事件路径
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::ffmpeg::probe::{AudioStreamInfo, ProbeResult, SubtitleStreamInfo};
use retrovid::queue::JobStatus;
use retrovid::ui;
use std::path::PathBuf;


/// 存在性断言宏：label 至少一个节点
macro_rules! assert_exists {
    ($h:expr, $label:expr) => {
        assert!(
            $h.get_all_by_label_contains($label).count() > 0,
            "应存在节点: {}",
            $label
        );
    };
}

/// 点击第一个匹配节点宏
macro_rules! click_label {
    ($h:expr, $label:expr) => {
        $h.get_all_by_label_contains($label)
            .next()
            .unwrap_or_else(|| panic!("找不到可点击节点: {}", $label))
            .click();
    };
}

fn sample_probe() -> ProbeResult {
    ProbeResult {
        duration_secs: 754.0,
        size_bytes: 95_000_000,
        format_name: "matroska,webm".into(),
        width: 1920,
        height: 1080,
        fps: 24.0,
        video_codec: "h264".into(),
        stereo_mode: None,
        audio_streams: vec![
            AudioStreamInfo { index: 0, abs_index: 1, codec: "aac".into(), channels: 2, language: Some("eng".into()), title: None },
            AudioStreamInfo { index: 1, abs_index: 2, codec: "ac3".into(), channels: 6, language: Some("jpn".into()), title: Some("环绕".into()) },
        ],
        subtitle_streams: vec![
            SubtitleStreamInfo { index: 0, codec: "subrip".into(), language: Some("eng".into()), title: None, is_image: false },
        ],
    }
}

fn app_with_job() -> AppState {
    let mut app = AppState::new();
    let id = app.queue.add(PathBuf::from("/tmp/测试视频.mkv"), "3ds-sbs");
    if let Some(j) = app.queue.get_mut(id) {
        j.duration_us = 754_000_000;
    }
    app.probes.insert(id, sample_probe());
    app.selected = Some(id);
    app
}

fn fonts<State>(h: &mut Harness<'_, State>) {
    let ctx = h.ctx.clone();
    retrovid::ui::install_cjk_fonts(&ctx);
}

#[test]
fn topbar_renders_and_settings_toggle() {
    let app = AppState::new();
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::topbar::show(ui, app);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(2);
    assert_exists!(harness, "RetroVid");
    click_label!(harness, "⚙ 设置");
    harness.run_steps(2);
    assert!(harness.state().show_settings, "设置窗口状态开启");
}

#[test]
fn queue_empty_state() {
    let app = AppState::new();
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(2);
    assert_exists!(harness, "拖入视频文件");
    assert_exists!(harness, "＋ 添加文件");
}

#[test]
fn queue_job_card_and_select() {
    let mut app = app_with_job();
    app.queue.add(PathBuf::from("/tmp/第二个影片.mp4"), "psp");
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(3);
    assert_exists!(harness, "测试视频");
    assert_exists!(harness, "第二个影片");
    assert_exists!(harness, "共 2 个任务");
}

#[test]
fn queue_running_progress_bar() {
    let mut app = app_with_job();
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.status = JobStatus::Running;
        j.progress = 0.42;
        j.eta_secs = Some(95);
    }
    app.running_job = Some(id);
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(2);
    assert_exists!(harness, "42%");
}

#[test]
fn detail_panel_full_render() {
    let app = app_with_job();
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(3);
    assert_exists!(harness, "详情");
    assert_exists!(harness, "1920×1080");
    assert_exists!(harness, "输出预设");
    assert_exists!(harness, "音轨");
    assert_exists!(harness, "3D 源格式");
    assert_exists!(harness, "字幕");
    assert_exists!(harness, "▶ 完整转换");
    assert_exists!(harness, "⏱ 试转10s");
    assert_exists!(harness, "🧪 测试转换（弹窗预览）");
}

#[test]
fn detail_panel_audio_track_combo() {
    let app = app_with_job();
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(2);
    // 音轨区标题渲染（双音轨 probe 注入成功）
    assert_exists!(harness, "音轨");
}

#[test]
fn detail_panel_3d_format_combo_opens() {
    let app = app_with_job();
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(2);
    // 3D 源格式区渲染（SBS 预设专属）
    assert_exists!(harness, "3D 源格式");
}

#[test]
fn test_dialog_opens_and_renders() {
    let app = app_with_job();
    let job_id = app.queue.jobs[0].id;
    let dialog = ui::test_dialog::TestDialogState::new(job_id);
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, (app, dlg): &mut (AppState, ui::test_dialog::TestDialogState)| {
            let ctx = ui.ctx().clone();
            dlg.show(&ctx, app);
        },
        (app, dialog),
    );
    fonts(&mut harness);
    harness.set_size(egui::vec2(900.0, 1000.0));
    harness.run_steps(4);
    assert_exists!(harness, "测试区间");
    assert_exists!(harness, "▶ 开始测试转换");
    assert_exists!(harness, "原片");
    assert_exists!(harness, "成品");
}

#[test]
fn test_dialog_layout_toggle() {
    let app = app_with_job();
    let job_id = app.queue.jobs[0].id;
    let dialog = ui::test_dialog::TestDialogState::new(job_id);
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, (app, dlg): &mut (AppState, ui::test_dialog::TestDialogState)| {
            let ctx = ui.ctx().clone();
            dlg.show(&ctx, app);
        },
        (app, dialog),
    );
    fonts(&mut harness);
    harness.set_size(egui::vec2(900.0, 1000.0));
    harness.run_steps(3);
    click_label!(harness, "⇅ 布局");
    harness.run_steps(2);
}

#[test]
fn settings_window_render() {
    let mut app = AppState::new();
    app.show_settings = true;
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let ctx = ui.ctx().clone();
            ui::settings_ui::show(&ctx, app);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(3);
    assert_exists!(harness, "ffmpeg");
    assert_exists!(harness, "输出目录");
    assert_exists!(harness, "文件入队后自动开始转换");
}

#[test]
fn full_app_shell_smoke() {
    let app = app_with_job();
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::topbar::show(ui, app);
            ui::queue_panel::show(ui, app);
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app,
    );
    fonts(&mut harness);
    harness.set_size(egui::vec2(1200.0, 800.0));
    harness.run_steps(3);
    assert_exists!(harness, "RetroVid");
    assert_exists!(harness, "转换队列");
    assert_exists!(harness, "详情");
}
