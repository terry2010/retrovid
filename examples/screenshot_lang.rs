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
                Ok("testdialog") | Ok("testdialog_h") => {
                    if let Some(j) = self.state.queue.jobs.first() {
                        let mut d = retrovid::ui::test_dialog::TestDialogState::new(j.id);
                        if std::env::var("SHOT_MODE").as_deref() == Ok("testdialog_h") {
                            d.force_layout(retrovid::ui::test_dialog::PreviewLayout::Horizontal);
                        }
                        self.test_dialog = Some(d);
                    }
                }
                _ => {}
            }
        }
        self.frames += 1;
        // 内建截图：SHOT_OUT=path 时第 90 帧抓主窗口、第 95 帧抓测试窗口（回调查接写 RGBA raw）
        if let Ok(out) = std::env::var("SHOT_OUT") {
            if self.frames == 90 {
                let path = format!("{out}.main.rgba");
                ui.ctx().request_screenshot(move |img| {
                    save_rgba(&img, &path);
                });
            }
            if self.frames == 95 {
                let path = format!("{out}.test.rgba");
                ui.ctx().send_viewport_cmd_to(
                    egui::ViewportId::from_hash_of("test_conversion_window"),
                    egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                        save_rgba(&img, &path);
                    })),
                );
            }
            if self.frames > 140 {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        } else if self.frames > 600 {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui.ctx().request_repaint();
    }
}

fn main() -> eframe::Result<()> {
    let lang = std::env::var("RETROVID_LANG").unwrap_or("en".into());
    let mut state = AppState::new();
    state.settings.language = lang;
    // v0.7：SHOT_THEME 必须写进 settings——主题 watcher 每帧以 settings 为准，
    // 仅 install_theme 强制会被 watcher 纠正回去（实测真实配置 light 劫持截图）
    state.settings.theme = if std::env::var("SHOT_THEME").as_deref() == Ok("light") { "light".into() } else { "dark".into() };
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


/// 写 RGBA raw：[w:u32le][h:u32le][pixels...]——PIL 离线转 PNG
fn save_rgba(img: &egui::ColorImage, path: &str) {
    use std::io::Write;
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(&(img.width() as u32).to_le_bytes()).unwrap();
    f.write_all(&(img.height() as u32).to_le_bytes()).unwrap();
    f.write_all(img.as_raw()).unwrap();
    eprintln!("saved {path}");
}
