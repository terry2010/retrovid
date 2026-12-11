//! 三语截图工具：RETROVID_LANG=en|zh|ja cargo run --example screenshot_lang
use eframe::egui;
use retrovid::app::AppState;
use std::path::PathBuf;

struct ShotApp {
    state: AppState,
    test_dialog: Option<retrovid::ui::test_dialog::TestDialogState>,
    frames: u32,
}

impl eframe::App for ShotApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        retrovid::ui::show(ui, &mut self.state, &mut self.test_dialog);
        // 第 10 帧按模式开窗口
        if self.frames == 10 {
            match std::env::var("SHOT_MODE").as_deref() {
                Ok("settings") => self.state.show_settings = true,
                Ok("testdialog") => {
                    if let Some(j) = self.state.queue.jobs.first() {
                        self.test_dialog = Some(retrovid::ui::test_dialog::TestDialogState::new(j.id));
                    }
                }
                _ => {}
            }
        }
        self.frames += 1;
        ui.ctx().request_repaint();
        if self.frames > 600 {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

fn main() -> eframe::Result<()> {
    let lang = std::env::var("RETROVID_LANG").unwrap_or("en".into());
    let mut state = AppState::new();
    state.settings.language = lang;
    // 加载真实测试视频（有就用，没有就用假路径）
    let real = std::env::temp_dir().join("retrovid-e2e-assets/hsbs.mkv");
    let file = if real.exists() { real } else { PathBuf::from("/tmp/demo-video.mkv") };
    if std::env::var("SHOT_EMPTY").is_err() {
        state.add_files(vec![file]);
        if let Some(j) = state.queue.jobs.first() {
            state.selected = Some(j.id);
        }
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RetroVid")
            .with_inner_size([1100.0, 760.0])
            .with_position([100.0, 100.0]),
        ..Default::default()
    };
    eframe::run_native(
        "retrovid-shot",
        options,
        Box::new(move |cc| {
            retrovid::ui::install_fonts(&cc.egui_ctx);
            let mode = if std::env::var("SHOT_THEME").as_deref() == Ok("light") {
                retrovid::ui::theme::ThemeMode::Light
            } else {
                retrovid::ui::theme::ThemeMode::Dark
            };
            retrovid::ui::theme::install_theme(&cc.egui_ctx, mode);
            Ok(Box::new(ShotApp { state, test_dialog: None, frames: 0 }))
        }),
    )
}
