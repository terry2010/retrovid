use crate::app::AppState;

/// 设置窗口
pub fn show(ctx: &egui::Context, state: &mut AppState) {
    let mut open = true;
    egui::Window::new("⚙ 设置")
        .id(egui::Id::unique("settings_window"))
        .open(&mut open)
        .default_width(430.0)
        .show(ctx, |ui| {
            ui.strong("ffmpeg");
            ui.horizontal(|ui| {
                ui.label("来源:");
                for (mode, label) in [("auto", "自动"), ("bundled", "捆绑"), ("system", "系统"), ("custom", "自定义")] {
                    if ui.selectable_label(state.settings.ffmpeg_mode == mode, label).clicked() {
                        state.settings.ffmpeg_mode = mode.into();
                        let _ = state.settings.save();
                    }
                }
            });
            if state.settings.ffmpeg_mode == "custom" {
                ui.horizontal(|ui| {
                    ui.label("路径:");
                    ui.text_edit_singleline(&mut state.settings.ffmpeg_custom_path);
                });
            }
            if let Some(bins) = &state.bins {
                ui.small(format!("当前: {}（{}）", bins.ffmpeg.display(), bins.source));
            }
            if let Some(err) = &state.bins_error {
                ui.colored_label(egui::Color32::RED, err);
            }
            ui.separator();

            ui.strong("转换");
            ui.horizontal(|ui| {
                ui.checkbox(&mut state.settings.auto_start, "文件入队后自动开始转换");
            });
            ui.horizontal(|ui| {
                ui.label("输出目录:");
                ui.monospace(state.settings.output_dir.to_string_lossy().to_string());
                if ui.button("…").clicked() {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        state.settings.output_dir = dir;
                        let _ = state.settings.save();
                    }
                }
            });
            ui.separator();

            ui.strong("自定义预设");
            ui.small("用户预设目录（与内置同 ID 可覆盖）:");
            let dir = crate::presets::user_preset_dir();
            ui.horizontal(|ui| {
                ui.monospace(dir.to_string_lossy().to_string());
                if ui.button("打开").clicked() {
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new("open").arg(&dir).spawn();
                }
            });
            ui.separator();

            if ui.button("保存并关闭").clicked() {
                let _ = state.settings.save();
                state.show_settings = false;
            }
        });
    if !open {
        state.show_settings = false;
        let _ = state.settings.save();
    }
}
