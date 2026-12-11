use crate::app::{human_duration, AppState};
use crate::ffmpeg::command::ConvertSpec;
use crate::preview::PreviewPlayer;
use crate::queue::Job;
use crate::subtitles::ass_generate::final_style;
use crate::worker::{Converter, FnSink};
use crate::i18n::trf;
use crate::t;
use crate::ui::theme::{colors, dim_text, icon_text, icons, metrics, primary_button_enabled};
use egui::TextureHandle;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TestPhase {
    Idle,
    Converting,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PreviewLayout {
    Vertical,
    Horizontal,
}

enum TestEvent {
    Progress(f32),
    Done(PathBuf),
    Failed(String),
}

/// 测试转换弹窗状态
pub struct TestDialogState {
    pub job_id: u64,
    phase: TestPhase,
    progress: f32,
    error: Option<String>,
    // 选段
    seek_secs: f64,
    duration_secs: f64,
    custom_duration: bool,
    // 预览
    src_player: PreviewPlayer,
    out_player: PreviewPlayer,
    src_texture: Option<TextureHandle>,
    out_texture: Option<TextureHandle>,
    pub output_file: Option<PathBuf>,
    // 转换线程
    cancel: Arc<AtomicBool>,
    event_rx: Option<Receiver<TestEvent>>,
    // 布局
    layout: PreviewLayout,
    layout_manual: bool,
    opened: bool,
    lang: crate::i18n::Lang,
    /// 音量 0.0-1.0
    volume: f32,
    /// 播放位置追踪：恢复播放时的基准位置（源时间轴秒）
    pos_base: f64,
    /// 恢复播放的墙钟时刻（None=暂停中）
    playing_since: Option<std::time::Instant>,
    /// 预览字幕配置签名——变化时重建 ASS+管道
    sub_signature: String,
    /// 预览烧录用 ASS（按原始时间轴，-copyts 对齐）
    preview_ass: Option<PathBuf>,
    /// 拖动进度条中（拖动期间不重建管道）
    scrubbing: bool,
}

impl TestDialogState {
    pub fn new(job_id: u64) -> Self {
        Self {
            job_id,
            phase: TestPhase::Idle,
            progress: 0.0,
            error: None,
            seek_secs: 0.0,
            duration_secs: 10.0,
            custom_duration: false,
            src_player: PreviewPlayer::new(),
            out_player: PreviewPlayer::new(),
            src_texture: None,
            out_texture: None,
            output_file: None,
            cancel: Arc::new(AtomicBool::new(false)),
            event_rx: None,
            layout: PreviewLayout::Vertical,
            layout_manual: false,
            opened: false,
            lang: crate::i18n::Lang::En,
            volume: 0.8,
            pos_base: 0.0,
            playing_since: None,
            sub_signature: String::new(),
            preview_ass: None,
            scrubbing: false,
        }
    }

    /// 自动布局判定：OU 家族或竖屏源 → Horizontal
    fn auto_layout(&mut self, job: &Job, state: &AppState) {
        if self.layout_manual {
            return;
        }
        // 默认纵向三段：原始视频/测试生成视频/功能按钮（用户指定）
        self.layout = PreviewLayout::Vertical;
        let _ = (job, state);
    }

    /// 主渲染：把内容直接渲染进宿主 ui（独立 viewport 窗口或测试容器）。
    /// 返回 false 表示应关闭（job 被移除）。
    pub fn ui(&mut self, ui: &mut egui::Ui, state: &mut AppState) -> bool {
        self.lang = state.lang();
        // 消费转换事件（先收集再处理，规避借用冲突）
        let mut events = Vec::new();
        if let Some(rx) = &self.event_rx {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                TestEvent::Progress(p) => self.progress = p,
                TestEvent::Done(path) => {
                    self.phase = TestPhase::Done;
                    self.progress = 1.0;
                    self.output_file = Some(path);
                    self.open_output_preview(state);
                }
                TestEvent::Failed(e) => {
                    self.phase = TestPhase::Failed;
                    self.error = Some(e);
                }
            }
        }

        let Some(job) = state.queue.get(self.job_id).cloned() else {
            return false; // job 被移除 → 关闭窗口
        };

        // 首次打开：初始化布局 + 源预览
        if !self.opened {
            self.opened = true;
            self.auto_layout(&job, state);
            self.open_source_preview(state);
        } else if !self.scrubbing {
            // 字幕签名监听：拖入字幕/切换源/调整样式 → 立即重建预览管道（保持当前位置）
            let sig = Self::sub_signature(&job);
            if sig != self.sub_signature {
                let duration = state.probes.get(&self.job_id).map(|p| p.duration_secs).unwrap_or(60.0);
                self.seek_secs = self.play_pos(duration).clamp(0.0, (duration - 1.0).max(0.0));
                self.reopen_source_preview(state, &job);
            }
        }

        // 更新纹理
        self.update_textures(ui.ctx());

        let job_for_params = job.clone();
        egui::ScrollArea::vertical().show(ui, |ui| {
            // 标题区——两行结构：行1 文件名+时长+布局切换（右对齐）；行2 参数摘要（弱化）
            ui.horizontal(|ui| {
                ui.label(crate::ui::theme::semibold(crate::ui::queue_panel::truncate_name(&job_for_params.file_name(), 30), crate::ui::theme::metrics::FONT_BODY));
                let probe = state.probes.get(&self.job_id);
                if let Some(p) = probe {
                    ui.label(egui::RichText::new(human_duration(p.duration_secs)).size(crate::ui::theme::metrics::FONT_SMALL).color(colors::text_dim()));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(icon_text(icons::LAYOUT, t!(state.lang(), "Layout"))).clicked() {
                        self.layout = match self.layout {
                            PreviewLayout::Vertical => PreviewLayout::Horizontal,
                            PreviewLayout::Horizontal => PreviewLayout::Vertical,
                        };
                        self.layout_manual = true;
                    }
                });
            });
            ui.horizontal(|ui| {
                let preset_name = state.registry.get(&job_for_params.preset_id)
                    .map(|p| p.meta.name.clone()).unwrap_or(job_for_params.preset_id.clone());
                let track_label = job_for_params.audio_track.map(|t| trf(state.lang(), "track{N}", &[&(t + 1)])).unwrap_or_else(|| t!(state.lang(), "track1").into());
                let summary = format!(
                    "{} · {} · {}{} · {}",
                    preset_name,
                    crate::i18n::tr(state.lang(), job_for_params.subtitles.mode.label()),
                    icons::AUDIO, track_label,
                    t!(state.lang(), "follows main window"),
                );
                ui.label(egui::RichText::new(summary).size(crate::ui::theme::metrics::FONT_SMALL).color(colors::text_dim()));
            });
            ui.add_space(crate::ui::theme::metrics::SPACE_XS);

            // 预览区：按布局排布
            match self.layout {
                PreviewLayout::Vertical => {
                    self.show_source_preview(ui, state, &job_for_params);
                    ui.separator();
                    self.show_output_preview(ui);
                }
                PreviewLayout::Horizontal => {
                    ui.columns(2, |cols| {
                        self.show_source_preview(&mut cols[0], state, &job_for_params);
                        self.show_output_preview(&mut cols[1]);
                    });
                }
            }
            ui.separator();

            // 测试区间控制
            self.show_range_controls(ui, state);
            ui.separator();

            // 转换控制 + 进度
            self.show_convert_controls(ui, state);
            ui.separator();

            // 底部操作
            self.show_actions(ui);
        });

        true
    }

    fn open_source_preview(&mut self, state: &AppState) {
        let Some(job) = state.queue.get(self.job_id).cloned() else { return };
        self.reopen_source_preview(state, &job);
    }

    /// 统一重建源预览管道：字幕签名评估 + ASS 生成 + 音量应用 + 位置基准重置
    fn reopen_source_preview(&mut self, state: &AppState, job: &Job) {
        let Some(bins) = &state.bins else { return };
        let probe = state.probes.get(&self.job_id);
        let (w, h) = probe.map(|p| (p.width, p.height)).unwrap_or((1920, 1080));
        let audio_track = Some(job.audio_track.unwrap_or(0));

        // 预览字幕：有字幕源即烧（mux 模式也近似预览最终效果）；
        // -copyts 保留原始时间轴 → ASS 用未平移的原始事件（job.seek_secs 置 None）
        self.preview_ass = None;
        if job.subtitles.has_subtitles() {
            if let Some(preset) = state.registry.get(&job.preset_id).cloned() {
                if let Some(src_file) = self.ensure_subtitle_source_file(state, job) {
                    let ass = std::env::temp_dir().join("retrovid_test").join(format!("preview_burn_{}.ass", self.job_id));
                    let mut j = job.clone();
                    j.seek_secs = None; // 预览必须原始时间轴
                    // #6：预览 ASS 按源视频几何生成（输出几何的 ASS 在源帧上 aspect 失真——满屏大字/换行失控）
                    if crate::subtitles::ass_generate::generate_for_preview(&src_file, &j, &preset, w, h, &ass).is_ok() {
                        self.preview_ass = Some(ass);
                    }
                }
            }
        }
        self.sub_signature = Self::sub_signature(job);

        let _ = self.src_player.open_with_subtitles(
            bins, &job.input, self.seek_secs, audio_track, w, h, self.preview_ass.as_deref(),
        );
        self.src_player.set_volume(self.volume);
        self.pos_base = self.seek_secs;
        self.playing_since = Some(std::time::Instant::now());
    }

    /// 字幕源文件（内嵌轨需先抽取——复用 worker 的 prepare 太重型，这里只做外部文件；
    /// 内嵌轨走抽取缓存）
    fn ensure_subtitle_source_file(&mut self, state: &AppState, job: &Job) -> Option<PathBuf> {
        use crate::subtitles::SubtitleSource;
        match &job.subtitles.source {
            SubtitleSource::None => None,
            SubtitleSource::External(p) => Some(p.clone()),
            SubtitleSource::Embedded { track } => {
                let bins = state.bins.as_ref()?;
                let out = std::env::temp_dir().join("retrovid_test").join(format!("preview_ext_{}_{}.srt", self.job_id, track));
                if out.exists() {
                    return Some(out);
                }
                let status = std::process::Command::new(&bins.ffmpeg)
                    .args([
                        "-hide_banner", "-loglevel", "error", "-y",
                        "-i", &job.input.to_string_lossy(),
                        "-map", &format!("0:s:{track}"),
                        "-f", "srt",
                        &out.to_string_lossy(),
                    ])
                    .output()
                    .ok()?;
                if status.status.success() && out.exists() { Some(out) } else { None }
            }
        }
    }

    /// 字幕配置签名——覆盖影响预览渲染的全部维度
    fn sub_signature(job: &Job) -> String {
        format!(
            "{:?}|{}|{:?}|{:?}|{:?}|{:?}|{:?}",
            job.subtitles.source,
            job.subtitles.mode.label(),
            job.subtitles.font_size,
            job.subtitles.depth_px,
            job.subtitles.outline_width,
            job.subtitles.margin_v,
            job.subtitles.bold,
        )
    }

    /// 当前源播放位置（源时间轴秒，近似——stream_loop 循环会回绕）
    fn play_pos(&self, duration: f64) -> f64 {
        let mut pos = self.pos_base;
        if let Some(since) = self.playing_since {
            if self.src_player.is_playing() {
                pos += since.elapsed().as_secs_f64();
            }
        }
        if duration > 1.0 {
            pos %= duration;
        }
        pos.max(0.0)
    }

    fn open_output_preview(&mut self, state: &AppState) {
        let Some(path) = self.output_file.clone() else { return };
        let Some(bins) = &state.bins else { return };
        let conv = Converter::new(bins.clone());
        if let Ok(pr) = conv.probe(&path) {
            let _ = self.out_player.open(bins, &path, 0.0, Some(0), pr.width.max(2), pr.height.max(2));
            self.out_player.set_volume(self.volume);
        }
    }

    fn update_textures(&mut self, ctx: &egui::Context) {
        if let Some(frame) = self.src_player.latest_frame() {
            let img = egui::ColorImage::from_rgba_unmultiplied([frame.width, frame.height], &frame.rgba);
            match &mut self.src_texture {
                Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
                None => {
                    self.src_texture = Some(ctx.load_texture("src_preview", img, egui::TextureOptions::LINEAR));
                }
            }
        }
        if let Some(frame) = self.out_player.latest_frame() {
            let img = egui::ColorImage::from_rgba_unmultiplied([frame.width, frame.height], &frame.rgba);
            match &mut self.out_texture {
                Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
                None => {
                    self.out_texture = Some(ctx.load_texture("out_preview", img, egui::TextureOptions::LINEAR));
                }
            }
        }
    }

    fn show_source_preview(&mut self, ui: &mut egui::Ui, state: &AppState, job: &Job) {
        section_title(ui, t!(state.lang(), "Source"));
        let avail = ui.available_width().min(640.0);
        let aspect = self.src_texture.as_ref().map(|t| t.resolution()[1] as f32 / t.resolution()[0].max(1) as f32).unwrap_or(0.5);
        let size = egui::vec2(avail, avail * aspect);
        let duration = state.probes.get(&self.job_id).map(|p| p.duration_secs).unwrap_or(60.0);

        // 视频画面——点击切换暂停/播放（#5）
        let mut toggled = false;
        if let Some(tex) = &self.src_texture {
            let resp = ui.add(egui::Image::new((tex.id(), size)).sense(egui::Sense::click()));
            if resp.clicked() {
                toggled = true;
            }
        } else {
            ui.allocate_ui(size, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.small(t!(self.lang, "Loading…"));
                });
            });
        }
        if toggled {
            if self.src_player.is_playing() {
                self.pos_base = self.play_pos(duration);
                self.playing_since = None;
                self.src_player.pause();
            } else {
                self.playing_since = Some(std::time::Instant::now());
                self.src_player.resume();
            }
        }

        // 进度条——紧邻视频下方、严格与视频等宽（#4）。
        // 自绘：egui::Slider 轨道在浅色下近乎隐形（用户误以为不等宽）——轨道/填充/手柄全显式绘制
        let mut pos = self.play_pos(duration);
        let dur = duration.max(1.0);
        let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(size.x, 20.0), egui::Sense::click_and_drag());
        if ui.is_rect_visible(rect) {
            let painter = ui.painter_at(rect);
            let track_y = rect.center().y;
            let track_h = 4.0;
            let track_rect = egui::Rect::from_min_size(
                egui::pos2(rect.left(), track_y - track_h / 2.0),
                egui::vec2(rect.width(), track_h),
            );
            let frac = (pos / dur).clamp(0.0, 1.0) as f32;
            // 轨道底（两主题都清晰可见的对比色）
            painter.rect_filled(track_rect, 2.0, colors::progress_track());
            // 填充段
            if frac > 0.0 {
                let fill_rect = egui::Rect::from_min_size(track_rect.min, egui::vec2(track_rect.width() * frac, track_h));
                painter.rect_filled(fill_rect, 2.0, colors::accent());
            }
            // 手柄
            let hx = rect.left() + rect.width() * frac;
            let handle_r = if resp.hovered() || resp.dragged() { 6.0 } else { 5.0 };
            painter.circle_filled(egui::pos2(hx, track_y), handle_r, colors::accent());
            painter.circle_stroke(egui::pos2(hx, track_y), handle_r, egui::Stroke::new(1.0, colors::bg_panel()));
        }
        // 交互：点击跳转+拖拽——位置从 x 坐标换算
        if resp.drag_started() {
            self.scrubbing = true;
        }
        if resp.clicked() || resp.dragged() {
            if let Some(p) = resp.interact_pointer_pos() {
                pos = (((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64) * dur;
                self.pos_base = pos;
                self.playing_since = if self.src_player.is_playing() { Some(std::time::Instant::now()) } else { None };
                // 拖拽/点击中实时刷新 seek_secs——松开即转换起点
                self.seek_secs = pos.clamp(0.0, (duration - 1.0).max(0.0));
                resp.mark_changed();
            }
        }
        if resp.drag_stopped() {
            self.scrubbing = false;
            if let Some(p) = resp.interact_pointer_pos() {
                pos = (((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64) * dur;
            }
            self.seek_secs = pos.clamp(0.0, (duration - 1.0).max(0.0));
            self.reopen_source_preview(state, job);
        }
        // 单击（非拖）也立即重定位
        if resp.clicked() {
            self.reopen_source_preview(state, job);
        }

        // 传输行：播放/跳过 + 时间 + 音量（音量移入此行 #9）
        ui.horizontal(|ui| {
            let playing = self.src_player.is_playing();
            if ui.button(if playing { icons::PAUSE } else { icons::PLAY }).clicked() {
                if playing {
                    self.pos_base = self.play_pos(duration);
                    self.playing_since = None;
                    self.src_player.pause();
                } else {
                    self.playing_since = Some(std::time::Instant::now());
                    self.src_player.resume();
                }
            }
            if ui.button(format!("{}5s", icons::SKIP_BACK)).clicked() {
                self.seek_relative(state, job, -5.0);
            }
            if ui.button(format!("{}5s", icons::SKIP_FWD)).clicked() {
                self.seek_relative(state, job, 5.0);
            }
            ui.label(egui::RichText::new(format!("{}/{}", human_duration(pos), human_duration(duration))).size(metrics::FONT_SMALL).color(colors::text_dim()));

            // 音量右对齐
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new(format!("{:.0}%", self.volume * 100.0)).size(metrics::FONT_SMALL).color(colors::text_dim()));
                let mut vol = self.volume;
                if ui.add_sized([90.0, 18.0], egui::Slider::new(&mut vol, 0.0..=1.0).show_value(false)).changed() {
                    self.volume = vol;
                    self.src_player.set_volume(vol);
                    self.out_player.set_volume(vol);
                }
                ui.label(egui::RichText::new(icons::AUDIO).size(metrics::FONT_BODY).color(colors::text_dim()));
            });
        });
    }

    fn seek_relative(&mut self, state: &AppState, job: &Job, delta: f64) {
        let duration = state.probes.get(&self.job_id).map(|p| p.duration_secs).unwrap_or(60.0);
        self.seek_secs = (self.play_pos(duration) + delta).clamp(0.0, (duration - 1.0).max(0.0));
        self.reopen_source_preview(state, job);
    }

    fn show_output_preview(&mut self, ui: &mut egui::Ui) {
        // 标题行+最右侧 X 关闭（#5）——有成品时可关闭恢复未测试状态
        let has_output = matches!(self.phase, TestPhase::Done) && self.output_file.is_some();
        ui.horizontal(|ui| {
            section_title(ui, t!(self.lang, "Output"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if has_output {
                    if ui.add(egui::Button::new(egui::RichText::new(icons::CLOSE).size(metrics::FONT_SMALL).color(colors::text_dim())).frame(false)).clicked() {
                        self.close_output();
                    }
                }
            });
        });
        let avail = ui.available_width().min(640.0);
        match self.phase {
            // 未生成时占位压缩为小条（#3——不再吃整个画面比例的大空盒）
            TestPhase::Idle | TestPhase::Converting => {
                let size = egui::vec2(avail, 56.0);
                ui.allocate_ui(size, |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.small(if self.phase == TestPhase::Converting { t!(self.lang, "Converting…") } else { t!(self.lang, "Not tested yet") });
                    });
                });
            }
            _ => {
                let aspect = self.out_texture.as_ref().map(|t| t.resolution()[1] as f32 / t.resolution()[0].max(1) as f32).unwrap_or(0.5);
                let size = egui::vec2(avail, avail * aspect);
                if let Some(tex) = &self.out_texture {
                    // 成品视频点击切换暂停/播放（#8）
                    let resp = ui.add(egui::Image::new((tex.id(), size)).sense(egui::Sense::click()));
                    if resp.clicked() {
                        if self.out_player.is_playing() { self.out_player.pause() } else { self.out_player.resume() }
                    }
                } else {
                    ui.allocate_ui(size, |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.small(t!(self.lang, "Click ▶ to play output"));
                        });
                    });
                }
                if matches!(self.phase, TestPhase::Done) {
                    ui.horizontal(|ui| {
                        let playing = self.out_player.is_playing();
                        if ui.add_enabled(self.out_player.is_open(), egui::Button::new(if playing { icons::PAUSE } else { icons::PLAY })).clicked() {
                            if playing { self.out_player.pause() } else { self.out_player.resume() }
                        }
                        ui.small(trf(self.lang, "Duration", &[&human_duration(self.duration_secs)]));
                    });
                }
            }
        }
    }

    /// #5：关闭成品视频——停播放器、清纹理与文件态，恢复"尚未测试"占位
    fn close_output(&mut self) {
        self.out_player.stop();
        self.out_texture = None;
        self.output_file = None;
        self.phase = TestPhase::Idle;
    }

    fn show_range_controls(&mut self, ui: &mut egui::Ui, state: &AppState) {
        ui.horizontal(|ui| {
            dim_text(ui, t!(state.lang(), "Duration").replace(" {}", "")+":");
            for &preset in &[3.0, 5.0, 10.0, 30.0] {
                let selected = !self.custom_duration && (self.duration_secs - preset).abs() < 0.01;
                if ui.selectable_label(selected, format!("{}s", preset as u32)).clicked() {
                    self.duration_secs = preset;
                    self.custom_duration = false;
                }
            }
            if ui.selectable_label(self.custom_duration, t!(state.lang(), "Custom")).clicked() {
                self.custom_duration = true;
            }
            if self.custom_duration {
                ui.add(egui::DragValue::new(&mut self.duration_secs).range(1.0..=120.0).suffix("s"));
            }
        });
    }

    fn show_convert_controls(&mut self, ui: &mut egui::Ui, state: &mut AppState) {
        ui.horizontal(|ui| {
            let converting = self.phase == TestPhase::Converting;
            if primary_button_enabled(ui, !converting, icon_text(icons::PLAY, t!(state.lang(), "Start Test Conversion"))).clicked() {
                self.start_conversion(state);
            }
            if converting {
                if ui.button(icon_text(icons::STOP, t!(state.lang(), "Cancel"))).clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                }
            }
        });
        if self.phase == TestPhase::Converting {
            ui.add(
                egui::ProgressBar::new(self.progress)
                    .text(format!("{:.0}%  {}", self.progress * 100.0, t!(state.lang(), "Encoding…")))
                    .animate(true),
            );
        }
        if let Some(err) = &self.error {
            if self.phase == TestPhase::Failed {
                ui.colored_label(egui::Color32::RED, crate::ui::queue_panel::truncate_name(err, 100));
            }
        }
    }

    fn show_actions(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let done = self.phase == TestPhase::Done && self.output_file.is_some();
            if ui.add_enabled(done, egui::Button::new(icon_text(icons::SAVING, t!(self.lang, "Save test clip as…")))).clicked() {
                if let Some(src) = &self.output_file {
                    let default_name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or("test.mkv".into());
                    if let Some(dest) = rfd::FileDialog::new().set_file_name(&default_name).save_file() {
                        match std::fs::copy(src, &dest) {
                            Ok(_) => self.error = None,
                            Err(e) => self.error = Some(trf(self.lang, "Save failed: {e}", &[&e])),
                        }
                    }
                }
            }
            if ui.add_enabled(done, egui::Button::new(icon_text(icons::FOLDER_OPEN, t!(self.lang, "Show output")))).clicked() {
                if let Some(src) = &self.output_file {
                    if let Some(parent) = src.parent() {
                        let _ = std::process::Command::new("open").arg(parent).spawn();
                    }
                }
            }
            if ui.add_enabled(done, egui::Button::new(icon_text(icons::RETEST, t!(self.lang, "Re-test")))).clicked() {
                self.phase = TestPhase::Idle;
                self.out_player.stop();
                self.out_texture = None;
                self.progress = 0.0;
            }
        });
    }

    /// 开始测试转换——读取当前最新参数（无快照机制，点击瞬间生效）
    fn start_conversion(&mut self, state: &AppState) {
        let Some(job) = state.queue.get(self.job_id).cloned() else { return };
        let Some(preset) = state.registry.get(&job.preset_id).cloned() else { return };
        let Some(bins) = state.bins.clone() else {
            self.error = Some(t!(self.lang, "ffmpeg unavailable").into());
            return;
        };

        // 重置状态
        self.phase = TestPhase::Converting;
        self.progress = 0.0;
        self.error = None;
        self.out_player.stop();
        self.out_texture = None;
        self.cancel = Arc::new(AtomicBool::new(false));

        // #7：转换起点=当前播放/暂停位置——play_pos 是实时位置（含自然播放推进），
        // 优先于 seek_secs（仅拖滑条/跳过时的快照）。暂停时 play_pos 也是准确的暂停点。
        let duration = state.probes.get(&self.job_id).map(|p| p.duration_secs).unwrap_or(0.0);
        if duration > 1.0 {
            self.seek_secs = self.play_pos(duration).clamp(0.0, (duration - 1.0).max(0.0));
        }

        // 输出：临时目录唯一名（并发/并行实例不互相踩踏）；清理上一次输出防堆积
        if let Some(prev) = &self.output_file {
            let _ = std::fs::remove_file(prev);
        }
        let out_dir = std::env::temp_dir().join("retrovid_test");
        let _ = std::fs::create_dir_all(&out_dir);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let output = out_dir.join(format!("preview_{}_{}_{}.{}", preset.meta.id, self.job_id, nanos, preset.container.extension));

        let spec = ConvertSpec {
            input: job.input.clone(),
            output: output.clone(),
            preset: preset.clone(),
            audio_track: job.audio_track,
            input3d: job.effective_input3d(),
            seek_secs: if self.seek_secs > 0.0 { Some(self.seek_secs) } else { None },
            duration_secs: Some(self.duration_secs),
            subtitles: job.subtitles.clone(),
            burn_ass_file: None,
            final_style: final_style(&job, &preset),
        };

        let (tx, rx) = mpsc::channel::<TestEvent>();
        self.event_rx = Some(rx);
        let cancel = self.cancel.clone();
        let work_dir = std::env::temp_dir().join("retrovid_test");
        let lang_copy = self.lang;

        std::thread::spawn(move || {
            let converter = Converter::new(bins);
            // 字幕准备
            let prep_job = {
                let mut j = job.clone();
                j.id = 999999; // 避免与主队列临时文件冲突
                // seek 时间轴平移修复：-ss 输入 seek 使输出从 0 起，ASS 事件必须同步前移——
                // generate_for_job 读 job.seek_secs，必须与本 spec 的 seek 一致，否则字幕永不出现
                j.seek_secs = spec.seek_secs;
                j
            };
            let mut spec = spec;
            match converter.prepare_subtitles(&job.input, &prep_job, &preset, &work_dir) {
                Ok(p) => spec.burn_ass_file = p.burn_ass,
                Err(e) => {
                    let _ = tx.send(TestEvent::Failed(trf(lang_copy, "Subtitle prep failed: {e}", &[&e.to_string()])));
                    return;
                }
            }
            let txp = tx.clone();
            let mut sink = FnSink {
                progress: move |p, _t, _eta| {
                    let _ = txp.send(TestEvent::Progress(p));
                },
                log: |_line| {},
            };
            match converter.convert(&spec, &cancel, &mut sink) {
                Ok(out) => {
                    let _ = tx.send(TestEvent::Done(out));
                }
                Err(e) => {
                    let _ = tx.send(TestEvent::Failed(e.to_string()));
                }
            }
        });
    }

    fn shutdown(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.src_player.stop();
        self.out_player.stop();
    }
}

impl Drop for TestDialogState {
    fn drop(&mut self) {
        self.shutdown();
    }
}


/// 预览区小节标题（原片/成品）
fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(metrics::FONT_SMALL).color(colors::text_dim()).strong());
}
