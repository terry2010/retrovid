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
    /// 试转 ffmpeg pid（shutdown 直杀——主队列同款 v1.0.1 竞态根修）
    child_pid: Arc<std::sync::atomic::AtomicU32>,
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
    /// 源播放意图（#7）：暂停态 seek/跳转而 reopen 后必须保持暂停
    src_intent_playing: bool,
    /// 恢复播放的墙钟时刻（None=暂停中）
    playing_since: Option<std::time::Instant>,
    /// 预览字幕配置签名——变化时重建 ASS+管道
    sub_signature: String,
    /// 预览烧录用 ASS（按原始时间轴，-copyts 对齐）
    preview_ass: Option<PathBuf>,
    /// 拖动进度条中（拖动期间不重建管道）
    scrubbing: bool,
    /// 成品播放位置基准/墙钟（#5 进度条）
    out_pos_base: f64,
    /// 成品播放意图（#7 同理）
    out_intent_playing: bool,
    out_playing_since: Option<std::time::Instant>,
    /// 成品源尺寸缓存（seek 重建管道用）
    out_dims: (u32, u32),
    /// 鼠标悬停在源/成品视频区域（#6 方向键跳转判定）
    src_area_hover: bool,
    out_area_hover: bool,
    /// 悬停拖动进度条（源/成品）——方向键也激活
    src_bar_hover: bool,
    out_bar_hover: bool,
    /// 首开自适应已完成（只贴合一次，尊重用户手动缩放）
    fit_done: bool,
    /// 远程片解析态（在线视频源预览）——后台 yt-dlp 解析一次性结果：
    /// 直链+反爬头+几何元数据。None=未发起/进行中
    remote_rv: Option<crate::lanserver::remote::RemoteVideo>,
    /// 解析结果通道（后台线程→UI 帧排水）
    remote_rx: Option<std::sync::mpsc::Receiver<Result<crate::lanserver::remote::RemoteVideo, String>>>,
    /// 解析失败显形（否则用户永远对着"加载中"猜——v1.2.2 前远程片
    /// 源预览拿页面 URL 裸喂 ffmpeg 的悬空 bug 正是零显形）
    remote_err: Option<String>,
    /// 解析已发起守卫（reopen 每帧可能跑——只 spawn 一次）
    remote_started: bool,
    /// 解析到位后待重建旗——show() 帧首消费（reopen 在解析完成前空转,
    /// 无此旗则直链到了也无人触发重建=第二种"永远加载中"）
    pending_src_reopen: bool,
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
            child_pid: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            event_rx: None,
            layout: PreviewLayout::Vertical,
            layout_manual: false,
            opened: false,
            lang: crate::i18n::Lang::En,
            volume: 0.8,
            pos_base: 0.0,
            src_intent_playing: true,
            playing_since: None,
            sub_signature: String::new(),
            preview_ass: None,
            scrubbing: false,
            out_pos_base: 0.0,
            out_intent_playing: true,
            out_playing_since: None,
            out_dims: (0, 0),
            src_area_hover: false,
            out_area_hover: false,
            src_bar_hover: false,
            out_bar_hover: false,
            fit_done: false,
            remote_rv: None,
            remote_rx: None,
            remote_err: None,
            remote_started: false,
            pending_src_reopen: false,
        }
    }

    /// 自动布局判定：OU 家族 → Horizontal（原始左/成品右）——
    /// 上下堆叠眼球在纵向三段里被压成极扁条，无法目检 stereo3d 重排效果；
    /// 其余默认纵向三段（原始视频/测试生成视频/功能按钮——用户指定）
    fn auto_layout(&mut self, job: &Job, state: &AppState) {
        if self.layout_manual {
            return;
        }
        self.layout = if job.resolved_input3d().is_ou_family() {
            PreviewLayout::Horizontal
        } else {
            PreviewLayout::Vertical
        };
        let _ = state;
    }

    /// 测试/截图用：强制布局
    pub fn force_layout(&mut self, layout: PreviewLayout) {
        self.layout = layout;
        self.layout_manual = true;
    }

    /// #4：首开自适应——源纹理就绪后一次性贴合内容高度（之后尊重用户手动缩放）
    fn maybe_fit_on_open(&mut self, ui: &mut egui::Ui) {
        if self.layout_manual || self.fit_done {
            return;
        }
        if self.src_texture.is_some() {
            self.fit_done = true;
            let mon = ui.ctx().input(|i| i.viewport().monitor_size.map(|v| v.y));
            let size = self.fit_window_size(mon);
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        }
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
                let duration = self.src_duration(state, &job);
                self.seek_secs = self.play_pos(duration).clamp(0.0, (duration - 1.0).max(0.0));
                self.reopen_source_preview(state, &job);
            }
        }

        // 远程解析到位重建——直链到达前的 reopen 全部空转（解析是后台线程，
        // 完成时刻在帧间隙）,无此消费则远程片源预览永远停在"加载中"
        if self.pending_src_reopen {
            self.pending_src_reopen = false;
            self.reopen_source_preview(state, &job);
        }

        // 更新纹理
        self.update_textures(ui.ctx());
        // #4：首开自适应（纹理就绪后一次性贴合）
        self.maybe_fit_on_open(ui);

        let job_for_params = job.clone();
        // v1.0.7 按钮钉底（windows 实证"怎么滚动都看不到按钮"根修）——
        // 内容超高时滚动区限高留出操作排高度，按钮永远在窗口底缘可见；
        // 内容不超限时滚动区自动收缩，布局与历史一致零变化
        let btn_reserve = 52.0;
        let scroll_max = (ui.available_height() - btn_reserve).max(160.0);
        egui::ScrollArea::vertical().max_height(scroll_max).show(ui, |ui| {
            // 标题区——两行结构：行1 文件名+时长+布局切换（右对齐）；行2 参数摘要（弱化）
            ui.horizontal(|ui| {
                ui.label(crate::ui::theme::semibold(crate::ui::queue_panel::truncate_name(&job_for_params.file_name(), 30), crate::ui::theme::metrics::FONT_BODY));
                let probe = state.probes.get(&self.job_id);
                let dur_shown = probe.map(|p| p.duration_secs)
                    .or_else(|| if job.duration_us > 0 { Some(job.duration_us as f64 / 1e6) } else { None });
                if let Some(d) = dur_shown {
                    ui.label(egui::RichText::new(human_duration(d)).size(crate::ui::theme::metrics::FONT_SMALL).color(colors::text_dim()));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(icon_text(icons::LAYOUT, t!(state.lang(), "Layout"))).clicked() {
                        self.layout = match self.layout {
                            PreviewLayout::Vertical => PreviewLayout::Horizontal,
                            PreviewLayout::Horizontal => PreviewLayout::Vertical,
                        };
                        self.layout_manual = true;
                        // #4：布局切换→窗口自适应合适尺寸（不留底部大空白）
                        let mon = ui.ctx().input(|i| i.viewport().monitor_size.map(|v| v.y));
                        let size = self.fit_window_size(mon);
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                    }
                });
            });
            ui.horizontal(|ui| {
                let preset_name = state.registry.get(&job_for_params.preset_id)
                    .map(|p| crate::i18n::localized_preset_name(state.lang(), &p.meta.name)).unwrap_or(job_for_params.preset_id.clone());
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
                    self.show_output_preview(ui, state);
                }
                PreviewLayout::Horizontal => {
                    ui.columns(2, |cols| {
                        self.show_source_preview(&mut cols[0], state, &job_for_params);
                        let st: &AppState = state;
                        self.show_output_preview(&mut cols[1], st);
                    });
                }
            }
            ui.separator();

            // #6：悬停视频区时方向键 ←/→ 跳 1s（源/成品各自独立；文本编辑聚焦时不抢键）
            self.handle_arrow_keys(ui, state, &job_for_params);

            // 测试区间控制
            self.show_range_controls(ui, state);
            ui.separator();

            // 转换进度/错误（有状态时才占行）
            if self.phase == TestPhase::Converting {
                ui.add(
                    egui::ProgressBar::new(self.progress)
                        .text(format!("{:.0}%  {}", self.progress * 100.0, t!(state.lang(), "Encoding…")))
                        .animate(true),
                );
            }
            if let Some(err) = &self.error.clone()
                && self.phase == TestPhase::Failed {
                    ui.colored_label(egui::Color32::RED, crate::ui::queue_panel::truncate_name(err, 100));
                }

        });

        // 底部操作一排：左侧成品操作，最右开始转换（#7）——钉在滚动区外，
        // 任何内容高度/窗口尺寸下都直接可达（v1.0.7 windows 溢出根修）
        ui.separator();
        self.show_actions(ui, state);

        true
    }

    fn open_source_preview(&mut self, state: &AppState) {
        let Some(job) = state.queue.get(self.job_id).cloned() else { return };
        self.reopen_source_preview(state, &job);
    }

    /// 源时长统一真相链：probe（本地实测）→ job.duration_us（远程 entry
    /// 元数据——probe 链不接远程条目）→ 60s 兜底
    fn src_duration(&self, state: &AppState, job: &Job) -> f64 {
        state.probes.get(&self.job_id).map(|p| p.duration_secs)
            .or_else(|| if job.duration_us > 0 { Some(job.duration_us as f64 / 1e6) } else { None })
            .unwrap_or(60.0)
    }

    /// 远程片解析排水+发起（在线视频源预览支撑）——每帧/重建前调用。
    /// 解析成功即触发管道重建（直链到手前的 reopen 全是空转）
    fn poll_remote_resolve(&mut self, state: &AppState, job: &Job) {
        let done = match &self.remote_rx {
            Some(rx) => rx.try_recv().ok(),
            None => None,
        };
        if let Some(res) = done {
            self.remote_rx = None;
            match res {
                Ok(rv) => {
                    self.remote_rv = Some(rv);
                    self.remote_err = None;
                    self.pending_src_reopen = true;
                }
                Err(e) => {
                    self.remote_err = Some(e);
                }
            }
        }
        // 发起守卫——远程条目+无结果+无错误+未发起 才 spawn
        let Some(rmeta) = &job.remote else { return };
        if self.remote_started || self.remote_rv.is_some() || self.remote_err.is_some() {
            return;
        }
        // 共享缓存命中即免解析——worker 预解析成果直通（零 yt-dlp 零等待）
        if let Some(cached) = &job.remote_rv {
            self.remote_rv = Some(cached.clone());
            return;
        }
        self.remote_started = true;
        let Some(ytdlp) = crate::lanserver::remote::locate_ytdlp() else {
            self.remote_err = Some("yt-dlp missing — cannot resolve remote video".into());
            return;
        };
        let url = rmeta.url.clone();
        let site = rmeta.site;
        let proxy_prefs = crate::lanserver::proxysense::ProxyPrefs::from_settings(&state.settings);
        let (tx, rx) = std::sync::mpsc::channel();
        self.remote_rx = Some(rx);
        std::thread::spawn(move || {
            let proxy = crate::lanserver::proxysense::for_site(site, &proxy_prefs);
            let r = crate::lanserver::remote::resolve(&ytdlp, &url, proxy.as_deref())
                .map_err(|e| match e {
                    crate::lanserver::remote::RemoteError::Unavailable => "video unavailable (removed/private)".to_string(),
                    crate::lanserver::remote::RemoteError::Restricted => "video restricted (region/age/login)".to_string(),
                    crate::lanserver::remote::RemoteError::Verification => "video verification required (not a bot)".to_string(),
                    crate::lanserver::remote::RemoteError::Network(m) => format!("resolve failed: {m}"),
                });
            let _ = tx.send(r);
        });
    }

    /// 统一重建源预览管道：字幕签名评估 + ASS 生成 + 音量应用 + 位置基准重置
    fn reopen_source_preview(&mut self, state: &AppState, job: &Job) {
        let Some(bins) = &state.bins else { return };
        // 远程分叉——页面 URL 不是媒体（v1.2.2 前裸喂 ffmpeg 永世"加载中"）：
        // yt-dlp 解析 CDN 直链+反爬头后 ffmpeg 流式预览；解析未就绪=空转等排水
        let remote_ready = if job.remote.is_some() {
            // 共享缓存直通——检测 worker 预解析命中即零等待（8.9s yt-dlp
            // 解析实证是开弹窗延迟主体）；未命中才走弹窗自解析通道
            if self.remote_rv.is_none()
                && let Some(cached) = &job.remote_rv {
                    self.remote_rv = Some(cached.clone());
                }
            self.poll_remote_resolve(state, job);
            self.remote_rv.clone()
        } else {
            None
        };
        if job.remote.is_some() && remote_ready.is_none() {
            return; // 解析中/失败——UI 层按 remote_err/loading 显形
        }
        let probe = state.probes.get(&self.job_id);
        let (w, h) = probe.map(|p| (p.width, p.height))
            .or_else(|| remote_ready.as_ref().and_then(|rv| {
                if rv.width > 0 && rv.height > 0 {
                    Some((rv.width as u32, rv.height as u32))
                } else {
                    None
                }
            }))
            .unwrap_or((1920, 1080));
        let audio_track = Some(job.audio_track.unwrap_or(0));

        // 预览字幕：有字幕源即烧（mux 模式也近似预览最终效果）；
        // -copyts 保留原始时间轴 → ASS 用未平移的原始事件（job.seek_secs 置 None）
        self.preview_ass = None;
        if job.subtitles.has_subtitles()
            && let Some(preset) = state.registry.get(&job.preset_id).cloned()
                && let Some(src_file) = self.ensure_subtitle_source_file(state, job) {
                    let ass = crate::tempclean::secure_temp_subdir("retrovid_test").join(format!("preview_burn_{}.ass", self.job_id));
                    let mut j = job.clone();
                    j.seek_secs = None; // 预览必须原始时间轴
                    // #6：预览 ASS 按源视频几何生成（输出几何的 ASS 在源帧上 aspect 失真——满屏大字/换行失控）
                    if crate::subtitles::ass_generate::generate_for_preview(&src_file, &j, &preset, w, h, &ass).is_ok() {
                        self.preview_ass = Some(ass);
                    }
                }
        self.sub_signature = Self::sub_signature(job);

        let (input, headers, audio_input) = match &remote_ready {
            Some(rv) => {
                let vinput = std::path::PathBuf::from(&rv.video_url);
                let ainput = rv.audio_url.as_ref().map(std::path::PathBuf::from);
                (vinput, Some(rv.headers.as_str()), ainput)
            }
            None => (job.input.clone(), None, None),
        };
        let _ = self.src_player.open_with_subtitles(
            bins, &input, self.seek_secs, audio_track, w, h, self.preview_ass.as_deref(),
            job.effective_input3d(), headers, audio_input.as_deref(),
        );
        self.src_player.set_volume(self.volume);
        self.pos_base = self.seek_secs;
        // #7：暂停意图下 seek 重建管道后保持暂停
        if self.src_intent_playing {
            self.playing_since = Some(std::time::Instant::now());
        } else {
            self.playing_since = None;
            self.src_player.pause();
        }
    }

    /// 字幕源文件（内嵌轨需先抽取——复用 worker 的 prepare 太重型，这里只做外部文件；
    /// 内嵌轨走抽取缓存）
    fn ensure_subtitle_source_file(&mut self, state: &AppState, job: &Job) -> Option<PathBuf> {
        use crate::subtitles::SubtitleSource;
        match &job.subtitles.source {
            SubtitleSource::None => None,
            SubtitleSource::External(p) => Some(p.clone()),
            SubtitleSource::Embedded { track } => {
                // 远程条目跳过——job.input 是页面 URL 非媒体,ffmpeg 抽取=
                // UI 线程网络往返注定失败（平台字幕本就是外挂非内嵌语义）
                if job.remote.is_some() {
                    return None;
                }
                let bins = state.bins.as_ref()?;
                let out = crate::tempclean::secure_temp_subdir("retrovid_test").join(format!("preview_ext_{}_{}.srt", self.job_id, track));
                if out.exists() {
                    return Some(out);
                }
                // 父目录防御（v1.0.1 审计抓获）——ffmpeg 不建父目录：
                // 本抽取可能先于转换准备的 mkdir 运行，缺则静默失败=内嵌字幕
                // 预览永久无字幕；超时装甲同款补齐——裸 .output() 遇病理输入
                // 挂死=UI 线程冻结（e929837 装甲轮的漏网面）
                if let Some(parent) = out.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let args: Vec<String> = [
                    "-hide_banner", "-loglevel", "error", "-y",
                    "-i", &job.input.to_string_lossy(),
                    "-map", &format!("0:s:{track}"),
                    "-f", "srt",
                    &out.to_string_lossy(),
                ].iter().map(|s| s.to_string()).collect();
                let result = crate::ffmpeg::run_capture_timeout(&bins.ffmpeg, &args, std::time::Duration::from_secs(120)).ok()?;
                if result.2 && out.exists() { Some(out) } else { None }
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

    /// #4：按布局+视频宽高比估算合适窗口尺寸——切换布局后窗口自动贴合内容
    ///
    /// v1.0.7 溢出钳制（windows 实证）：竖屏视频 aspect=h/w 可达 1.8+，
    /// 估算高度轻松突破 1000px——小屏/高分缩放笔记本窗底物理出屏。
    /// 估算上限按**当前显示器逻辑高度减 110px**（标题栏+任务栏余量）钳制；
    /// monitor_size 不可得时退回历史常量。溢出部分由滚动区承担——配合
    /// 底部操作排钉底（ui() 内 max_height 预留），按钮任何情况下可达。
    /// pub 契约：集成测试直调（tests/ 链无 cfg(test) 的 lib——见 467 行注）
    pub fn fit_window_size_pub_testonly(&self, monitor_h: Option<f32>) -> egui::Vec2 {
        self.fit_window_size(monitor_h)
    }

    fn fit_window_size(&self, monitor_h: Option<f32>) -> egui::Vec2 {
        let src_aspect = self.src_texture.as_ref()
            .map(|t| t.resolution()[1] as f32 / t.resolution()[0].max(1) as f32)
            .unwrap_or(0.5);
        let out_aspect = if self.output_file.is_some() {
            self.out_texture.as_ref()
                .map(|t| t.resolution()[1] as f32 / t.resolution()[0].max(1) as f32)
                .unwrap_or(0.5)
        } else {
            0.0 // 未测试时成品只占小条
        };
        // 固定装饰行高度：标题2行+区间控制+操作排+分隔符+边距（实测 ~320）
        let chrome = 330.0f32;
        match self.layout {
            PreviewLayout::Vertical => {
                let w = 760.0f32;
                let avail = w - 40.0;
                let h = chrome + avail * src_aspect + 30.0
                    + if out_aspect > 0.0 { avail * out_aspect + 60.0 } else { 70.0 };
                let cap = monitor_h.map(|m| (m - 110.0).max(560.0)).unwrap_or(1100.0);
                egui::vec2(w, h.clamp(640.0_f32.min(cap), cap))
            }
            PreviewLayout::Horizontal => {
                // 左右两列：列宽约一半，视频高度取两者较大
                let w = 1100.0f32;
                let col_w = (w - 60.0) / 2.0;
                let out_h = if out_aspect > 0.0 { col_w * out_aspect + 60.0 } else { 70.0 };
                let h = chrome + (col_w * src_aspect + 30.0).max(out_h) - 60.0;
                let cap = monitor_h.map(|m| (m - 110.0).max(560.0)).unwrap_or(900.0);
                egui::vec2(w, h.clamp(520.0_f32.min(cap), cap))
            }
        }
    }

    /// 成品当前播放位置（#5）——输出时长=duration_secs，循环回绕
    fn out_play_pos(&self) -> f64 {
        let mut pos = self.out_pos_base;
        if let Some(since) = self.out_playing_since
            && self.out_player.is_playing() {
                pos += since.elapsed().as_secs_f64();
            }
        if self.duration_secs > 0.5 {
            pos %= self.duration_secs;
        }
        pos.max(0.0)
    }

    /// 当前源播放位置（源时间轴秒，近似——stream_loop 循环会回绕）
    fn play_pos(&self, duration: f64) -> f64 {
        let mut pos = self.pos_base;
        if let Some(since) = self.playing_since
            && self.src_player.is_playing() {
                pos += since.elapsed().as_secs_f64();
            }
        if duration > 1.0 {
            pos %= duration;
        }
        pos.max(0.0)
    }

    /// 测试桥：注入播放位置（v0.5.3 flake 修复——harness 测试确定性 seek）
    /// 注：不能 #[cfg(test)]——集成测试链接的是无 cfg(test) 的 lib
    /// 测试桥：远程解析状态机驱动+观测（在线片源预览修复的回归锁）
    #[doc(hidden)]
    pub fn test_poll_remote(&mut self, state: &AppState, job: &crate::queue::Job) {
        self.poll_remote_resolve(state, job);
    }

    #[doc(hidden)]
    pub fn test_remote_err(&self) -> Option<String> {
        self.remote_err.clone()
    }

    #[doc(hidden)]
    pub fn test_remote_ready(&self) -> bool {
        self.remote_rv.is_some()
    }

    #[doc(hidden)]
    pub fn test_pending_reopen(&self) -> bool {
        self.pending_src_reopen
    }

    #[doc(hidden)]
    pub fn test_set_position(&mut self, secs: f64) {
        self.pos_base = secs;
        self.seek_secs = secs;
        self.playing_since = None;
    }

    fn open_output_preview(&mut self, state: &AppState) {
        self.open_output_at(state, 0.0);
    }

    /// 在指定位置打开/重开成品预览（#5 seek 支持）
    fn open_output_at(&mut self, state: &AppState, seek: f64) {
        let Some(path) = self.output_file.clone() else { return };
        let Some(bins) = &state.bins else { return };
        let conv = Converter::new(bins.clone());
        // 尺寸缓存优先——seek 重建不必每次 probe
        let (w, h) = if self.out_dims.0 > 0 {
            self.out_dims
        } else {
            match conv.probe(&path) {
                Ok(pr) => {
                    self.out_dims = (pr.width.max(2), pr.height.max(2));
                    self.out_dims
                }
                Err(_) => return,
            }
        };
        if self.out_player.open(bins, &path, seek, Some(0), w, h).is_ok() {
            self.out_player.set_volume(self.volume);
            self.out_pos_base = seek;
            // #7：暂停意图下 seek 重建后保持暂停
            if self.out_intent_playing {
                self.out_playing_since = Some(std::time::Instant::now());
            } else {
                self.out_playing_since = None;
                self.out_player.pause();
            }
        }
    }

    fn update_textures(&mut self, ctx: &egui::Context) {
        // v0.5.1 审计修复：TextureHandle::set 在尺寸变化时**panic**——
        // 防御：尺寸不匹配则重建而非崩溃（管道重开/极端帧异常时保命）
        fn upload(tex_slot: &mut Option<TextureHandle>, ctx: &egui::Context, name: &str, frame: &crate::preview::Frame) {
            let img = egui::ColorImage::from_rgba_unmultiplied([frame.width, frame.height], &frame.rgba);
            let size_matches = tex_slot.as_ref()
                .map(|t| t.resolution() == [frame.width, frame.height])
                .unwrap_or(false);
            match tex_slot {
                Some(tex) if size_matches => tex.set(img, egui::TextureOptions::LINEAR),
                _ => {
                    *tex_slot = Some(ctx.load_texture(name, img, egui::TextureOptions::LINEAR));
                }
            }
        }
        if let Some(frame) = self.src_player.latest_frame() {
            upload(&mut self.src_texture, ctx, "src_preview", &frame);
        }
        if let Some(frame) = self.out_player.latest_frame() {
            upload(&mut self.out_texture, ctx, "out_preview", &frame);
        }
    }

    fn show_source_preview(&mut self, ui: &mut egui::Ui, state: &AppState, job: &Job) {
        section_title(ui, t!(state.lang(), "Source"));
        // #5：全屏自适应——cap 640 是"全屏不变大反而变小"的根因（左右布局半列<640 时缩小）
        let avail = ui.available_width().min(1920.0);
        let aspect = self.src_texture.as_ref().map(|t| t.resolution()[1] as f32 / t.resolution()[0].max(1) as f32).unwrap_or(0.5);
        let size = egui::vec2(avail, avail * aspect);
        let duration = self.src_duration(state, job);

        // 视频画面——点击切换暂停/播放（#5）
        let mut toggled = false;
        if let Some(tex) = &self.src_texture {
            let resp = ui.add(egui::Image::new((tex.id(), size)).sense(egui::Sense::click()));
            self.src_area_hover = resp.hovered(); // #6
            if resp.clicked() {
                toggled = true;
            }
        } else {
            ui.allocate_ui(size, |ui| {
                ui.centered_and_justified(|ui| {
                    if let Some(e) = &self.remote_err {
                        ui.small(format!("⚠ {e}"));
                    } else {
                        ui.small(t!(self.lang, "Loading…"));
                    }
                });
            });
        }
        if toggled {
            self.toggle_source_play();
        }

        // 进度条——紧邻视频下方、严格与视频等宽（#4）。
        // 自绘：egui::Slider 轨道在浅色下近乎隐形（用户误以为不等宽）——轨道/填充/手柄全显式绘制
        let mut pos = self.play_pos(duration);
        let dur = duration.max(1.0);
        let (rect, mut resp) = ui.allocate_exact_size(egui::vec2(size.x, 26.0), egui::Sense::click_and_drag());
        self.src_bar_hover = resp.hovered(); // #6
        // v0.6 方向5：悬停/拖动时换抓手光标——可拖拽性示能
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if ui.is_rect_visible(rect) {
            let painter = ui.painter_at(rect);
            let track_y = rect.center().y;
            // v0.6：轨道 4→6px、悬停再加粗——细线难抓的修复
            let active = resp.hovered() || resp.dragged();
            let track_h = if active { 7.0 } else { 5.5 };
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
            // v0.6：手柄 5/6→7/8.5——核心控件必须有抓取存在感
            let handle_r = if resp.hovered() || resp.dragged() { 8.5 } else { 7.0 };
            painter.circle_filled(egui::pos2(hx, track_y), handle_r, colors::accent());
            painter.circle_stroke(egui::pos2(hx, track_y), handle_r, egui::Stroke::new(1.5, colors::bg_panel()));
        }
        // 交互：点击跳转+拖拽——位置从 x 坐标换算
        if resp.drag_started() {
            self.scrubbing = true;
        }
        if (resp.clicked() || resp.dragged())
            && let Some(p) = resp.interact_pointer_pos() {
                pos = (((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64) * dur;
                self.pos_base = pos;
                self.playing_since = if self.src_player.is_playing() { Some(std::time::Instant::now()) } else { None };
                // 拖拽/点击中实时刷新 seek_secs——松开即转换起点
                self.seek_secs = pos.clamp(0.0, (duration - 1.0).max(0.0));
                resp.mark_changed();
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
        // #4：行宽显式约束到视频宽度——音量确定性地右对齐视频右缘
        // （水平布局窄列下可用宽度谎言/换行会让音量漂到中间）
        ui.allocate_ui(egui::vec2(size.x, 26.0), |ui| {
            ui.horizontal(|ui| {
                let playing = self.src_player.is_playing();
                if ui.button(if playing { icons::PAUSE } else { icons::PLAY }).clicked() {
                    self.toggle_source_play();
                }
                // 紧凑跳过钮（窄列下溢出是音量错位的元凶）——纯图标
                if ui.small_button(icons::SKIP_BACK).on_hover_text("-5s").clicked() {
                    self.seek_relative(state, job, -5.0);
                }
                if ui.small_button(icons::SKIP_FWD).on_hover_text("+5s").clicked() {
                    self.seek_relative(state, job, 5.0);
                }
                ui.label(egui::RichText::new(format!("{}/{}", human_duration(pos), human_duration(duration))).size(metrics::FONT_SMALL).color(colors::text_dim()));

                // 音量右对齐（共享音量——源/成品同时生效）
                // #4：窄列（水平布局/小窗）紧凑化——总宽超列宽时右对齐组会与左侧重叠，
                // 宽度不足时省略百分比文本+缩短滑条
                let compact = size.x < 430.0;
                let slider_w = if compact { 48.0 } else { 70.0 };
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !compact {
                        ui.label(egui::RichText::new(format!("{:.0}%", self.volume * 100.0)).size(metrics::FONT_SMALL).color(colors::text_dim()));
                    }
                    // v0.6 方向5：stock Slider 白圆点比例失调——自绘迷你滑杆
                    let (vrect, vresp) = ui.allocate_exact_size(egui::vec2(slider_w, 18.0), egui::Sense::click_and_drag());
                    if vresp.hovered() || vresp.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if (vresp.clicked() || vresp.dragged())
                        && let Some(p) = vresp.interact_pointer_pos() {
                            self.volume = ((p.x - vrect.left()) / vrect.width().max(1.0)).clamp(0.0, 1.0);
                            self.src_player.set_volume(self.volume);
                            self.out_player.set_volume(self.volume);
                        }
                    if ui.is_rect_visible(vrect) {
                        let painter = ui.painter_at(vrect);
                        let ty = vrect.center().y;
                        let th = 4.0;
                        let track = egui::Rect::from_min_size(egui::pos2(vrect.left(), ty - th / 2.0), egui::vec2(vrect.width(), th));
                        painter.rect_filled(track, 2.0, colors::progress_track());
                        let frac = self.volume.clamp(0.0, 1.0);
                        if frac > 0.0 {
                            painter.rect_filled(egui::Rect::from_min_size(track.min, egui::vec2(track.width() * frac, th)), 2.0, colors::accent().gamma_multiply(0.85));
                        }
                        let hx = vrect.left() + vrect.width() * frac;
                        let hr = if vresp.hovered() || vresp.dragged() { 6.0 } else { 5.0 };
                        painter.circle_filled(egui::pos2(hx, ty), hr, colors::accent().gamma_multiply(0.85));
                        painter.circle_stroke(egui::pos2(hx, ty), hr, egui::Stroke::new(1.0, colors::bg_panel()));
                    }
                    ui.label(egui::RichText::new(icons::AUDIO).size(metrics::FONT_SMALL).color(colors::text_dim()));
                });
            });
        });
    }

    /// 源播放/暂停切换（#7——统一维护意图字段）
    fn toggle_source_play(&mut self) {
        if self.src_player.is_playing() {
            self.pos_base = self.play_pos(0.0);
            self.playing_since = None;
            self.src_player.pause();
            self.src_intent_playing = false;
        } else {
            self.playing_since = Some(std::time::Instant::now());
            self.src_player.resume();
            self.src_intent_playing = true;
        }
    }

    /// 成品播放/暂停切换（#7）
    fn toggle_output_play(&mut self) {
        if self.out_player.is_playing() {
            self.out_pos_base = self.out_play_pos();
            self.out_playing_since = None;
            self.out_player.pause();
            self.out_intent_playing = false;
        } else {
            self.out_playing_since = Some(std::time::Instant::now());
            self.out_player.resume();
            self.out_intent_playing = true;
        }
    }

    fn seek_relative(&mut self, state: &AppState, job: &Job, delta: f64) {
        let duration = self.src_duration(state, job);
        self.seek_secs = (self.play_pos(duration) + delta).clamp(0.0, (duration - 1.0).max(0.0));
        self.reopen_source_preview(state, job);
    }

    /// #6：鼠标悬停视频区（画面或进度条）时，←/→ 跳 1s
    fn handle_arrow_keys(&mut self, ui: &mut egui::Ui, state: &AppState, job: &Job) {
        // 文本编辑聚焦（自定义时长 DragValue 等）时不抢键盘
        if ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let (left, right, space) = ui.input(|i| {
            (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight), i.key_pressed(egui::Key::Space))
        });
        // #7：空格暂停/播放——悬停成品则控制成品，否则控制源
        if space {
            if (self.out_area_hover || self.out_bar_hover) && self.out_player.is_open() {
                self.toggle_output_play();
            } else {
                self.toggle_source_play();
            }
        }
        if !left && !right {
            return;
        }
        let delta = if left { -1.0 } else { 1.0 };
        if self.src_area_hover || self.src_bar_hover {
            self.seek_relative(state, job, delta);
        } else if (self.out_area_hover || self.out_bar_hover) && self.out_player.is_open() {
            // 成品 seek：重建管道于目标位置
            let dur = self.duration_secs.max(1.0);
            let target = (self.out_play_pos() + delta).clamp(0.0, (dur - 0.5).max(0.0));
            self.open_output_at(state, target);
        }
    }

    fn show_output_preview(&mut self, ui: &mut egui::Ui, state: &AppState) {
        // 标题行+最右侧 X 关闭（#5）——有成品时可关闭恢复未测试状态
        let has_output = matches!(self.phase, TestPhase::Done) && self.output_file.is_some();
        ui.horizontal(|ui| {
            section_title(ui, t!(self.lang, "Result"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if has_output {
                    // #3：滚动条占右缘——X 右留滚动条宽度的余量避免重叠
                    ui.add_space(10.0);
                    if ui.add(egui::Button::new(egui::RichText::new(icons::CLOSE).size(metrics::FONT_SMALL).color(colors::text_dim())).frame(false)).clicked() {
                        self.close_output();
                    }
                }
            });
        });
        let avail = ui.available_width().min(1920.0);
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
                    self.out_area_hover = resp.hovered(); // #6
                    if resp.clicked() {
                        self.toggle_output_play();
                    }
                } else {
                    ui.allocate_ui(size, |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.small(t!(self.lang, "Click ▶ to play output"));
                        });
                    });
                }
                if matches!(self.phase, TestPhase::Done) {
                    // #5：成品进度条——与视频等宽自绘（源同款），点击/拖拽 seek
                    let dur = self.duration_secs.max(1.0);
                    let mut pos = self.out_play_pos();
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(size.x, 20.0), egui::Sense::click_and_drag());
                    self.out_bar_hover = resp.hovered(); // #6
                    if ui.is_rect_visible(rect) {
                        let painter = ui.painter_at(rect);
                        let track_y = rect.center().y;
                        let track_h = 4.0;
                        let track_rect = egui::Rect::from_min_size(
                            egui::pos2(rect.left(), track_y - track_h / 2.0),
                            egui::vec2(rect.width(), track_h),
                        );
                        let frac = (pos / dur).clamp(0.0, 1.0) as f32;
                        painter.rect_filled(track_rect, 2.0, colors::progress_track());
                        if frac > 0.0 {
                            let fill_rect = egui::Rect::from_min_size(track_rect.min, egui::vec2(track_rect.width() * frac, track_h));
                            painter.rect_filled(fill_rect, 2.0, colors::accent());
                        }
                        let hx = rect.left() + rect.width() * frac;
                        let handle_r = if resp.hovered() || resp.dragged() { 6.0 } else { 5.0 };
                        painter.circle_filled(egui::pos2(hx, track_y), handle_r, colors::accent());
                        painter.circle_stroke(egui::pos2(hx, track_y), handle_r, egui::Stroke::new(1.0, colors::bg_panel()));
                    }
                    // 交互 seek——重建管道于目标位置
                    if resp.clicked() || resp.drag_stopped() {
                        if let Some(p) = resp.interact_pointer_pos() {
                            pos = (((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64) * dur;
                            let seek = pos.clamp(0.0, (dur - 0.5).max(0.0));
                            self.open_output_at(state, seek);
                        }
                    } else if resp.dragged() {
                        // 拖拽中只更新显示位置（不重建管道——成本太高）
                        if let Some(p) = resp.interact_pointer_pos() {
                            pos = (((p.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64) * dur;
                        }
                    }

                    // 传输行：播放/暂停+时间 | 音量（#5）——宽度约束到视频右缘
                    ui.allocate_ui(egui::vec2(size.x, 26.0), |ui| {
                        ui.horizontal(|ui| {
                            let playing = self.out_player.is_playing();
                            if ui.add_enabled(self.out_player.is_open(), egui::Button::new(if playing { icons::PAUSE } else { icons::PLAY })).clicked() {
                                if playing {
                                    self.out_pos_base = self.out_play_pos();
                                    self.out_playing_since = None;
                                    self.out_player.pause();
                                } else {
                                    self.out_playing_since = Some(std::time::Instant::now());
                                    self.out_player.resume();
                                }
                            }
                            ui.label(egui::RichText::new(format!("{}/{}", human_duration(pos), human_duration(dur))).size(metrics::FONT_SMALL).color(colors::text_dim()));

                            // 音量右对齐（共享音量状态）——窄列紧凑化同源侧
                            let compact = size.x < 430.0;
                            let slider_w = if compact { 48.0 } else { 70.0 };
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if !compact {
                                    ui.label(egui::RichText::new(format!("{:.0}%", self.volume * 100.0)).size(metrics::FONT_SMALL).color(colors::text_dim()));
                                }
                                let mut vol = self.volume;
                                if ui.add_sized([slider_w, 18.0], egui::Slider::new(&mut vol, 0.0..=1.0).show_value(false)).changed() {
                                    self.volume = vol;
                                    self.src_player.set_volume(vol);
                                    self.out_player.set_volume(vol);
                                }
                                ui.label(egui::RichText::new(icons::AUDIO).size(metrics::FONT_SMALL).color(colors::text_dim()));
                            });
                        });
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
        self.out_pos_base = 0.0;
        self.out_playing_since = None;
        self.out_dims = (0, 0);
    }

    fn show_range_controls(&mut self, ui: &mut egui::Ui, state: &AppState) {
        ui.horizontal(|ui| {
            dim_text(ui, t!(state.lang(), "Duration").to_string()+":");
            // v0.6 方向5：分段控件——选中态明确（accent 描边+亮底），不再是几乎不可见的文字高亮
            ui.spacing_mut().item_spacing.x = 0.0;
            let presets: [(f64, &str); 4] = [(3.0, "3s"), (5.0, "5s"), (10.0, "10s"), (30.0, "30s")];
            for (i, (preset, label)) in presets.iter().enumerate() {
                let selected = !self.custom_duration && (self.duration_secs - preset).abs() < 0.01;
                if segment_button(ui, label, selected, i, 5).clicked() {
                    self.duration_secs = *preset;
                    self.custom_duration = false;
                }
            }
            if segment_button(ui, t!(state.lang(), "Custom"), self.custom_duration, 4, 5).clicked() {
                self.custom_duration = true;
            }
            ui.spacing_mut().item_spacing.x = 6.0;
            if self.custom_duration {
                ui.add(egui::DragValue::new(&mut self.duration_secs).range(1.0..=120.0).suffix("s"));
            }
        });
    }

    fn show_actions(&mut self, ui: &mut egui::Ui, state: &AppState) {
        ui.horizontal(|ui| {
            let done = self.phase == TestPhase::Done && self.output_file.is_some();
            if ui.add_enabled(done, egui::Button::new(icon_text(icons::SAVING, t!(self.lang, "Save test clip as…")))).clicked()
                && let Some(src) = &self.output_file {
                    let default_name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or("test.mkv".into());
                    if let Some(dest) = rfd::FileDialog::new().set_file_name(&default_name).save_file() {
                        match std::fs::copy(src, &dest) {
                            Ok(_) => self.error = None,
                            Err(e) => self.error = Some(trf(self.lang, "Save failed: {e}", &[&e])),
                        }
                    }
                }
            // 打开器缺失时灰显而非假动作（2026-12-15 xdg-open 静默死根修）；
            // spawn 残存失败借 error 通道浮出（与 Save failed 同基建）
            let opener_ok = done && state.file_opener_available;
            let resp = ui.add_enabled(opener_ok, egui::Button::new(icon_text(icons::FOLDER_OPEN, t!(self.lang, "Show output"))));
            let resp = if done && !state.file_opener_available {
                resp.on_disabled_hover_text(t!(self.lang, "No file manager opener found — install xdg-utils (restart app after installing)"))
            } else {
                resp
            };
            if resp.clicked()
                && let Some(src) = &self.output_file
                    && let Some(parent) = src.parent() {
                        // 跨平台文件管理器（v1.0.7 根修：直写 mac 的 open 在 windows 静默失效）
                        if let Err(e) = crate::procx::open_in_file_manager(parent) {
                            self.error = Some(trf(self.lang, "Open folder failed: {e}", &[&e.to_string()]));
                        }
                    }
            if ui.add_enabled(done, egui::Button::new(icon_text(icons::RETEST, t!(self.lang, "Re-test")))).clicked() {
                self.phase = TestPhase::Idle;
                self.out_player.stop();
                self.out_texture = None;
                self.progress = 0.0;
            }

            // 最右：开始测试转换（#7）+转换中取消
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let converting = self.phase == TestPhase::Converting;
                if primary_button_enabled(ui, !converting, icon_text(icons::PLAY, t!(state.lang(), "Start Test Conversion"))).clicked() {
                    self.start_conversion(state);
                }
                if converting
                    && ui.button(icon_text(icons::STOP, t!(state.lang(), "Cancel"))).clicked() {
                        self.cancel.store(true, Ordering::Relaxed);
                    }
            });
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
        let probe_ref = state.probes.get(&self.job_id);
        let duration = probe_ref.map(|p| p.duration_secs).unwrap_or(0.0);
        if duration > 1.0 {
            self.seek_secs = self.play_pos(duration).clamp(0.0, (duration - 1.0).max(0.0));
        }

        // 输出：临时目录唯一名（并发/并行实例不互相踩踏）；清理上一次输出防堆积
        if let Some(prev) = &self.output_file {
            let _ = std::fs::remove_file(prev);
        }
        let out_dir = crate::tempclean::secure_temp_subdir("retrovid_test");
        let _ = std::fs::create_dir_all(&out_dir);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let output = out_dir.join(format!("preview_{}_{}_{}.{}", preset.meta.id, self.job_id, nanos, preset.container.extension));

        // 3d-convert 类零尺寸预设：解析为源 probe 尺寸（与 build_task 同款单点逻辑）
        let mut preset = preset.clone();
        if (preset.video.width == 0 || preset.video.height == 0)
            && let Some(pr) = state.probes.get(&self.job_id) {
                if preset.video.width == 0 { preset.video.width = pr.width.max(2); }
                if preset.video.height == 0 { preset.video.height = pr.height.max(2); }
            }
        let spec = ConvertSpec {
            input: job.input.clone(),
            input_headers: None,
            audio_input: None,
            output: output.clone(),
            preset: preset.clone(),
            audio_track: job.audio_track,
            input3d: job.resolved_input3d(),
            output3d: job.output3d.resolve(preset.meta.requires_sbs),
            seek_secs: if self.seek_secs > 0.0 { Some(self.seek_secs) } else { None },
            duration_secs: Some(self.duration_secs),
            subtitles: job.subtitles.clone(),
            burn_ass_file: None,
            mux_ass_file: None,
            // 几何填充走共享单点 fill_input_geometry（构造后调用——见下）
            input_width: 0,
            input_height: 0,
            input_rotation: 0,
            input_interlaced: false,
            final_style: final_style(&job, &preset),
            overwrite_ok: true, // 试转覆盖语义——重复试转不增殖
        };
        // probe 几何填充（2026-12-16 六轮审计实证修复）——此前恒 0：
        // zimg 链无尺寸回退 legacy swscale，而正式转换走 zimg spline36——
        // **试转预览不代表正式输出**（缩放滤波器画质差异可感知），
        // 试转的存在意义=WYSIWYG 被架空。去重单点与 build_task 锁步
        let mut spec = spec;
        crate::ffmpeg::command::fill_input_geometry(&mut spec, probe_ref);

        let (tx, rx) = mpsc::channel::<TestEvent>();
        self.event_rx = Some(rx);
        let cancel = self.cancel.clone();
        let pid_slot = self.child_pid.clone();
        let work_dir = crate::tempclean::secure_temp_subdir("retrovid_test");
        let lang_copy = self.lang;

        // 远程直链两件套提前捕获——对话框预览解析态复用（通常已就绪=零延迟）；
        // 未就绪则转换线程自行解析（worker 线程阻塞无妨,UX 无缝）
        let dialog_rv = self.remote_rv.clone();
        let proxy_prefs = crate::lanserver::proxysense::ProxyPrefs::from_settings(&state.settings);

        std::thread::spawn(move || {
            let converter = Converter::new(bins).with_pid_slot(pid_slot);
            // 远程分叉——job.input 是页面 URL 非媒体（v1.2.2 实证 TLS/cert 报错
            // 链：裸喂 ffmpeg 注定失败）:解析 CDN 直链+反爬头流式转换。
            // 复用预览解析结果;缺席则本线程自解析（proxy 感知）
            let mut spec = spec;
            if let Some(rmeta) = &job.remote {
                let rv = dialog_rv.or_else(|| {
                    let ytdlp = crate::lanserver::remote::locate_ytdlp()?;
                    let proxy = crate::lanserver::proxysense::for_site(rmeta.site, &proxy_prefs);
                    crate::lanserver::remote::resolve(&ytdlp, &rmeta.url, proxy.as_deref()).ok()
                });
                match rv {
                    Some(rv) => {
                        spec.input = std::path::PathBuf::from(&rv.video_url);
                        spec.audio_input = rv.audio_url.as_ref().map(std::path::PathBuf::from);
                        spec.input_headers = Some(rv.headers.clone());
                    }
                    None => {
                        let _ = tx.send(TestEvent::Failed(
                            trf(lang_copy, "Remote resolve failed — cannot convert online video", &[])));
                        return;
                    }
                }
            }
            // 字幕准备
            let prep_job = {
                let mut j = job.clone();
                j.id = 999999; // 避免与主队列临时文件冲突
                // seek 时间轴平移修复：-ss 输入 seek 使输出从 0 起，ASS 事件必须同步前移——
                // generate_for_job 读 job.seek_secs，必须与本 spec 的 seek 一致，否则字幕永不出现
                j.seek_secs = spec.seek_secs;
                j
            };
            match converter.prepare_subtitles(&spec.input, &prep_job, &preset, &work_dir) {
                Ok(p) => {
                    spec.burn_ass_file = p.burn_ass;
                    spec.mux_ass_file = p.mux_ass;
                }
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

    // ——— 无头测试面（doc-hidden——直测覆盖率用，非 UI 交互路径）———
    #[doc(hidden)]
    pub fn test_toggle_source(&mut self) { self.toggle_source_play(); }
    #[doc(hidden)]
    pub fn test_toggle_output(&mut self) { self.toggle_output_play(); }
    #[doc(hidden)]
    pub fn test_src_intent(&self) -> bool { self.src_intent_playing }
    #[doc(hidden)]
    pub fn test_out_intent(&self) -> bool { self.out_intent_playing }
    #[doc(hidden)]
    pub fn test_out_player_open(&self) -> bool { self.out_player.is_open() }
    #[doc(hidden)]
    pub fn test_out_pos(&self) -> f64 { self.out_play_pos() }
    #[doc(hidden)]
    pub fn test_seek_secs(&self) -> f64 { self.seek_secs }
    #[doc(hidden)]
    pub fn test_ensure_subtitle(&mut self, state: &AppState, job: &crate::queue::Job) -> Option<PathBuf> {
        self.ensure_subtitle_source_file(state, job)
    }
    #[doc(hidden)]
    pub fn test_close_output(&mut self) { self.close_output(); }
    #[doc(hidden)]
    pub fn test_set_duration(&mut self, secs: f64) { self.duration_secs = secs; }
    #[doc(hidden)]
    pub fn test_start_conversion(&mut self, state: &AppState) { self.start_conversion(state); }
    #[doc(hidden)]
    pub fn test_open_output(&mut self, state: &AppState) { self.open_output_preview(state); }
    #[doc(hidden)]
    pub fn test_seek_relative(&mut self, state: &AppState, job: &crate::queue::Job, delta: f64) {
        self.seek_relative(state, job, delta);
    }

    pub fn shutdown(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        // 直杀已登记 pid（主队列同款）——试转 ffmpeg 不得孤儿化。
        // 只杀一次：SIGKILL 后槽位由 worker 的 wait 清零，重复读必然为 0
        let pid = self.child_pid.load(Ordering::Relaxed);
        if pid != 0 {
            crate::procx::kill_pid_gracefully(pid);
        }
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
    // v0.6 方向5：分区头加重——字号上调+间距呼吸
    ui.add_space(2.0);
    ui.label(egui::RichText::new(text).size(metrics::FONT_BODY).color(colors::text()).strong());
    ui.add_space(1.0);
}

/// 分段按钮（v0.6）——segmented 单元素版：时长选择器的明确选中态
fn segment_button(ui: &mut egui::Ui, label: &str, selected: bool, index: usize, total: usize) -> egui::Response {
    let r = metrics::ROUNDING_BTN;
    let rounding = egui::CornerRadius {
        nw: if index == 0 { r } else { 0 },
        sw: if index == 0 { r } else { 0 },
        ne: if index == total - 1 { r } else { 0 },
        se: if index == total - 1 { r } else { 0 },
    };
    let (fill, stroke, text_color) = if selected {
        (colors::surface_hover(), egui::Stroke::new(1.0, colors::accent()), colors::text())
    } else {
        (colors::surface().gamma_multiply(0.6), egui::Stroke::new(1.0, colors::border()), colors::text_dim())
    };
    egui::Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(rounding)
        .inner_margin(egui::Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(label).size(metrics::FONT_SMALL).color(text_color));
        })
        .response
        .interact(egui::Sense::click())
}
