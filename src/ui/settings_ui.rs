use crate::app::AppState;
use crate::i18n::trf;
use crate::t;
use crate::ui::theme::{colors, dim_text, metrics, section_label, segmented, ThemeMode};

/// 设置面板内容——在独立 viewport / 测试 Ui 中渲染
pub fn ui_content(ui: &mut egui::Ui, state: &mut AppState) {
    let lang = state.lang();
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.add_space(metrics::SPACE_SM);
            // —— 语言 ——
            section_label(ui, t!(lang, "Language:"));
            {
                let auto_label = format!("{} ({})", t!(lang, "auto"), crate::i18n::Lang::detect_system().native_name());
                let mut cur = state.settings.language.clone();
                let options: [(String, &str); 4] = [
                    ("en".into(), "English"),
                    ("zh".into(), "中文"),
                    ("ja".into(), "日本語"),
                    ("auto".into(), auto_label.as_str()),
                ];
                let opts_ref: Vec<(String, &str)> = options.iter().map(|(v, l)| (v.clone(), *l)).collect();
                if segmented(ui, &mut cur, &opts_ref) {
                    state.settings.language = cur;
                    let _ = state.settings.save();
                }
            }
            ui.add_space(metrics::SPACE_SM);
            ui.separator();

            // —— 主题 ——
            section_label(ui, t!(lang, "Theme:"));
            {
                let mut cur = ThemeMode::parse(&state.settings.theme);
                let opts = [
                    (ThemeMode::Auto, crate::i18n::tr(lang, "Auto")),
                    (ThemeMode::Dark, crate::i18n::tr(lang, "Dark")),
                    (ThemeMode::Light, crate::i18n::tr(lang, "Light")),
                ];
                if segmented(ui, &mut cur, &opts) {
                    state.settings.theme = cur.as_str().to_string();
                    let _ = state.settings.save();
                    crate::ui::theme::install_theme(ui.ctx(), cur);
                }
            }
            ui.add_space(metrics::SPACE_SM);
            ui.separator();

            // —— ffmpeg ——
            section_label(ui, "ffmpeg");
            {
                let mut cur = state.settings.ffmpeg_mode.clone();
                let auto_l = crate::i18n::tr(lang, "auto");
                let bundled_l = crate::i18n::tr(lang, "bundled");
                let system_l = crate::i18n::tr(lang, "system");
                let custom_l = crate::i18n::tr(lang, "custom");
                let opts: Vec<(String, &str)> = vec![
                    ("auto".into(), auto_l),
                    ("bundled".into(), bundled_l),
                    ("system".into(), system_l),
                    ("custom".into(), custom_l),
                ];
                if segmented(ui, &mut cur, &opts) {
                    state.settings.ffmpeg_mode = cur;
                    let _ = state.settings.save();
                }
            }
            if state.settings.ffmpeg_mode == "custom" {
                ui.horizontal(|ui| {
                    dim_text(ui, t!(lang, "Path:"));
                    if ui.text_edit_singleline(&mut state.settings.ffmpeg_custom_path).lost_focus() {
                        let _ = state.settings.save();
                    }
                });
            }
            if let Some(bins) = &state.bins {
                dim_text(ui, trf(lang, "Current: {} ({})", &[&bins.ffmpeg.display().to_string(), &crate::i18n::tr_binsource(lang, bins.source)]));
                // 重启语义诚实标注（v1.0.1 交互链审计修复）——bins 在启动时
                // 定型且 worker/probe 线程持有克隆，改 mode 无法热换（部分热换
                // =半新半旧更不连贯）——不标=设置说谎，用户以为已切换实际没有
                dim_text(ui, t!(lang, "ffmpeg changes take effect after restart"));
            }
            if let Some(err) = &state.bins_error {
                ui.label(egui::RichText::new(err).size(metrics::FONT_SMALL).color(colors::danger()));
            }
            ui.add_space(metrics::SPACE_SM);
            ui.separator();

            // —— 转换 ——
            section_label(ui, t!(lang, "Conversion"));
            ui.horizontal(|ui| {
                dim_text(ui, t!(lang, "Output directory:"));
                ui.monospace(egui::RichText::new(state.settings.output_dir.to_string_lossy().to_string()).size(metrics::FONT_SMALL));
                if ui.button("…").clicked()
                    && let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        state.settings.output_dir = dir;
                        let _ = state.settings.save();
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
                // 打开器缺失时灰显+说明而非假动作（2026-12-15 xdg-open 静默死根修）
                let opener_ok = state.file_opener_available;
                let resp = ui.add_enabled(opener_ok, egui::Button::new(t!(lang, "Open")));
                let resp = if !opener_ok {
                    resp.on_disabled_hover_text(t!(lang, "No file manager opener found — install xdg-utils (restart app after installing)"))
                } else {
                    resp
                };
                if resp.clicked() {
                    let _ = std::fs::create_dir_all(&dir);
                    if let Err(e) = crate::procx::open_in_file_manager(&dir) {
                        tracing::warn!("打开预设目录失败: {e}");
                    }
                }
            });
            // —— 更新检查（v1.0.1）——用户裁决：API 不可达=按无新版，失败不打扰
            ui.separator();
            ui.add_space(metrics::SPACE_SM);
            section_label(ui, t!(lang, "Updates"));
            ui.add_space(metrics::SPACE_XS);
            dim_text(ui, trf(lang, "Current version: {}", &[&env!("CARGO_PKG_VERSION").to_string()]));
            ui.add_space(metrics::SPACE_XS);
            {
                use crate::app::UpdateState;
                let checking = matches!(state.update_state, UpdateState::Checking);
                ui.add_enabled_ui(!checking, |ui| {
                    let label = if checking {
                        t!(lang, "Checking…").to_string()
                    } else {
                        t!(lang, "Check for updates").to_string()
                    };
                    if ui.button(label).clicked() {
                        state.start_update_check(true);
                    }
                });
                if let UpdateState::Done(result) = &state.update_state {
                    ui.add_space(metrics::SPACE_XS);
                    match result {
                        Some(info) => {
                            ui.label(trf(lang, "New version available: {}", &[&info.latest]));
                            if let Some(url) = &info.url {
                                ui.hyperlink_to(t!(lang, "Download"), url);
                            }
                        }
                        None => {
                            dim_text(ui, t!(lang, "You are up to date"));
                        }
                    }
                }
            }
        });
}
