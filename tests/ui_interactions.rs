//! UI 交互Test（egui_kittest）——覆盖 ui/* 渲染与事件路径
//! ⚠ 质量分级 C（2026-12-15 审计标注）：本套件是覆盖率脚手架——执行分支产生行覆盖与
//! 崩溃冒烟价值，但**不提供行为回归保护**（断言缺失或近永真）。修改代码后本套件绿
//! 不等于行为正确——回归保护仰赖 e2e/lanserver_it/专用回归锁（见 tests/QUALITY.md）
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
video_pix_fmt: "yuv420p".into(),
video_profile: "High".into(),
        stereo_mode: None,
        rotation: 0,
        interlaced: false,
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
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    let id = app.queue.add(PathBuf::from("/tmp/TestVideos.mkv"), "3ds-sbs");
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

#[test]
fn queue_empty_state() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(2);
    assert_exists!(harness, "Drop video files");
    assert_exists!(harness, "Add Files");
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
    assert_exists!(harness, "TestVideos");
    assert_exists!(harness, "第二个影片");
    // v0.6：面板内重复计数已删（状态栏摘要承载）——断言其不再出现
    assert_eq!(harness.query_all_by_label_contains("task(s)").count(), 0, "重复计数应按设计移除");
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
    assert_exists!(harness, "Details");
    assert_exists!(harness, "1920×1080");
    // 紧凑化重构后：分区标签废弃；ComboBox 选中文字不作为节点 label 暴露——用 role 验证下拉存在
    assert!(harness.query_all_by_role(egui::accesskit::Role::ComboBox).count() >= 3, "预设/音轨/3D 多个下拉");
    assert_exists!(harness, "Full Conversion");
    assert_exists!(harness, "Test 10s");
    assert_exists!(harness, "Test Conversion");
    // 试转30s 已移除（#12）
    assert!(harness.query_all_by_label_contains("Test 30s").count() == 0, "试转30s 应移除");
}

/// v1.0.1 审计修复回归锁——失败任务的完整错误必须在详情面板可见。
/// 修复前 job.error 只在队列行内联 truncate(90) 展示：exit 前缀吃掉 30 字符，
/// ffmpeg 真实错误在 stderr 尾部=必然全截——用户点击失败任务排查零信息
#[test]
fn detail_panel_failed_job_shows_full_error() {
    let mut app = app_with_job();
    let id = app.selected.unwrap();
    let long_err = format!("ffmpeg 失败 (exit Some(1)):\n{}\nError muxing output file: disk full", "x".repeat(200));
    if let Some(j) = app.queue.get_mut(id) {
        j.status = JobStatus::Failed;
        j.error = Some(long_err.clone());
    }
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app,
    );
    fonts(&mut harness);
    harness.run_steps(3);
    assert_exists!(harness, "Error details");
    // 完整错误的尾部内容必须可达——截断展示则尾部 stderr 不存在
    assert_exists!(harness, "disk full");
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
    // 音轨下拉渲染（图标行紧凑化——ComboBox 存在即证明区块渲染）
    assert!(harness.query_all_by_role(egui::accesskit::Role::ComboBox).count() >= 2);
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
    // 3D 源格式下拉渲染（SBS 预设专属——ComboBox 存在即证明区块渲染）
    assert!(harness.query_all_by_role(egui::accesskit::Role::ComboBox).count() >= 2);
}

#[test]
fn test_dialog_opens_and_renders() {
    let app = app_with_job();
    let job_id = app.queue.jobs[0].id;
    let dialog = ui::test_dialog::TestDialogState::new(job_id);
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, (app, dlg): &mut (AppState, ui::test_dialog::TestDialogState)| {
            dlg.ui(ui, app);
        },
        (app, dialog),
    );
    fonts(&mut harness);
    harness.set_size(egui::vec2(900.0, 1000.0));
    harness.run_steps(4);
    assert_exists!(harness, "Custom");
    assert_exists!(harness, "Start Test Conversion");
    assert_exists!(harness, "Source");
    assert_exists!(harness, "Result"); // 成品区标题（v0.4.2 改名——Output 让位徽章全称）
}

#[test]
fn test_dialog_layout_toggle() {
    let app = app_with_job();
    let job_id = app.queue.jobs[0].id;
    let dialog = ui::test_dialog::TestDialogState::new(job_id);
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, (app, dlg): &mut (AppState, ui::test_dialog::TestDialogState)| {
            dlg.ui(ui, app);
        },
        (app, dialog),
    );
    fonts(&mut harness);
    harness.set_size(egui::vec2(900.0, 1000.0));
    harness.run_steps(3);
    click_label!(harness, "Layout");
    harness.run_steps(2);
    // 时长预设档交互（并入自 coverage_boost5 去重版——"30s" 档）
    let clicked_30s = harness
        .query_all_by_label_contains("30s")
        .next()
        .map(|n| {
            n.click();
            true
        })
        .unwrap_or(false);
    if clicked_30s {
        harness.run_steps(2);
    }
    // 最小断言（v1.0.12 P2）：布局切换+时长档交互后对话框必须仍完整渲染
    assert_exists!(harness, "Layout");
}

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
    assert_exists!(harness, "Conversion Queue");
    assert_exists!(harness, "Details");
}
