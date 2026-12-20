//! 自升级状态机单元测试（v1.0.4）——AppState 裁决语义的无网络验证：
//! skip 抑制/弹窗开合/取消逃生/持久化。worker 网络链见 selfupdate_it.rs

use retrovid::app::{AppState, SelfUpdateStage, UpdateState};
use retrovid::updatecheck::UpdateInfo;

fn info(latest: &str) -> UpdateInfo {
    UpdateInfo {
        latest: latest.into(),
        url: Some("https://github.com/terry2010/retrovid/releases/tag/v9".into()),
        notes: None,
        assets: vec![("RetroVid-9.9.9-macos.dmg".into(), "a".repeat(64))],
        notes_i18n: Vec::new(),
    }
}

fn state_with_update(latest: &str) -> AppState {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    // 并行同进程共享隔离配置目录——skip 持久化用例写盘后经 load 污染他例
    // （门禁真实抓获）。内存态显式清零与磁盘解耦保确定性
    app.settings.update_skip_version = String::new();
    app.update_state = UpdateState::Done(Some(info(latest)));
    app
}

#[test]
fn update_available_suppressed_by_skip_version() {
    let mut app = state_with_update("9.9.9");
    assert!(app.update_available().is_some(), "未 skip 应可见");
    app.settings.update_skip_version = "9.9.9".into();
    assert!(app.update_available().is_none(), "skip 同版本应抑制");
    app.settings.update_skip_version = "8.8.8".into();
    assert!(app.update_available().is_some(), "skip 异版本不抑制——新版发布自然解锁");
    // 无新版态本来就无
    app.update_state = UpdateState::Done(None);
    assert!(app.update_available().is_none());
    app.update_state = UpdateState::Checking;
    assert!(app.update_available().is_none());
}

#[test]
fn open_dialog_requires_update_and_sets_prompt() {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.open_selfupdate_dialog();
    assert!(!app.selfupdate_open, "无新版不开窗");

    let mut app = state_with_update("9.9.9");
    app.open_selfupdate_dialog();
    assert!(app.selfupdate_open);
    assert!(matches!(app.selfupdate_stage, Some(SelfUpdateStage::Prompt)));
}

#[test]
fn skip_persists_version_and_closes() {
    retrovid::test_support::isolate_config();
    let mut app = state_with_update("9.9.9");
    app.open_selfupdate_dialog();
    app.skip_selfupdate_version();
    assert!(!app.selfupdate_open, "skip 后弹窗关闭");
    assert!(app.selfupdate_stage.is_none(), "skip 后流程清空");
    assert_eq!(app.settings.update_skip_version, "9.9.9", "skip 版本应持久化到 settings");
    assert!(app.update_available().is_none(), "skip 后徽标同源消失");
}

#[test]
fn dismiss_during_download_cancels_inflight() {
    let mut app = state_with_update("9.9.9");
    // 模拟在途下载态（worker 通道不可得于单测——直接播种 stage 验证 dismiss 语义）
    app.selfupdate_open = true;
    app.selfupdate_stage = Some(SelfUpdateStage::Downloading { downloaded: 100, total: 1000, bps: 0.0, elapsed_secs: 0.0 });
    app.dismiss_selfupdate();
    assert!(!app.selfupdate_open, "关窗即关");
    // Prompt/Failed 态关闭应弃置 stage——重开回 Prompt（防止僵尸失败态滞留）
    app.selfupdate_stage = Some(SelfUpdateStage::Failed(retrovid::selfupdate::SelfUpdateError::HashMismatch));
    app.selfupdate_open = true;
    app.dismiss_selfupdate();
    assert!(app.selfupdate_stage.is_none(), "Failed 关闭应弃置");
}

#[test]
fn dismiss_reopen_returns_to_prompt() {
    let mut app = state_with_update("9.9.9");
    app.open_selfupdate_dialog();
    app.dismiss_selfupdate();
    assert!(app.selfupdate_stage.is_none());
    // 重开——回到问询态而非残留态
    app.open_selfupdate_dialog();
    assert!(matches!(app.selfupdate_stage, Some(SelfUpdateStage::Prompt)));
}

// ——— 检查完成收官语义（v1.0.4 用户裁决：手动检查=显式意图直弹）———

#[test]
fn manual_check_with_update_force_pops_despite_latch() {
    let mut app = state_with_update("9.9.9");
    app.update_state = UpdateState::Idle; // 清掉预置，走真实收官路径
    app.show_settings = true;
    // 门闩经公开路径消耗：自动查弹窗→用户 Later 关窗——此后手动必须照弹
    app.finish_update_check(Some(info("9.9.9")), false);
    assert!(app.selfupdate_open, "前置：自动首查弹窗");
    app.dismiss_selfupdate();
    assert!(!app.selfupdate_open, "前置：Later 关窗");
    app.update_state = UpdateState::Idle;
    app.show_settings = true;
    app.finish_update_check(Some(info("9.9.9")), true);
    assert!(app.selfupdate_open, "手动检查有新版必须弹窗——哪怕门闩已消耗");
    assert!(matches!(app.selfupdate_stage, Some(SelfUpdateStage::Prompt)));
    assert!(!app.show_settings, "弹窗时设置浮窗应让出视线");
}

#[test]
fn manual_check_without_update_stays_quiet() {
    let mut app = state_with_update("9.9.9");
    app.update_state = UpdateState::Idle;
    app.show_settings = true;
    app.finish_update_check(None, true);
    assert!(!app.selfupdate_open, "无新版不弹——设置内联「已是最新」承载");
    assert!(app.show_settings, "无新版设置窗不动");
    // 版本不新（等于当前）同样安静
    app.finish_update_check(Some(info("0.0.1")), true);
    assert!(!app.selfupdate_open, "旧版本号不弹");
}

#[test]
fn auto_check_latch_blocks_reprompt_but_manual_still_pops() {
    let mut app = state_with_update("9.9.9");
    app.update_state = UpdateState::Idle;
    // 自动检查第一次——弹
    app.finish_update_check(Some(info("9.9.9")), false);
    assert!(app.selfupdate_open, "自动首查应弹");
    // 用户 Later——关窗
    app.dismiss_selfupdate();
    assert!(!app.selfupdate_open);
    // 自动再查（次日场景模拟）——门闩挡住不弹
    app.update_state = UpdateState::Idle;
    app.finish_update_check(Some(info("9.9.9")), false);
    assert!(!app.selfupdate_open, "门闩消耗后自动检查不再复扰");
    // 但用户手动点"检查更新"——显式意图必须弹
    app.update_state = UpdateState::Idle;
    app.finish_update_check(Some(info("9.9.9")), true);
    assert!(app.selfupdate_open, "手动显式意图不受门闩限");
}

// ——— 弹窗 harness 渲染/交互（kittest accesskit 树实证）———

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use retrovid::ui;

macro_rules! dlg_harness {
    ($state:expr) => {{
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .build_ui_state(
                |ui: &mut egui::Ui, app: &mut AppState| {
                    ui::selfupdate_dialog::ui(ui, app);
                },
                $state,
            );
        retrovid::ui::install_cjk_fonts(&h.ctx.clone());
        h.set_size(egui::vec2(800.0, 600.0));
        h
    }};
}

fn prompt_state(latest: &str, assets: Vec<(String, String)>) -> AppState {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.update_skip_version = String::new(); // 并行磁盘污染隔离——见 state_with_update
    app.update_state = UpdateState::Done(Some(UpdateInfo {
        latest: latest.into(),
        url: Some("https://github.com/terry2010/retrovid/releases/tag/v9".into()),
        notes: None,
        assets,
        notes_i18n: Vec::new(),
    }));
    app.selfupdate_open = true;
    app.selfupdate_stage = Some(SelfUpdateStage::Prompt);
    app
}

#[test]
fn prompt_renders_buttons_and_fallback_without_assets() {
    // 无资产——非 mac 兜底语义：Download 在场，Upgrade now 不在场
    let app = prompt_state("9.9.9", Vec::new());
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("9.9.9").next().is_some(), "版本号应渲染");
    assert!(harness.query_all_by_label_contains("Download").next().is_some(), "无资产应给下载兜底");
    assert!(harness.query_all_by_label_contains("Later").next().is_some());
    assert!(harness.query_all_by_label_contains("Skip this version").next().is_some());
    assert!(harness.query_all_by_label_contains("Upgrade now").next().is_none(),
            "无资产不应出现自动升级按钮");
}

#[cfg(target_os = "macos")]
#[test]
fn prompt_with_assets_shows_upgrade_now_on_macos() {
    let app = prompt_state("9.9.9", vec![("RetroVid-9.9.9-macos.dmg".into(), "a".repeat(64))]);
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("Upgrade now").next().is_some(),
            "mac+资产齐备应出现自动升级按钮");
}

#[test]
fn skip_button_click_persists() {
    let app = prompt_state("9.9.9", Vec::new());
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    let clicked = {
        let mut nodes = harness.query_all_by_label_contains("Skip this version");
        nodes.next().map(|n| { n.click(); true }).unwrap_or(false)
    };
    assert!(clicked, "skip 按钮应可点");
    harness.run_steps(2);
    assert_eq!(harness.state().settings.update_skip_version, "9.9.9", "点击 skip 应持久化");
    assert!(!harness.state().selfupdate_open, "skip 后窗应关");
}

#[test]
fn failed_stage_renders_localized_error_and_detail() {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.update_skip_version = String::new(); // 并行磁盘污染隔离
    app.update_state = UpdateState::Done(Some(info("9.9.9")));
    app.selfupdate_open = true;
    app.selfupdate_stage = Some(SelfUpdateStage::Failed(
        retrovid::selfupdate::SelfUpdateError::Download("connection reset".into())
    ));
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("Update failed").next().is_some(), "错误标题");
    assert!(harness.query_all_by_label_contains("Download failed").next().is_some(), "本地化错误文案");
    assert!(harness.query_all_by_label_contains("connection reset").next().is_some(), "技术 detail 附后");
    assert!(harness.query_all_by_label_contains("Download manually").next().is_some(), "手动兜底永远在场");
}

#[test]
fn downloading_renders_progress_text() {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.update_skip_version = String::new(); // 并行磁盘污染隔离
    app.update_state = UpdateState::Done(Some(info("9.9.9")));
    app.selfupdate_open = true;
    app.selfupdate_stage = Some(SelfUpdateStage::Downloading { downloaded: 44_000_000, total: 88_000_000, bps: 5_000_000.0, elapsed_secs: 8.8 });
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("Downloading update").next().is_some(), "进度文案");
    assert!(harness.query_all_by_label_contains("Cancel").next().is_some(), "取消逃生门");
}

#[test]
fn prompt_renders_announcement_in_ui_language() {
    // v1.0.6 升级公告——notes_i18n 按 UI 语言选段渲染进弹窗
    let mut app = prompt_state("9.9.9", Vec::new());
    if let retrovid::app::UpdateState::Done(Some(info)) = &mut app.update_state {
        info.notes_i18n = vec![
            ("en".into(), "- english announcement line".into()),
            ("zh".into(), "- 中文公告行".into()),
        ];
    }
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("english announcement line").next().is_some(),
            "en UI 应显示 en 段公告");
    assert!(harness.query_all_by_label_contains("中文公告行").next().is_none(),
            "en UI 不应混显 zh 段");
}

#[test]
fn prompt_zh_ui_renders_zh_announcement() {
    retrovid::test_support::isolate_config();
    let mut app = prompt_state("9.9.9", Vec::new());
    app.settings.language = "zh".into();
    if let retrovid::app::UpdateState::Done(Some(info)) = &mut app.update_state {
        info.notes_i18n = vec![
            ("en".into(), "- english announcement line".into()),
            ("zh".into(), "- 中文公告行".into()),
        ];
    }
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("中文公告行").next().is_some(),
            "zh UI 应显示 zh 段公告");
    assert!(harness.query_all_by_label_contains("english announcement").next().is_none());
}

#[test]
fn prompt_legacy_notes_fallback_renders() {
    // 旧 publish 兼容——无 notes_i18n 时 legacy notes 单串仍显示（1.0.5 元数据实况）
    let mut app = prompt_state("9.9.9", Vec::new());
    if let retrovid::app::UpdateState::Done(Some(info)) = &mut app.update_state {
        info.notes = Some("legacy plain notes".into());
    }
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("legacy plain notes").next().is_some(),
            "legacy notes 应兜底显示");
}

#[test]
fn zh_locale_renders_chinese() {
    retrovid::test_support::isolate_config();
    let mut app = prompt_state("9.9.9", Vec::new());
    app.settings.language = "zh".into();
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("稍后").next().is_some(), "中文按钮应渲染");
    assert!(harness.query_all_by_label_contains("跳过此版本").next().is_some());
}

#[test]
fn prompt_archive_warning_renders_when_seeded() {
    // v1.0.7 windows 压缩包直跑警示——播种字段后弹窗必须显示警示文案
    let mut app = prompt_state("9.9.9", Vec::new());
    app.update_archive_warning = true;
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(
        harness.query_all_by_label_contains("running straight from the zip archive").next().is_some(),
        "播种后应渲染压缩包直跑警示"
    );
}

#[test]
fn prompt_archive_warning_absent_by_default() {
    // 阴性对照：默认（非压缩包运行/非 windows）不渲染——防警示变常驻噪音
    let app = prompt_state("9.9.9", Vec::new());
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(
        harness.query_all_by_label_contains("running straight from the zip archive").next().is_none(),
        "默认不应出现压缩包警示"
    );
}

#[test]
fn downloading_renders_speed_and_eta() {
    // v1.0.9 速度/ETA——高速（5MB/s）下载中应渲染速度行+ETA，无慢速提示
    let mut app = prompt_state("9.9.9", Vec::new());
    app.selfupdate_stage = Some(SelfUpdateStage::Downloading {
        downloaded: 44_000_000, total: 88_000_000, bps: 5.0 * 1_048_576.0, elapsed_secs: 8.8,
    });
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("MB/s").next().is_some(), "应渲染速度");
    assert!(harness.query_all_by_label_contains("left").next().is_some(), "应渲染 ETA");
    assert!(harness.query_all_by_label_contains("Too slow").next().is_none(),
            "高速不应出现慢速提示");
}

#[test]
fn downloading_slow_shows_browser_hint() {
    // 慢速（0.5MB/s 持续 20s）——提示文案+浏览器下载按钮出现（用户裁决的逃生通道）
    let mut app = prompt_state("9.9.9", Vec::new());
    app.selfupdate_stage = Some(SelfUpdateStage::Downloading {
        downloaded: 10_000_000, total: 88_000_000, bps: 0.5 * 1_048_576.0, elapsed_secs: 20.0,
    });
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("Too slow").next().is_some(),
            "持续慢速必须出现提示");
}

#[test]
fn downloading_slow_grace_period_no_hint() {
    // 宽限期阴性对照：低速但 elapsed<5s（启动爬坡）——提示必须不出，防误报
    let mut app = prompt_state("9.9.9", Vec::new());
    app.selfupdate_stage = Some(SelfUpdateStage::Downloading {
        downloaded: 500_000, total: 88_000_000, bps: 0.3 * 1_048_576.0, elapsed_secs: 2.0,
    });
    let mut harness = dlg_harness!(app);
    harness.run_steps(2);
    assert!(harness.query_all_by_label_contains("Too slow").next().is_none(),
            "宽限期内不应出现慢速提示");
}
