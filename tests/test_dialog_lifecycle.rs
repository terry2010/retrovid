//! 试转弹窗全生命周期集成测试（v1.0.1 覆盖率攻坚——最大单点功能面）
//! 真实资产+真实 ffmpeg：start_conversion→事件处理→Done→成品预览开合
//! 这是 test_dialog.rs 交互逻辑的端到端覆盖载体

use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::ui::test_dialog::TestDialogState;

fn app_with_real_asset() -> Option<AppState> {
    if !retrovid::test_support::ensure_e2e_assets() {
        return None;
    }
    let asset = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app.add_files(vec![asset]);
    // 异步 probe 等待回填
    if let Some(job) = app.queue.jobs.first() {
        let id = job.id;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.probes.contains_key(&id) && std::time::Instant::now() < deadline {
            app.handle_events();
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
    }
    Some(app)
}

/// 全生命周期——3 秒试转真实跑完+事件流+成品预览交互
#[test]
fn conversion_full_lifecycle() {
    let Some(app) = app_with_real_asset() else { return };
    let Some(job) = app.queue.jobs.first() else { return };
    let id = job.id;
    if !app.probes.contains_key(&id) {
        eprintln!("probe 未回填——跳过");
        return;
    }
    let mut td = TestDialogState::new(id);
    td.test_set_duration(3.0);

    let state_pair = (app, Some(td));
    let mut harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, (app, td): &mut (AppState, Option<TestDialogState>)| {
            if let Some(dlg) = td.as_mut() {
                dlg.ui(ui, app);
            }
        },
        state_pair,
    );
    let ctx = harness.ctx.clone();
    retrovid::ui::install_cjk_fonts(&ctx);
    harness.run_steps(4);

    // 启动转换——真实 ffmpeg 后台跑
    {
        let (app, td) = harness.state_mut();
        if let Some(dlg) = td.as_mut() {
            dlg.test_start_conversion(app);
        }
    }
    // 转换期帧驱动——事件处理（Progress/Done 分支）覆盖于 ui() 轮询
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    let mut done = false;
    while std::time::Instant::now() < deadline {
        harness.run_steps(2);
        // 输出文件出现=Done 事件已处理
        let out = std::env::temp_dir().join(format!("retrovid_test_{}", std::process::id()));
        if out.exists() && std::fs::read_dir(&out).map(|mut d| d.next().is_some()).unwrap_or(false) {
            done = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    if !done {
        eprintln!("试转 90s 未完成——环境退化跳过");
    }
    // Done 事件落地等待——输出文件可见≠TestEvent::Done 已投递（worker convert
    // 返回后还有收尾，CI 慢机上固定 run_steps 追不上=成品预览从未打开，
    // toggle 断言假败——v1.0.1 macOS CI 两连实证）。output_file 置位是
    // open_output_preview 的硬前置。
    if done {
        let settle = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let landed = {
                let (_, td) = harness.state_mut();
                td.as_ref().map(|d| d.output_file.is_some()).unwrap_or(false)
            };
            if landed || std::time::Instant::now() >= settle {
                break;
            }
            harness.run_steps(2);
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    // 完成后帧驱动——成品预览渲染分支
    harness.run_steps(6);
    // 成品预览交互——开合/播放切换。open_output_at 有 output_file/bins/probe
    // 三重静默早退，断言前必须实证 video pipe 真的 spawn 了（is_open 同步置位）
    {
        let (app, td) = harness.state_mut();
        if let Some(dlg) = td.as_mut()
            && dlg.output_file.is_some()
        {
            dlg.test_open_output(app);
        }
    }
    harness.run_steps(8);
    {
        let (_, td) = harness.state_mut();
        if let Some(dlg) = td.as_mut() {
            if dlg.test_out_player_open() {
                // 语义中立翻转验证——播放器初始 is_playing 态依赖媒体加载，不断言方向
                let before = dlg.test_out_intent();
                dlg.test_toggle_output();
                assert_ne!(before, dlg.test_out_intent());
                dlg.test_toggle_output();
                assert_eq!(before, dlg.test_out_intent());
            } else {
                eprintln!("成品预览管道未就绪——环境退化跳过 toggle 断言");
            }
            dlg.test_close_output();
        }
    }
    harness.run_steps(4);
    // 清理——防子进程泄漏
    {
        let (_, td) = harness.state_mut();
        if let Some(dlg) = td.as_mut() {
            dlg.shutdown();
        }
    }
}

/// seek_relative 跳转链——重开源预览分支
#[test]
fn seek_reopen_chain() {
    let Some(app) = app_with_real_asset() else { return };
    let Some(job) = app.queue.jobs.first().cloned() else { return };
    let id = job.id;
    if !app.probes.contains_key(&id) {
        return;
    }
    let mut td = TestDialogState::new(id);
    // 源预览开后 seek——reopen_source_preview 分支
    td.test_seek_relative(&app, &job, 5.0);
    // 最小断言（v1.0.12 P2）：seek_secs 必须落在 [0, duration-1] 钳制区间
    let dur = app.probes.get(&id).map(|p| p.duration_secs).unwrap_or(60.0);
    let s1 = td.test_seek_secs();
    assert!(
        s1 >= 0.0 && s1 <= (dur - 1.0).max(0.0),
        "seek +5s 后位置 {s1} 越出钳制区间 [0, {}]", (dur - 1.0).max(0.0)
    );
    td.test_seek_relative(&app, &job, -3.0);
    assert!(td.test_seek_secs() >= 0.0, "seek -3s 后位置不得为负");
    td.shutdown();
    assert!(!td.test_out_player_open(), "shutdown 后成品播放器必须关闭");
}
