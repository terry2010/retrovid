use crate::app::AppState;
use crate::i18n::Lang;
use crate::t;
use crate::ui::theme::{colors, icons, icon_text, metrics};

/// 顶栏：品牌 + 默认预设 + 输出目录 + 语言 + 设置
pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    let lang = state.lang();
    egui::Panel::top("topbar")
        .exact_size(52.0)
        .frame(egui::Frame::NONE.fill(colors::bg_panel()).inner_margin(egui::Margin::symmetric(metrics::SPACE_LG as i8, 0)))
        .show(ui, |ui| {
            ui.centered_and_justified(|ui| {
                ui.horizontal(|ui| {
                    // 品牌
                    ui.label(
                        crate::ui::theme::semibold(icon_text(icons::FILM, "RetroVid"), metrics::FONT_HEADING).color(colors::accent()),
                    );
                    ui.add_space(metrics::SPACE_LG);

                    // 默认预设
                    ui.label(egui::RichText::new(t!(lang, "Default preset:")).color(colors::text_dim()).size(metrics::FONT_SMALL));
                    let current = state.settings.default_preset.clone();
                    let ids = state.registry.ids();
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
                    ui.label(egui::RichText::new(t!(lang, "Output:")).color(colors::text_dim()).size(metrics::FONT_SMALL));
                    let out = state.settings.output_dir.to_string_lossy().to_string();
                    let short = if out.len() > 32 { format!("…{}", &out[out.len() - 32..]) } else { out };
                    ui.monospace(egui::RichText::new(short).size(metrics::FONT_SMALL))
                        .on_hover_text(state.settings.output_dir.to_string_lossy().to_string());
                    if ui.button(icon_text(icons::FOLDER_OPEN, "")).on_hover_text(t!(lang, "Choose output directory")).clicked() {
                        if let Some(dir) = rfd::FileDialog::new()
                            .set_directory(&state.settings.output_dir)
                            .pick_folder()
                        {
                            state.settings.output_dir = dir;
                            let _ = state.settings.save();
                        }
                    }

                    ui.separator();

                    // 语言切换（紧凑循环按钮：EN → 中 → 日）
                    let cur = state.lang();
                    let next = match cur {
                        Lang::En => Lang::Zh,
                        Lang::Zh => Lang::Ja,
                        Lang::Ja => Lang::En,
                    };
                    let label = format!("{} {}", icons::LANGUAGE, cur.native_name());
                    if ui.button(label).on_hover_text("Language / 语言 / 言語").clicked() {
                        state.settings.language = next.code().to_string();
                        let _ = state.settings.save();
                    }

                    ui.separator();

                    // 设置
                    if ui.button(icon_text(icons::SETTINGS, t!(lang, "Settings"))).clicked() {
                        state.show_settings = !state.show_settings;
                    }
                });
            });
        });
}
