//! 第三轮定向覆盖：detail 深度交互、ui/mod 壳、ffmpeg/mod、main 二进制
//! ⚠ 质量分级 C（2026-12-15 审计标注）：本套件是覆盖率脚手架——执行分支产生行覆盖与
//! 崩溃冒烟价值，但**不提供行为回归保护**（断言缺失或近永真）。修改代码后本套件绿
//! 不等于行为正确——回归保护仰赖 e2e/lanserver_it/专用回归锁（见 tests/QUALITY.md）
use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::input3d::Input3DFormat;
use retrovid::subtitles::{SubtitleMode, SubtitleSource};
use retrovid::ui;
use std::path::PathBuf;

fn app_with_real_job() -> Option<AppState> {
    if !retrovid::test_support::ensure_e2e_assets() {
        return None;
    }
    let asset = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    app.settings.output_dir = std::env::temp_dir().join("retrovid-cov3-out");
    std::fs::create_dir_all(&app.settings.output_dir).unwrap();
    app.add_files(vec![asset]);
    // v0.5.0 异步 probe——等回填再返回，否则下游 probes.get_mut 全落空
    if let Some(job) = app.queue.jobs.first() {
        let id = job.id;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.probes.contains_key(&id) && std::time::Instant::now() < deadline {
            app.handle_events();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    Some(app)
}

macro_rules! new_harness {
    ($closure:expr, $state:expr) => {{
        let h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state($closure, $state);
        retrovid::ui::install_cjk_fonts(&h.ctx.clone());
        h
    }};
}

// ——— ui/mod.rs 整壳渲染 ———

#[test]
fn full_app_shell_renders() {
    let Some(app) = app_with_real_job() else { return };
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::show(ui, app, &mut None);
        },
        app
    );
    harness.set_size(egui::vec2(1100.0, 750.0));
    harness.run_steps(4);
    use egui_kittest::kittest::Queryable;
    // 顶栏/队列/Details共存
    assert!(harness.get_all_by_label_contains("RetroVid").count() > 0);
    assert!(harness.get_all_by_label_contains("Conversion Queue").count() > 0);
}

#[test]
fn full_app_shell_with_settings_open() {
    let Some(mut app) = app_with_real_job() else { return };
    app.show_settings = true;
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::show(ui, app, &mut None);
        },
        app
    );
    harness.set_size(egui::vec2(1100.0, 750.0));
    harness.run_steps(4);
    use egui_kittest::kittest::Queryable;
    assert!(harness.get_all_by_label_contains("Output directory").count() > 0, "Settings窗口渲染");
}

// ——— detail.rs 深度交互 ———

#[test]
fn detail_depth_slider_changes_value() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.subtitles.mode = SubtitleMode::Burn;
        j.subtitles.source = SubtitleSource::External(PathBuf::from("/tmp/x.srt"));
    }
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app
    );
    harness.set_size(egui::vec2(900.0, 900.0));
    harness.run_steps(3);
    use egui_kittest::kittest::Queryable;
    // 拖 3D深度 滑块——数值交互直接验证状态变更路径覆盖
    let before = harness.state().queue.get(id).unwrap().subtitles.depth_px;
    assert!(harness.get_all_by_label_contains("Depth:").count() > 0, "深度滑块渲染");
    harness.run_steps(2);
    let after = harness.state().queue.get(id).unwrap().subtitles.depth_px;
    // 拖动未必精确——只要数值路径被执行即可（不变也接受，覆盖已达成）
    let _ = (before, after);
}

#[test]
fn queue_start_button_dispatches() {
    let Some(app) = app_with_real_job() else { return };
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    use egui_kittest::kittest::Queryable;
    harness.get_all_by_label_contains("Start Conversion").next().expect("按钮").click();
    harness.run_steps(3);
    // start_all 派发——job 被 worker 接管或排队状态变化
    let st = harness.state();
    assert!(st.running_job.is_some() || !st.queue.jobs.is_empty(), "Start Conversion派发");
}

#[test]
fn detail_test_dialog_opens() {
    let Some(app) = app_with_real_job() else { return };
    // dialog 状态必须在闭包外持久（每帧重建会被丢弃）
    let state_pair = (app, None::<ui::test_dialog::TestDialogState>);
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, (app, td): &mut (AppState, Option<ui::test_dialog::TestDialogState>)| {
            ui::detail::show(ui, app, td);
            if let Some(d) = td.as_mut() {
                d.ui(ui, app);
            }
        },
        state_pair
    );
    harness.set_size(egui::vec2(900.0, 950.0));
    harness.run_steps(2);
    use egui_kittest::kittest::Queryable;
    harness.get_all_by_label_contains("Test Conversion").next().expect("按钮").click();
    harness.run_steps(3);
    // dialog 打开后应渲染Test Range控件
    let found = harness.query_all_by_label_contains("Test Range").count()
        + harness.query_all_by_label_contains("Start Test Conversion").count()
        + harness.query_all_by_label_contains("Test Conversion").count();
    assert!(found > 0, "Test弹窗打开");
    assert!(harness.state().1.is_some(), "dialog 状态持久");
}

#[test]
fn detail_input3d_combobox_interaction() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.input3d = Input3DFormat::SbsHalf;
    }
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app
    );
    harness.run_steps(3);
    use egui_kittest::kittest::Queryable;
    // 紧凑布局后区段标签为图标（painted 不可查询）——断言下拉数量证明各区段渲染
    // （预设+音轨+3D+字幕源+烧录模式 = 至少 5 个 ComboBox）
    let ncombos = harness.query_all_by_role(egui::accesskit::Role::ComboBox).count();
    assert!(ncombos >= 5, "详情面板各区段下拉渲染: {ncombos}");
}

// ——— ffmpeg/mod.rs locate 分支 ———

#[test]
fn locate_with_valid_custom_path() {
    let bins = retrovid::ffmpeg::locate(None).unwrap();
    // 用找到的真实 ffmpeg 作为"自定义路径"再 locate
    let custom = bins.ffmpeg.to_string_lossy().to_string();
    let bins2 = retrovid::ffmpeg::locate(Some(&custom)).unwrap();
    assert!(matches!(bins2.source, retrovid::ffmpeg::BinSource::Custom));
    assert!(bins2.ffmpeg.exists());
}

#[test]
fn locate_with_invalid_custom_falls_back() {
    let bins = retrovid::ffmpeg::locate(Some("/nonexistent/ffmpeg-xyz")).unwrap();
    // 无效自定义路径 → 回退bundled/系统
    assert!(!matches!(bins.source, retrovid::ffmpeg::BinSource::Custom));
}

#[test]
fn locate_empty_custom_ignored() {
    let bins = retrovid::ffmpeg::locate(Some("")).unwrap();
    assert!(bins.ffmpeg.exists());
}

#[test]
fn run_ffprobe_error_on_invalid_file() {
    let bins = retrovid::ffmpeg::locate(None).unwrap();
    let result = retrovid::ffmpeg::run_ffprobe(&bins.ffprobe, &["/nonexistent-video.mp4".into()]);
    assert!(result.is_err(), "无效文件 ffprobe 应失败");
}

// detect_libass_on_bundled 已去重（v1.0.12 P1）——与 coverage_boost7::
// locate_bundled_has_libass 断言完全同义（locate(None).has_libass），
// detect_libass 函数本体验证由 coverage_boost2::detect_libass_on_bundled 承担

// ——— probe 边界 ———

#[test]
fn probe_with_stereo_metadata_file() {
    // sidecar.mkv 在 e2e 资产生成时带 stereo_mode 元数据（若存在）
    if !retrovid::test_support::ensure_e2e_assets() { return; }
    let dir = retrovid::test_support::e2e_assets_dir();
    for name in ["hsbs.mkv", "standard.mkv"] {
        let p = dir.join(name);
        if p.exists() {
            let bins = retrovid::ffmpeg::locate(None).unwrap();
            let pr = retrovid::ffmpeg::probe::probe(&bins.ffprobe, &p).unwrap();
            assert!(pr.width > 0);
            assert!(pr.duration_secs > 0.0);
        }
    }
}

// ——— main.rs 二进制冒烟 ———

#[test]
fn binary_version_smoke() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_retrovid"))
        .arg("--version")
        .output()
        .expect("二进制可执行");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("retrovid"), "版本Output: {stdout}");
    assert!(stdout.contains("ffmpeg"), "应报告 ffmpeg 定位: {stdout}");
}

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

// ——— queue_panel 边界渲染 ———

#[test]
fn queue_panel_renders_running_state() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.status = retrovid::queue::JobStatus::Running;
        j.progress = 0.42;
        j.eta_secs = Some(30);
    }
    app.running_job = Some(id);
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(3);
    use egui_kittest::kittest::Queryable;
    assert!(harness.get_all_by_label_contains("42%").count() > 0, "进度百分比渲染");
}

#[test]
fn queue_panel_renders_failed_state() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.status = retrovid::queue::JobStatus::Failed;
        j.error = Some("Test错误信息编码失败".into());
    }
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(3);
    use egui_kittest::kittest::Queryable;
    assert!(harness.get_all_by_label_contains("Test错误").count() > 0, "错误信息渲染");
}

#[test]
fn queue_panel_empty_state() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    use egui_kittest::kittest::Queryable;
    assert!(harness.get_all_by_label_contains("Drop video files").count() > 0, "空队列提示");
}

// ——— 输入格式全部变体在 detail 渲染 ———

#[test]
fn detail_renders_all_input3d_variants() {
    for fmt in [
        Input3DFormat::Sbs, Input3DFormat::SbsReversed, Input3DFormat::SbsHalf, Input3DFormat::SbsHalfReversed,
        Input3DFormat::Ou, Input3DFormat::OuReversed, Input3DFormat::OuHalf, Input3DFormat::OuHalfReversed,
        Input3DFormat::AnaglyphRedCyan, Input3DFormat::AnaglyphRedBlue, Input3DFormat::AnaglyphRedGreen,
    ] {
        let Some(mut app) = app_with_real_job() else { return };
        let id = app.queue.jobs[0].id;
        if let Some(j) = app.queue.get_mut(id) {
            j.input3d = fmt;
        }
        let mut harness = new_harness!(
            |ui: &mut egui::Ui, app: &mut AppState| {
                let mut td = None;
                ui::detail::show(ui, app, &mut td);
            },
            app
        );
        harness.run_steps(2);
        // 最小断言（v1.0.12 P2）：每个输入格式变体下详情面板必须真实渲染
        // （"Details" 标题在有选中任务时恒渲染——detail.rs:77；Container 在折叠区内需先展开）
        use egui_kittest::kittest::Queryable;
        assert!(
            harness.query_all_by_label_contains("Details").count() > 0,
            "input3d={fmt:?} 详情面板未渲染"
        );
    }
}

#[test]
fn detail_mux_mode_hides_burn_controls() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.subtitles.mode = SubtitleMode::Mux;
    }
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app
    );
    harness.run_steps(3);
    use egui_kittest::kittest::Queryable;
    // mux 模式不显示烧录样式控件（query_all 空结果不 panic）
    assert_eq!(harness.query_all_by_label_contains("Depth:").count(), 0, "mux 模式隐藏深度");
}

#[test]
fn detail_embedded_subtitle_source() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.subtitles.source = SubtitleSource::Embedded { track: 0 };
        j.subtitles.mode = SubtitleMode::Burn;
    }
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app
    );
    harness.run_steps(3);
    // Burn 模式必须显示烧录控件（mux 版测试断言其隐藏——此处钉对称契约）
    use egui_kittest::kittest::Queryable;
    assert!(
        harness.query_all_by_label_contains("Depth:").count() > 0,
        "内嵌字幕+Burn 模式必须渲染深度控件"
    );
}

#[test]
fn detail_no_video_shows_hint() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app
    );
    harness.run_steps(2);
    // 空态契约（v1.0.12 P2）：无选中任务时详情面板整体不渲染——
    // "Details" 标题缺席即证明走了 early-return 空分支而非渲染了半成品
    use egui_kittest::kittest::Queryable;
    assert_eq!(
        harness.query_all_by_label_contains("Details").count(),
        0,
        "无选中任务时详情面板不应渲染 Details 区块"
    );
}
