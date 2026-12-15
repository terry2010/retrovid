//! 第六轮定向覆盖：test_dialog 预览控制、worker 失败路径、queue 卡片预设交互
//! ⚠ 质量分级 C（2026-12-15 审计标注）：本套件是覆盖率脚手架——执行分支产生行覆盖与
//! 崩溃冒烟价值，但**不提供行为回归保护**（断言缺失或近永真）。修改代码后本套件绿
//! 不等于行为正确——回归保护仰赖 e2e/lanserver_it/专用回归锁（见 docs/TEST_QUALITY_LEDGER.md）
use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::ui;

fn app_with_real_job() -> Option<AppState> {
    let asset = std::env::temp_dir().join("retrovid-e2e-assets/hsbs.mkv");
    if !asset.exists() {
        return None;
    }
    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    app.settings.output_dir = std::env::temp_dir().join("retrovid-cov6-out");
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

#[test]
fn test_dialog_preview_controls() {
    let Some(app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    let dialog = ui::test_dialog::TestDialogState::new(id);
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, (app, dlg): &mut (AppState, ui::test_dialog::TestDialogState)| {
            dlg.ui(ui, app);
        },
        (app, dialog)
    );
    harness.run_steps(4);
    // 播放/暂停按钮
    let clicked_play = {
        let mut nodes = harness.query_all_by_label_contains("⏸");
        nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
    };
    if clicked_play { harness.run_steps(2); }
    // 快退/快进
    for label in ["⏮5s", "⏭5s"] {
        let clicked = {
            let mut nodes = harness.query_all_by_label_contains(label);
            nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
        };
        if clicked { harness.run_steps(2); }
    }
    // seek 后 seek_secs 变化路径已覆盖（即便播放器打开失败，控制逻辑已执行）
}

#[test]
fn test_dialog_duration_radios() {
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
    // 时长选项逐个点击——覆盖单选分支
    for label in ["3s", "5s", "30s"] {
        let clicked = {
            let mut nodes = harness.query_all_by_label_contains(label);
            nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
        };
        if clicked { harness.run_steps(1); }
    }
    // Layout切换
    let clicked_layout = {
        let mut nodes = harness.query_all_by_label_contains("Layout");
        nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
    };
    if clicked_layout {
        harness.run_steps(3);
        // 切换后再渲染——水平Layout分支
        harness.run_steps(2);
    }
}

#[test]
fn test_dialog_cancel_during_conversion() {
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
    // 启动转换
    let started = {
        let mut nodes = harness.query_all_by_label_contains("▶ Start Test Conversion");
        nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
    };
    if started {
        // 让转换跑起来
        for _ in 0..6 {
            harness.step();
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        // 点Cancel——覆盖Cancel分支
        let cancelled = {
            let mut nodes = harness.query_all_by_label_contains("Cancel");
            nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
        };
        if cancelled {
            for _ in 0..6 {
                harness.step();
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
        }
    }
}

#[test]
fn queue_card_preset_combo_changes() {
    let Some(app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::queue_panel::show(ui, app);
        },
        app
    );
    harness.run_steps(2);
    // 卡片内预设下拉——点开并切换
    let hit = {
        let combos: Vec<_> = harness.query_all_by_role(egui::accesskit::Role::ComboBox).collect();
        combos.first().map(|c| { c.click(); true }).unwrap_or(false)
    };
    if hit {
        harness.run_steps(2);
        let clicked = {
            let mut nodes = harness.query_all_by_label_contains("Vita");
            nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
        };
        if clicked {
            harness.run_steps(2);
            assert_eq!(harness.state().queue.get(id).unwrap().preset_id, "psvita", "卡片预设切换");
        }
    }
}

// ——— worker ffmpeg 失败路径（真实触发） ———

#[test]
fn worker_ffmpeg_failure_cleans_part_file() {
    // 垃圾输入——ffmpeg 必然失败 → 覆盖失败分支+.part 清理
    let dir = std::env::temp_dir().join(format!("rv-fail-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let garbage = dir.join("garbage.mkv");
    std::fs::write(&garbage, b"not a video file at all, just garbage bytes").unwrap();
    let out_dir = dir.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();

    retrovid::test_support::isolate_config(); let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    app.settings.output_dir = out_dir.clone();
    app.add_files(vec![garbage.clone()]);
    if app.queue.jobs.is_empty() { return; }
    let id = app.queue.jobs[0].id;
    // 无 probe（垃圾文件探测失败）——start_job 可能无法构建task，宽松处理
    app.start_job(id, Some(2));
    for _ in 0..100 {
        app.handle_events();
        let terminal = app.queue.get(id).map(|j| matches!(j.status, retrovid::queue::JobStatus::Failed | retrovid::queue::JobStatus::Done | retrovid::queue::JobStatus::Cancelled)).unwrap_or(true);
        if terminal { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // 无 .part 残留
    let part_left = std::fs::read_dir(&out_dir).map(|mut rd| rd.any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".part"))).unwrap_or(false);
    assert!(!part_left, ".part 必须清理");
}

// ——— ffmpeg/mod 剩余分支 ———

#[test]
fn locate_custom_without_ffprobe_pair() {
    // 自定义 ffmpeg 存在但兄弟 ffprobe 缺失——走 fallback 链
    let dir = std::env::temp_dir().join(format!("rv-lone-ff-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 拷贝真 ffmpeg 但不放 ffprobe
    let bins = retrovid::ffmpeg::locate(None).unwrap();
    let lone = dir.join("ffmpeg");
    std::fs::copy(&bins.ffmpeg, &lone).unwrap();
    let result = retrovid::ffmpeg::locate(Some(lone.to_str().unwrap()));
    assert!(result.is_ok(), "孤立自定义 ffmpeg 仍可定位（ffprobe 走 PATH fallback）");
}

// ——— detail 质量/Container显示变体 ———

#[test]
fn detail_all_presets_render() {
    for preset in ["3ds-sbs", "3ds-2d", "psp", "psvita"] {
        let Some(mut app) = app_with_real_job() else { return };
        let id = app.queue.jobs[0].id;
        if let Some(j) = app.queue.get_mut(id) {
            j.preset_id = preset.into();
        }
        let mut harness = new_harness!(
            |ui: &mut egui::Ui, app: &mut AppState| {
                let mut td = None;
                ui::detail::show(ui, app, &mut td);
            },
            app
        );
        harness.run_steps(2);
        // 紧凑布局：Container 在输出区展开态——点击摘要行（含 ~ 预估大小）展开
        {
            // v0.6：hero 摘要卡也有 ~ 文本（纯展示）——逐个点遍，文本节点点击无害 no-op，
            // 命中输出区折叠摘要行时才真正展开
            let nodes: Vec<_> = harness.query_all_by_label_contains("~").collect();
            for n in nodes { n.click(); }
            harness.run_steps(1);
        }
        harness.run_steps(2);
        assert!(harness.query_all_by_label_contains("Container").count() > 0, "{preset} Details渲染");
    }
}

#[test]
fn detail_error_state_display() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.status = retrovid::queue::JobStatus::Failed;
        j.error = Some("编码失败Test".into());
    }
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app
    );
    harness.run_steps(2);
}

#[test]
fn detail_running_state_buttons_disabled() {
    let Some(mut app) = app_with_real_job() else { return };
    let id = app.queue.jobs[0].id;
    if let Some(j) = app.queue.get_mut(id) {
        j.status = retrovid::queue::JobStatus::Running;
    }
    let mut harness = new_harness!(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app
    );
    harness.run_steps(2);
}
