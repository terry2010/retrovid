use crate::app::{human_duration, human_size, AppState};
use crate::ffmpeg::command::estimate_output_size;
use crate::queue::JobStatus;

/// 中央队列面板
pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    egui::CentralPanel::default().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.heading("转换队列");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("＋ 添加文件").clicked() {
                    if let Some(files) = rfd::FileDialog::new()
                        .add_filter("视频", &["mp4", "mkv", "avi", "mov", "wmv", "flv", "ts", "m2ts", "webm", "mpg", "mpeg", "m4v"])
                        .pick_files()
                    {
                        state.add_files(files);
                    }
                }
            });
        });
        ui.add_space(4.0);

        let mut clicked_job = None;
        let mut remove_job = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            if state.queue.jobs.is_empty() {
                ui.add_space(60.0);
                ui.centered_and_justified(|ui| {
                    ui.label("拖入视频文件到此处\n或点击右上角「＋ 添加文件」");
                });
            }

            let jobs_snapshot: Vec<_> = state.queue.jobs.iter().map(|j| (j.id, j.clone())).collect();
            for (id, job) in jobs_snapshot {
                let is_selected = state.selected == Some(id);
                let frame = egui::Frame::group(ui.style())
                    .fill(if is_selected {
                        ui.visuals().selection.bg_fill.gamma_multiply(0.4)
                    } else {
                        ui.visuals().window_fill()
                    })
                    .inner_margin(8.0);

                // 注意：不能对整个卡片做 interact——命中测试平局时后注册者优先，
                // 整卡 interact 会吞掉卡片内所有按钮/下拉的点击（已实测验证）。
                // 改为 union 被动元素（图标/文件名/信息/进度条）的响应做选中。
                let resp = frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let mut passive: Option<egui::Response> = None;
                    ui.horizontal(|ui| {
                        // 状态图标 + 文件名
                        let icon = match job.status {
                            JobStatus::Queued => "⏳",
                            JobStatus::Running => "🔄",
                            JobStatus::Paused => "⏸",
                            JobStatus::Done => "✅",
                            JobStatus::Failed => "❌",
                            JobStatus::Cancelled => "🚫",
                        };
                        let icon_resp = ui.label(icon);
                        let info_resp = ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.strong(truncate_name(&job.file_name(), 40));
                                if job.is_demo() {
                                    ui.colored_label(egui::Color32::YELLOW, "DEMO");
                                }
                            });
                            // 大小 → 预估 + 进度
                            let probe = state.probes.get(&id);
                            let size_text = probe.map(|p| human_size(p.size_bytes)).unwrap_or_else(|| "?".into());
                            let est = probe.and_then(|p| {
                                state.registry.get(&job.preset_id).map(|preset| {
                                    human_size(estimate_output_size(preset, p.duration_secs))
                                })
                            }).unwrap_or_else(|| "?".into());
                            ui.small(format!("{size_text} → ~{est}"));
                        }).response;
                        passive = Some(icon_resp.union(info_resp));

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            // 运行中不可移除
                            if job.status != JobStatus::Running && ui.small_button("✕").clicked() {
                                remove_job = Some(id);
                            }
                            // 预设下拉（排队中可改）
                            if matches!(job.status, JobStatus::Queued) {
                                let ids = state.registry.ids();
                                let cur = job.preset_id.clone();
                                egui::ComboBox::from_id_salt(("preset", id))
                                    .selected_text(state.registry.get(&cur).map(|p| p.meta.name.as_str()).unwrap_or(&cur))
                                    .show_ui(ui, |ui| {
                                        for pid in ids {
                                            let name = state.registry.get(&pid).map(|p| p.meta.name.clone()).unwrap_or(pid.clone());
                                            if ui.selectable_label(cur == pid, &name).clicked() {
                                                if let Some(j) = state.queue.get_mut(id) {
                                                    j.preset_id = pid;
                                                }
                                            }
                                        }
                                    });
                            } else {
                                ui.small(state.registry.get(&job.preset_id).map(|p| p.meta.name.as_str()).unwrap_or(&job.preset_id));
                            }
                        });
                    });

                    // 进度条
                    let tail = if job.status == JobStatus::Running {
                        let eta = job.eta_secs.map(|e| format!("  剩余 {}", human_duration(e as f64))).unwrap_or_default();
                        Some(ui.add(
                            egui::ProgressBar::new(job.progress)
                                .text(format!("{:.0}%{eta}", job.progress * 100.0))
                                .animate(true),
                        ))
                    } else if job.status == JobStatus::Done {
                        Some(ui.small("已完成"))
                    } else if job.status == JobStatus::Failed {
                        if let Some(err) = &job.error {
                            Some(ui.colored_label(egui::Color32::RED, truncate_name(err, 90)))
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(t) = tail {
                        passive = Some(match passive {
                            Some(p) => p.union(t),
                            None => t,
                        });
                    }
                    passive
                });

                if let Some(passive) = resp.inner {
                    if passive.interact(egui::Sense::click()).clicked() {
                        clicked_job = Some(id);
                    }
                }
                ui.add_space(4.0);
            }
        });

        if let Some(id) = clicked_job {
            state.selected = Some(id);
        }
        if let Some(id) = remove_job {
            state.remove_job(id);
        }

        // 底部操作栏
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let has_queued = state.queue.jobs.iter().any(|j| j.status == JobStatus::Queued);
            let is_running = state.running_job.is_some();
            if ui.add_enabled(has_queued && !is_running, egui::Button::new("▶ 开始转换")).clicked() {
                state.start_all();
            }
            if ui.add_enabled(is_running, egui::Button::new("⏹ 取消")).clicked() {
                state.cancel_running();
            }
            if ui.button("清除已完成").clicked() {
                state.clear_finished();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.small(format!("共 {} 个任务 · 完成 {}", state.queue.jobs.len(), state.queue.finished_count()));
            });
        });
    });
}

pub fn truncate_name(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        name.to_string()
    } else {
        let truncated: String = name.chars().take(max - 1).collect();
        format!("{truncated}…")
    }
}
