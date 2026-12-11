use crate::app::AppState;

/// 顶栏：app 名 + 默认预设 + 输出目录 + 设置
pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    egui::Panel::top("topbar").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.heading("▣ RetroVid");
            ui.separator();

            // 默认预设下拉
            ui.label("默认预设:");
            let ids = state.registry.ids();
            let current = state.settings.default_preset.clone();
            egui::ComboBox::from_id_salt("default_preset")
                .selected_text(
                    state.registry.get(&current).map(|p| p.meta.name.as_str()).unwrap_or(&current),
                )
                .show_ui(ui, |ui| {
                    for id in ids {
                        let name = state.registry.get(&id).map(|p| p.meta.name.clone()).unwrap_or(id.clone());
                        if ui.selectable_label(state.settings.default_preset == id, &name).clicked() {
                            state.settings.default_preset = id;
                            let _ = state.settings.save();
                        }
                    }
                });

            ui.separator();

            // 输出目录
            ui.label("输出:");
            let out = state.settings.output_dir.to_string_lossy().to_string();
            let short = if out.len() > 32 { format!("…{}", &out[out.len() - 32..]) } else { out };
            ui.monospace(short).on_hover_text(state.settings.output_dir.to_string_lossy().to_string());
            if ui.button("📂").on_hover_text("选择输出目录").clicked() {
                if let Some(dir) = rfd::FileDialog::new()
                    .set_directory(&state.settings.output_dir)
                    .pick_folder()
                {
                    state.settings.output_dir = dir;
                    let _ = state.settings.save();
                }
            }

            ui.separator();

            if ui.button("⚙ 设置").clicked() {
                state.show_settings = !state.show_settings;
            }
        });
    });
}
