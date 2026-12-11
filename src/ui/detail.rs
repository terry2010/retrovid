use crate::app::{human_duration, human_size, AppState};
use crate::ffmpeg::command::estimate_output_size;
use crate::i18n::trf;
use crate::input3d::Input3DFormat;
use crate::queue::JobStatus;
use crate::subtitles::{SubtitleMode, SubtitleSource};
use crate::t;
use crate::ui::queue_panel::truncate_name;
use crate::ui::test_dialog::TestDialogState;
use crate::ui::theme::{colors, dim_text, icon_text, icons, info_text, metrics, primary_button_enabled, section_label, semibold};
use std::path::PathBuf;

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

            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(semibold(t!(lang, "Details"), metrics::FONT_HEADING));
                ui.add_space(metrics::SPACE_SM);

                // —— 输入区 ——
                section_label(ui, t!(lang, "Input"));
                ui.label(semibold(truncate_name(&job.file_name(), 34), metrics::FONT_BODY).color(colors::text()));
                if let Some(p) = &probe {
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
                ui.add_space(metrics::SPACE_MD);

                // —— 输出预设 ——
                section_label(ui, t!(lang, "Output Preset"));
                let cur_preset = job.preset_id.clone();
                let preset_name = state.registry.get(&cur_preset).map(|p| p.meta.name.clone())
                    .unwrap_or_else(|| cur_preset.clone());
                egui::ComboBox::from_id_salt("detail_preset")
                    .width(ui.available_width())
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

                if let Some(preset) = state.registry.get(&cur_preset).cloned() {
                    let v = &preset.video;
                    info_text(ui, trf(lang, "Container: {}   Codec: {}", &[&preset.container.extension.to_uppercase(), &v.codec]));
                    if v.width > 0 {
                        info_text(ui, trf(lang, "Frame: {}×{}  {}fps", &[&v.width, &v.height, &v.fps]));
                    }
                    let quality = v.crf.map(|c| format!("CRF {c}")).unwrap_or_else(|| v.bitrate.clone().unwrap_or_default());
                    info_text(ui, trf(lang, "Quality: {}   Audio: {} {}", &[&quality, &preset.audio.codec, &preset.audio.bitrate]));
                    if let Some(p) = &probe {
                        let est = estimate_output_size(&preset, p.duration_secs);
                        info_text(ui, trf(lang, "Est. size: ~{}", &[&human_size(est)]));
                    }
                }
                ui.add_space(metrics::SPACE_MD);

                // —— 音轨选择 ——
                if let Some(p) = &probe {
                    if !p.audio_streams.is_empty() {
                        section_label(ui, t!(lang, "Audio Track"));
                        let cur_track = job.audio_track;
                        let cur_label = cur_track
                            .and_then(|t| p.audio_streams.iter().find(|a| a.index == t))
                            .map(|a| a.label())
                            .unwrap_or_else(|| trf(lang, "Default ({})", &[&p.audio_streams[0].label()]));
                        egui::ComboBox::from_id_salt("audio_track")
                            .width(ui.available_width())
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
                        ui.add_space(metrics::SPACE_XS);
                    }
                }

                // —— 3D 源格式 ——
                let is_sbs_preset = state.registry.get(&cur_preset).map(|p| p.meta.requires_sbs).unwrap_or(false);
                if is_sbs_preset {
                    section_label(ui, t!(lang, "3D Source Format"));
                    let cur3d = job.input3d;
                    let auto_label = match job.detected3d {
                        Some(d) => trf(lang, "Auto (→{})", &[&crate::i18n::tr(lang, d.label())]),
                        None => t!(lang, "Auto").to_string(),
                    };
                    egui::ComboBox::from_id_salt("input3d")
                        .width(ui.available_width())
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
                    if job.input3d.is_anaglyph() {
                        ui.label(egui::RichText::new(t!(lang, "Anaglyph-to-SBS outputs grayscale")).size(metrics::FONT_SMALL).color(colors::warning()));
                    }
                    ui.add_space(metrics::SPACE_XS);
                }

                // —— 字幕区 ——
                section_label(ui, t!(lang, "Subtitles"));
                show_subtitle_section(ui, state, id, &job, probe.as_ref(), lang);
                ui.add_space(metrics::SPACE_MD);

                // —— 动作按钮 ——
                ui.separator();
                ui.add_space(metrics::SPACE_SM);
                let is_running = matches!(job.status, JobStatus::Running);
                if primary_button_enabled(ui, !is_running, icon_text(icons::PLAY, t!(lang, "Full Conversion"))).clicked() {
                    state.start_job(id, None);
                }
                ui.horizontal(|ui| {
                    if ui.add_enabled(!is_running, egui::Button::new(icon_text(icons::TIMER, t!(lang, "Test 10s")))).clicked() {
                        state.start_job(id, Some(10));
                    }
                    if ui.add_enabled(!is_running, egui::Button::new(icon_text(icons::TIMER, t!(lang, "Test 30s")))).clicked() {
                        state.start_job(id, Some(30));
                    }
                });
                if ui.button(icon_text(icons::TEST, t!(lang, "Test Conversion (preview window)"))).clicked() {
                    *test_dialog = Some(TestDialogState::new(id));
                }
                ui.add_space(metrics::SPACE_XS);
                ui.horizontal(|ui| {
                    if job.output_path.is_some() || matches!(job.status, JobStatus::Done) {
                        if ui.button(icon_text(icons::FOLDER_OPEN, t!(lang, "Open output folder"))).clicked() {
                            open_output_dir(state, &job);
                        }
                    }
                    if !is_running && ui.button(icon_text(icons::CLOSE, t!(lang, "Remove from queue"))).clicked() {
                        state.remove_job(id);
                    }
                });
            });
        });
}

fn open_output_dir(state: &AppState, job: &crate::queue::Job) {
    let dir = job.output_path.as_ref()
        .and_then(|p| p.parent().map(|x| x.to_path_buf()))
        .unwrap_or_else(|| state.settings.output_dir.clone());
    let _ = open::that_detached(&dir);
}

fn show_subtitle_section(
    ui: &mut egui::Ui,
    state: &mut AppState,
    id: u64,
    job: &crate::queue::Job,
    probe: Option<&crate::ffmpeg::probe::ProbeResult>,
    lang: crate::i18n::Lang,
) {
    // 字幕源选择
    let source_label = match &job.subtitles.source {
        SubtitleSource::None => t!(lang, "None").to_string(),
        SubtitleSource::Embedded { track } => trf(lang, "Embedded track {track}", &[&track]),
        SubtitleSource::External(p) => trf(lang, "External: {}", &[&p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()]),
    };
    ui.horizontal(|ui| {
        dim_text(ui, t!(lang, "Source:"));
        egui::ComboBox::from_id_salt("sub_source")
            .width(152.0)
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
                if ui.selectable_label(false, t!(lang, "External file…")).clicked() {
                    if let Some(f) = rfd::FileDialog::new()
                        .add_filter(t!(lang, "Subtitles"), &["srt", "ass", "ssa"])
                        .pick_file()
                    {
                        if let Some(j) = state.queue.get_mut(id) {
                            j.subtitles.source = SubtitleSource::External(PathBuf::from(f));
                        }
                    }
                }
            });

        // 模式
        egui::ComboBox::from_id_salt("sub_mode")
            .width(ui.available_width() - 8.0)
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
            dim_text(ui, t!(lang, "Font size:"));
            let size = job.subtitles.font_size.unwrap_or(0);
            let preset_default = state.registry.get(&job.preset_id)
                .map(|p| p.subtitle_spec().font_size).unwrap_or(32);
            let mut val = if size == 0 { preset_default } else { size };
            if ui.add(egui::DragValue::new(&mut val).range(8..=120)).changed() {
                if let Some(j) = state.queue.get_mut(id) {
                    j.subtitles.font_size = Some(val);
                }
            }
            // 深度（仅 SBS 预设）
            let is_sbs = state.registry.get(&job.preset_id).map(|p| p.meta.requires_sbs).unwrap_or(false);
            if is_sbs {
                dim_text(ui, t!(lang, "3D depth:"));
                let mut depth = job.subtitles.depth_px.unwrap_or(0);
                if ui.add(egui::DragValue::new(&mut depth).range(-100..=100)).changed() {
                    if let Some(j) = state.queue.get_mut(id) {
                        j.subtitles.depth_px = Some(depth);
                    }
                }
            }
        });
        ui.horizontal(|ui| {
            dim_text(ui, t!(lang, "Outline:"));
            let mut ow = job.subtitles.outline_width.unwrap_or(2.0);
            if ui.add(egui::DragValue::new(&mut ow).range(0.0..=5.0).speed(0.1)).changed() {
                if let Some(j) = state.queue.get_mut(id) {
                    j.subtitles.outline_width = Some(ow);
                }
            }
        });
    }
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
