pub mod detail;
pub mod theme;
pub mod queue_panel;
pub mod selfupdate_dialog;
pub mod settings_ui;
pub mod stream_window;
pub mod test_dialog;
pub mod topbar;

use crate::app::AppState;
use crate::t;
use egui::Context;

/// egui 主应用壳——仅渲染与事件转发，逻辑全在 AppState
pub struct RetroVidApp {
    pub state: AppState,
    pub test_dialog: Option<test_dialog::TestDialogState>,
}

impl RetroVidApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        install_cjk_fonts(&_cc.egui_ctx);
        let mut state = AppState::new();
        // 启动清扫输出目录的陈旧 .part（v1.0.1 审计修复——用户硬盘红线）：
        // crash/强退残留的半成品不可续传（单 pass 编码）=纯垃圾，单文件
        // 可上 GB。此刻本进程尚未开始任何转换=无活跃写者；120s 鲜度保护
        // 他实例的进行中转换（对齐串流 in-progress 协议语义）。
        // 范围=输出目录顶层+一级子目录（preset subdir 结构）。放在 GUI
        // 构造而非 AppState::new——后者被 harness 测试共用，不能让测试
        // 扫真实用户输出目录（test_support 隔离的是配置不是输出路径）
        let swept = crate::app::sweep_stale_parts(&state.settings.output_dir);
        if swept > 0 {
            state.log(format!("启动清扫：回收 {swept} 个陈旧 .part 半成品"));
        }
        theme::install_theme(&_cc.egui_ctx, theme::ThemeMode::parse(&state.settings.theme));
        // 启动自动更新检查——每日至多一次（持久化门控），失败静默=无新版
        // （用户裁决语义）。挂 GUI 构造而非 AppState::new——后者被 harness
        // 测试共用，不能让测试打真实网络（与 sweep_stale_parts 同纪律）
        state.start_update_check(false);
        // 开发钩子：RETROVID_STREAM_WINDOW=1 启动即开串流窗+起服务（截图/联调用）
        // dev 钩子只挂"请求"——真正开窗延迟到运行 2s 后（首帧建视口 surface
        // 在 egui 0.38/macOS 必空白；运行期开窗无恙——双路径实证）
        if std::env::var("RETROVID_STREAM_WINDOW").as_deref() == Ok("1") {
            state.dev_open_stream_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
        }
        // dev 演示导入：RETROVID_DEMO_IMPORT="/path/a.mkv;/path/b.mkv"（分号分隔）——
        // 截图/联调用，与拖放同路径入队，延迟 2s 与开窗钩子同拍
        if let Ok(demo) = std::env::var("RETROVID_DEMO_IMPORT") {
            let paths: Vec<std::path::PathBuf> = demo.split(';').filter(|s| !s.is_empty()).map(std::path::PathBuf::from).collect();
            if !paths.is_empty() {
                state.dev_import_at = Some((std::time::Instant::now() + std::time::Duration::from_secs(2), paths));
            }
        }
        if std::env::var("RETROVID_SETTINGS_WINDOW").as_deref() == Ok("1") {
            state.dev_open_settings_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
        }
        Self {
            state,
            test_dialog: None,
        }
    }
}

impl eframe::App for RetroVidApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        show(ui, &mut self.state, &mut self.test_dialog);
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if crate::selfupdate::report_update_health() {
            // egui 空闲时可能停止产生 frame；更新健康握手要求持续 UI frame，
            // 显式保活到稳定证据落盘（之后提交/清场是 updater/脚本职责）。
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    /// v0.5.4 审计五轮：退出时终止 ffmpeg 子进程——否则成孤儿继续转换
    /// （用户以为已取消，实际后台烧 CPU 写文件到完成）
    fn on_exit(&mut self) {
        let converting = self.state.is_converting();
        self.state.shutdown_conversions();
        // v1.0.1 shutdown 竞态根修：直杀已登记 pid——不再依赖 worker 读循环
        // 在 400ms 宽限内观察到 cancel（-progress 输出间隔可达秒级，观察
        // 失败=ffmpeg 孤儿化烧 CPU 到完成）。SIGKILL 瞬死无等待窗口
        let pid = self.state.worker_pid.load(std::sync::atomic::Ordering::Relaxed);
        if pid != 0 {
            kill_pid_gracefully(pid);
        }
        // LAN 服务器显式停——HLS 转码 ffmpeg 不能成孤儿（同 v0.5.4 纪律）
        if let Some(mut srv) = self.state.lan_server.take() {
            srv.stop();
        }
        if let Some(dlg) = &mut self.test_dialog {
            dlg.shutdown();
        }
        if converting {
            // 宽限：worker 读循环检查 cancel 即 kill（SIGKILL 瞬死）——
            // ffmpeg 进度输出连续，正常 <100ms 反应；给 400ms 上限保 quit 体验
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    }
}


/// 按 pid 直杀 ffmpeg——unix=SIGKILL / windows=TerminateProcess（v1.0.12
/// 审计根修：此前 windows no-op 退化，on_exit 只能赌 400ms 宽限内 worker
/// 观察到 cancel；直杀语义两平台拉齐）。失败静默——pid 可能已退出或被
/// 复用，退出清理路径自身不可失败（与 unix SIGKILL 同风险面）
#[cfg(unix)]
pub(crate) fn kill_pid_gracefully(pid: u32) {
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
}

#[cfg(windows)]
pub(crate) fn kill_pid_gracefully(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            let _ = TerminateProcess(h, 1);
            CloseHandle(h);
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn kill_pid_gracefully(_pid: u32) {
    // 未知平台退化——无对应原语时保留 worker 宽限观察路径
}

/// 预设下拉弹层全显高度（2026-12-17 用户裁决）——egui 0.38 ComboBox
/// 弹层内置 `ScrollArea::max_height(combo_height=200px)` 默认帽：7 个内建
/// 预设（行高 26+间距≈30/项）已超帽=末项被裁入滚动区，用户自定义预设
/// 更多时更甚。按选项数估算内容高全部展开无滚动；视口 60% 上限防超长
/// 自定义列表撑爆窗口（超出仍滚动兜底）
pub fn preset_combo_height(ui: &egui::Ui, n_items: usize) -> f32 {
    let per_item = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
    let est = n_items as f32 * per_item + 20.0; // 20=弹层框架内边距
    let cap = ui.ctx().input(|i| i.viewport().inner_rect.map(|r| r.height() * 0.6)).unwrap_or(500.0);
    est.min(cap)
}

/// 独立 OS 窗口（原生视口）——三窗统一外壳。
/// 注意：绝不能在应用首帧开窗——egui 0.38/macOS 首帧建 surface 会永久空白
/// （dev 钩子因此延迟 2s 触发）；运行期开窗渲染正常（deferred/immediate 双实证）
fn floating_window(
    ctx: &egui::Context,
    id: &str,
    title: String,
    default_size: [f32; 2],
    open: &mut bool,
    add_contents: impl FnMut(&mut egui::Ui),
) {
    let mut close = false;
    let mut content = add_contents;
    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of(id),
        egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size(default_size)
            .with_min_inner_size([420.0, 320.0])
            // windows/linux 默认不钳——高视频估算窗高可物理溢出显示器（v1.0.7 用户实证：
            // 竖屏视频→窗底出屏→按钮永不可达）。OS 级钳制是兜底，逻辑钳制见 fit_window_size
            .with_clamp_size_to_monitor_size(true),
        |ui, _class| {
            let vctx = ui.ctx().clone();
            if vctx.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            ui.painter().rect_filled(ui.max_rect(), 0.0, crate::ui::theme::colors::bg_panel());
            egui::Frame::NONE
                .fill(crate::ui::theme::colors::bg_panel())
                .inner_margin(egui::Margin::same(crate::ui::theme::metrics::SPACE_SM as i8))
                .show(ui, |ui| content(ui));
        },
    );
    if close {
        *open = false;
    }
}

/// 主面板组合——与 eframe 解耦，可在 kittest 中直接驱动
pub fn show(ui: &mut egui::Ui, state: &mut AppState, test_dialog: &mut Option<test_dialog::TestDialogState>) {
    // 语言变化时重排 CJK 字体链（无变化时零代价）
    apply_cjk_preference(ui.ctx(), state.lang());
    let ctx = ui.ctx().clone();

    // 1. 消费 worker 事件
    if state.handle_events() {
        ctx.request_repaint();
    }

    // 1.5 probe 在途节拍（真实 bug 修复——dev 截图实证暴露）：egui 按需重绘下，
    // probe 异步结果到达≠update 循环会跑——拖入后若用户静止鼠标，分辨率/时长
    // 永远停在 "?" 直到下个输入事件。有未回填 probe 的任务时保持 100ms 节拍
    let probe_inflight = state.queue.jobs.iter().any(|j| {
        !state.probes.contains_key(&j.id) && !matches!(j.status, crate::queue::JobStatus::Failed)
    });
    if probe_inflight {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    // 2. 拖拽文件——字幕文件分流到选中任务的字幕源，视频文件入队
    let dropped = ctx.input(|i| i.raw.dropped_files.clone());
    if !dropped.is_empty() {
        let paths: Vec<std::path::PathBuf> = dropped.iter().map(|f| f.path().to_path_buf()).collect();
        if !paths.is_empty() {
            state.add_files_with_subtitle_routing(paths);
        }
    }

    // 2.5 主题跟随系统 watcher——auto 模式下系统换肤即时跟随（v0.7）
    theme::sync_system_theme(&ctx, &state.settings.theme);

    // 2.6 LAN 串流——队列→服务库投影同步（v0.8）
    if state.lan_server.is_some() {
        state.sync_stream_library();
    }

    // 2.7 dev 钩子延迟开窗到期执行
    let now = std::time::Instant::now();
    if state.dev_open_stream_at.is_some_and(|t| now >= t) {
        state.dev_open_stream_at = None;
        state.show_stream_window = true;
        if state.lan_server.is_none() {
            state.toggle_lan_server();
        }
    }
    if state.dev_open_settings_at.is_some_and(|t| now >= t) {
        state.dev_open_settings_at = None;
        state.show_settings = true;
    }
    if state.dev_import_at.as_ref().is_some_and(|(t, _)| now >= *t) {
        let (_, paths) = state.dev_import_at.take().unwrap();
        state.add_files_with_subtitle_routing(paths);
    }
    if state.dev_open_stream_at.is_some() || state.dev_open_settings_at.is_some() || state.dev_import_at.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    // 2.8 dev 钩子：RETROVID_DEV_AUTO_UPGRADE=1 升级问询弹窗出现即自动裁决
    // "立即升级"——自升级 e2e 实证通道（GUI 点击不可自动化；begin 内部
    // rx 幂等门防重复触发，逐帧调用安全）
    if std::env::var("RETROVID_DEV_AUTO_UPGRADE").as_deref() == Ok("1")
        && state.selfupdate_open
        && matches!(state.selfupdate_stage, Some(crate::app::SelfUpdateStage::Prompt))
    {
        state.begin_selfupdate();
    }

    // 3. 顶栏
    topbar::show(ui, state);

    // 4. 底部状态栏
    let lang = state.lang();
    egui::Panel::bottom("statusbar")
        .exact_size(26.0)
        .frame(egui::Frame::NONE.fill(theme::colors::bg_panel()).inner_margin(egui::Margin::symmetric(theme::metrics::SPACE_LG as i8, 0)))
        .show(ui, |ui| {
        ui.centered_and_justified(|ui| {
            ui.horizontal(|ui| {
                theme::dim_text(ui, state.status_summary());
                ui.separator();
                if let Some(bins) = &state.bins {
                    theme::dim_text(ui, format!("ffmpeg: {}", crate::i18n::tr_binsource(lang, bins.source)));
                } else {
                    ui.label(egui::RichText::new(t!(lang, "ffmpeg not found!")).size(theme::metrics::FONT_SMALL).color(theme::colors::danger()));
                }
                ui.separator();
                // 日志滚动（最后一行）
                if let Some(last) = state.logs.back() {
                    theme::dim_text(ui, last);
                }
            });
        });
    });

    // 5. 右侧详情面板
    if state.selected.is_some() {
        detail::show(ui, state, test_dialog);
    }

    // 6. 中央队列
    queue_panel::show(ui, state);

    // 7. 测试转换——独立 OS 窗口，非模态：主窗口参数随时可调
    if test_dialog.is_some() {
        let mut open = true;
        let mut close = false;
        floating_window(
            &ctx,
            "test_conversion_window",
            crate::i18n::tr(state.lang(), "Test Conversion").to_string(),
            [760.0, 920.0],
            &mut open,
            |ui| {
                if let Some(dialog) = test_dialog.as_mut()
                    && !dialog.ui(ui, state) {
                        close = true; // job 被移除等情况
                    }
            },
        );
        if !open || close {
            *test_dialog = None; // Drop 自动 shutdown 播放器/转换线程
        }
    }

    // 8. 设置——浮动窗
    if state.show_settings {
        let mut open = true;
        floating_window(
            &ctx,
            "settings_window",
            crate::i18n::tr(state.lang(), "Settings").to_string(),
            [520.0, 560.0],
            &mut open,
            |ui| {
                settings_ui::ui_content(ui, state);
            },
        );
        if !open {
            state.show_settings = false;
            let _ = state.settings.save();
        }
    }

    // 8.5 串流服务器——浮动窗（v0.8）
    if state.show_stream_window {
        let mut open = true;
        floating_window(
            &ctx,
            "stream_server_window",
            crate::i18n::tr(state.lang(), "Stream Server").to_string(),
            [560.0, 640.0],
            &mut open,
            |ui| {
                stream_window::ui_content(ui, state);
            },
        );
        if !open {
            state.show_stream_window = false;
        }
        // 播放状态/转码进度需要持续刷新
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }

    // 8.6 自升级弹窗（v1.0.4）——主窗内居中模态态窗口
    if state.selfupdate_open {
        selfupdate_dialog::ui(ui, state);
    }

    // 8.7 自升级就绪重启——脚本已 spawn，走正常关 app 链（on_exit ffmpeg
    // 清扫）；脚本等 pid 死透后替换 bundle 并重启新实例
    if state.pending_relaunch_quit {
        state.pending_relaunch_quit = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    // 8.8 自升级在途节拍——下载进度事件需持续泵（egui 按需重绘，静止即冻结）
    if state.selfupdate_inflight() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    // 8.9 视口保活——任一独立窗开着时父窗口周期重绘（immediate 子视口渲染
    // 委托父 pass 执行；不休眠才能保证子窗内容实时性）
    if state.show_settings || state.show_stream_window || test_dialog.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }

    // 9. 预览/进度活跃时持续重绘
    if state.running_job.is_some() || test_dialog.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(66));
    }
}

/// CJK 字体加载：egui 默认字体无中文，加载系统字体
pub fn install_cjk_fonts(ctx: &Context) {
    install_fonts(ctx)
}

/// 内嵌开源 CJK 字体（Noto Sans CJK，SIL OFL 1.1）——fonttools 子集化：
/// 完整基本汉字块 U+4E00-9FFF + 假名 + CJK 标点 + 全角形式，剔除罕用扩展区。
/// SC/JP 两个地区变体都嵌入——同一码位的中日字形习惯不同（直/骨/与等），
/// 按 UI 语言动态调整回退链顺序，保证各语言用户看到本地区标准字形。
static NOTO_SC: &[u8] = include_bytes!("../../assets/fonts/noto-cjk-sc.otf");
static NOTO_JP: &[u8] = include_bytes!("../../assets/fonts/noto-cjk-jp.otf");

/// 构建字体定义——cjk_first 指定优先的 CJK 变体（"sc" 或 "jp"）
fn build_fonts(cjk_first: &str) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    // Inter 正文字体——商业 UI 标准字重（Ubuntu-Light 太细是"看不清"的根因）
    let inter_regular = include_bytes!("../../assets/fonts/inter-400.ttf");
    let inter_semibold = include_bytes!("../../assets/fonts/inter-600.ttf");
    fonts.font_data.insert("inter".into(), std::sync::Arc::new(egui::FontData::from_static(inter_regular)));
    fonts.font_data.insert("inter-semibold".into(), std::sync::Arc::new(egui::FontData::from_static(inter_semibold)));
    // Proportional 链首插入 Inter——缺失字形（如 →）沿原链回退
    fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "inter".into());
    // 半粗字重 family——标题/强调用
    fonts.families.insert(
        egui::FontFamily::Name("semibold".into()),
        vec!["inter-semibold".into(), "inter".into()],
    );
    // phosphor 图标字体（作为独立 family 追加到 proportional 末尾——图标码位不冲突）
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);

    // 内嵌 Noto CJK 双变体——地区字形按语言优先
    fonts.font_data.insert("cjk-sc".into(), std::sync::Arc::new(egui::FontData::from_static(NOTO_SC)));
    fonts.font_data.insert("cjk-jp".into(), std::sync::Arc::new(egui::FontData::from_static(NOTO_JP)));
    let (first, second) = if cjk_first == "jp" { ("cjk-jp", "cjk-sc") } else { ("cjk-sc", "cjk-jp") };
    for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        let chain = fonts.families.entry(fam).or_default();
        chain.push(first.into());
        chain.push(second.into());
    }

    // 系统字体兜底——生僻字（子集外的扩展区汉字）仍可在各平台正确渲染；
    // 仅作为最后回退，不再依赖私有字体保证基本渲染。
    // 注意：egui 无法解析 .ttc 合集——优先真正的 .ttf/.otf
    let candidates = [
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.otf",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttf",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.otf",
        "C:\\Windows\\Fonts\\simhei.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "cjk-sys".to_string(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(fam).or_default().push("cjk-sys".to_string());
            }
            tracing::info!("系统 CJK 兜底字体: {path}");
            break;
        }
    }
    fonts
}

/// 已应用的 CJK 优先语言（避免每帧重建字体定义）
static APPLIED_CJK_LANG: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0); // 0=未设置 1=sc 2=jp

/// 字体安装（启动时一次）——默认按系统/设置语言决定 CJK 优先变体
pub fn install_fonts(ctx: &Context) {
    let lang = crate::i18n::Lang::resolve(&crate::settings::Settings::load().language);
    let first = if lang == crate::i18n::Lang::Ja { "jp" } else { "sc" };
    APPLIED_CJK_LANG.store(if first == "jp" { 2 } else { 1 }, std::sync::atomic::Ordering::Relaxed);
    ctx.set_fonts(build_fonts(first));
}

/// 语言切换后按需重建字体链——每帧调用也仅在实际变化时重设（代价为零）
pub fn apply_cjk_preference(ctx: &Context, lang: crate::i18n::Lang) {
    let want = if lang == crate::i18n::Lang::Ja { 2u8 } else { 1u8 };
    if APPLIED_CJK_LANG.swap(want, std::sync::atomic::Ordering::Relaxed) != want {
        ctx.set_fonts(build_fonts(if want == 2 { "jp" } else { "sc" }));
    }
}
