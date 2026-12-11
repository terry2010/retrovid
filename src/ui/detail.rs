use crate::app::{human_duration, human_size, AppState};
use crate::ffmpeg::command::estimate_output_size;
use crate::i18n::trf;
use crate::input3d::Input3DFormat;
use crate::queue::JobStatus;
use crate::subtitles::{SubtitleMode, SubtitleSource};
use crate::t;
use crate::ui::queue_panel::truncate_name;
use crate::ui::test_dialog::TestDialogState;
use crate::ui::theme::{colors, dim_text, icon_text, icons, info_text, metrics, primary_button_enabled, semibold};
use std::path::PathBuf;

/// 展开态读写助手——按 job+section 存 egui 临时记忆
fn expanded(ui: &egui::Ui, job_id: u64, section: &str) -> bool {
    let key = egui::Id::unique(("detail_expand", job_id, section));
    ui.ctx().data_mut(|d| d.get_temp::<bool>(key)).unwrap_or(false)
}

fn set_expanded(ui: &egui::Ui, job_id: u64, section: &str, v: bool) {
    let key = egui::Id::unique(("detail_expand", job_id, section));
    ui.ctx().data_mut(|d| d.insert_temp(key, v));
}

/// 区块行首徽章（#1——边框+文字徽章，队列 DEMO 同款风格）
fn section_icon(ui: &mut egui::Ui, badge: &str) {
    crate::ui::theme::text_badge(ui, badge);
}

/// 右侧详情面板
pub fn show(ui: &mut egui::Ui, state: &mut AppState, test_dialog: &mut Option<TestDialogState>) {
    let lang = state.lang();
    egui::Panel::right("detail_panel")
        .default_size(345.0)
        .frame(egui::Frame::NONE.fill(colors::bg_panel()).inner_margin(egui::Margin::same(metrics::SPACE_MD as i8)))
        .show(ui, |ui| {
            let Some(id) = state.selected else { return };
            let Some(job) = state.queue.get(id).cloned() else { return };
            let probe = state.probes.get(&id).cloned();

            ui.label(semibold(t!(lang, "Details"), metrics::FONT_HEADING));
            ui.add_space(metrics::SPACE_XS);

            // 内容区：滚动区限高+剩余空间填充——按钮真正钉在底部（#12）
            let btn_h = 108.0; // 两排按钮+分隔线+间距的真实占用
            let avail = ui.available_height();
            egui::ScrollArea::vertical()
                .max_height((avail - btn_h).max(120.0))
                .show(ui, |ui| {
                    show_input_section(ui, id, &job, probe.as_ref(), lang);
                    ui.add_space(metrics::SPACE_SM);
                    show_output_section(ui, state, id, &job, probe.as_ref(), lang);
                    ui.add_space(metrics::SPACE_SM);
                    show_audio_section(ui, state, id, &job, probe.as_ref(), lang);
                    show_input3d_section(ui, state, id, &job, lang);
                    show_subtitle_section(ui, state, id, &job, probe.as_ref(), lang);
                });
            // 内容不足时填充剩余空间，把按钮区推到底部
            let filler = (ui.available_height() - btn_h).max(0.0);
            ui.allocate_space(egui::vec2(1.0, filler));

            // —— 底部固定按钮区（#12）：两排——
            ui.separator();
            ui.add_space(metrics::SPACE_XS);
            let is_running = matches!(job.status, JobStatus::Running);
            ui.horizontal(|ui| {
                if ui.button(icon_text(icons::TEST, t!(lang, "Test Conversion"))).clicked() {
                    *test_dialog = Some(TestDialogState::new(id));
                }
                if ui.add_enabled(!is_running, egui::Button::new(icon_text(icons::TIMER, t!(lang, "Test 10s")))).clicked() {
                    state.start_job(id, Some(10));
                }
                if primary_button_enabled(ui, !is_running, icon_text(icons::PLAY, t!(lang, "Full Conversion"))).clicked() {
                    state.start_job(id, None);
                }
            });
            ui.horizontal(|ui| {
                let has_output = job.output_path.is_some() || matches!(job.status, JobStatus::Done);
                if ui.add_enabled(has_output, egui::Button::new(icon_text(icons::FOLDER_OPEN, t!(lang, "Open output folder")))).clicked() {
                    open_output_dir(state, &job);
                }
                if ui.add_enabled(!is_running, egui::Button::new(icon_text(icons::CLOSE, t!(lang, "Remove from queue")))).clicked() {
                    state.remove_job(id);
                }
            });
        });
}

// ——— 输入区（#13）：图标行+紧凑两行，点击展开完整信息 ———
fn show_input_section(ui: &mut egui::Ui, id: u64, job: &crate::queue::Job, probe: Option<&crate::ffmpeg::probe::ProbeResult>, lang: crate::i18n::Lang) {
    let is_open = expanded(ui, id, "input");
    let mut toggled = false;
    ui.horizontal(|ui| {
        section_icon(ui, t!(lang, "Input"));
        // #9：首行始终显示文件名（展开态不再用区名顶替）——完整名在下方详情折行
        let name = truncate_name(&job.file_name(), 30);
        // sense(click) 让行成为真实可点击节点（真实鼠标+accesskit 测试均可触达）
        let name_resp = ui.add(egui::Label::new(semibold(name, metrics::FONT_BODY).color(colors::text())).sense(egui::Sense::click()))
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if name_resp.clicked() {
            toggled = true;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Label::new(egui::RichText::new(if is_open { icons::COLLAPSE } else { icons::EXPAND }).size(metrics::FONT_SMALL).color(colors::text_faint())).sense(egui::Sense::click())).clicked() {
                toggled = true;
            }
        });
    });
    if toggled {
        set_expanded(ui, id, "input", !is_open);
    }

    if is_open {
        // 展开：完整文件名（接受折行）+全部详情——点击详情块收起（#2 悬停手型）
        let detail = ui.vertical(|ui| {
            ui.label(egui::RichText::new(job.file_name()).size(metrics::FONT_SMALL).color(colors::text_dim()));
            if let Some(p) = probe {
                info_text(ui, trf(lang, "Size: {}   Duration: {}", &[&human_size(p.size_bytes), &human_duration(p.duration_secs)]));
                info_text(ui, trf(lang, "Frame: {}×{}  {}fps", &[&p.width, &p.height, &format!("{:.2}", p.fps).trim_end_matches('0').trim_end_matches('.').to_string()]));
                let audio_desc = p.audio_streams.first()
                    .map(|a| format!("{} {}ch", a.codec, a.channels))
                    .unwrap_or_else(|| t!(lang, "None").into());
                info_text(ui, trf(lang, "Codec: {}   Audio: {}", &[&p.video_codec, &audio_desc]));
                if let Some(sm) = &p.stereo_mode {
                    info_text(ui, trf(lang, "3D metadata: {sm}", &[&sm]));
                }
            } else {
                dim_text(ui, t!(lang, "Probe info unavailable"));
            }
        });
        let detail_resp = detail.response.interact(egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        if detail_resp.clicked() {
            set_expanded(ui, id, "input", false);
        }
    } else if let Some(p) = probe {
        // 折叠态第二行：大小/时长/分辨率——点击展开（#2 悬停手型）
        let summary = format!(
            "{} · {} · {}×{}",
            human_size(p.size_bytes),
            human_duration(p.duration_secs),
            p.width, p.height,
        );
        let r = ui.add(egui::Label::new(egui::RichText::new(summary).size(metrics::FONT_SMALL).color(colors::text_dim())).sense(egui::Sense::click()))
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if r.clicked() {
            set_expanded(ui, id, "input", true);
        }
    }
}

// ——— 输出区（#13）：图标+下拉同行，二行摘要，点击展开详情 ———
fn show_output_section(ui: &mut egui::Ui, state: &mut AppState, id: u64, job: &crate::queue::Job, probe: Option<&crate::ffmpeg::probe::ProbeResult>, lang: crate::i18n::Lang) {
    let is_open = expanded(ui, id, "output");
    let cur_preset = job.preset_id.clone();
    let preset_name = state.registry.get(&cur_preset).map(|p| p.meta.name.clone())
        .unwrap_or_else(|| cur_preset.clone());

    ui.horizontal(|ui| {
        section_icon(ui, t!(lang, "Output"));
        egui::ComboBox::from_id_salt("detail_preset")
            .width(ui.available_width() - 24.0)
            .selected_text(&preset_name)
            .show_ui(ui, |ui| {
                for pid in state.registry.ids() {
                    let name = state.registry.get(&pid).map(|p| p.meta.name.clone()).unwrap_or(pid.clone());
                    if ui.selectable_label(cur_preset == pid, &name).clicked() {
                        if let Some(j) = state.queue.get_mut(id) {
                            j.preset_id = pid;
                        }
                    }
                }
            });
    });

    if let Some(preset) = state.registry.get(&cur_preset).cloned() {
        if is_open {
            // #10：输出文件名行——点击变输入框可改（不含扩展名；空=恢复派生默认）
            {
                let stem = crate::subtitles::ass_generate::output_stem_for(job, &preset);
                let edit_key = egui::Id::unique(("outname_editing", id));
                let editing = ui.ctx().data_mut(|d| d.get_temp::<bool>(edit_key)).unwrap_or(false);
                ui.horizontal(|ui| {
                    dim_text(ui, t!(lang, "File:"));
                    if editing {
                        let text_key = egui::Id::unique(("outname_text", id));
                        let ext = format!(".{}", preset.container.extension);
                        // v0.4.3 #3：编辑框带完整后缀名——用户看到/编辑的就是真实文件名
                        let mut text = ui.ctx().data_mut(|d| d.get_temp::<String>(text_key)).unwrap_or_else(|| format!("{}{}", stem, ext));
                        let resp = ui.add(egui::TextEdit::singleline(&mut text).desired_width(ui.available_width() - 60.0));
                        if resp.changed() {
                            ui.ctx().data_mut(|d| d.insert_temp(text_key, text.clone()));
                        }
                        let commit = resp.lost_focus() || ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if commit {
                            let mut v = text.trim().to_string();
                            // 剥掉容器后缀（内部存 stem，扩展名由输出管线统一拼接）
                            if v.to_lowercase().ends_with(&ext.to_lowercase()) {
                                v = v[..v.len() - ext.len()].to_string();
                            }
                            if let Some(j) = state.queue.get_mut(id) {
                                // 空=恢复派生默认；非空=自定义
                                j.output_name = if v.is_empty() { None } else { Some(v) };
                            }
                            ui.ctx().data_mut(|d| d.insert_temp(edit_key, false));
                        }
                        if !resp.has_focus() && !resp.lost_focus() {
                            resp.request_focus();
                        }
                    } else {
                        let label = format!("{}.{}", stem, preset.container.extension);
                        let r = ui.add(egui::Label::new(egui::RichText::new(crate::ui::queue_panel::truncate_name(&label, 34)).size(metrics::FONT_SMALL).color(colors::text_dim())).sense(egui::Sense::click()))
                            .on_hover_cursor(egui::CursorIcon::Text);
                        if r.clicked() {
                            ui.ctx().data_mut(|d| d.insert_temp(edit_key, true));
                        }
                    }
                });
            }
            // 展开详情块——点击任意处收起（#2：不要收起按钮，点第一行/详情收起）
            let detail = ui.vertical(|ui| {
                let v = &preset.video;
                info_text(ui, trf(lang, "Container: {}   Codec: {}", &[&preset.container.extension.to_uppercase(), &v.codec]));
                if v.width > 0 {
                    info_text(ui, trf(lang, "Frame: {}×{}  {}fps", &[&v.width, &v.height, &v.fps]));
                }
                let quality = v.crf.map(|c| format!("CRF {c}")).unwrap_or_else(|| v.bitrate.clone().unwrap_or_default());
                info_text(ui, trf(lang, "Quality: {}   Audio: {} {}", &[&quality, &preset.audio.codec, &preset.audio.bitrate]));
                if let Some(p) = probe {
                    let est = estimate_output_size(&preset, p.duration_secs);
                    info_text(ui, trf(lang, "Est. size: ~{}", &[&human_size(est)]));
                }
            });
            let detail_resp = detail.response.interact(egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            if detail_resp.clicked() {
                set_expanded(ui, id, "output", false);
            }
        } else {
            // 折叠态第二行：容器·分辨率·预估大小，点击展开（悬停手型 #2）
            let v = &preset.video;
            let est = probe.map(|p| human_size(estimate_output_size(&preset, p.duration_secs))).unwrap_or_default();
            let summary = format!(
                "{} · {}×{} · ~{}",
                preset.container.extension.to_uppercase(),
                v.width, v.height, est,
            );
            ui.add(egui::Label::new(egui::RichText::new(summary).size(metrics::FONT_SMALL).color(colors::text_dim())).sense(egui::Sense::click()))
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
                .then(|| set_expanded(ui, id, "output", true));
        }
    }
}

// ——— 音轨（#14）：图标+下拉单行 ———
fn show_audio_section(ui: &mut egui::Ui, state: &mut AppState, id: u64, job: &crate::queue::Job, probe: Option<&crate::ffmpeg::probe::ProbeResult>, lang: crate::i18n::Lang) {
    let Some(p) = probe else { return };
    if p.audio_streams.is_empty() {
        return;
    }
    let cur_track = job.audio_track;
    let cur_label = cur_track
        .and_then(|t| p.audio_streams.iter().find(|a| a.index == t))
        .map(|a| a.label())
        .unwrap_or_else(|| trf(lang, "Default ({})", &[&p.audio_streams[0].label()]));
    ui.horizontal(|ui| {
        section_icon(ui, t!(lang, "Audio"));
        egui::ComboBox::from_id_salt("audio_track")
            .width(ui.available_width() - 24.0)
            .selected_text(truncate_name(&cur_label, 28))
            .show_ui(ui, |ui| {
                if ui.selectable_label(cur_track.is_none(), t!(lang, "Default (first track)")).clicked() {
                    if let Some(j) = state.queue.get_mut(id) {
                        j.audio_track = None;
                    }
                }
                for a in &p.audio_streams {
                    if ui.selectable_label(cur_track == Some(a.index), a.label()).clicked() {
                        if let Some(j) = state.queue.get_mut(id) {
                            j.audio_track = Some(a.index);
                        }
                    }
                }
            });
    });
}

// ——— 3D 源格式（#14）：图标+下拉单行 ———
fn show_input3d_section(ui: &mut egui::Ui, state: &mut AppState, id: u64, job: &crate::queue::Job, lang: crate::i18n::Lang) {
    use crate::input3d::Output3DFormat;
    // #4：3D 输入→输出双下拉。v0.4.7 起常显——交错/非常规 3D 片源无法自动检测，
    // 条件隐藏会造成"检测不到→区段隐藏→用户无法手动指定"死锁（用户实报）
    let is_sbs_preset = state.registry.get(&job.preset_id).map(|p| p.meta.requires_sbs).unwrap_or(false);
    let cur3d = job.input3d;
    let auto_label = match job.detected3d {
        Some(d) => trf(lang, "Auto (→{})", &[&crate::i18n::tr(lang, d.label())]),
        None => t!(lang, "Auto").to_string(),
    };
    let out_cur = job.output3d;
    let out_auto_label = {
        let resolved = Output3DFormat::Auto.resolve(is_sbs_preset);
        trf(lang, "Auto (→{})", &[&crate::i18n::tr(lang, resolved.label())])
    };
    // 两行：输入格式行 / 输出格式行（v0.4.8——单行半宽太窄用户实报看不清，全宽两行）
    let dd_w = (ui.available_width() - 46.0).max(160.0);
    ui.horizontal(|ui| {
        section_icon(ui, "3D");
        ui.spacing_mut().item_spacing.x = 4.0;
        egui::ComboBox::from_id_salt("input3d")
            .width(dd_w)
            .selected_text(if cur3d == Input3DFormat::Auto { auto_label.clone() } else { crate::i18n::tr(lang, cur3d.label()).to_string() })
            .show_ui(ui, |ui| {
                for fmt in Input3DFormat::ALL {
                    let label = if *fmt == Input3DFormat::Auto { auto_label.clone() } else { crate::i18n::tr(lang, fmt.label()).to_string() };
                    if ui.selectable_label(cur3d == *fmt, label).clicked() {
                        if let Some(j) = state.queue.get_mut(id) {
                            j.input3d = *fmt;
                        }
                    }
                }
            });
    });
    ui.horizontal(|ui| {
        // 与上行图标位对齐的缩进 + 转换箭头
        ui.add_space(28.0);
        dim_text(ui, "→");
        egui::ComboBox::from_id_salt("output3d")
            .width(dd_w)
            .selected_text(if out_cur == Output3DFormat::Auto { out_auto_label.clone() } else { crate::i18n::tr(lang, out_cur.label()).to_string() })
            .show_ui(ui, |ui| {
                for fmt in Output3DFormat::ALL {
                    let label = if *fmt == Output3DFormat::Auto { out_auto_label.clone() } else { crate::i18n::tr(lang, fmt.label()).to_string() };
                    if ui.selectable_label(out_cur == *fmt, label).clicked() {
                        if let Some(j) = state.queue.get_mut(id) {
                            j.output3d = *fmt;
                        }
                    }
                }
            });
    });
    if job.input3d.is_anaglyph() {
        ui.label(egui::RichText::new(t!(lang, "Anaglyph-to-SBS outputs grayscale")).size(metrics::FONT_SMALL).color(colors::warning()));
    }
}

fn open_output_dir(state: &AppState, job: &crate::queue::Job) {
    let dir = job.output_path.as_ref()
        .and_then(|p| p.parent().map(|x| x.to_path_buf()))
        .unwrap_or_else(|| state.settings.output_dir.clone());
    let _ = open::that_detached(&dir);
}

// ——— 字幕区（#15）：图标+源下拉单行；烧录模式独立一行 ———
fn show_subtitle_section(
    ui: &mut egui::Ui,
    state: &mut AppState,
    id: u64,
    job: &crate::queue::Job,
    probe: Option<&crate::ffmpeg::probe::ProbeResult>,
    lang: crate::i18n::Lang,
) {
    let source_label = match &job.subtitles.source {
        SubtitleSource::None => t!(lang, "None").to_string(),
        SubtitleSource::Embedded { track } => trf(lang, "Embedded track {track}", &[&track]),
        SubtitleSource::External(p) => trf(lang, "External: {}", &[&p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()]),
    };
    ui.horizontal(|ui| {
        section_icon(ui, t!(lang, "Subtitle"));
        egui::ComboBox::from_id_salt("sub_source")
            .width(ui.available_width() - 24.0)
            .selected_text(truncate_name(&source_label, 24))
            .show_ui(ui, |ui| {
                if ui.selectable_label(matches!(job.subtitles.source, SubtitleSource::None), t!(lang, "None")).clicked() {
                    if let Some(j) = state.queue.get_mut(id) {
                        j.subtitles.source = SubtitleSource::None;
                    }
                }
                if let Some(p) = probe {
                    for st in &p.subtitle_streams {
                        let label = if st.is_image { format!("{}{}", st.label(), t!(lang, "image ⚠")) } else { st.label() };
                        let selected = matches!(&job.subtitles.source, SubtitleSource::Embedded { track } if *track == st.index);
                        if ui.selectable_label(selected, trf(lang, "Embedded: {label}", &[&label])).clicked() {
                            if let Some(j) = state.queue.get_mut(id) {
                                j.subtitles.source = SubtitleSource::Embedded { track: st.index };
                            }
                        }
                    }
                }
                // #3：字幕池——本次会话拖入/选择过的外挂字幕全部列出可选用
                for pool_file in &state.external_subtitles {
                    let name = pool_file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    let selected = matches!(&job.subtitles.source, SubtitleSource::External(p) if p == pool_file);
                    if ui.selectable_label(selected, trf(lang, "External: {}", &[&name])).clicked() {
                        if let Some(j) = state.queue.get_mut(id) {
                            j.subtitles.source = SubtitleSource::External(pool_file.clone());
                        }
                    }
                }
                if ui.selectable_label(false, t!(lang, "External file…")).clicked() {
                    if let Some(f) = rfd::FileDialog::new()
                        .add_filter(t!(lang, "Subtitles"), &["srt", "ass", "ssa"])
                        .pick_file()
                    {
                        let pb = PathBuf::from(f);
                        if !state.external_subtitles.contains(&pb) {
                            state.external_subtitles.push(pb.clone());
                        }
                        if let Some(j) = state.queue.get_mut(id) {
                            j.subtitles.source = SubtitleSource::External(pb);
                        }
                    }
                }
            });
    });

    // 烧录模式——独立一行（#15）
    ui.horizontal(|ui| {
        section_icon(ui, t!(lang, "Burn"));
        egui::ComboBox::from_id_salt("sub_mode")
            .width(ui.available_width() - 24.0)
            .selected_text(crate::i18n::tr(lang, job.subtitles.mode.label()))
            .show_ui(ui, |ui| {
                for mode in SubtitleMode::ALL {
                    if ui.selectable_label(job.subtitles.mode == *mode, crate::i18n::tr(lang, mode.label())).clicked() {
                        if let Some(j) = state.queue.get_mut(id) {
                            j.subtitles.mode = *mode;
                        }
                    }
                }
            });
    });

    // PGS 警告
    if let SubtitleSource::Embedded { track } = &job.subtitles.source {
        if let Some(p) = probe {
            if let Some(st) = p.subtitle_streams.iter().find(|s| s.index == *track) {
                if st.is_image {
                    ui.label(egui::RichText::new(t!(lang, "PGS/VobSub image subtitles unsupported — use text subtitles")).size(metrics::FONT_SMALL).color(colors::warning()));
                }
            }
        }
    }

    // 样式（仅烧录相关）
    if job.subtitles.mode.needs_burn() && !matches!(job.subtitles.source, SubtitleSource::None) {
        ui.horizontal(|ui| {
            // #8：字号/3D深度/描边同一行——小标签+紧凑 DragValue
            ui.spacing_mut().item_spacing.x = 4.0;
            dim_text(ui, t!(lang, "Font:"));
            let size = job.subtitles.font_size.unwrap_or(0);
            let preset_default = state.registry.get(&job.preset_id)
                .map(|p| p.subtitle_spec().font_size).unwrap_or(32);
            let mut val = if size == 0 { preset_default } else { size };
            if ui.add(egui::DragValue::new(&mut val).range(8..=120).max_decimals(0)).changed() {
                if let Some(j) = state.queue.get_mut(id) {
                    j.subtitles.font_size = Some(val);
                }
            }
            dim_text(ui, t!(lang, "Outline:"));
            let mut ow = job.subtitles.outline_width.unwrap_or(2.0);
            if ui.add(egui::DragValue::new(&mut ow).range(0.0..=5.0).speed(0.1).max_decimals(1)).changed() {
                if let Some(j) = state.queue.get_mut(id) {
                    j.subtitles.outline_width = Some(ow);
                }
            }
        });

        // ——— 深度独立行（仅 SBS 预设）——推荐值+原因说明（用户需求：悬浮不如直显） ———
        let is_sbs = state.registry.get(&job.preset_id).map(|p| p.meta.requires_sbs).unwrap_or(false);
        if is_sbs {
            ui.horizontal(|ui| {
                dim_text(ui, t!(lang, "Depth:"));
                let mut depth = job.subtitles.depth_px.unwrap_or(0);
                // 3DS 融合极限实测：眼宽 400px 下视差超 ~10px(2.5%) 多数人无法融合=重影。
                // 硬上限 ±20 防不可用眼保健操；舒适区 ±8 内（光标悬浮提示）
                if ui.add(egui::DragValue::new(&mut depth).range(-20..=20).max_decimals(0))
                    .on_hover_text(t!(lang, "+ pop-out / - sink-in; comfort ±8, beyond ~10 most eyes can't fuse (double vision)")).changed() {
                    if let Some(j) = state.queue.get_mut(id) {
                        j.subtitles.depth_px = Some(depth);
                    }
                }
                dim_text(ui, t!(lang, "Recommended 0~+4 (gentle pop-out, easy on eyes)"));
            });
        }

        // ——— 颜色选择器+样式预设（#11） ———
        let (def_primary, def_outline) = state.registry.get(&job.preset_id)
            .map(|p| { let s = p.subtitle_spec(); (s.primary_color, s.outline_color) })
            .unwrap_or(("&H00FFFFFF".into(), "&H00000000".into()));
        let cur_primary = job.subtitles.primary_color.clone().unwrap_or(def_primary);
        let cur_outline = job.subtitles.outline_color.clone().unwrap_or(def_outline);

        // v0.4.8：激活样式身份模型——旧颜色匹配判定有"只能改一次"缺陷
        // （改第一刀后颜色偏离样式，颜色匹配失效→后续修改不再回写）。
        // 显式追踪激活样式名：内置激活=只读；自定义激活=可编辑按名回写（与颜色偏离无关）
        let builtins = builtin_subtitle_styles();
        let active_key = egui::Id::unique(("sub_style_active", id));
        let active_name = ui.ctx().data_mut(|d| d.get_temp::<String>(active_key)).filter(|s| !s.is_empty());
        let active_is_builtin = active_name.as_ref().map(|n| builtins.iter().any(|s| &s.name == n)).unwrap_or(false);
        let active_is_custom = active_name.as_ref().map(|n| state.settings.custom_subtitle_styles.iter().any(|s| &s.name == n)).unwrap_or(false);
        let builtin_color_match = builtins.iter().any(|s| s.primary_color == cur_primary && s.outline_color == cur_outline);
        let read_only = active_is_builtin || (active_name.is_none() && builtin_color_match);
        // 回写目标：仅自定义激活时（身份而非颜色匹配——修复多次编辑失效）
        let custom_match = if active_is_custom { active_name.clone() } else { None };

        ui.horizontal(|ui| {
            dim_text(ui, t!(lang, "Text color:"));
            ui.add_enabled_ui(!read_only, |ui| {
                let mut pc = ass_to_color32(&cur_primary);
                if ui.color_edit_button_srgba(&mut pc).changed() {
                    let newc = color32_to_ass(pc);
                    if let Some(j) = state.queue.get_mut(id) {
                        j.subtitles.primary_color = Some(newc.clone());
                    }
                    // 自定义样式激活时回写样式本身（#6——修改自己的样式）
                    if let Some(nm) = &custom_match {
                        if let Some(st) = state.settings.custom_subtitle_styles.iter_mut().find(|s| &s.name == nm) {
                            st.primary_color = newc;
                            let _ = state.settings.save();
                        }
                    }
                }
            });
            dim_text(ui, t!(lang, "Outline color:"));
            ui.add_enabled_ui(!read_only, |ui| {
                let mut oc = ass_to_color32(&cur_outline);
                if ui.color_edit_button_srgba(&mut oc).changed() {
                    let newc = color32_to_ass(oc);
                    if let Some(j) = state.queue.get_mut(id) {
                        j.subtitles.outline_color = Some(newc.clone());
                    }
                    if let Some(nm) = &custom_match {
                        if let Some(st) = state.settings.custom_subtitle_styles.iter_mut().find(|s| &s.name == nm) {
                            st.outline_color = newc;
                            let _ = state.settings.save();
                        }
                    }
                }
            });
        });

        // 样式预设行：内置+用户自定义，另存为按钮
        ui.horizontal(|ui| {
            dim_text(ui, t!(lang, "Style:"));
            let mut styles = builtin_subtitle_styles();
            styles.extend(state.settings.custom_subtitle_styles.clone());
            egui::ComboBox::from_id_salt("sub_style_preset")
                .width(120.0)
                .selected_text(active_name.clone().unwrap_or_else(|| t!(lang, "Apply…").to_string()))
                .show_ui(ui, |ui| {
                    for st in &styles {
                        if ui.selectable_label(false, &st.name).clicked() {
                            if let Some(j) = state.queue.get_mut(id) {
                                j.subtitles.primary_color = Some(st.primary_color.clone());
                                j.subtitles.outline_color = Some(st.outline_color.clone());
                            }
                            // 记录激活样式身份（内置→只读门控；自定义→回写目标）
                            ui.ctx().data_mut(|d| d.insert_temp(active_key, st.name.clone()));
                        }
                    }
                });

            // 另存为：展开命名输入
            let save_key = egui::Id::unique(("sub_style_save_open", id));
            let save_open = ui.ctx().data_mut(|d| d.get_temp::<bool>(save_key)).unwrap_or(false);
            if !save_open {
                if ui.small_button(t!(lang, "Save style…")).clicked() {
                    ui.ctx().data_mut(|d| d.insert_temp(save_key, true));
                }
            }
        });
        // 命名输入行（展开态）
        let save_key = egui::Id::unique(("sub_style_save_open", id));
        if ui.ctx().data_mut(|d| d.get_temp::<bool>(save_key)).unwrap_or(false) {
            let name_key = egui::Id::unique(("sub_style_save_name", id));
            let mut name = ui.ctx().data_mut(|d| d.get_temp::<String>(name_key)).unwrap_or_default();
            ui.horizontal(|ui| {
                dim_text(ui, t!(lang, "Name:"));
                let resp = ui.text_edit_singleline(&mut name);
                if resp.changed() {
                    ui.ctx().data_mut(|d| d.insert_temp(name_key, name.clone()));
                }
                if ui.small_button(t!(lang, "Save")).clicked() && !name.trim().is_empty() {
                    state.settings.custom_subtitle_styles.push(crate::settings::SubtitleStylePreset {
                        name: name.trim().to_string(),
                        primary_color: cur_primary.clone(),
                        outline_color: cur_outline.clone(),
                    });
                    let _ = state.settings.save();
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(save_key, false);
                        d.insert_temp(name_key, String::new());
                        // 新样式立即激活——用户随即可改且按名回写（新增+修改闭环）
                        d.insert_temp(active_key, name.trim().to_string());
                    });
                }
                if ui.small_button(t!(lang, "Cancel")).clicked() {
                    ui.ctx().data_mut(|d| d.insert_temp(save_key, false));
                }
            });
        }
    }
}

// ——— ASS 颜色转换（&HAABBGGRR ↔ Color32） ———
pub fn ass_to_color32(s: &str) -> egui::Color32 {
    let hex = s.trim_start_matches("&H").trim_start_matches("&h");
    let v = u32::from_str_radix(hex, 16).unwrap_or(0x00FFFFFF);
    let a = ((v >> 24) & 0xFF) as u8;
    let b = ((v >> 16) & 0xFF) as u8;
    let g = ((v >> 8) & 0xFF) as u8;
    let r = (v & 0xFF) as u8;
    egui::Color32::from_rgba_premultiplied(r, g, b, 255 - a) // ASS alpha 反向：0=不透明
}

pub fn color32_to_ass(c: egui::Color32) -> String {
    let a = 255 - c.a();
    format!("&H{:02X}{:02X}{:02X}{:02X}", a, c.b(), c.g(), c.r())
}

/// 内置字幕样式预设（#11 默认选项）
pub fn builtin_subtitle_styles() -> Vec<crate::settings::SubtitleStylePreset> {
    vec![
        crate::settings::SubtitleStylePreset {
            name: "Default".into(),
            primary_color: "&H00FFFFFF".into(),   // 白字
            outline_color: "&H00000000".into(),   // 黑边
        },
        crate::settings::SubtitleStylePreset {
            name: "Classic Yellow".into(),
            primary_color: "&H0000D7FF".into(),   // 黄字（BGR:FFD600）
            outline_color: "&H00000000".into(),
        },
        crate::settings::SubtitleStylePreset {
            name: "Soft Gray".into(),
            primary_color: "&H00D2D2D2".into(),   // 浅灰
            outline_color: "&H00141414".into(),   // 近黑边
        },
    ]
}

// open crate 用 std::process 简单实现，避免加依赖
mod open {
    use std::path::Path;
    pub fn that_detached(path: &Path) -> std::io::Result<()> {
        #[cfg(target_os = "macos")]
        std::process::Command::new("open").arg(path).spawn()?;
        #[cfg(target_os = "windows")]
        std::process::Command::new("explorer").arg(path).spawn()?;
        #[cfg(target_os = "linux")]
        std::process::Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}
