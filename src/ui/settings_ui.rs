use crate::app::AppState;
use crate::i18n::{trf, Lang};
use crate::t;
use crate::ui::theme::{colors, dim_text, metrics, primary_button, section_label};

/// 设置面板内容——在独立 viewport / 测试 Ui 中渲染
pub fn ui_content(ui: &mut egui::Ui, state: &mut AppState) {
    let lang = state.lang();
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.add_space(metrics::SPACE_SM);
            // —— 语言 ——
            section_label(ui, t!(lang, "Language:"));
            ui.horizontal(|ui| {
                for l in Lang::ALL {
                    let selected = state.settings.language == l.code();
                    if ui.selectable_label(selected, l.native_name()).clicked() {
                        state.settings.language = l.code().to_string();
                        let _ = state.settings.save();
                    }
                }
                // auto 选项
                if ui.selectable_label(state.settings.language == "auto", format!("{} ({})", t!(lang, "auto"), crate::i18n::Lang::detect_system().native_name())).clicked() {
                    state.settings.language = "auto".into();
                    let _ = state.settings.save();
                }
            });
            ui.add_space(metrics::SPACE_SM);
            ui.separator();

            // —— ffmpeg ——
            section_label(ui, "ffmpeg");
            ui.horizontal(|ui| {
                dim_text(ui, t!(lang, "Source:"));
                for (mode, key) in [("auto", "auto"), ("bundled", "bundled"), ("system", "system"), ("custom", "custom")] {
                    if ui.selectable_label(state.settings.ffmpeg_mode == mode, crate::i18n::tr(lang, key)).clicked() {
                        state.settings.ffmpeg_mode = mode.into();
                        let _ = state.settings.save();
                    }
                }
            });
            if state.settings.ffmpeg_mode == "custom" {
                ui.horizontal(|ui| {
                    dim_text(ui, t!(lang, "Path:"));
                    ui.text_edit_singleline(&mut state.settings.ffmpeg_custom_path);
                });
            }
            if let Some(bins) = &state.bins {
                dim_text(ui, trf(lang, "Current: {} ({})", &[&bins.ffmpeg.display().to_string(), &crate::i18n::tr_binsource(lang, bins.source)]));
            }
            if let Some(err) = &state.bins_error {
                ui.label(egui::RichText::new(err).size(metrics::FONT_SMALL).color(colors::DANGER));
            }
            ui.add_space(metrics::SPACE_SM);
            ui.separator();

            // —— 转换 ——
            section_label(ui, t!(lang, "Conversion"));
            ui.horizontal(|ui| {
                ui.checkbox(&mut state.settings.auto_start, t!(lang, "Auto-start conversion when files are added"));
            });
            ui.horizontal(|ui| {
                dim_text(ui, t!(lang, "Output directory:"));
                ui.monospace(egui::RichText::new(state.settings.output_dir.to_string_lossy().to_string()).size(metrics::FONT_SMALL));
                if ui.button("…").clicked() {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        state.settings.output_dir = dir;
                        let _ = state.settings.save();
                    }
                }
            });
            ui.add_space(metrics::SPACE_SM);
            ui.separator();

            // —— 自定义预设 ——
            section_label(ui, t!(lang, "Custom presets"));
            dim_text(ui, t!(lang, "User preset dir (same ID overrides built-in):"));
            let dir = crate::presets::user_preset_dir();
            ui.horizontal(|ui| {
                ui.monospace(egui::RichText::new(dir.to_string_lossy().to_string()).size(metrics::FONT_SMALL));
                if ui.button(t!(lang, "Open")).clicked() {
                    let _ = std::fs::create_dir_all(&dir);
                    #[cfg(target_os = "macos")]
                    let _ = std::process::Command::new("open").arg(&dir).spawn();
                    #[cfg(target_os = "windows")]
                    let _ = std::process::Command::new("explorer").arg(&dir).spawn();
                    #[cfg(target_os = "linux")]
                    let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
                }
            });
            ui.add_space(metrics::SPACE_MD);
            ui.separator();

            if primary_button(ui, t!(lang, "Save & Close")).clicked() {
                let _ = state.settings.save();
                state.show_settings = false;
            }
        });
}
