use crate::app::{human_duration, human_size, AppState};
use crate::ffmpeg::command::estimate_output_size;
use crate::queue::JobStatus;
use crate::t;
use crate::ui::theme::{card_frame, colors, dim_text, icon_text, icons, metrics, primary_button_enabled, semibold, status_badge};

/// 中央队列面板
pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    let lang = state.lang();
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(colors::bg_deep()).inner_margin(egui::Margin::same(metrics::SPACE_MD as i8)))
        .show(ui, |ui| {
            // 操作栏锚死底部——内嵌底面板先从剩余空间底部切走固定高，
            // 之后内容流再怎么随文件多寡伸缩，按钮群都不会浮离底缘
            //（用户实测：拖入文件后 ScrollArea 收缩，按钮悬浮中部投诉）。
            // 发丝分隔线给按钮组一个"停靠"的视觉锚点
            egui::Panel::bottom("queue_action_bar")
                .frame(egui::Frame::NONE)
                .show_separator_line(false)
                .show(ui, |ui| {
                    ui.add_space(metrics::SPACE_XS);
                    crate::ui::theme::hairline(ui);
                    ui.add_space(metrics::SPACE_XS);
                    ui.horizontal(|ui| {
                        let has_queued = state.queue.jobs.iter().any(|j| j.status == JobStatus::Queued);
                        let is_running = state.running_job.is_some();
                        if primary_button_enabled(ui, has_queued && !is_running, icon_text(icons::PLAY, t!(lang, "Start Conversion"))).clicked() {
                            state.start_all();
                        }
                        if ui.add_enabled(is_running, egui::Button::new(icon_text(icons::STOP, t!(lang, "Cancel")))).clicked() {
                            state.cancel_running();
                        }
                        if ui.button(icon_text(icons::TRASH, t!(lang, "Clear Finished"))).clicked() {
                            state.clear_finished();
                        }
                        // v0.6：删除重复计数——状态栏摘要更全（含待转数+运行中文名）
                    });
                    ui.add_space(metrics::SPACE_XS);
                });

            ui.horizontal(|ui| {
                ui.label(
                    semibold(icon_text(icons::QUEUE, t!(lang, "Video Queue")), metrics::FONT_HEADING),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(icon_text(icons::PLUS, t!(lang, "Add Files"))).clicked()
                        && let Some(files) = rfd::FileDialog::new()
                            .add_filter(t!(lang, "Videos"), &["mp4", "mkv", "avi", "mov", "wmv", "flv", "ts", "m2ts", "webm", "mpg", "mpeg", "m4v"])
                            .pick_files()
                        {
                            state.add_files(files);
                        }
                });
            });
            // 在线视频 URL 输入行（URL Relay 队列合并——视频队列的一等入口）：
            // 粘贴 YouTube/B站链接→后台 yt-dlp 解析→以标题入队，
            // 详情参数（3D 格式等）与本地文件同款编辑
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let lang = state.lang();
                let add_label = crate::i18n::tr(lang, "Add URL").to_string();
                let proxy_label = icon_text(icons::PROXY, crate::i18n::tr(lang, "Proxy"));
                // 宽度预算：输入框 + 代理钮 + 添加链接钮同排不溢出
                let btn_font = egui::TextStyle::Button.resolve(ui.style());
                let btn_pad = ui.spacing().button_padding.x * 2.0;
                let text_w = |s: &str| ui.fonts_mut(|f| {
                    f.layout_no_wrap(s.to_owned(), btn_font.clone(), egui::Color32::WHITE).size().x + btn_pad
                });
                let input_w = (ui.available_width()
                    - text_w(&add_label)
                    - text_w(&proxy_label)
                    - 6.0 * 2.0
                    - 4.0)
                    .max(120.0);
                let resp = ui.add_sized(
                    [input_w, metrics::SPACE_LG],
                    egui::TextEdit::singleline(&mut state.online_push_input)
                        .hint_text(crate::i18n::tr(lang, "Paste YouTube / bilibili URL…")),
                );
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let proxy_btn = ui.button(proxy_label);
                proxy_popup(&proxy_btn, state);
                let busy = state.online_push_busy;
                if ui.add_enabled(!busy, egui::Button::new(add_label)).clicked() || (enter && !busy) {
                    state.start_online_push();
                }
                if busy {
                    ui.spinner();
                }
                if let Some(err) = &state.online_push_error {
                    ui.label(egui::RichText::new(err).size(metrics::FONT_SMALL).color(colors::danger()));
                }
            });
            ui.add_space(metrics::SPACE_SM);

            let mut clicked_job = None;
            let mut remove_job = None;
            egui::ScrollArea::vertical().show(ui, |ui| {
                if state.queue.jobs.is_empty() {
                    // 专业 drop zone：虚线边界大区域——商业转换器的标志性空态。
                    // 操作栏锚底后其空间已预切（v1.0.18），此处只留窄呼吸边距——
                    // 旧 -90 是给内容流末尾按钮让位的魔法数，锚底后双倍扣减
                    // 会让空态区底部横亘一条无意义空带
                    let avail = ui.available_size();
                    let zone_h = (avail.y - metrics::SPACE_LG).max(220.0);
                    let zone_w = avail.x;
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(zone_w, zone_h), egui::Sense::hover());
                    // 虚线边框
                    let painter = ui.painter_at(rect);
                    let rounding = egui::CornerRadius::same(12);
                    let dash_color = colors::border().gamma_multiply(1.35);
                    paint_dashed_rounded_rect(&painter, rect, rounding, dash_color);
                    // 图标容器化（v0.9.21 精炼）——圆角浅底托举大图标，
                    // 裸线条图标在空白区里太单薄是"未完成感"来源
                    let icon_box = egui::Rect::from_center_size(
                        rect.center() - egui::vec2(0.0, 62.0),
                        egui::vec2(88.0, 88.0),
                    );
                    painter.rect_filled(icon_box, 18.0, colors::surface());
                    painter.rect_stroke(
                        icon_box,
                        18.0,
                        egui::Stroke::new(1.0, colors::border()),
                        egui::StrokeKind::Inside,
                    );
                    painter.text(
                        icon_box.center(),
                        egui::Align2::CENTER_CENTER,
                        icons::FILE_VIDEO,
                        egui::FontId::proportional(40.0),
                        colors::accent().gamma_multiply(0.75),
                    );
                    let text_rect = egui::Rect::from_center_size(rect.center() + egui::vec2(0.0, 26.0), egui::vec2(zone_w - 40.0, 80.0));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(text_rect), |ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new(crate::i18n::tr(lang, "Drop video files here"))
                                    .family(egui::FontFamily::Name("semibold".into()))
                                    .size(metrics::FONT_HEADING)
                                    .color(colors::text()),
                            );
                            ui.add_space(metrics::SPACE_SM);
                            ui.label(
                                egui::RichText::new(crate::i18n::tr(lang, "or click Add Files — supports MKV / MP4 / AVI and .srt/.ass subtitles"))
                                    .size(metrics::FONT_SMALL + 0.5)
                                    .color(colors::text_faint()),
                            );
                        });
                    });
                }

                // 串流快照每帧一次——行内徽标的数据源（v1.0.18 队列即片库：
                // 服务器运行时逐行显示 直接可播/实时转码/播放中，3DS 看到的
                // 就是这个列表这件事必须长在队列上而不是第二份清单里）
                let stream_active = state.lan_server.as_ref().is_some_and(|s| s.is_running());
                let (plays, sessions) = if stream_active {
                    let srv = state.lan_server.as_ref().unwrap();
                    (crate::lanserver::infer_playback(&srv.shared), srv.shared.transcoder.snapshot())
                } else {
                    (Vec::new(), Vec::new())
                };
                let jobs_snapshot: Vec<_> = state.queue.jobs.iter().map(|j| (j.id, j.clone())).collect();
                for (id, job) in jobs_snapshot {
                    let is_selected = state.selected == Some(id);
                    let mut frame = card_frame(ui);
                    if is_selected {
                        // 商业级选中态：克制的提亮填充+细发丝边框（拒绝刺眼的粗蓝框）
                        frame = frame
                            .fill(colors::surface_hover().gamma_multiply(0.75))
                            .stroke(egui::Stroke::new(1.0, colors::accent().gamma_multiply(0.55)));
                    }

                    // 注意：不能对整个卡片做 interact——命中测试平局时后注册者优先，
                    // 整卡 interact 会吞掉卡片内所有按钮/下拉的点击（已实测验证）。
                    // 改为 union 被动元素（图标/文件名/信息/进度条）的响应做选中。
                    let resp = frame.show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let mut passive: Option<egui::Response> = None;
                        ui.horizontal(|ui| {
                            // 状态徽标
                            let (icon, color) = match job.status {
                                JobStatus::Queued => (icons::HOURGLASS, colors::text_dim()),
                                JobStatus::Running => (icons::TIMER, colors::accent()),
                                JobStatus::Done => (icons::DONE, colors::success()),
                                JobStatus::Failed => (icons::FAILED, colors::danger()),
                                JobStatus::Cancelled => (icons::CANCELLED, colors::text_faint()),
                            };
                            let icon_resp = egui::Frame::NONE
                                .fill(color.gamma_multiply(0.15))
                                .corner_radius(6)
                                .inner_margin(egui::Margin::same(6))
                                .show(ui, |ui| {
                                    ui.label(egui::RichText::new(icon).size(17.0).color(color));
                                })
                                .response;
                            let info_resp = ui.vertical(|ui| {
                                // 文件名独占第一行——DEMO 徽章挪第二行（v0.9.21 重叠事故：
                                // 徽章~50px+42字符截断在字号+0.5 后总宽撞进右侧 150px 预设下拉区，
                                // 左右两段无宽度管理各自为政。第二行大小信息短、天然免疫）
                                // sense(click)：文件名显式纳入点击链+手型光标 affordance。
                                // 诚实注记：hit_test 源码实证 hover 组件不是 click 候选、
                                // 不可能遮挡下层 interact，且 harness 阴性对照复现不了用户
                                // 实测的"点文件名无反应"——真机故障疑似 macOS 未聚焦窗口
                                // 首击被点击穿透吞掉的多实例叠放假象，但显式点击链+光标
                                // 反馈本身是正确 UX，保留为防御性增强
                                // 远程条目站点徽标（URL Relay——B站粉底/YouTube 红底字符牌，
                                // 与机上列表同款视觉语言；不用官方 logo 是商标纪律）
                                let is_remote = job.remote.is_some();
                                let name_resp = ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    // 远程条目站点徽标（URL Relay——B站粉底/YouTube 红底字符牌，
                                    // 与机上列表同款视觉语言；不用官方 logo 是商标纪律）
                                    if let Some(r) = &job.remote {
                                        let (tag, bg) = match r.site {
                                            crate::lanserver::remote::Site::Bilibili => ("B", egui::Color32::from_rgb(251, 114, 153)),
                                            crate::lanserver::remote::Site::YouTube => ("Y", egui::Color32::from_rgb(230, 60, 60)),
                                        };
                                        egui::Frame::NONE
                                            .fill(bg)
                                            .corner_radius(4)
                                            .inner_margin(egui::Margin::symmetric(4, 1))
                                            .show(ui, |ui| {
                                                ui.label(egui::RichText::new(tag).size(metrics::FONT_SMALL).color(egui::Color32::WHITE).strong());
                                            });
                                    }
                                    ui.add(egui::Label::new(
                                        semibold(truncate_name(&job.file_name(), 42), metrics::FONT_BODY).color(colors::text()),
                                    ).sense(egui::Sense::click()))
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                }).inner;
                                let _ = is_remote;
                                if name_resp.clicked() {
                                    clicked_job = Some(id);
                                }
                                // 大小 → 预估 + 进度
                                let probe = state.probes.get(&id);
                                let size_text = if let Some(r) = &job.remote {
                                    // 远程无本地文件尺寸——时长+UP主是用户关心的事实
                                    let mut s = r.duration_fmt();
                                    if !r.uploader.is_empty() {
                                        s.push_str(&format!(" · {}", truncate_name(&r.uploader, 16)));
                                    }
                                    s
                                } else {
                                    probe.map(|p| human_size(p.size_bytes)).unwrap_or_else(|| "?".into())
                                };
                                let est = probe.and_then(|p| {
                                    state.registry.get(&job.preset_id).map(|preset| {
                                        human_size(estimate_output_size(preset, p.duration_secs))
                                    })
                                }).unwrap_or_else(|| "?".into());
                                // v0.6：转换尺寸故事用等宽数字——关键数据的视觉分量
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    crate::ui::theme::mono_text(ui, &size_text);
                                    ui.label(egui::RichText::new("→").size(metrics::FONT_SMALL).color(colors::accent()));
                                    crate::ui::theme::mono_text(ui, format!("~{est}"));
                                    if job.is_demo() {
                                        status_badge(ui, "DEMO", colors::warning());
                                    }
                                    // 串流状态徽标——优先级：播放中>转码中>直接可播>实时转码
                                    if stream_active {
                                        let playing = plays.iter().find(|p| p.item == id);
                                        let transcoding = sessions.iter().any(|((i, _), done, failed, _, _)| *i == id && !*done && !*failed);
                                        let direct = matches!(job.status, JobStatus::Done)
                                            && !job.is_demo()
                                            && job.output_path.as_ref().is_some_and(|p| p.exists());
                                        if let Some(p) = playing {
                                            status_badge(ui, &format!("{} {} {}", icons::PLAY, p.device.label(), p.position_desc), colors::accent());
                                        } else if transcoding {
                                            status_badge(ui, &format!("{} {}", icons::BROADCAST, t!(lang, "transcoding")), colors::warning());
                                        } else if direct {
                                            status_badge(ui, &format!("{} {}", icons::BROADCAST, t!(lang, "Direct play")), colors::success());
                                        } else {
                                            status_badge(ui, &format!("{} {}", icons::BROADCAST, t!(lang, "Live transcode")), colors::text_dim());
                                        }
                                    }
                                });
                            }).response;
                            passive = Some(icon_resp.union(info_resp));

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                // 运行中不可移除
                                if job.status != JobStatus::Running && ui.small_button(icons::CLOSE).clicked() {
                                    remove_job = Some(id);
                                }
                                // 预设下拉（排队中可改）
                                if matches!(job.status, JobStatus::Queued) {
                                    let ids = state.registry.ids();
                                    let cur = job.preset_id.clone();
                                    egui::ComboBox::from_id_salt(("preset", id))
                                        .width(150.0)
                                        .height(crate::ui::preset_combo_height(ui, ids.len()))
                                        .selected_text(egui::RichText::new(state.registry.get(&cur).map(|p| crate::i18n::localized_preset_name(state.lang(), &p.meta.name)).unwrap_or(cur.clone())).size(metrics::FONT_SMALL).color(colors::text_dim()))
                                        .show_ui(ui, |ui| {
                                            for pid in ids {
                                                let name = state.registry.get(&pid).map(|p| crate::i18n::localized_preset_name(state.lang(), &p.meta.name)).unwrap_or(pid.clone());
                                                if ui.selectable_label(cur == pid, &name).clicked()
                                                    && let Some(j) = state.queue.get_mut(id) {
                                                        j.preset_id = pid;
                                                    }
                                            }
                                        });
                                } else {
                                    dim_text(ui, state.registry.get(&job.preset_id).map(|p| crate::i18n::localized_preset_name(state.lang(), &p.meta.name)).unwrap_or(job.preset_id.clone()));
                                }
                            });
                        });

                        // 进度条
                        let tail = if job.status == JobStatus::Running {
                            let eta = job.eta_secs.map(|e| crate::i18n::trf(lang, "ETA {}", &[&human_duration(e as f64)])).unwrap_or_default();
                            // v0.6 方向6：进度加厚+全宽——转换中的状态感是卡片的主角
                            Some(ui.add(
                                egui::ProgressBar::new(job.progress)
                                    .desired_height(22.0)
                                    .desired_width(ui.available_width())
                                    .corner_radius(6)
                                    .text(egui::RichText::new(format!("{:.0}%{eta}", job.progress * 100.0)).size(metrics::FONT_SMALL).strong())
                                    .animate(true)
                                    .fill(colors::progress()),
                            ))
                        } else if job.status == JobStatus::Done && !job.is_demo() {
                            // demo 完成不显示 Completed——试转产物是验证品而非
                            // 转换成果，DEMO 徽章已表明身份（v1.0.2 用户实证：
                            // 试转后列表出现 Completed 造成"已完成正式转换"误读）
                            Some(ui.label(egui::RichText::new(t!(lang, "Completed")).size(metrics::FONT_SMALL).color(colors::success())))
                        } else if job.status == JobStatus::Failed {
                            job.error.as_ref().map(|err| ui.label(egui::RichText::new(truncate_name(err, 90)).size(metrics::FONT_SMALL).color(colors::danger())))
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

                    if let Some(passive) = resp.inner
                        && passive.interact(egui::Sense::click()).clicked() {
                            clicked_job = Some(id);
                        }
                    ui.add_space(metrics::SPACE_SM);
                }
            });

            // v0.6 方向1：队列非空但剩余空间充足时，底部拖放水印消灭黑色虚空
            if !state.queue.jobs.is_empty() {
                let avail = ui.available_size();
                if avail.y > 130.0 {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(avail.x.min(640.0), (avail.y - 20.0).min(200.0)), egui::Sense::hover());
                    let painter = ui.painter_at(rect);
                    let dash_color = colors::border().gamma_multiply(0.85);
                    paint_dashed_rounded_rect(&painter, rect, egui::CornerRadius::same(10), dash_color);
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        crate::i18n::tr(state.lang(), "Drop more files here"),
                        egui::FontId::proportional(metrics::FONT_BODY),
                        colors::text_faint().gamma_multiply(0.7),
                    );
                }
            }
            if let Some(id) = clicked_job {
                state.selected = Some(id);
            }
            if let Some(id) = remove_job {
                state.remove_job(id);
            }
        });
}

/// 代理面板——点击代理按钮弹出，分站独立选择（YouTube / bilibili）。
/// 选择即时保存；自定义 URL 走文本输入，改动即时落盘。
fn proxy_popup(anchor: &egui::Response, state: &mut AppState) {
    egui::Popup::from_toggle_button_response(anchor)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(4.0)
        .show(|ui| {
            ui.set_min_width(300.0);
            ui.label(semibold(t!(state.lang(), "Proxy"), metrics::FONT_HEADING));
            ui.add_space(metrics::SPACE_XS);
            proxy_site_controls(ui, state, crate::lanserver::remote::Site::YouTube, "YouTube");
            ui.add_space(metrics::SPACE_SM);
            proxy_site_controls(ui, state, crate::lanserver::remote::Site::Bilibili, "bilibili");
        });
}

fn proxy_kind(setting: &str) -> &'static str {
    match setting {
        "auto" => "auto",
        "direct" => "direct",
        _ => "custom",
    }
}

/// 单站代理控件：Auto（系统/环境）/ Direct / Custom（URL）
fn proxy_site_controls(
    ui: &mut egui::Ui,
    state: &mut AppState,
    site: crate::lanserver::remote::Site,
    title: &str,
) {
    let lang = state.lang();
    ui.label(semibold(title, metrics::FONT_BODY).color(colors::text_dim()));
    let current = state.proxy_setting(site).to_string();
    let mut next = proxy_kind(&current).to_string();
    let opts: [(String, &str); 3] = [
        ("auto".into(), crate::i18n::tr(lang, "Auto")),
        ("direct".into(), crate::i18n::tr(lang, "Direct")),
        ("custom".into(), crate::i18n::tr(lang, "Custom")),
    ];
    let opts_ref: Vec<(String, &str)> = opts.iter().map(|(v, l)| (v.clone(), *l)).collect();
    if crate::ui::theme::segmented(ui, &mut next, &opts_ref) {
        let value = match next.as_str() {
            "auto" => "auto".to_string(),
            "direct" => "direct".to_string(),
            _ => {
                if proxy_kind(&current) == "custom" {
                    current.clone()
                } else {
                    "http://127.0.0.1:7890".to_string()
                }
            }
        };
        state.set_proxy_setting(site, value);
    }
    let current = state.proxy_setting(site).to_string();
    if proxy_kind(&current) == "custom" {
        let mut url = current;
        let resp = ui.add(
            egui::TextEdit::singleline(&mut url)
                .hint_text("http://127.0.0.1:7890")
                .desired_width(ui.available_width().max(200.0)),
        );
        if resp.changed() {
            state.set_proxy_setting(site, url);
        }
    }
}

pub fn truncate_name(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        name.to_string()
    } else {
        let truncated: String = name.chars().take(max - 1).collect();
        format!("{truncated}…")
    }
}


/// 虚线圆角矩形边框（drop zone 用）——egui 无内置虚线，沿边手工画段
fn paint_dashed_rounded_rect(painter: &egui::Painter, rect: egui::Rect, _rounding: egui::CornerRadius, color: egui::Color32) {
    let dash = 7.0;
    let gap = 5.0;
    let stroke = egui::Stroke::new(1.5, color);
    // 简化：四边直线虚线（忽略圆角弧段的虚线化——视觉差异微小）
    let inset = rect.shrink(1.0);
    for (a, b) in [
        (inset.left_top(), inset.right_top()),
        (inset.right_top(), inset.right_bottom()),
        (inset.right_bottom(), inset.left_bottom()),
        (inset.left_bottom(), inset.left_top()),
    ] {
        let delta = b - a;
        let len = delta.length();
        let dir = delta / len;
        let mut d = 0.0;
        while d < len {
            let start = a + dir * d;
            let end = a + dir * (d + dash).min(len);
            painter.line_segment([start, end], stroke);
            d += dash + gap;
        }
    }
}
