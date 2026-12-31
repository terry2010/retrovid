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
const FORM_LABEL_W: f32 = 74.0;
/// 控制区右缘留白（v0.6.2）
const FORM_RIGHT_MARGIN: f32 = 4.0;

/// 表单控制区统一宽度（v0.6.2 用户反馈）——必须在 horizontal 之外测量：
/// 全部行共享同一宽度，左右两缘构造性像素对齐，不再各行自算参差的。
/// 表单行内间距（v0.6.2）——常量而非环境读取：闭包内显式钉死同一值，
/// 不受任何外层/前序行 spacing_mut 污染，左右缘对齐是构造性保证的。
const FORM_SPACING: f32 = 8.0;

fn form_ctrl_width(ui: &egui::Ui) -> f32 {
    let row_w = ui.available_width();
    (row_w - FORM_LABEL_W - FORM_SPACING - FORM_RIGHT_MARGIN).max(80.0)
}

fn section_icon(ui: &mut egui::Ui, badge: &str) {
    // v0.6.2 根因修复终版：egui 0.38 的 allocate_ui/scope 都按"内容实际使用"
    // 空间回填布局——固定列经子 ui 必然失效（accesskit 实测左缘随徽章宽漂移）。
    // 唯一零歧义路径：allocate_exact_size 推进游标 + painter 手绘制矩形内，
    // 徽章根本不参与布局系统。
    let (rect, _) = ui.allocate_exact_size(egui::vec2(FORM_LABEL_W, 22.0), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter_at(rect);
    let font = egui::FontId::proportional(metrics::FONT_SMALL);
    let galley = painter.layout_no_wrap(badge.to_string(), font.clone(), colors::text_dim());
    let pad_x = 4.0;
    let pad_y = 2.0;
    let bw = galley.size().x + pad_x * 2.0;
    let bh = galley.size().y + pad_y * 2.0;
    let by = rect.top() + (rect.height() - bh) / 2.0;
    let badge_rect = egui::Rect::from_min_size(egui::pos2(rect.left(), by), egui::vec2(bw, bh));
    painter.rect_stroke(badge_rect, 3.0, egui::Stroke::new(1.0, colors::border()), egui::StrokeKind::Inside);
    painter.galley(
        egui::pos2(badge_rect.left() + pad_x, badge_rect.top() + pad_y),
        galley,
        colors::text_dim(),
    );
}

/// 右侧详情面板
pub fn show(ui: &mut egui::Ui, state: &mut AppState, test_dialog: &mut Option<TestDialogState>) {
    let lang = state.lang();
    egui::Panel::right("detail_panel")
        .default_size(385.0)
        .frame(egui::Frame::NONE.fill(colors::bg_panel()).inner_margin(egui::Margin::same(metrics::SPACE_MD as i8)))
        .show(ui, |ui| {
            let Some(id) = state.selected else { return };
            let Some(job) = state.queue.get(id).cloned() else { return };
            let probe = state.probes.get(&id).cloned();

            ui.label(semibold(t!(lang, "Details"), metrics::FONT_HEADING));
            ui.add_space(metrics::SPACE_XS);
            show_hero_summary(ui, state, id, &job, probe.as_ref(), lang);
            ui.add_space(metrics::SPACE_XS);

            // 内容区：滚动区限高+剩余空间填充——按钮真正钉在底部（#12）
            // 宽度判决前置——窄面板第二排溢出即升三排（重叠事故根修），
            // 滚动区预切高度必须按同一判决留出第三排
            let open_label = icon_text(icons::FOLDER_OPEN, t!(lang, "Open Folder"));
            let remove_label = icon_text(icons::CLOSE, t!(lang, "Remove"));
            let full_label = icon_text(icons::PLAY, t!(lang, "Full Conversion"));
            let row2_need = measure_btn_row(ui, &[open_label.clone(), remove_label.clone(), full_label.clone()]);
            let row2_fits = row2_need <= ui.available_width();
            let btn_h = if row2_fits { 104.0 } else { 104.0 + 30.0 }; // 两排/三排+分隔线+间距实测占用
            let avail = ui.available_height();
            egui::ScrollArea::vertical()
                .max_height((avail - btn_h).max(120.0))
                .show(ui, |ui| {
                    // 失败错误卡（v1.0.1 审计修复）——此前 job.error 只在队列行
                    // 内联展示且 truncate 90 字符：exit 前缀吃掉 30，ffmpeg 真实
                    // 错误在 stderr 尾部=几乎必然全截。用户点击失败任务排查=
                    // 零诊断信息。详情面板是排查的自然落点——完整错误必须在此
                    if job.status == JobStatus::Failed
                        && let Some(err) = &job.error {
                        egui::Frame::NONE
                            .fill(colors::danger().gamma_multiply(0.08))
                            .corner_radius(metrics::ROUNDING_CARD)
                            .inner_margin(egui::Margin::symmetric(metrics::SPACE_MD as i8, metrics::SPACE_SM as i8))
                            .stroke(egui::Stroke::new(1.0, colors::danger().gamma_multiply(0.4)))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(egui::RichText::new(t!(lang, "Error details")).size(metrics::FONT_SMALL).color(colors::danger()).strong());
                                ui.add_space(2.0);
                                // 等宽+可选中——用户要复制去搜索/报告
                                ui.add(egui::Label::new(
                                    egui::RichText::new(err).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::text()),
                                ).selectable(true).wrap());
                            });
                        ui.add_space(metrics::SPACE_SM);
                    }
                    // 远程条目（URL Relay 队列合并）——字幕区块与本地同款：
                    // 用户拖入的 .srt/.ass 经下载落盘后的本地转换链零分叉工作，
                    // 串流 vtt 路由读外挂文件本身亦与视频来源无关；
                    // 平台原生字幕轨（YouTube/B站 CC）见 show_subtitle_section 内分支。
                    // 音轨选择无链——下载轨是 yt-dlp 格式选择的单轨产物，无多轨可择
                    let is_remote = job.remote.is_some();
                    show_input_section(ui, id, &job, probe.as_ref(), lang, state.file_opener_available);
                    ui.add_space(metrics::SPACE_SM);
                    show_output_section(ui, state, id, &job, probe.as_ref(), lang);
                    if !is_remote {
                        ui.add_space(metrics::SPACE_SM);
                        show_audio_section(ui, state, id, &job, probe.as_ref(), lang);
                    }
                    show_input3d_section(ui, state, id, &job, lang);
                    show_subtitle_section(ui, state, id, &job, probe.as_ref(), lang);
                    ui.add_space(metrics::SPACE_SM);
                    show_streaming_section(ui, state, id, &job, lang);
                });
            // 内容不足时填充剩余空间，把按钮区推到底部
            let filler = (ui.available_height() - btn_h).max(0.0);
            ui.allocate_space(egui::vec2(1.0, filler));

            // —— 底部固定按钮区（#12）——
            // v0.9.21 用户裁决布局：第一排试转动作，第二排工具按钮（带文字）在左、
            // 主角"完整转换"小按钮右对齐——经典对话框按钮排范式（次级左/主确认右）。
            // 注：全宽英雄方案已废弃——centered_and_justified 垂直拉伸事故的教训见 theme 注释
            ui.separator();
            ui.add_space(metrics::SPACE_SM);
            let is_running = matches!(job.status, JobStatus::Running);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui.small_button(icon_text(icons::TEST, t!(lang, "Test Conversion"))).clicked() {
                    *test_dialog = Some(TestDialogState::new(id));
                }
                if ui.add_enabled(!is_running, egui::Button::new(icon_text(icons::TIMER, t!(lang, "Test 10s"))).small()).clicked() {
                    state.start_job(id, Some(10));
                }
            });
            ui.add_space(metrics::SPACE_XS);
            // 第二排自适应——egui 水平溢出不换行直接重叠（用户窄面板实证：
            // Full Conversion 叠在 Remove 上）。宽度够=经典对话框范式
            // （次级左/主确认右同排）；不够=主角独立行右对齐，零重叠优雅降级。
            // 判决与滚动区预切同源（row2_fits），两态高度一致
            let render_utility = |ui: &mut egui::Ui, state: &mut AppState| {
                // 启用条件（用户裁决）：输出目录里有文件即可打开——不管是不是
                // 本应用转换的。read_dir().next() 只取首项，大目录也是 O(1)
                let dir = output_dir_of(state, &job);
                // 双重可开条件：目录非空 + 系统打开器存在（linux 无 xdg-open/gio
                // 时灰显而非假动作——2026-12-15 审计根修）。两因分别给 tooltip
                let opener_ok = state.file_opener_available;
                let openable = dir_nonempty(&dir) && opener_ok;
                let btn = egui::Button::new(open_label.clone()).small();
                let resp = ui.add_enabled(openable, btn);
                let resp = if !opener_ok {
                    resp.on_disabled_hover_text(t!(lang, "No file manager opener found — install xdg-utils (restart app after installing)"))
                } else {
                    resp
                };
                if resp.clicked()
                    && let Err(e) = crate::procx::open_in_file_manager(&dir)
                {
                    tracing::warn!("打开文件夹失败: {e}");
                }
                if ui.add_enabled(!is_running, egui::Button::new(remove_label.clone()).small()).clicked() {
                    state.remove_job(id);
                }
            };
            if row2_fits {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    render_utility(ui, state);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_button_enabled(ui, !is_running, full_label.clone()).clicked() {
                            state.start_job(id, None);
                        }
                    });
                });
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    render_utility(ui, state);
                });
                ui.add_space(metrics::SPACE_XS);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary_button_enabled(ui, !is_running, full_label.clone()).clicked() {
                        state.start_job(id, None);
                    }
                });
            }
        });
}

/// 按钮行宽度预算（纯测量，零分配）——egui 水平溢出不换行直接重叠
/// （详情面板窄化实证事故），必须先知宽度再选布局。
/// small/普通按钮水平规则相同：text+button_padding.x×2（egui 0.38 实证
/// CLASS_SMALL 只削垂直 padding）——icon_text 已把图标编进字符串,
/// galley 测量全串即真实宽度。buffer 覆盖字距舍入
fn measure_btn_row(ui: &egui::Ui, labels: &[String]) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let pad = ui.spacing().button_padding.x * 2.0;
    let spacing = 6.0; // 调用点 item_spacing.x 契约
    let text_w: f32 = labels.iter().map(|l| {
        ui.fonts_mut(|f| f.layout_no_wrap(l.clone(), font.clone(), egui::Color32::WHITE)).size().x + pad
    }).sum();
    text_w + spacing * labels.len().saturating_sub(1) as f32 + 4.0
}

// ——— 输入区（#13）：图标行+紧凑两行，点击展开完整信息 ———
/// 英雄转换摘要卡（v0.6 视觉重构）——转换故事的视觉锚点：
/// 输入格式/尺寸 → 输出预设/分辨率，一行读懂"这个文件会变成什么"
fn show_hero_summary(ui: &mut egui::Ui, state: &AppState, id: u64, job: &crate::queue::Job, probe: Option<&crate::ffmpeg::probe::ProbeResult>, lang: crate::i18n::Lang) {
    let _ = id;
    let in_desc = probe.map(|p| format!("{}×{}", p.width, p.height)).unwrap_or_else(|| "?".into());
    let in_size = probe.map(|p| human_size(p.size_bytes)).unwrap_or_else(|| "?".into());
    let preset = state.registry.get(&job.preset_id);
    let preset_name = preset.map(|p| crate::i18n::localized_preset_name(lang, &p.meta.name)).unwrap_or_else(|| job.preset_id.clone());
    let (out_dims, container) = preset.map(|p| {
        let dims = if p.video.width == 0 || p.video.height == 0 {
            probe.map(|pr| format!("{}×{}", pr.width, pr.height)).unwrap_or_else(|| t!(lang, "source size").to_string())
        } else {
            format!("{}×{}", p.video.width, p.video.height)
        };
        (dims, p.container.extension.to_uppercase())
    }).unwrap_or_else(|| ("?".into(), "?".into()));
    let est = probe.and_then(|p| preset.map(|pr| human_size(estimate_output_size(pr, p.duration_secs)))).unwrap_or_else(|| "?".into());
    // 输入 3D 格式标签（Auto 时显示识别结果）
    let input_fmt = match job.input3d {
        Input3DFormat::Auto => job.detected3d.map(|d| crate::i18n::tr(lang, d.label()).to_string()),
        f => Some(crate::i18n::tr(lang, f.label()).to_string()),
    };

    egui::Frame::NONE
        .fill(crate::ui::theme::accent_dim())
        .corner_radius(metrics::ROUNDING_CARD)
        .inner_margin(egui::Margin::symmetric(metrics::SPACE_MD as i8, metrics::SPACE_SM as i8 + 2))
        .stroke(egui::Stroke::new(1.0, colors::accent().gamma_multiply(0.35)))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // 第一行：输入规格 → 输出规格（大字半粗）
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(egui::RichText::new(&in_desc).family(egui::FontFamily::Monospace).size(metrics::FONT_BODY).color(colors::text()).strong());
                if let Some(f) = &input_fmt {
                    ui.label(egui::RichText::new(f).size(metrics::FONT_SMALL).color(colors::text_dim()));
                }
                ui.label(egui::RichText::new("→").size(metrics::FONT_BODY).color(colors::accent()).strong());
                ui.label(egui::RichText::new(&out_dims).family(egui::FontFamily::Monospace).size(metrics::FONT_BODY).color(colors::text()).strong());
                ui.label(egui::RichText::new(&container).size(metrics::FONT_SMALL).color(colors::text_dim()));
            });
            ui.add_space(2.0);
            // 第二行：尺寸变化+预设（等宽数字给视觉分量）
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(egui::RichText::new(&in_size).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::text_dim()));
                ui.label(egui::RichText::new("→").size(metrics::FONT_SMALL).color(colors::accent()));
                ui.label(egui::RichText::new(format!("~{est}")).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::text()).strong());
                ui.label(egui::RichText::new("·").color(colors::text_faint()));
                ui.label(egui::RichText::new(preset_name).size(metrics::FONT_SMALL).color(colors::text_dim()));
            });
        });
}

fn show_input_section(ui: &mut egui::Ui, id: u64, job: &crate::queue::Job, probe: Option<&crate::ffmpeg::probe::ProbeResult>, lang: crate::i18n::Lang, opener_ok: bool) {
    let is_open = expanded(ui, id, "input");
    let mut toggled = false;
    ui.horizontal(|ui| {
        section_icon(ui, t!(lang, "Input"));
        // 右簇先行布局（v1.2 拥挤事故根修）——箭头+动作钮先占右缘,
        // 文件名在剩余全宽内 truncate 省略:旧版先放行文件名自然宽,
        // CJK 30 字≈300px 吃满后右簇压字重叠（用户截图实证）。
        // 结构化分离=文件名与右簇几何上不可能相碰
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Label::new(egui::RichText::new(if is_open { icons::COLLAPSE } else { icons::EXPAND }).size(metrics::FONT_SMALL).color(colors::text_faint())).sense(egui::Sense::click())).clicked() {
                toggled = true;
            }
            // 来源动作钮（v1.2 用户裁决）——输入区是来源的自然上下文位：
            // 远程条目=复制页面链接（书签语义 url 即身份），本地条目=
            // 打开视频所在文件夹。与底部输出目录"Open Folder"语义分离
            // 真实按钮铬（v1.2 用户实证根修）——dim 单字形 label 与折叠箭头
            // 视觉同形同色=用户找不到已交付功能（真机投诉实证）。small_button
            // 边框是"可点"的唯一可靠视觉信号；icon+文字短语消除语义猜测
            if let Some(r) = &job.remote {
                let b = ui.small_button(icons::COPY)
                    .on_hover_text(t!(lang, "Copy Link"));
                if b.clicked() {
                    ui.ctx().copy_text(r.url.clone());
                }
            } else {
                let parent = job.input.parent().map(|p| p.to_path_buf());
                let ok = opener_ok && parent.is_some();
                let b = ui.add_enabled(ok, egui::Button::new(icons::FOLDER_OPEN).small())
                    .on_hover_text(t!(lang, "Open Containing Folder"));
                if b.clicked()
                    && let Some(dir) = parent
                    && let Err(e) = crate::procx::open_in_file_manager(&dir)
                {
                    tracing::warn!("打开所在文件夹失败: {e}");
                }
            }
            // #9：首行始终显示文件名（展开态不再用区名顶替）——完整名在下方详情折行。
            // 剩余全宽 allocate+truncate——rtl 布局内占满余量,文本从左缘起排,
            // 视觉即徽章后自然位;省略号自适应任何面板宽
            let nw = (ui.available_width() - 4.0).max(30.0);
            // sense(click) 让行成为真实可点击节点（真实鼠标+accesskit 测试均可触达）
            let name_resp = ui.add_sized([nw, 20.0], egui::Label::new(semibold(job.file_name(), metrics::FONT_BODY).color(colors::text())).truncate().sense(egui::Sense::click()))
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if name_resp.clicked() {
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
        // 来源路径/URL行+文字动作钮（v1.2——展开区全宽无拥挤,
        // 文字标签消灭图标语义猜测;区首图标铬钮是常显快速通道）。
        // 必须在折叠感应容器之外——容器整体 interact 按命中平局
        // 后注册优先吞并内部按钮点击（AGENTS.md 在册事故模式）
        // 按钮钉右缘（用户裁决"挪到详情右面"）——rtl 布局按钮先行,
        // 路径/URL 在剩余全宽 truncate——结构化零压字,右缘对齐是
        // 经典对话框动作位范式
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(r) = &job.remote {
                if ui.small_button(icon_text(icons::COPY, t!(lang, "Copy Link"))).clicked() {
                    ui.ctx().copy_text(r.url.clone());
                }
                let uw = (ui.available_width() - 4.0).max(30.0);
                ui.add_sized([uw, 16.0], egui::Label::new(egui::RichText::new(&r.url).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::text_faint())).truncate())
                    .on_hover_text(&r.url);
            } else if let Some(dir) = job.input.parent().map(|p| p.to_path_buf()) {
                if ui.add_enabled(opener_ok, egui::Button::new(icon_text(icons::FOLDER_OPEN, t!(lang, "Open Containing Folder"))).small()).clicked()
                    && let Err(e) = crate::procx::open_in_file_manager(&dir)
                {
                    tracing::warn!("打开所在文件夹失败: {e}");
                }
                let txt = dir.to_string_lossy().to_string();
                let uw = (ui.available_width() - 4.0).max(30.0);
                ui.add_sized([uw, 16.0], egui::Label::new(egui::RichText::new(&txt).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::text_faint())).truncate())
                    .on_hover_text(&txt);
            }
        });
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
    let preset_name = state.registry.get(&cur_preset).map(|p| crate::i18n::localized_preset_name(lang, &p.meta.name))
        .unwrap_or_else(|| cur_preset.clone());

    let ctrl_w = form_ctrl_width(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = FORM_SPACING;
        section_icon(ui, t!(lang, "Output"));
        egui::ComboBox::from_id_salt("detail_preset")
            .width(ctrl_w)
            .height(crate::ui::preset_combo_height(ui, state.registry.ids().len()))
            .truncate()
            .selected_text(&preset_name)
            .show_ui(ui, |ui| {
                for pid in state.registry.ids() {
                    let name = state.registry.get(&pid).map(|p| crate::i18n::localized_preset_name(lang, &p.meta.name)).unwrap_or(pid.clone());
                    if ui.selectable_label(cur_preset == pid, &name).clicked()
                        && let Some(j) = state.queue.get_mut(id) {
                            j.preset_id = pid;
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
                            v = strip_output_extension(&v, &ext);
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
                            // v0.5.0 审计修复：进入编辑态时清掉上次会话的残留文本——
                            // 否则重新打开显示的是陈旧输入而非当前文件名
                            ui.ctx().data_mut(|d| {
                                d.insert_temp(edit_key, true);
                                d.remove::<String>(egui::Id::unique(("outname_text", id)));
                            });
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
    let ctrl_w = form_ctrl_width(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = FORM_SPACING;
        section_icon(ui, t!(lang, "Audio"));
        egui::ComboBox::from_id_salt("audio_track")
            .width(ctrl_w)
            .truncate()
            .selected_text(truncate_name(&cur_label, 28))
            .show_ui(ui, |ui| {
                if ui.selectable_label(cur_track.is_none(), t!(lang, "Default (first track)")).clicked()
                    && let Some(j) = state.queue.get_mut(id) {
                        j.audio_track = None;
                    }
                for a in &p.audio_streams {
                    if ui.selectable_label(cur_track == Some(a.index), a.label()).clicked()
                        && let Some(j) = state.queue.get_mut(id) {
                            j.audio_track = Some(a.index);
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
    // 单行：输入格式 → 输出格式（v0.4.9 回退——用户澄清要的是**弹层**加长而非控件加宽）
    // v0.6：两行垂直布局——半宽 130px 下长格式名必裁切（截图实证），
    // 可读性优先于行数；每行=小标签+全宽下拉。弹层保持 420 一屏尽览
    // v0.6.1 用户反馈：3D 收回单行——badge+输入半宽+→+输出半宽。
    // 按钮内长文本截断由用户明确接受（弹层完整显示+420px 高度保留）。
    // 行宽在行外测量——egui 0.38 Panel 按内容自适应，行内 available_width 计算
    // 若漏算间距/箭头会溢出几像素，面板每帧被撑大形成反馈循环（实测撑满全窗）。
    // 预算 30px 覆盖箭头(~9)+三处间距(18)+取整余量，保证行总宽恒小于面板宽。
    let ctrl_w = form_ctrl_width(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = FORM_SPACING;
        section_icon(ui, "3D");
        // 箭头固定 12px 容器——两半+间距+箭头精确拼满 ctrl_w，右缘与其余行像素对齐。
        // v0.9.21 修正：预算必须精确等于箭头宽 12（原 18 留 6px 隐性缺口——
        // 旧设计靠内容过宽"凑巧"填满缺口对齐，字号+0.5 后过宽失控变溢出。
        // 385 面板下 half=121 内容零过宽，精确拼满才可能像素对齐）
        let half = ((ctrl_w - 12.0 - 2.0 * FORM_SPACING) / 2.0).max(60.0);
        egui::ComboBox::from_id_salt("input3d")
            .width(half)
            .truncate()
            .height(420.0)
            .selected_text(if cur3d == Input3DFormat::Auto { auto_label.clone() } else { crate::i18n::tr(lang, cur3d.label()).to_string() })
            .show_ui(ui, |ui| {
                for fmt in Input3DFormat::ALL {
                    let label = if *fmt == Input3DFormat::Auto { auto_label.clone() } else { crate::i18n::tr(lang, fmt.label()).to_string() };
                    if ui.selectable_label(cur3d == *fmt, label).clicked()
                        && let Some(j) = state.queue.get_mut(id) {
                            j.input3d = *fmt;
                        }
                }
            });
        ui.allocate_ui(egui::vec2(12.0, 20.0), |ui| {
            ui.centered_and_justified(|ui| {
                ui.label(egui::RichText::new("→").size(metrics::FONT_SMALL).color(colors::accent()));
            });
        });
        egui::ComboBox::from_id_salt("output3d")
            .width(half)
            .truncate()
            .height(420.0)
            .selected_text(if out_cur == Output3DFormat::Auto { out_auto_label.clone() } else { crate::i18n::tr(lang, out_cur.label()).to_string() })
            .show_ui(ui, |ui| {
                for fmt in Output3DFormat::ALL {
                    let label = if *fmt == Output3DFormat::Auto { out_auto_label.clone() } else { crate::i18n::tr(lang, fmt.label()).to_string() };
                    if ui.selectable_label(out_cur == *fmt, label).clicked()
                        && let Some(j) = state.queue.get_mut(id) {
                            j.output3d = *fmt;
                        }
                }
            });
    });
    if job.input3d.is_anaglyph() {
        ui.label(egui::RichText::new(t!(lang, "Anaglyph-to-SBS outputs grayscale")).size(metrics::FONT_SMALL).color(colors::warning()));
    }
}

/// 目录存在且非空（含任意文件——不论是否本应用产出）——
/// read_dir().next() 只取首项，大目录 O(1)
fn dir_nonempty(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir).map(|mut it| it.next().is_some()).unwrap_or(false)
}

/// 输出目录解析——任务有过输出则取其父目录，否则全局输出目录
fn output_dir_of(state: &AppState, job: &crate::queue::Job) -> std::path::PathBuf {
    job.output_path.as_ref()
        .and_then(|p| p.parent().map(|x| x.to_path_buf()))
        .unwrap_or_else(|| state.settings.output_dir.clone())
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
    let ctrl_w = form_ctrl_width(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = FORM_SPACING;
        section_icon(ui, t!(lang, "Subtitle"));
        egui::ComboBox::from_id_salt("sub_source")
            .width(ctrl_w)
            .truncate()
            .selected_text(truncate_name(&source_label, 24))
            .show_ui(ui, |ui| {
                if ui.selectable_label(matches!(job.subtitles.source, SubtitleSource::None), t!(lang, "None")).clicked()
                    && let Some(j) = state.queue.get_mut(id) {
                        j.subtitles.source = SubtitleSource::None;
                    }
                if let Some(p) = probe {
                    for st in &p.subtitle_streams {
                        let label = if st.is_image { format!("{}{}", st.label(), t!(lang, "image ⚠")) } else { st.label() };
                        let selected = matches!(&job.subtitles.source, SubtitleSource::Embedded { track } if *track == st.index);
                        if ui.selectable_label(selected, trf(lang, "Embedded: {label}", &[&label])).clicked()
                            && let Some(j) = state.queue.get_mut(id) {
                                j.subtitles.source = SubtitleSource::Embedded { track: st.index };
                            }
                    }
                }
                // #3：字幕池——本次会话拖入/选择过的外挂字幕全部列出可选用
                for pool_file in &state.external_subtitles {
                    let name = pool_file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    let selected = matches!(&job.subtitles.source, SubtitleSource::External(p) if p == pool_file);
                    if ui.selectable_label(selected, trf(lang, "External: {}", &[&name])).clicked()
                        && let Some(j) = state.queue.get_mut(id) {
                            j.subtitles.source = SubtitleSource::External(pool_file.clone());
                        }
                }
                // 平台原生字幕（URL Relay 远程条目专属）——点击即拉取，
                // 落缓存后自动置为外挂源并入下方外挂池（权益对齐裁决）
                if job.remote.is_some() {
                    let busy = state.sub_fetch_busy;
                    let label = if busy {
                        t!(lang, "Platform subtitles (fetching…)").to_string()
                    } else {
                        t!(lang, "Platform subtitles (download)").to_string()
                    };
                    ui.add_enabled_ui(!busy, |ui| {
                        if ui.selectable_label(false, label).clicked() {
                            state.start_subtitle_fetch(id);
                        }
                    });
                }
                if ui.selectable_label(false, t!(lang, "External file…")).clicked()
                    && let Some(f) = rfd::FileDialog::new()
                        .add_filter(t!(lang, "Subtitles"), &["srt", "ass", "ssa"])
                        .pick_file()
                    {
                        let pb = f;
                        if !state.external_subtitles.contains(&pb) {
                            state.external_subtitles.push(pb.clone());
                        }
                        if let Some(j) = state.queue.get_mut(id) {
                            j.subtitles.source = SubtitleSource::External(pb);
                        }
                    }
            });
    });

    // 烧录模式——独立一行（#15）
    let ctrl_w = form_ctrl_width(ui);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = FORM_SPACING;
        section_icon(ui, t!(lang, "Burn"));
        egui::ComboBox::from_id_salt("sub_mode")
            .width(ctrl_w)
            .truncate()
            .selected_text(crate::i18n::tr(lang, job.subtitles.mode.label()))
            .show_ui(ui, |ui| {
                for mode in SubtitleMode::ALL {
                    if ui.selectable_label(job.subtitles.mode == *mode, crate::i18n::tr(lang, mode.label())).clicked()
                        && let Some(j) = state.queue.get_mut(id) {
                            j.subtitles.mode = *mode;
                        }
                }
            });
    });

    // PGS 警告
    if let SubtitleSource::Embedded { track } = &job.subtitles.source
        && let Some(p) = probe
            && let Some(st) = p.subtitle_streams.iter().find(|s| s.index == *track)
                && st.is_image {
                    ui.label(egui::RichText::new(t!(lang, "PGS/VobSub image subtitles unsupported — use text subtitles")).size(metrics::FONT_SMALL).color(colors::warning()));
                }

    // 样式（烧录或封装——v0.4.9 #3：软字幕轨也注入样式，不再是烧录专属）
    if (job.subtitles.mode.needs_burn() || job.subtitles.mode.needs_mux()) && !matches!(job.subtitles.source, SubtitleSource::None) {
        ui.horizontal(|ui| {
            // #8：字号/3D深度/描边同一行——小标签+紧凑 DragValue
            ui.spacing_mut().item_spacing.x = 4.0;
            dim_text(ui, t!(lang, "Font:"));
            let size = job.subtitles.font_size.unwrap_or(0);
            let preset_default = state.registry.get(&job.preset_id)
                .map(|p| p.subtitle_spec().font_size).unwrap_or(32);
            let mut val = if size == 0 { preset_default } else { size };
            if ui.add(egui::DragValue::new(&mut val).range(8..=120).max_decimals(0)).changed()
                && let Some(j) = state.queue.get_mut(id) {
                    j.subtitles.font_size = Some(val);
                }
            dim_text(ui, t!(lang, "Outline:"));
            let mut ow = job.subtitles.outline_width.unwrap_or(2.0);
            if ui.add(egui::DragValue::new(&mut ow).range(0.0..=5.0).speed(0.1).max_decimals(1)).changed()
                && let Some(j) = state.queue.get_mut(id) {
                    j.subtitles.outline_width = Some(ow);
                }
        });

        // ——— 深度独立行（仅 SBS 预设+烧录相关——mux 软轨无双眼复制概念） ———
        let is_sbs = state.registry.get(&job.preset_id).map(|p| p.meta.requires_sbs).unwrap_or(false);
        if is_sbs && job.subtitles.mode.needs_burn() {
            ui.horizontal(|ui| {
                dim_text(ui, t!(lang, "Depth:"));
                let mut depth = job.subtitles.depth_px.unwrap_or(0);
                // 3DS 融合极限实测：眼宽 400px 下视差超 ~10px(2.5%) 多数人无法融合=重影。
                // 硬上限 ±20 防不可用眼保健操；舒适区 ±8 内（光标悬浮提示）
                if ui.add(egui::DragValue::new(&mut depth).range(-20..=20).max_decimals(0))
                    .on_hover_text(t!(lang, "+ pop-out / - sink-in; comfort ±8, beyond ~10 most eyes can't fuse (double vision)")).changed()
                    && let Some(j) = state.queue.get_mut(id) {
                        j.subtitles.depth_px = Some(depth);
                    }
                dim_text(ui, t!(lang, "Recommended 0~+4 (gentle pop-out, easy on eyes)"));
            });
        }

        // ——— 颜色选择器+样式管理器（v0.4.9 重写） ———
        // 模型：任务级颜色**常可编辑**（#4——旧只读门控废除：样式修改已收敛到专用编辑器，
        // 任务级自定义不违反"内置样式不可改"）；样式仅在编辑器里新建/修改/删除（#5）
        let (def_primary, def_outline) = state.registry.get(&job.preset_id)
            .map(|p| { let s = p.subtitle_spec(); (s.primary_color, s.outline_color) })
            .unwrap_or(("&H00FFFFFF".into(), "&H00000000".into()));
        let cur_primary = job.subtitles.primary_color.clone().unwrap_or(def_primary);
        let cur_outline = job.subtitles.outline_color.clone().unwrap_or(def_outline);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            dim_text(ui, t!(lang, "Text color:"));
            let mut pc = ass_to_color32(&cur_primary);
            if ui.color_edit_button_srgba(&mut pc).changed()
                && let Some(j) = state.queue.get_mut(id) {
                    j.subtitles.primary_color = Some(color32_to_ass(pc));
                }
            // hex 直输（egui 选择器无 hex 输入——用户实报要手输颜色值）
            if let Some(newc) = hex_color_input(ui, egui::Id::unique(("hexp", id)), &cur_primary)
                && let Some(j) = state.queue.get_mut(id) {
                    j.subtitles.primary_color = Some(newc);
                }
            dim_text(ui, t!(lang, "Outline color:"));
            let mut oc = ass_to_color32(&cur_outline);
            if ui.color_edit_button_srgba(&mut oc).changed()
                && let Some(j) = state.queue.get_mut(id) {
                    j.subtitles.outline_color = Some(color32_to_ass(oc));
                }
            if let Some(newc) = hex_color_input(ui, egui::Id::unique(("hexo", id)), &cur_outline)
                && let Some(j) = state.queue.get_mut(id) {
                    j.subtitles.outline_color = Some(newc);
                }
        });

        // ——— 样式管理器行：下拉（内置+自定义+末项新建）+ 自定义激活时的编辑图标 ———
        let builtins = builtin_subtitle_styles();
        let active_key = egui::Id::unique(("sub_style_active", id));
        let active_name = ui.ctx().data_mut(|d| d.get_temp::<String>(active_key)).filter(|s| !s.is_empty());
        let active_is_custom = active_name.as_ref()
            .map(|n| state.settings.custom_subtitle_styles.iter().any(|s| &s.name == n))
            .unwrap_or(false);
        let editor_key = egui::Id::unique(("style_editor_open", id));
        let editor_open = ui.ctx().data_mut(|d| d.get_temp::<bool>(editor_key)).unwrap_or(false);

        ui.horizontal(|ui| {
            dim_text(ui, t!(lang, "Style:"));
            let customs = state.settings.custom_subtitle_styles.clone();
            egui::ComboBox::from_id_salt("sub_style_preset")
                .width(130.0)
                .selected_text(active_name.clone().unwrap_or_else(|| t!(lang, "Select…").to_string()))
                .show_ui(ui, |ui| {
                    for st in &builtins {
                        if ui.selectable_label(active_name.as_deref() == Some(st.name.as_str()), &st.name).clicked() {
                            if let Some(j) = state.queue.get_mut(id) {
                                j.subtitles.primary_color = Some(st.primary_color.clone());
                                j.subtitles.outline_color = Some(st.outline_color.clone());
                            }
                            ui.ctx().data_mut(|d| d.insert_temp(active_key, st.name.clone()));
                        }
                    }
                    for st in &customs {
                        if ui.selectable_label(active_name.as_deref() == Some(st.name.as_str()), &st.name).clicked() {
                            if let Some(j) = state.queue.get_mut(id) {
                                j.subtitles.primary_color = Some(st.primary_color.clone());
                                j.subtitles.outline_color = Some(st.outline_color.clone());
                            }
                            ui.ctx().data_mut(|d| d.insert_temp(active_key, st.name.clone()));
                        }
                    }
                    ui.separator();
                    // #5：末项=新建——打开编辑器（初始色=当前任务色）
                    if ui.selectable_label(false, t!(lang, "＋ New style…")).clicked() {
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(editor_key, true);
                            d.insert_temp(egui::Id::unique(("style_editor_target", id)), String::new());
                            d.insert_temp(egui::Id::unique(("style_editor_name", id)), String::new());
                            d.insert_temp(egui::Id::unique(("style_editor_primary", id)), cur_primary.clone());
                            d.insert_temp(egui::Id::unique(("style_editor_outline", id)), cur_outline.clone());
                        });
                    }
                });
            // 自定义样式激活时显示编辑图标（内置无编辑路径=不可改）
            if active_is_custom
                && ui.small_button(t!(lang, "✎ Edit")).clicked()
                    && let Some(st) = state.settings.custom_subtitle_styles.iter().find(|s| Some(&s.name) == active_name.as_ref()) {
                        let st = st.clone();
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(editor_key, true);
                            d.insert_temp(egui::Id::unique(("style_editor_target", id)), st.name.clone());
                            d.insert_temp(egui::Id::unique(("style_editor_name", id)), st.name.clone());
                            d.insert_temp(egui::Id::unique(("style_editor_primary", id)), st.primary_color.clone());
                            d.insert_temp(egui::Id::unique(("style_editor_outline", id)), st.outline_color.clone());
                        });
                    }
        });

        // ——— 编辑器区（新建/修改共用；修改态有删除） ———
        if editor_open {
            let target_key = egui::Id::unique(("style_editor_target", id));
            let name_key = egui::Id::unique(("style_editor_name", id));
            let ep_key = egui::Id::unique(("style_editor_primary", id));
            let eo_key = egui::Id::unique(("style_editor_outline", id));
            let target = ui.ctx().data_mut(|d| d.get_temp::<String>(target_key)).unwrap_or_default();
            let mut name = ui.ctx().data_mut(|d| d.get_temp::<String>(name_key)).unwrap_or_default();
            let ep = ui.ctx().data_mut(|d| d.get_temp::<String>(ep_key)).unwrap_or_else(|| cur_primary.clone());
            let eo = ui.ctx().data_mut(|d| d.get_temp::<String>(eo_key)).unwrap_or_else(|| cur_outline.clone());

            ui.horizontal(|ui| {
                dim_text(ui, t!(lang, "Name:"));
                let resp = ui.add(egui::TextEdit::singleline(&mut name).desired_width(110.0));
                if resp.changed() {
                    ui.ctx().data_mut(|d| d.insert_temp(name_key, name.clone()));
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                dim_text(ui, t!(lang, "Text color:"));
                let mut pc = ass_to_color32(&ep);
                if ui.color_edit_button_srgba(&mut pc).changed() {
                    ui.ctx().data_mut(|d| d.insert_temp(ep_key, color32_to_ass(pc)));
                }
                if let Some(nc) = hex_color_input(ui, egui::Id::unique(("ehexp", id)), &ep) {
                    ui.ctx().data_mut(|d| d.insert_temp(ep_key, nc));
                }
                dim_text(ui, t!(lang, "Outline color:"));
                let mut oc = ass_to_color32(&eo);
                if ui.color_edit_button_srgba(&mut oc).changed() {
                    ui.ctx().data_mut(|d| d.insert_temp(eo_key, color32_to_ass(oc)));
                }
                if let Some(nc) = hex_color_input(ui, egui::Id::unique(("ehexo", id)), &eo) {
                    ui.ctx().data_mut(|d| d.insert_temp(eo_key, nc));
                }
            });
            ui.horizontal(|ui| {
                let ep_now = ui.ctx().data_mut(|d| d.get_temp::<String>(ep_key)).unwrap_or_else(|| cur_primary.clone());
                let eo_now = ui.ctx().data_mut(|d| d.get_temp::<String>(eo_key)).unwrap_or_else(|| cur_outline.clone());
                let name_now = ui.ctx().data_mut(|d| d.get_temp::<String>(name_key)).unwrap_or_default();
                // 保存：target 空=新建（重名则更新），否则按 target 定位更新（支持改名）
                if ui.small_button(t!(lang, "Save")).clicked() && !name_now.trim().is_empty() {
                    let nn = name_now.trim().to_string();
                    if target.is_empty() {
                        if let Some(st) = state.settings.custom_subtitle_styles.iter_mut().find(|s| s.name == nn) {
                            st.primary_color = ep_now.clone();
                            st.outline_color = eo_now.clone();
                        } else {
                            state.settings.custom_subtitle_styles.push(crate::settings::SubtitleStylePreset {
                                name: nn.clone(), primary_color: ep_now.clone(), outline_color: eo_now.clone(),
                            });
                        }
                    } else if let Some(st) = state.settings.custom_subtitle_styles.iter_mut().find(|s| s.name == target) {
                        st.name = nn.clone();
                        st.primary_color = ep_now.clone();
                        st.outline_color = eo_now.clone();
                    }
                    let _ = state.settings.save();
                    // 保存后立即激活+应用到当前任务（闭环）
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(active_key, nn.clone());
                        d.insert_temp(editor_key, false);
                    });
                    if let Some(j) = state.queue.get_mut(id) {
                        j.subtitles.primary_color = Some(ep_now.clone());
                        j.subtitles.outline_color = Some(eo_now.clone());
                    }
                }
                // 删除：仅编辑已有样式时（#5——可修改和删除自己的配置）
                if !target.is_empty()
                    && ui.small_button(t!(lang, "Delete")).clicked() {
                        state.settings.custom_subtitle_styles.retain(|s| s.name != target);
                        let _ = state.settings.save();
                        // 先读后写——嵌套 data_mut 有重入死锁风险
                        let cur_active = ui.ctx().data_mut(|d| d.get_temp::<String>(active_key));
                        ui.ctx().data_mut(|d| {
                            if cur_active.as_deref() == Some(target.as_str()) {
                                d.insert_temp(active_key, String::new());
                            }
                            d.insert_temp(editor_key, false);
                        });
                    }
                if ui.small_button(t!(lang, "Cancel")).clicked() {
                    ui.ctx().data_mut(|d| d.insert_temp(editor_key, false));
                }
            });
        }
    }
}

/// hex 颜色直输（#4——egui 选择器不支持手输）。非聚焦态同步显示当前值；
/// 输入实时解析合法 hex（#rgb/#rrggbb/rrggbb）立即生效。返回新 ASS 色值
fn hex_color_input(ui: &mut egui::Ui, key: egui::Id, cur_ass: &str) -> Option<String> {
    let display = ass_to_hex_display(cur_ass);
    let mut buf = ui.ctx().data_mut(|d| d.get_temp::<String>(key)).unwrap_or_else(|| display.clone());
    let resp = ui.add(egui::TextEdit::singleline(&mut buf).desired_width(56.0).font(egui::TextStyle::Monospace));
    let mut applied = None;
    if resp.changed() {
        ui.ctx().data_mut(|d| d.insert_temp(key, buf.clone()));
        if let Some(c) = parse_hex_color(&buf) {
            applied = Some(color32_to_ass(c));
        }
    }
    if !resp.has_focus() {
        // 非编辑态强制同步——picker 改动/外部变化时输入框跟随；清除半输入残留
        ui.ctx().data_mut(|d| d.insert_temp(key, display));
    }
    applied
}

/// 剥离 ASCII 容器后缀（大小写不敏感）——2026-12-31 全量审计根修：
/// 旧实现 `v.to_lowercase().ends_with(...)` 后用 `v[..v.len()-ext.len()]`
/// 字节切片：Unicode 小写化会改变字节长（如 `.mKv` lower 成 `.mkv`），
/// 切片索引落进多字节字符内部必 panic（用户粘贴/输入即崩 UI）
fn strip_output_extension(value: &str, ext: &str) -> String {
    let suffix = format!(".{}", ext.trim_start_matches('.'));
    if value.len() >= suffix.len()
        && value.is_char_boundary(value.len() - suffix.len())
        && value[value.len() - suffix.len()..].eq_ignore_ascii_case(&suffix)
    {
        value[..value.len() - suffix.len()].to_string()
    } else {
        value.to_string()
    }
}

/// ASS &HAABBGGRR → 用户心智 web hex #RRGGBB
pub fn ass_to_hex_display(s: &str) -> String {
    let c = ass_to_color32(s);
    format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b())
}

/// web hex → Color32（#rgb/#rrggbb/rrggbb 宽容解析）
pub fn parse_hex_color(s: &str) -> Option<egui::Color32> {
    let h = s.trim().trim_start_matches('#');
    match h.len() {
        3 => {
            let v = u32::from_str_radix(h, 16).ok()?;
            let r = ((v >> 8) & 0xF) as u8 * 17;
            let g = ((v >> 4) & 0xF) as u8 * 17;
            let b = (v & 0xF) as u8 * 17;
            Some(egui::Color32::from_rgb(r, g, b))
        }
        6 => {
            let v = u32::from_str_radix(h, 16).ok()?;
            Some(egui::Color32::from_rgb(((v >> 16) & 0xFF) as u8, ((v >> 8) & 0xFF) as u8, (v & 0xFF) as u8))
        }
        _ => None,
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

#[cfg(test)]
mod tests {
    use super::{dir_nonempty, strip_output_extension};

    /// 容器后缀剥离必须 char 边界安全（2026-12-31 审计根修）——
    /// Unicode 小写化改变字节长时旧实现切片会 panic
    #[test]
    fn output_extension_strip_unicode_safe() {
        assert_eq!(strip_output_extension("movie.mkv", ".mkv"), "movie");
        assert_eq!(strip_output_extension("movie.MKV", ".mkv"), "movie");
        assert_eq!(strip_output_extension(".mKv", ".mkv"), ".mKv");
        assert_eq!(strip_output_extension("movie", ".mkv"), "movie");
        assert_eq!(strip_output_extension("", ".mkv"), "");
    }

    /// 输出目录可开性（用户裁决）——非空即可开，与是否本应用转换无关
    #[test]
    fn dir_nonempty_semantics() {
        let tmp = std::env::temp_dir().join(format!("retrovid-dirtest-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        assert!(!dir_nonempty(&tmp), "不存在目录不可开");
        std::fs::create_dir_all(&tmp).unwrap();
        assert!(!dir_nonempty(&tmp), "空目录不可开");
        std::fs::write(tmp.join("anything.txt"), b"x").unwrap();
        assert!(dir_nonempty(&tmp), "有任何文件即可开——不论来源");
        std::fs::remove_dir_all(&tmp).ok();
    }
}

/// Streaming 节（v1.0.18 队列即片库设计）——把「这台设备具体拿到什么」
/// 写成一行人话：已转换=直接吃产物（你的预设参数）；未转换=设备档实时
/// 转码（硬解约束的安全参数）。顺带完成行为引导：转换完=更好体验。
/// 服务器停了给启动提示——发现性入口，不藏。
fn show_streaming_section(ui: &mut egui::Ui, state: &mut AppState, id: u64, job: &crate::queue::Job, lang: crate::i18n::Lang) {
    let is_open = expanded(ui, id, "streaming");
    let running = state.lan_server.as_ref().is_some_and(|s| s.is_running());
    let direct = matches!(job.status, crate::queue::JobStatus::Done)
        && !job.is_demo()
        && job.output_path.as_ref().is_some_and(|p| p.exists());
    let mut toggled = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = FORM_SPACING;
        section_icon(ui, t!(lang, "Streaming"));
        // 首行状态文本——点击展开/收起（input 节同款范式）
        let (txt, color) = if !running {
            (t!(lang, "Server is stopped"), colors::text_faint())
        } else if direct {
            (t!(lang, "Direct play"), colors::success())
        } else {
            (t!(lang, "Live transcode"), colors::text_dim())
        };
        let resp = ui.add(egui::Label::new(egui::RichText::new(txt).size(metrics::FONT_BODY).color(color)).sense(egui::Sense::click()))
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            toggled = true;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Label::new(egui::RichText::new(if is_open { crate::ui::theme::icons::COLLAPSE } else { crate::ui::theme::icons::EXPAND }).size(metrics::FONT_SMALL).color(colors::text_faint())).sense(egui::Sense::click())).clicked() {
                toggled = true;
            }
        });
    });
    if toggled {
        set_expanded(ui, id, "streaming", !is_open);
    }
    if !is_open {
        return;
    }
    // 展开详情——一句话讲透设备拿到什么+行为引导
    if !running {
        crate::ui::theme::dim_text(ui, t!(lang, "Start the server to watch on your device"));
    } else if direct {
        crate::ui::theme::dim_text(ui, t!(lang, "Devices play the converted file directly"));
    } else {
        crate::ui::theme::dim_text(ui, t!(lang, "Devices get a live transcode on demand (device-optimized)"));
        crate::ui::theme::dim_text(ui, t!(lang, "Convert first — better quality, no live CPU cost"));
    }
}
