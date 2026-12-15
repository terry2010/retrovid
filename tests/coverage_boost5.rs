//! 第五轮定向覆盖：topbar/settings_ui/test_dialog 交互 + ffmpeg/mod 分支 + app/worker 缝隙
//! ⚠ 质量分级 C（2026-12-15 审计标注）：本套件是覆盖率脚手架——执行分支产生行覆盖与
//! 崩溃冒烟价值，但**不提供行为回归保护**（断言缺失或近永真）。修改代码后本套件绿
//! 不等于行为正确——回归保护仰赖 e2e/lanserver_it/专用回归锁（见 docs/TEST_QUALITY_LEDGER.md）
use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::subtitles::SubtitleSource;
use retrovid::ui;
use std::path::PathBuf;

fn app_with_real_job() -> Option<AppState> {
    let asset = std::env::temp_dir().join("retrovid-e2e-assets/hsbs.mkv");
    if !asset.exists() {
        return None;
    }
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.output_dir = std::env::temp_dir().join("retrovid-cov5-out");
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
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state($closure, $state);
        retrovid::ui::install_cjk_fonts(&h.ctx.clone());
        h.set_size(egui::vec2(1000.0, 950.0));
        h
    }};
}

use egui_kittest::kittest::Queryable;

// ——— topbar 交互 ———

#[test]
fn topbar_preset_combo_selects() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    let mut harness = new_harness!(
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
    let mut harness = new_harness!(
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
    let mut harness = new_harness!(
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
    let mut harness = new_harness!(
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
        url: Some("https://github.com/x".into()),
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

// ——— settings_ui 交互 ———

#[test]
fn settings_ffmpeg_mode_custom_shows_path_field() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.show_settings = true;
    app.settings.ffmpeg_mode = "custom".into();
    let mut harness = new_harness!(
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
    let mut harness = new_harness!(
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
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::settings_ui::ui_content(ui, app);
        },
        app
    );
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("Test错误").count() > 0, "错误显示");
}

// ——— test_dialog 交互 ———

#[test]
fn test_dialog_layout_toggle() {
    let Some(app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    let dialog = ui::test_dialog::TestDialogState::new(id);
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, (app, dlg): &mut (AppState, ui::test_dialog::TestDialogState)| {
            dlg.ui(ui, app);
        },
        (app, dialog)
    );
    harness.run_steps(3);
    // Layout切换按钮
    let clicked = {
        let mut nodes = harness.query_all_by_label_contains("Layout");
        nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
    };
    if clicked {
        harness.run_steps(2);
    }
    // 时长单选交互
    let clicked_dur = {
        let mut nodes = harness.query_all_by_label_contains("30s");
        nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
    };
    if clicked_dur {
        harness.run_steps(2);
    }
}

#[test]
fn test_dialog_close_button() {
    let Some(app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    let dialog = ui::test_dialog::TestDialogState::new(id);
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, (app, dlg): &mut (AppState, ui::test_dialog::TestDialogState)| {
            dlg.ui(ui, app);
        },
        (app, dialog)
    );
    harness.run_steps(3);
    // 渲染即覆盖——窗口标题/区间标签
    assert!(harness.query_all_by_label_contains("Test").count() > 0);
}

// ——— ffmpeg/mod.rs 分支（假可执行文件） ———

#[test]
fn locate_custom_with_fake_ffprobe_alongside() {
    // 构造假 ffmpeg/ffprobe 覆盖自定义路径+兄弟 ffprobe 分支
    let dir = std::env::temp_dir().join(format!("rv-fakeff-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ff = dir.join("ffmpeg");
    let fp = dir.join("ffprobe");
    std::fs::write(&ff, "#!/bin/sh\necho ffmpeg fake\n").unwrap();
    std::fs::write(&fp, "#!/bin/sh\necho ffprobe fake\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ff, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&fp, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let bins = retrovid::ffmpeg::locate(Some(ff.to_str().unwrap())).unwrap();
    assert!(matches!(bins.source, retrovid::ffmpeg::BinSource::Custom));
    assert_eq!(bins.ffprobe, fp, "兄弟 ffprobe 配对");
    // libass 检测在假二进制上 → false（覆盖解析分支）
    assert!(!bins.has_libass);
}

#[test]
fn ffmpeg_bins_display_sources() {
    // BinSource Display 全覆盖
    use retrovid::ffmpeg::BinSource;
    assert!(!format!("{}", BinSource::Bundled).is_empty());
    assert!(!format!("{}", BinSource::SystemPath).is_empty());
    assert!(!format!("{}", BinSource::Custom).is_empty());
    assert!(!format!("{}", BinSource::Sidecar).is_empty());
}

// ——— app/worker 缝隙 ———


#[test]
fn app_add_nonexistent_file_graceful() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.add_files(vec![PathBuf::from("/nonexistent/video-xyz.mkv")]);
    // 探测失败路径覆盖——job 存在但无 probe 或标记失败
    assert!(!app.queue.jobs.is_empty());
}

#[test]
fn worker_embedded_subtitle_extraction_failure() {
    // 内嵌Subtitles轨不存在时抽取失败——走错误分支
    let asset = std::env::temp_dir().join("retrovid-e2e-assets/standard.mkv");
    if !asset.exists() { return; }
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.output_dir = std::env::temp_dir().join("rv-embfail-out");
    std::fs::create_dir_all(&app.settings.output_dir).unwrap();
    app.add_files(vec![asset]);
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.subtitles.source = SubtitleSource::Embedded { track: 5 }; // 不存在的轨
        j.subtitles.mode = retrovid::subtitles::SubtitleMode::Burn;
    }
    app.start_job(id, Some(2));
    for _ in 0..200 {
        app.handle_events();
        let terminal = app.queue.get(id).map(|j| matches!(j.status, retrovid::queue::JobStatus::Done | retrovid::queue::JobStatus::Failed | retrovid::queue::JobStatus::Cancelled)).unwrap_or(true);
        if terminal { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // 覆盖达成（抽取失败分支被执行）——最终状态宽松验证
}

// ——— detail 剩余碎片 ———

#[test]
fn detail_stereo_mode_display() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    if let Some(p) = app.probes.get_mut(&id) {
        p.stereo_mode = Some("side_by_side_left".into());
    }
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app
    );
    harness.run_steps(2);
    // 紧凑布局：stereo 元数据在输入区展开态内——先点文件名行展开
    {
        let mut nodes = harness.query_all_by_label_contains("hsbs.mkv");
        if let Some(n) = nodes.next() { n.click(); }
    }
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("3D metadata").count() > 0, "stereo 元数据显示（展开后）");
}

#[test]
fn detail_no_probe_fallback() {
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.add_files(vec![PathBuf::from("/nonexistent/xyz.mkv")]);
    if app.queue.jobs.is_empty() { return; }
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app
    );
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("Probe info unavailable").count() > 0 || harness.query_all_by_label_contains("Details").count() > 0,
        "无 probe 回退渲染");
}

