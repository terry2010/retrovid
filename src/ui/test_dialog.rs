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
        }
    }

    /// 自动布局判定：OU 家族或竖屏源 → Horizontal
    fn auto_layout(&mut self, job: &Job, state: &AppState) {
        if self.layout_manual {
            return;
        }
        let fmt = job.effective_input3d();
        let is_ou = fmt.is_ou_family();
        let is_portrait = state.probes.get(&self.job_id)
            .map(|p| p.height as f32 > p.width as f32 * 1.2)
            .unwrap_or(false);
        self.layout = if is_ou || is_portrait {
            PreviewLayout::Horizontal
        } else {
            PreviewLayout::Vertical
        };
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
                    ui.label(egui::RichText::new(human_duration(p.duration_secs)).size(crate::ui::theme::metrics::FONT_SMALL).color(colors::TEXT_DIM));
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
                ui.label(egui::RichText::new(summary).size(crate::ui::theme::metrics::FONT_SMALL).color(colors::TEXT_DIM));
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
        let Some(job) = state.queue.get(self.job_id) else { return };
        let Some(bins) = &state.bins else { return };
        let probe = state.probes.get(&self.job_id);
        let (w, h) = probe.map(|p| (p.width, p.height)).unwrap_or((1920, 1080));
        let audio_track = Some(job.audio_track.unwrap_or(0));
        let _ = self.src_player.open(bins, &job.input, self.seek_secs, audio_track, w, h);
    }

    fn open_output_preview(&mut self, state: &AppState) {
        let Some(path) = self.output_file.clone() else { return };
        let Some(bins) = &state.bins else { return };
        let conv = Converter::new(bins.clone());
        if let Ok(pr) = conv.probe(&path) {
            let _ = self.out_player.open(bins, &path, 0.0, Some(0), pr.width.max(2), pr.height.max(2));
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
        if let Some(tex) = &self.src_texture {
            ui.image((tex.id(), size));
        } else {
            ui.allocate_ui(size, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.small(t!(self.lang, "Loading…"));
                });
            });
        }
        ui.horizontal(|ui| {
            let playing = self.src_player.is_playing();
            if ui.button(if playing { icons::PAUSE } else { icons::PLAY }).clicked() {
                if playing { self.src_player.pause() } else { self.src_player.resume() }
            }
            if ui.button(format!("{}5s", icons::SKIP_BACK)).clicked() {
                self.seek_relative(state, job, -5.0);
            }
            if ui.button(format!("{}5s", icons::SKIP_FWD)).clicked() {
                self.seek_relative(state, job, 5.0);
            }
            ui.small(trf(self.lang, "Start {}", &[&human_duration(self.seek_secs)]));
        });
    }

    fn seek_relative(&mut self, state: &AppState, job: &Job, delta: f64) {
        let duration = state.probes.get(&self.job_id).map(|p| p.duration_secs).unwrap_or(60.0);
        self.seek_secs = (self.seek_secs + delta).clamp(0.0, (duration - 1.0).max(0.0));
        // 重建预览管道（kill + 新 -ss 重启）
        if let Some(bins) = &state.bins {
            let probe = state.probes.get(&self.job_id);
            let (w, h) = probe.map(|p| (p.width, p.height)).unwrap_or((1920, 1080));
            let audio_track = Some(job.audio_track.unwrap_or(0));
            let _ = self.src_player.open(bins, &job.input, self.seek_secs, audio_track, w, h);
        }
    }

    fn show_output_preview(&mut self, ui: &mut egui::Ui) {
        section_title(ui, t!(self.lang, "Output"));
        let avail = ui.available_width().min(640.0);
        let aspect = self.out_texture.as_ref().map(|t| t.resolution()[1] as f32 / t.resolution()[0].max(1) as f32).unwrap_or(0.5);
        let size = egui::vec2(avail, avail * aspect);
        match self.phase {
            TestPhase::Idle | TestPhase::Converting => {
                ui.allocate_ui(size, |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.small(if self.phase == TestPhase::Converting { t!(self.lang, "Converting…") } else { t!(self.lang, "Not tested yet") });
                    });
                });
            }
            _ => {
                if let Some(tex) = &self.out_texture {
                    ui.image((tex.id(), size));
                } else {
                    ui.allocate_ui(size, |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.small(t!(self.lang, "Click ▶ to play output"));
                        });
                    });
                }
            }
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

    fn show_range_controls(&mut self, ui: &mut egui::Ui, state: &AppState) {
        let duration = state.probes.get(&self.job_id).map(|p| p.duration_secs).unwrap_or(60.0);
        ui.horizontal(|ui| {
            dim_text(ui, t!(state.lang(), "Test Range"));
            let max_start = (duration - self.duration_secs - 0.5).max(0.0);
            if ui.add(egui::Slider::new(&mut self.seek_secs, 0.0..=max_start).show_value(false)).changed() {
                // 拖动实时重建预览（防抖由 egui 拖拽自然提供）
            }
            ui.small(trf(state.lang(), "Start {}", &[&human_duration(self.seek_secs)]));
        });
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

        // 输出：临时目录固定名覆盖
        let out_dir = std::env::temp_dir().join("retrovid_test");
        let _ = std::fs::create_dir_all(&out_dir);
        let output = out_dir.join(format!("preview_{}.{}", preset.meta.id, preset.container.extension));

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
    ui.label(egui::RichText::new(text).size(metrics::FONT_SMALL).color(colors::TEXT_DIM).strong());
}
