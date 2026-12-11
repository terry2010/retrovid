use crate::app::{human_duration, human_size, AppState};
use crate::ffmpeg::command::estimate_output_size;
use crate::input3d::Input3DFormat;
use crate::queue::JobStatus;
use crate::subtitles::{SubtitleMode, SubtitleSource};
use crate::ui::queue_panel::truncate_name;
use crate::ui::test_dialog::TestDialogState;
use std::path::PathBuf;

/// 右侧详情面板
pub fn show(ui: &mut egui::Ui, state: &mut AppState, test_dialog: &mut Option<TestDialogState>) {
    egui::Panel::right("detail_panel")
        .default_size(300.0)
        .show(ui, |ui| {
            let Some(id) = state.selected else { return };
            let Some(job) = state.queue.get(id).cloned() else { return };
            let probe = state.probes.get(&id).cloned();

            ui.heading("详情");
            ui.separator();

            // —— 输入区 ——
            ui.strong("输入");
            ui.label(truncate_name(&job.file_name(), 34));
            if let Some(p) = &probe {
                ui.small(format!("大小: {}   时长: {}", human_size(p.size_bytes), human_duration(p.duration_secs)));
                ui.small(format!("画面: {}×{}  {:.2}fps", p.width, p.height, p.fps));
                let audio_desc = p.audio_streams.first()
                    .map(|a| format!("{} {}ch", a.codec, a.channels))
                    .unwrap_or_else(|| "无".into());
                ui.small(format!("编码: {}   音频: {}", p.video_codec, audio_desc));
                if let Some(sm) = &p.stereo_mode {
                    ui.small(format!("3D 元数据: {sm}"));
                }
            } else {
                ui.small("探测信息不可用");
            }
            ui.add_space(6.0);

            // —— 输出预设 ——
            ui.strong("输出预设");
            let cur_preset = job.preset_id.clone();
            let preset_name = state.registry.get(&cur_preset).map(|p| p.meta.name.clone())
                .unwrap_or_else(|| cur_preset.clone());
            egui::ComboBox::from_id_salt("detail_preset")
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
                ui.small(format!("容器: {}   编码: {}", preset.container.extension.to_uppercase(), v.codec));
                if v.width > 0 {
                    ui.small(format!("画面: {}×{}  {}fps", v.width, v.height, v.fps));
                }
                let quality = v.crf.map(|c| format!("CRF {c}")).unwrap_or_else(|| v.bitrate.clone().unwrap_or_default());
                ui.small(format!("质量: {quality}   音频: {} {}", preset.audio.codec, preset.audio.bitrate));
                if let Some(p) = &probe {
                    let est = estimate_output_size(&preset, p.duration_secs);
                    ui.small(format!("预估大小: ~{}", human_size(est)));
                }
            }
            ui.add_space(6.0);

            // —— 音轨选择 ——
            if let Some(p) = &probe {
                if !p.audio_streams.is_empty() {
                    ui.strong("音轨");
                    let cur_track = job.audio_track;
                    let cur_label = cur_track
                        .and_then(|t| p.audio_streams.iter().find(|a| a.index == t))
                        .map(|a| a.label())
                        .unwrap_or_else(|| format!("默认（{}）", p.audio_streams[0].label()));
                    egui::ComboBox::from_id_salt("audio_track")
                        .selected_text(truncate_name(&cur_label, 28))
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(cur_track.is_none(), "默认首轨").clicked() {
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
                    ui.add_space(4.0);
                }
            }

            // —— 3D 源格式 ——
            let is_sbs_preset = state.registry.get(&cur_preset).map(|p| p.meta.requires_sbs).unwrap_or(false);
            if is_sbs_preset {
                ui.strong("3D 源格式");
                let cur3d = job.input3d;
                let auto_label = match job.detected3d {
                    Some(d) => format!("自动（→{}）", d.label()),
                    None => "自动".to_string(),
                };
                egui::ComboBox::from_id_salt("input3d")
                    .selected_text(if cur3d == Input3DFormat::Auto { auto_label.clone() } else { cur3d.label().to_string() })
                    .show_ui(ui, |ui| {
                        for fmt in Input3DFormat::ALL {
                            let label = if *fmt == Input3DFormat::Auto { auto_label.clone() } else { fmt.label().to_string() };
                            if ui.selectable_label(cur3d == *fmt, label).clicked() {
                                if let Some(j) = state.queue.get_mut(id) {
                                    j.input3d = *fmt;
                                }
                            }
                        }
                    });
                if job.input3d.is_anaglyph() {
                    ui.colored_label(egui::Color32::YELLOW, "⚠️ 红蓝转 SBS 输出为灰度");
                }
                ui.add_space(4.0);
            }

            // —— 字幕区 ——
            ui.strong("字幕");
            show_subtitle_section(ui, state, id, &job, probe.as_ref());
            ui.add_space(8.0);

            // —— 动作按钮 ——
            ui.separator();
            let is_running = matches!(job.status, JobStatus::Running);
            ui.horizontal(|ui| {
                if ui.add_enabled(!is_running, egui::Button::new("▶ 完整转换")).clicked() {
                    state.start_job(id, None);
                }
            });
            ui.horizontal(|ui| {
                if ui.add_enabled(!is_running, egui::Button::new("⏱ 试转10s")).clicked() {
                    state.start_job(id, Some(10));
                }
                if ui.add_enabled(!is_running, egui::Button::new("⏱ 试转30s")).clicked() {
                    state.start_job(id, Some(30));
                }
            });
            if ui.button("🧪 测试转换（弹窗预览）").clicked() {
                *test_dialog = Some(TestDialogState::new(id));
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if job.output_path.is_some() || matches!(job.status, JobStatus::Done) {
                    if ui.button("📂 打开输出目录").clicked() {
                        open_output_dir(state, &job);
                    }
                }
                if !is_running && ui.button("✕ 从队列移除").clicked() {
                    state.remove_job(id);
                }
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
) {
    // 字幕源选择
    let source_label = match &job.subtitles.source {
        SubtitleSource::None => "无".to_string(),
        SubtitleSource::Embedded { track } => format!("内置轨{track}"),
        SubtitleSource::External(p) => format!("外挂: {}", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()),
    };
    ui.horizontal(|ui| {
        ui.label("源:");
        egui::ComboBox::from_id_salt("sub_source")
            .selected_text(truncate_name(&source_label, 24))
            .show_ui(ui, |ui| {
                if ui.selectable_label(matches!(job.subtitles.source, SubtitleSource::None), "无").clicked() {
                    if let Some(j) = state.queue.get_mut(id) {
                        j.subtitles.source = SubtitleSource::None;
                    }
                }
                if let Some(p) = probe {
                    for st in &p.subtitle_streams {
                        let label = if st.is_image { format!("{} ⚠️图片", st.label()) } else { st.label() };
                        let selected = matches!(&job.subtitles.source, SubtitleSource::Embedded { track } if *track == st.index);
                        if ui.selectable_label(selected, format!("内置: {label}")).clicked() {
                            if let Some(j) = state.queue.get_mut(id) {
                                j.subtitles.source = SubtitleSource::Embedded { track: st.index };
                            }
                        }
                    }
                }
                if ui.selectable_label(false, "外挂文件…").clicked() {
                    if let Some(f) = rfd::FileDialog::new()
                        .add_filter("字幕", &["srt", "ass", "ssa"])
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
            .selected_text(job.subtitles.mode.label())
            .show_ui(ui, |ui| {
                for mode in SubtitleMode::ALL {
                    if ui.selectable_label(job.subtitles.mode == *mode, mode.label()).clicked() {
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
                    ui.colored_label(egui::Color32::YELLOW, "⚠️ 图片字幕（PGS/VobSub）不支持，请改用文本字幕");
                }
            }
        }
    }

    // 样式（仅烧录相关）
    if job.subtitles.mode.needs_burn() && !matches!(job.subtitles.source, SubtitleSource::None) {
        ui.horizontal(|ui| {
            ui.label("字号:");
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
                ui.label("3D深度:");
                let mut depth = job.subtitles.depth_px.unwrap_or(0);
                if ui.add(egui::DragValue::new(&mut depth).range(-100..=100)).changed() {
                    if let Some(j) = state.queue.get_mut(id) {
                        j.subtitles.depth_px = Some(depth);
                    }
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label("描边:");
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
