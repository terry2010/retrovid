pub mod detail;
pub mod queue_panel;
pub mod settings_ui;
pub mod test_dialog;
pub mod topbar;

use crate::app::AppState;
use egui::Context;

/// egui 主应用壳——仅渲染与事件转发，逻辑全在 AppState
pub struct RetroVidApp {
    pub state: AppState,
    pub test_dialog: Option<test_dialog::TestDialogState>,
}

impl RetroVidApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        install_cjk_fonts(&_cc.egui_ctx);
        Self {
            state: AppState::new(),
            test_dialog: None,
        }
    }
}

impl eframe::App for RetroVidApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        show(ui, &mut self.state, &mut self.test_dialog);
    }
}

/// 主面板组合——与 eframe 解耦，可在 kittest 中直接驱动
pub fn show(ui: &mut egui::Ui, state: &mut AppState, test_dialog: &mut Option<test_dialog::TestDialogState>) {
    let ctx = ui.ctx().clone();

    // 1. 消费 worker 事件
    if state.handle_events() {
        ctx.request_repaint();
    }

    // 2. 拖拽文件
    let dropped = ctx.input(|i| i.raw.dropped_files.clone());
    if !dropped.is_empty() {
        let paths: Vec<std::path::PathBuf> = dropped.iter().map(|f| f.path().to_path_buf()).collect();
        if !paths.is_empty() {
            state.add_files(paths);
        }
    }

    // 3. 顶栏
    topbar::show(ui, state);

    // 4. 底部状态栏
    egui::Panel::bottom("statusbar").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(state.status_summary());
            ui.separator();
            if let Some(bins) = &state.bins {
                ui.small(format!("ffmpeg: {}", bins.source));
            } else {
                ui.colored_label(egui::Color32::RED, "ffmpeg 未找到！");
            }
            ui.separator();
            // 日志滚动（最后一行）
            if let Some(last) = state.logs.back() {
                ui.small(last);
            }
        });
    });

    // 5. 右侧详情面板
    if state.selected.is_some() {
        detail::show(ui, state, test_dialog);
    }

    // 6. 中央队列
    queue_panel::show(ui, state);

    // 7. 测试转换——独立 OS 窗口（viewport），非模态：主窗口参数随时可调
    if test_dialog.is_some() {
        let mut close = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("test_conversion_window"),
            egui::ViewportBuilder::default()
                .with_title("测试转换")
                .with_inner_size([760.0, 920.0])
                .with_min_inner_size([520.0, 640.0]),
            |ui, _class| {
                let vctx = ui.ctx().clone();
                if vctx.input(|i| i.viewport().close_requested()) {
                    close = true;
                }
                if let Some(dialog) = test_dialog.as_mut() {
                    if !dialog.ui(ui, state) {
                        close = true; // job 被移除等情况
                    }
                }
                // 预览/进度活跃时持续重绘本视口
                vctx.request_repaint_after(std::time::Duration::from_millis(66));
            },
        );
        if close {
            *test_dialog = None; // Drop 自动 shutdown 播放器/转换线程
        }
    }

    // 8. 设置窗口
    if state.show_settings {
        settings_ui::show(&ctx, state);
    }

    // 9. 预览/进度活跃时持续重绘
    if state.running_job.is_some() || test_dialog.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(66));
    }
}

/// CJK 字体加载：egui 默认字体无中文，加载系统字体
pub fn install_cjk_fonts(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    // 注意：egui 无法解析 .ttc 合集——优先真正的 .ttf/.otf
    let candidates = [
        // macOS：Arial Unicode MS 全 CJK 覆盖的真 TTF
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        // Linux 真 TTF/OTF
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.otf",
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttf",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.otf",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        // Windows
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\simsun.ttc",
        "C:\\Windows\\Fonts\\msyh.ttc",
        // macOS ttc 兜底（新版 egui 若支持合集则可用了）
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "cjk".to_string(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("cjk".to_string());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("cjk".to_string());
            tracing::info!("已加载 CJK 字体: {path}");
            break;
        }
    }
    ctx.set_fonts(fonts);
}
