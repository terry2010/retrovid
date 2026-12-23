use crate::app::AppState;
use crate::t;
use crate::ui::theme::{colors, icons, icon_text, metrics};

/// 顶栏：品牌 + 默认预设 + 输出目录 + 语言 + 设置
pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    let lang = state.lang();
    egui::Panel::top("topbar")
        // egui 0.38 面板默认底缘分割线关闭——串流条紧贴其下时
        // 线在 1x 下视觉穿过条带文字读作删除线（用户实测投诉+
        // 品红标定实证线位 window y≈50=顶栏底缘而非条带内容）
        .show_separator_line(false)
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
                        .height(crate::ui::preset_combo_height(ui, ids.len()))
                        .selected_text(
                            state.registry.get(&current).map(|p| crate::i18n::localized_preset_name(state.lang(), &p.meta.name)).unwrap_or(current.clone()),
                        )
                        .show_ui(ui, |ui| {
                            for id in ids {
                                let name = state.registry.get(&id).map(|p| crate::i18n::localized_preset_name(state.lang(), &p.meta.name)).unwrap_or(id.clone());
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
                    // 尾部 32 字符省略——必须 char 边界安全（v1.0.1 审计修复）：
                    // 原实现 &out[len-32..] 是字节切片，CJK 输出路径（用户真实
                    // 场景）字节边界落在多字节字符内部=每帧 panic 全 app 崩溃
                    let short = {
                        let n = out.chars().count();
                        if n > 32 {
                            let tail: String = out.chars().skip(n - 32).collect();
                            format!("…{tail}")
                        } else {
                            out
                        }
                    };
                    ui.monospace(egui::RichText::new(short).size(metrics::FONT_SMALL))
                        .on_hover_text(state.settings.output_dir.to_string_lossy().to_string());
                    // 路径与按钮间呼吸位（v1.2 拥挤投诉）——默认 item_spacing
                    // 在等宽小字号后视觉近乎相贴
                    ui.add_space(4.0);
                    if ui.button(icon_text(icons::FOLDER_OPEN, "")).on_hover_text(t!(lang, "Choose output directory")).clicked()
                        && let Some(dir) = rfd::FileDialog::new()
                            .set_directory(&state.settings.output_dir)
                            .pick_folder()
                        {
                            state.settings.output_dir = dir;
                            let _ = state.settings.save();
                        }

                    // 设置（钉在最右——v0.4.3 语言切换移入设置弹窗）
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(icon_text(icons::SETTINGS, t!(lang, "Settings"))).clicked() {
                            state.show_settings = !state.show_settings;
                        }
                        // 主界面不放升级入口（用户裁决 v1.0.4）——发现新版由弹窗
                        // 自动询问承载，手动通道在设置内；顶栏保持安静
                        // 串流（v0.8——right_to_left 中后加=在设置左）——运行中态 accent 高亮
                        let streaming = state.lan_server.as_ref().is_some_and(|s| s.is_running());
                        let lbl = icon_text(icons::BROADCAST, t!(lang, "Stream"));
                        let btn = if streaming {
                            egui::Button::new(egui::RichText::new(lbl).color(colors::accent()))
                        } else {
                            egui::Button::new(lbl)
                        };
                        if ui.add(btn).clicked() {
                            // 显/隐切换——Hidden→展开（建立相 QR 必须一眼看到）；
                            // 展开/收起→Hidden。条内折叠钮管展开⇄收起
                            state.stream_panel = match state.stream_panel {
                                crate::app::StreamPanelMode::Hidden => crate::app::StreamPanelMode::Expanded,
                                _ => crate::app::StreamPanelMode::Hidden,
                            };
                            // 首开自动起服务器——用户核心诉求是看内容不是管理生命周期
                            if state.stream_panel != crate::app::StreamPanelMode::Hidden && state.lan_server.is_none() {
                                state.toggle_lan_server();
                            }
                        }
                    });
                });
            });
            // 底缘发丝线——顶栏与内容的分层锚点（浅色主题层级弱的根治之一）
            let rect = ui.max_rect();
            ui.painter().rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(rect.left(), rect.bottom() - 1.0),
                    egui::vec2(rect.width(), 1.0),
                ),
                0.0,
                colors::border().gamma_multiply(0.55),
            );
        });
}
