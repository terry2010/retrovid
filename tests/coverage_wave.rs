//! 覆盖率攻坚波 v2——基于节点树实证精确制导
//! 实证事实：accesskit 树只暴露 Button 类节点（sense-click Label 不可达）；
//! 展开态=egui temp data（Id::unique 确定性哈希——测试可播种）
//! ⚠ 质量分级 C（2026-12-15 审计标注）：本套件是覆盖率脚手架——执行分支产生行覆盖与
//! 崩溃冒烟价值，但**不提供行为回归保护**（断言缺失或近永真）。修改代码后本套件绿
//! 不等于行为正确——回归保护仰赖 e2e/lanserver_it/专用回归锁（见 tests/QUALITY.md）

use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::ffmpeg::probe::{AudioStreamInfo, ProbeResult, SubtitleStreamInfo};
use retrovid::queue::JobStatus;
use retrovid::ui;
use std::path::PathBuf;

fn app_with_job() -> AppState {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    let id = app.queue.add(PathBuf::from("/tmp/TestVideos.mkv"), "3ds-sbs");
    if let Some(j) = app.queue.get_mut(id) {
        j.duration_us = 754_000_000;
    }
    #[allow(clippy::field_reassign_with_default)]
    let pr = {
        let mut pr = ProbeResult::default();
        pr.width = 1920;
        pr.height = 1080;
        pr.duration_secs = 754.0;
        pr.size_bytes = 95_000_000;
        pr.video_codec = "h264".into();
        pr
    };
    app.probes.insert(id, pr);
    app.selected = Some(id);
    app
}

fn detail_harness(app: AppState) -> Harness<'static, AppState> {
    let harness = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            let mut td = None;
            ui::detail::show(ui, app, &mut td);
        },
        app,
    );
    let ctx = harness.ctx.clone();
    retrovid::ui::install_cjk_fonts(&ctx);
    harness
}

fn click_if_exists(h: &Harness<'_, AppState>, label: &str) -> bool {
    let nodes: Vec<_> = h.query_all_by_label_contains(label).collect();
    if let Some(n) = nodes.first() {
        n.click();
        true
    } else {
        false
    }
}

/// 展开态播种实验——Id::unique 确定性哈希则 temp 注入后渲染展开分支
/// 覆盖 L251-270 输入展开态 + L301-345 输出展开态（含文件名编辑块）
#[test]
fn detail_expanded_sections_seeded() {
    let app = app_with_job();
    let id = app.selected.unwrap();
    let mut h = detail_harness(app);
    // 播种展开态——temp data 跨帧持续（UI 每帧读取保活）
    h.ctx.data_mut(|d| {
        d.insert_temp(egui::Id::unique(("detail_expand", id, "input")), true);
        d.insert_temp(egui::Id::unique(("detail_expand", id, "output")), true);
    });
    h.run_steps(4);
    // 展开后文件名 label 渲染——点击进编辑态（sense-click Label 不进 accesskit 树——
    // 但编辑态也可播种！双键齐播覆盖编辑分支）
    h.ctx.data_mut(|d| {
        d.insert_temp(egui::Id::unique(("outname_editing", id)), true);
    });
    h.run_steps(3);
    // 文本输入态渲染+Enter 提交链
    let inputs: Vec<_> = h.query_all_by_role(egui::accesskit::Role::TextInput).collect();
    // 行为断言（2026-12-15 审计升级）：编辑态播种必须渲染出 TextInput——
    // 编辑分支键位漂移/渲染断裂即红，不再是纯执行覆盖
    assert!(!inputs.is_empty(), "文件名编辑态播种后必须渲染 TextInput——编辑分支断链");
    if let Some(edit) = inputs.first() {
        edit.focus();
    }
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
}

/// 动作按钮群点击——Remove/Open Folder/Test 10s/Full Conversion 真实分支
#[test]
fn detail_action_buttons_click_matrix() {
    // 待命态——Remove 点击（L148 remove_job 分支）
    let app = app_with_job();
    let id = app.selected.unwrap();
    let mut h = detail_harness(app);
    h.run_steps(4);
    let removed = click_if_exists(&h, "Remove");
    h.run_steps(3);
    // 行为断言（2026-12-15 审计升级）：Remove 按钮存在且点击后队列必须真空——
    // 按钮失踪或删除链断裂即红
    assert!(removed, "待命态必须有 Remove 按钮");
    assert!(h.state().queue.get(id).is_none(), "Remove 点击后作业必须消失——删除链断裂");

    // 完成态——Open Folder（L145 open::that_detached 分支）
    let mut app = app_with_job();
    let id = app.selected.unwrap();
    if let Some(j) = app.queue.get_mut(id) {
        j.status = JobStatus::Done;
    }
    let mut h = detail_harness(app);
    h.run_steps(4);
    click_if_exists(&h, "Open Folder");
    h.run_steps(3);
    // Test 10s——打开试转弹窗状态
    click_if_exists(&h, "Test 10s");
    h.run_steps(3);
}

/// 状态变体渲染矩阵——probe 缺失/立体元数据/多音轨/字幕流/运行态
#[test]
fn detail_state_variant_matrix() {
    // 变体①——无 probe（Probe info unavailable 分支）
    let mut app = AppState::new();
    retrovid::test_support::isolate_config();
    app.settings.language = "en".into();
    let id = app.queue.add(PathBuf::from("/tmp/x.mkv"), "3ds-sbs");
    app.selected = Some(id);
    let mut h = detail_harness(app);
    h.run_steps(3);

    // 变体②——立体元数据+多音轨+字幕流+输出名
    let mut app = app_with_job();
    let id = app.selected.unwrap();
    if let Some(pr) = app.probes.get_mut(&id) {
        pr.stereo_mode = Some("left_right".into());
        pr.audio_streams = vec![
            AudioStreamInfo { index: 0, abs_index: 1, codec: "aac".into(), channels: 2, language: Some("jpn".into()), title: None },
            AudioStreamInfo { index: 1, abs_index: 2, codec: "ac3".into(), channels: 6, language: None, title: Some("Comm".into()) },
        ];
        pr.subtitle_streams = vec![
            SubtitleStreamInfo { index: 0, codec: "subrip".into(), language: Some("chi".into()), title: None, is_image: false },
            SubtitleStreamInfo { index: 1, codec: "hdmv_pgs_subtitle".into(), language: None, title: None, is_image: true },
        ];
    }
    if let Some(j) = app.queue.get_mut(id) {
        j.output_name = Some("custom_name".into());
    }
    let mut h = detail_harness(app);
    // 输入区+输出区展开播种——详情渲染（含字幕流表/音轨表/输出编辑行）
    h.ctx.data_mut(|d| {
        d.insert_temp(egui::Id::unique(("detail_expand", id, "input")), true);
        d.insert_temp(egui::Id::unique(("detail_expand", id, "output")), true);
    });
    h.run_steps(4);
    // 精准下拉选项选择——覆盖 L411/461/528 突变分支：
    // 点击 ComboBox 展开→下拉内选项是 Button 节点（文本=音轨/字幕描述）→点击选择
    for round in 0..6usize {
        let combo_count = {
            let combos: Vec<_> = h.query_all_by_role(egui::accesskit::Role::ComboBox).collect();
            if combos.is_empty() { break; }
            let idx = round % combos.len();
            combos[idx].click();
            combos.len()
        };
        let _ = combo_count;
        h.run_steps(3);
        // 展开后——选项按内容文本点击（音轨描述含 ch/字幕描述/preset 名）
        let clicked = {
            let mut hit = false;
            for pat in ["ch", "3DS", "PSP", "Vita", "subrip", "track", "None", "Off", "Embedded", "PGS", "chi", "aac", "ac3"] {
                let opts: Vec<_> = h.query_all_by_label_contains(pat).collect();
                // 跳过 combobox 自身——选项是 Button
                for o in opts.iter() {
                    if o.accesskit_node().role() == egui::accesskit::Role::Button {
                        o.click();
                        hit = true;
                        break;
                    }
                }
                if hit { break; }
            }
            hit
        };
        let _ = clicked;
        h.run_steps(3);
        h.key_press(egui::Key::Escape);
        h.run_steps(1);
    }

    // 变体③——运行态（进度/取消按钮分支）
    let mut app = app_with_job();
    let id = app.selected.unwrap();
    if let Some(j) = app.queue.get_mut(id) {
        j.status = JobStatus::Running;
        j.progress = 0.42;
    }
    let mut h = detail_harness(app);
    h.run_steps(3);
}

/// 串流窗状态变体——运行中/失败/诊断信标渲染分支
#[test]
fn stream_window_state_variants() {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    let mut h = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::stream_window::ui_content(ui, app);
        },
        app,
    );
    let ctx = h.ctx.clone();
    retrovid::ui::install_cjk_fonts(&ctx);
    h.run_steps(4);
    // 启动/停止按钮点击链
    click_if_exists(&h, "Start");
    h.run_steps(3);
    click_if_exists(&h, "Stop");
    h.run_steps(3);
    // 最小断言（v1.0.12 P2）：串流窗必须渲染出启停按钮（Start/Stop 互斥标签之一恒在）
    assert!(
        h.query_all_by_label_contains("Start").count() + h.query_all_by_label_contains("Stop").count() > 0,
        "串流窗未渲染启停按钮"
    );
}

/// 串流窗深状态——真启动服务器后错误注入/运行渲染/复制链
#[test]
fn stream_window_live_server_states() {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    // 真启动——localhost 服务器（toggle 覆盖+运行态渲染）
    app.toggle_lan_server();
    let mut h = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::stream_window::ui_content(ui, app);
        },
        app,
    );
    let ctx = h.ctx.clone();
    retrovid::ui::install_cjk_fonts(&ctx);
    h.run_steps(5);
    // 最小断言（v1.0.12 P2）：服务器运行态必须渲染出 URL 行——Copy 按钮是其物证
    assert!(
        h.query_all_by_label_contains("Copy").count() > 0,
        "LAN 服务器运行中未渲染 Copy 按钮——URL 行缺失？"
    );
    // 复制按钮（URL 存在时渲染）——copy_text 分支
    click_if_exists(&h, "Copy");
    h.run_steps(2);
    // 错误注入渲染分支——直接写 shared status
    {
        let state: &mut AppState = h.state_mut();
        if let Some(srv) = &state.lan_server
            && let Ok(mut st) = srv.shared.status.write()
        {
            st.error = Some("injected test error".into());
        }
    }
    h.run_steps(3);
    // 停止——回到停止态渲染
    {
        let state: &mut AppState = h.state_mut();
        if let Some(srv) = &state.lan_server
            && let Ok(mut st) = srv.shared.status.write()
        {
            st.error = None;
        }
        state.toggle_lan_server();
    }
    h.run_steps(3);
}

/// 设置面板交互——ffmpeg 模式段控/custom 变体/目录打开链
#[test]
fn settings_interaction_matrix() {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    // custom 模式变体——路径编辑行渲染分支
    app.settings.ffmpeg_mode = "custom".into();
    app.settings.ffmpeg_custom_path = "/tmp/custom_ffmpeg".into();
    let mut h = Harness::builder().allow_missing_glyphs().with_accessibility_check(false).build_ui_state(
        |ui: &mut egui::Ui, app: &mut AppState| {
            ui::settings_ui::ui_content(ui, app);
        },
        app,
    );
    let ctx = h.ctx.clone();
    retrovid::ui::install_cjk_fonts(&ctx);
    h.run_steps(4);
    // Open 用户预设目录——create_dir_all+open::that 分支
    click_if_exists(&h, "Open");
    h.run_steps(2);
    // 段控点击——ffmpeg 模式切换保存分支（段控是按钮群）
    click_if_exists(&h, "Auto");
    h.run_steps(2);
    click_if_exists(&h, "Bundled");
    h.run_steps(2);
    // 文本编辑框 focus+失焦保存分支
    {
        let inputs: Vec<_> = h.query_all_by_role(egui::accesskit::Role::TextInput).collect();
        if let Some(inp) = inputs.first() {
            inp.focus();
        }
    }
    h.run_steps(1);
    h.key_press(egui::Key::Tab);
    h.run_steps(2);
    // 最小断言（v1.0.12 P2）：设置面板必须渲染出真实按钮节点——
    // "Open" 是 Custom presets 区内无条件 egui::Button（section_label 是画家直绘不进 accesskit）
    assert!(
        h.query_all_by_label_contains("Open").count() > 0,
        "设置面板未渲染 Open 按钮——Custom presets 区缺失？"
    );
}
