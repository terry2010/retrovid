use crate::ffmpeg::command::ConvertSpec;
use crate::ffmpeg::probe::ProbeResult;
use crate::ffmpeg::FFmpegBins;
use crate::presets::PresetRegistry;
use crate::queue::{Job, JobEvent, JobQueue, JobStatus};
use crate::settings::Settings;
use crate::subtitles::ass_generate::{final_style, output_path_for};
use crate::worker::{dedupe_output_path, Converter, FnSink};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

/// 发送给 worker 线程的转换任务（自包含）
#[derive(Debug)]
pub struct ConversionTask {
    pub job_id: u64,
    pub job: Job,
    pub preset: crate::presets::Preset,
    pub spec: ConvertSpec,
    /// 远程转换上下文（URL Relay——job.remote 存在时 Some）：
    /// yt-dlp 路径+分站代理配置快照——worker 线程无 settings 通路，
    /// 派发时快照同出口语义随任务走
    pub remote_ctx: Option<(std::path::PathBuf, crate::lanserver::proxysense::ProxyPrefs)>,
    pub work_dir: PathBuf,
}

/// 支持的视频扩展名
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "wmv", "flv", "ts", "m2ts", "webm", "mpg", "mpeg", "m4v", "3gp",
    // v1.0.1 审计补全——bundled ffmpeg 解码链实证支持的实体格式：
    // vob=DVD 原盘（mpegps/mpeg2video）；rmvb/rm=老动漫 RealMedia（rv30/rv40）；
    // mts=AVCHD 摄像机（mpegts 变体）；ogv/ogm=Ogg 视频（theora）
    "vob", "rmvb", "rm", "mts", "ogv", "ogm",
];

/// 支持的字幕扩展名
pub const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa"];

pub fn is_subtitle_file(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "srt" | "ass" | "ssa"))
        .unwrap_or(false)
}

pub fn is_video_file(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTENSIONS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

/// 自然排序比较（v1.0.1）——数字段按数值比较：E2 < E10。
/// 字典序对非零填充集数命名乱序（E1,E10,E11,E2）——批量转换序=出片序，
/// 追剧用户要的是集序就绪。逐字符走查：双 digit 段对齐数值比较
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ca = a.chars().peekable();
    let mut cb = b.chars().peekable();
    loop {
        match (ca.peek().copied(), cb.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                // 双数字段——提取整段数值比较（前导零同值时短者优先——稳定 deterministic）
                let mut na = String::new();
                let mut nb = String::new();
                while let Some(&c) = ca.peek() {
                    if !c.is_ascii_digit() { break; }
                    na.push(c); ca.next();
                }
                while let Some(&c) = cb.peek() {
                    if !c.is_ascii_digit() { break; }
                    nb.push(c); cb.next();
                }
                let va: u64 = na.parse().unwrap_or(0);
                let vb: u64 = nb.parse().unwrap_or(0);
                match va.cmp(&vb) {
                    std::cmp::Ordering::Equal => {
                        if na.len() != nb.len() {
                            return na.len().cmp(&nb.len());
                        }
                    }
                    ord => return ord,
                }
            }
            (Some(x), Some(y)) => {
                // 大小写不敏感——Finder 语义（Episode 与 episode 相邻）
                match x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase()) {
                    std::cmp::Ordering::Equal => {
                        ca.next(); cb.next();
                    }
                    ord => return ord,
                }
            }
        }
    }
}

/// 拖入路径递归展开（v1.0.1）——文件夹拖入是批量场景 core workflow。
/// 设计裁决：
/// - 深度限 8——防 symlink 循环的同时覆盖任何真实媒体库嵌套
///   （季/剧集/版本三层撑死）；is_dir 跟随 symlink 但深度限兜死循环
/// - 每层条目排序——番剧集序=队列序=转换序（read_dir 原始序是文件系统
///   任意序，E01-E12 乱序入队用户无法预测转换先后）
/// - 隐藏点文件不特判——is_video_file/is_subtitle_file 扩展名过滤天然排除
///   .DS_Store 等杂物，无需额外规则
pub fn expand_drop_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    fn walk(dir: &std::path::Path, depth: u32, out: &mut Vec<PathBuf>) {
        if depth > 8 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
        entries.sort_by(|x, y| {
            natural_cmp(
                &x.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                &y.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            )
        });
        for p in entries {
            if p.is_dir() {
                walk(&p, depth + 1, out);
            } else {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            walk(&p, 0, &mut out);
        } else {
            out.push(p);
        }
    }
    out
}

/// 输出目录陈旧 .part 清扫（v1.0.1）——顶层+一级子目录，返回回收数。
///
/// 与 dedupe_output_path 同款 120s 鲜度判据：活跃转换持续写盘，超时的
/// .part 写者必死=不可续传的垃圾
pub fn sweep_stale_parts(output_dir: &std::path::Path) -> usize {
    let mut swept = 0;
    let scan = |dir: &std::path::Path| {
        let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
        rd.filter_map(|e| e.ok().map(|e| e.path())).collect::<Vec<_>>()
    };
    let mut targets = scan(output_dir);
    // 一级子目录（preset subdir）
    for entry in scan(output_dir) {
        if entry.is_dir() {
            targets.extend(scan(&entry));
        }
    }
    for p in targets {
        let is_part = p.file_name().map(|n| n.to_string_lossy().ends_with(".part")).unwrap_or(false);
        if !is_part {
            continue;
        }
        let stale = std::fs::metadata(&p).ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok())
            .map(|e| e.as_secs() >= 120)
            .unwrap_or(false);
        if stale && std::fs::remove_file(&p).is_ok() {
            swept += 1;
        }
    }
    swept
}

/// probe 工作线程 → UI 事件（v0.5.0 审计修复——probe/3D识别原本在 UI 线程
/// 同步执行：ffprobe 30-80ms+抽帧识别 100-300ms/文件，批量拖入冻结 UI 数秒）
#[derive(Debug)]
pub struct ProbeEvent {
    pub id: u64,
    pub result: Result<(ProbeResult, Option<crate::input3d::Input3DFormat>), String>,
}

/// 远程条目内容级 3D 检测事件（v1.2——docs/STEREO_DETECT.md §6.3 远程拓覆盖）。
/// worker 自带 resolve:书签语义下页面URL是唯一持久事实,直链会过期——
/// 检测worker对每条目新鲜解析一次(yt-dlp),拿直链+反爬头后直接取帧,
/// ★不依赖LAN服务器运行态★(用户从不串流只转换的场景也能检测)
pub struct Detect3dEvent {
    pub id: u64,
    pub detected: Option<crate::input3d::Input3DFormat>,
    /// 解析直链共享缓存——检测/预览/转换三方复用（8.9s yt-dlp 实证
    /// 是远程交互延迟主体,一次解析全员零等待）;解析失败 None
    pub rv: Option<crate::lanserver::remote::RemoteVideo>,
}

/// 检测请求——分站代理配置随请求快照(settings运行期可变)
pub struct Detect3dRequest {
    pub id: u64,
    pub url: String,
    pub site: crate::lanserver::remote::Site,
    pub proxy_prefs: crate::lanserver::proxysense::ProxyPrefs,
    /// false=纯预解析（用户已手工指定格式——检测不需要但直链缓存
    /// 仍是预览/转换的零等待资产）；true=检测+解析双使命
    pub need_detect: bool,
}

/// 更新检查状态机（v1.0.1）——用户裁决：API 不可达/异常=按无新版处理
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateState {
    Idle,
    Checking,
    /// 完成——Some=有新版（版本号+下载页），None=已最新或检查失败
    Done(Option<crate::updatecheck::UpdateInfo>),
}

/// 自升级流程状态机（v1.0.4）——用户裁决语义：发现新版→弹窗问→是→
/// 下载/核验/替换/重启全自动走完；任何失败=错误展示+手动下载兜底链接
#[derive(Debug, Clone, PartialEq)]
pub enum SelfUpdateStage {
    /// 问询中——"发现新版本 X，是否升级"等待裁决
    Prompt,
    /// 下载中——进度驱动进度条
    /// bps/elapsed_secs 由 app 层状态机预计算（纯事实——UI 零逻辑直渲染，
    /// harness 可确定性播种）；bps 是全程平均速率，抗瞬时抖动
    Downloading { downloaded: u64, total: u64, bps: f64, elapsed_secs: f64 },
    /// 核验/挂载/预检中——worker 内联阶段，UI 转圈（通常 <1s）
    Preparing,
    /// 失败——错误+手动下载兜底
    Failed(crate::selfupdate::SelfUpdateError),
}

/// 应用状态机——全部逻辑在此，UI 仅渲染+转发（§13.0 架构约束）
/// 串流面板显隐三态——顶部内嵌条的状态机（v1.0.18）
/// Hidden→Expanded 由顶栏 Stream 按钮触发（首开自动起服务器）；
/// Expanded⇄Collapsed 由条内折叠钮切换（QR 只在建立相需要占面积）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StreamPanelMode {
    Hidden,
    Expanded,
    Collapsed,
}

pub struct AppState {
    /// 启动时刻——dev 实验钩子用（延迟触发模拟真实点击时序）
    pub startup_instant: std::time::Instant,
    /// dev 钩子：延迟开窗请求（首帧开窗必空白——见 mod.rs floating_window 注释）
    pub dev_open_stream_at: Option<std::time::Instant>,
    /// dev 钩子目标态——RETROVID_STREAM_WINDOW=collapsed 视觉联调收起条用
    pub dev_stream_mode: Option<StreamPanelMode>,
    /// dev 演示导入（截图/联调用）——RETROVID_DEMO_IMPORT 分号分隔多文件，
    /// 延迟到期后注入队列（与拖放同路径 add_files_with_subtitle_routing）
    pub dev_import_at: Option<(std::time::Instant, Vec<PathBuf>)>,
    pub dev_open_settings_at: Option<std::time::Instant>,
    pub queue: JobQueue,
    pub registry: PresetRegistry,
    pub settings: Settings,
    pub probes: HashMap<u64, ProbeResult>,
    pub selected: Option<u64>,
    pub bins: Option<FFmpegBins>,
    pub bins_error: Option<String>,
    pub running_job: Option<u64>,
    pub logs: VecDeque<String>,
    pub show_settings: bool,
    /// 队列空时拖入的字幕——等首个视频入队后挂载
    pub pending_subtitles: std::collections::VecDeque<PathBuf>,
    /// 外挂字幕池——本次会话拖入/选择过的字幕文件（去重），
    /// 详情面板字幕下拉框列出供任意任务选用（#3）
    pub external_subtitles: Vec<PathBuf>,
    pub show_test_dialog: Option<u64>, // 测试弹窗打开的 job id
    /// LAN 串流服务器（v0.8）——None=未启动；Drop 自动停（退出清理链）
    pub lan_server: Option<crate::lanserver::LanServer>,
    /// 在线推送输入框文本（串流面板）
    pub online_push_input: String,
    /// 推送解析 worker 回传——解析是 yt-dlp 阻塞调用必须出 UI 线程
    pub online_push_rx: Option<std::sync::mpsc::Receiver<Result<crate::lanserver::remote::RemoteEntry, String>>>,
    /// 平台字幕拉取（URL Relay——远程条目原生字幕权益）：
    /// (job_id, 结果)——成功 Some(缓存路径) 即置为外挂源，下游全链零分叉
    pub sub_fetch_rx: Option<std::sync::mpsc::Receiver<(u64, Result<Option<std::path::PathBuf>, String>)>>,
    pub sub_fetch_busy: bool,
    /// 推送进行中/错误反馈（行内展示）
    pub online_push_busy: bool,
    pub online_push_error: Option<String>,
    /// 串流面板三态（v1.0.18 内嵌化——取代浮窗 bool）：
    /// Hidden=关闭 / Expanded=展开（QR 建立相）/ Collapsed=收起条（运行相）
    pub stream_panel: StreamPanelMode,
    /// QR 纹理缓存——(url, texture)，url 变即重建
    pub stream_qr: Option<(String, egui::TextureHandle)>,

    task_tx: Sender<ConversionTask>,
    event_rx: Receiver<JobEvent>,
    cancel_flag: Arc<AtomicBool>,
    /// worker ffmpeg 子进程 pid（shutdown 直杀通道——v1.0.1 竞态根修）
    pub worker_pid: Arc<std::sync::atomic::AtomicU32>,
    probe_tx: Sender<(u64, PathBuf)>,
    probe_rx: Receiver<ProbeEvent>,
    detect3d_tx: Sender<Detect3dRequest>,
    detect3d_rx: Receiver<Detect3dEvent>,
    /// 已派发的检测——会话内不重跑(网络失败/未决不重试;
    /// 跨重启重试合理——网络环境可能已变)
    pub detect3d_queued: std::collections::HashSet<u64>,
    /// 更新检查一次性结果通道——线程回报后清空
    pub update_rx: Option<Receiver<Option<crate::updatecheck::UpdateInfo>>>,
    /// 在途检查是否为手动触发——手动=显式意图，完成时绕过一次性门闩直弹窗
    update_check_manual: bool,
    pub update_state: UpdateState,
    /// 自升级弹窗可见性（v1.0.4）——与 stage 分离：Later/关窗只关窗不扰流程语义
    pub selfupdate_open: bool,
    /// None=无升级流程（未问询/已 dismissed）；Some 驱动弹窗内容
    pub selfupdate_stage: Option<SelfUpdateStage>,
    /// 自升级 worker 事件通道——下载进度/就绪/失败
    pub selfupdate_rx: Option<Receiver<crate::selfupdate::SelfUpdateEvent>>,
    /// 下载取消旗——Cancel 按钮/关窗共用逃生门
    pub selfupdate_cancel: Option<Arc<AtomicBool>>,
    /// 本次启动已自动弹过——Later 后不再自动打扰（徽标仍可手动点开）
    selfupdate_autoshown: bool,
    /// 安装脚本已 spawn——UI 层下一帧关 app 走正常退出链（ffmpeg 清扫）
    pub pending_relaunch_quit: bool,
    /// windows 压缩包直跑警告（v1.0.7）——启动时一次性检测，升级弹窗据此
    /// 加显"此副本无法升级"警示。非 windows 恒 false；harness 可直接播种
    pub update_archive_warning: bool,
    /// 自升级下载起始时刻——速率/ETA 的时间基准（v1.0.9）
    pub selfupdate_started_at: Option<std::time::Instant>,
    /// 文件管理器打开器可用性（2026-12-15 xdg-open 静默死根修）——
    /// 启动时一次性环境解析：macOS/Windows 恒真；linux 无 xdg-open/gio
    /// 时 false→打开文件夹按钮灰显+tooltip 说明（不再假动作）。
    /// harness 可播种 false 验证灰显链
    pub file_opener_available: bool,
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

impl AppState {
    pub fn new() -> Self {
        let settings = Settings::load();
        let registry = PresetRegistry::load().unwrap_or_else(|e| {
            tracing::error!("预设加载失败: {e}");
            PresetRegistry::load_with_user_dir(PathBuf::from("/nonexistent"))
                .expect("内置预设解析失败——include_str! 编译期常量不应损坏")
        });
        let (task_tx, task_rx) = mpsc::channel::<ConversionTask>();
        let (event_tx, event_rx) = mpsc::channel::<JobEvent>();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let worker_pid = Arc::new(std::sync::atomic::AtomicU32::new(0));

        // ffmpeg 定位——模式感知（2026-12-15 审计根修）：bundled/system/custom
        // 严格单源不再静默级联；auto 维持原级联且 custom 路径栏仅在 custom 模式参与
        let custom = if settings.ffmpeg_mode == "custom" && !settings.ffmpeg_custom_path.is_empty() {
            Some(settings.ffmpeg_custom_path.as_str())
        } else {
            None
        };
        let (bins, bins_error) = match crate::ffmpeg::locate_with_mode(&settings.ffmpeg_mode, custom) {
            Ok(b) => {
                tracing::info!("ffmpeg 定位成功（{}）: {}", b.source, b.ffmpeg.display());
                (Some(b), None)
            }
            Err(e) => (None, Some(e.to_string())),
        };

        // worker 线程
        if let Some(b) = &bins {
            let bins = b.clone();
            let cancel = cancel_flag.clone();
            let pid_slot = worker_pid.clone();
            std::thread::spawn(move || {
                worker_loop(task_rx, event_tx, bins, cancel, pid_slot);
            });
        }

        // probe 工作线程（v0.5.0——UI 线程零阻塞；顺序消费，磁盘本来也并行不了多少）
        let (probe_tx, probe_work_rx) = mpsc::channel::<(u64, PathBuf)>();
        let (probe_result_tx, probe_rx) = mpsc::channel::<ProbeEvent>();
        if let Some(b) = &bins {
            let bins = b.clone();
            std::thread::spawn(move || {
                let converter = Converter::new(bins);
                while let Ok((id, path)) = probe_work_rx.recv() {
                    let result = converter
                        .probe(&path)
                        .map(|pr| {
                            let detected = converter.detect_input3d(&path, &pr);
                            (pr, detected)
                        })
                        .map_err(|e| e.to_string());
                    // 接收端（UI）销毁即退出
                    if probe_result_tx.send(ProbeEvent { id, result }).is_err() {
                        break;
                    }
                }
            });
        }

        // 远程内容级 3D 检测线程（v1.2——串行worker,一次一条;
        // 网络IO本质并行不了多少且反爬纪律要求温柔）。
        // 覆盖统一性:URL输入/机上入队/settings恢复书签三路径同一扫描触发——
        // worker 自解析免去了三路径各自喂直链的管道分叉
        let (detect3d_tx, detect3d_work_rx) = mpsc::channel::<Detect3dRequest>();
        let (detect3d_result_tx, detect3d_rx) = mpsc::channel::<Detect3dEvent>();
        if let Some(b) = &bins {
            let bins = b.clone();
            std::thread::spawn(move || {
                let converter = Converter::new(bins);
                while let Ok(req) = detect3d_work_rx.recv() {
                    // 解析+检测分离——rv 无条件外传共享缓存（弹窗预览/试转零等待），
                    // 检测仅在需要时跑（need_detect=false 的纯预解析请求零浪费）
                    let rv: Option<crate::lanserver::remote::RemoteVideo> = (|| {
                        let ytdlp = crate::lanserver::remote::locate_ytdlp()?;
                        let proxy = crate::lanserver::proxysense::for_site(req.site, &req.proxy_prefs);
                        crate::lanserver::remote::resolve(&ytdlp, &req.url, proxy.as_deref()).ok()
                    })();
                    let detected = if req.need_detect {
                        let raw = rv.as_ref().and_then(|rv| {
                            let dur = rv.entry.duration_secs as f64;
                            if dur < 4.0 {
                                return None; // 太短采样无意义
                            }
                            converter.detect_content_stereo(&rv.video_url, dur, Some(&rv.headers))
                        });
                        // Detection always reaches a terminal UI state: pixel verdict when
                        // available, otherwise conservative 2D fallback (matches Android).
                        Some(raw.unwrap_or(crate::input3d::Input3DFormat::Flat2D))
                    } else {
                        None
                    };
                    let rv_out = rv;
                    crate::lanserver::transcode::slog(&format!(
                        "[detect3d] id={} result={:?}", req.id,
                        detected.map(|d| format!("{d:?}")).unwrap_or_else(|| "none".into())
                    ));
                    if detect3d_result_tx.send(Detect3dEvent { id: req.id, detected, rv: rv_out }).is_err() {
                        break;
                    }
                }
            });
        }

        let mut app = Self {
            startup_instant: std::time::Instant::now(),
            dev_open_stream_at: None,
            dev_stream_mode: None,
            dev_import_at: None,
            dev_open_settings_at: None,
            queue: JobQueue::new(),
            registry,
            settings,
            probes: HashMap::new(),
            selected: None,
            bins,
            bins_error,
            running_job: None,
            logs: VecDeque::new(),
            show_settings: false,
            pending_subtitles: std::collections::VecDeque::new(),
            external_subtitles: Vec::new(),
            show_test_dialog: None,
            lan_server: None,
            online_push_input: String::new(),
            online_push_rx: None,
            sub_fetch_rx: None,
            sub_fetch_busy: false,
            online_push_busy: false,
            online_push_error: None,
            stream_panel: StreamPanelMode::Hidden,
            stream_qr: None,
            task_tx,
            event_rx,
            worker_pid,
            cancel_flag,
            probe_tx,
            probe_rx,
            detect3d_tx,
            detect3d_rx,
            detect3d_queued: std::collections::HashSet::new(),
            update_rx: None,
            update_check_manual: false,
            update_state: UpdateState::Idle,
            selfupdate_open: false,
            selfupdate_stage: None,
            selfupdate_rx: None,
            selfupdate_cancel: None,
            selfupdate_autoshown: false,
            pending_relaunch_quit: false,
            update_archive_warning: crate::selfupdate::running_from_temp_archive(),
            selfupdate_started_at: None,
            file_opener_available: crate::procx::file_opener_available(),
        };
        // 远程队列条目启动恢复（URL Relay 队列合并——书签在 app 生命周期内
        // 就是队列条目本身，与 LAN 服务器运行态无关）
        app.restore_remote_jobs();
        app
    }

    pub fn log(&mut self, msg: impl Into<String>) {
        let line = format!("[{}] {}", chrono_lite_now(), msg.into());
        self.logs.push_back(line);
        if self.logs.len() > 500 {
            self.logs.pop_front();
        }
    }

    /// 拖拽入站分流：字幕文件（.srt/.ass/.ssa）挂到选中（或最近）任务的外挂字幕源，
    /// 视频文件正常入队。返回是否产生了任何效果。
    pub fn add_files_with_subtitle_routing(&mut self, paths: Vec<PathBuf>) {
        // 文件夹递归展开（v1.0.1 审计修复）——拖入整季番剧文件夹是批量
        // 场景的 core workflow，此前文件夹本身无视频扩展名全部落入
        // "Skipped non-video" 静默死亡。展开后走同一条 partition 分流——
        // 文件夹内字幕自动参与匹配链，与散拖行为一致
        let paths = expand_drop_paths(paths);
        let (subs, videos): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| is_subtitle_file(p));
        // 字幕全部先入池（#3——下拉框列出所有拖入过的字幕供选用）
        for s in &subs {
            if !self.external_subtitles.contains(s) {
                self.external_subtitles.push(s.clone());
            }
        }
        // 先加视频——字幕匹配能命中同批拖入的影片
        let added = self.add_files(videos);
        let multi = subs.len() > 1;
        for sub in subs {
            self.attach_subtitle(sub, multi);
        }
        // 视频入队后消费 pending 字幕队列（FIFO——先拖的先挂）
        if added > 0 {
            let mut pending_logs: Vec<(String, String)> = Vec::new();
            while let Some(sub) = self.pending_subtitles.pop_front() {
                // v0.5.1 审计修复：文件已不存在（用户挪走/删掉了）——跳过不再挂载，
                // 否则转换期才报谜语错误
                if !sub.exists() {
                    self.log(crate::i18n::trf(self.lang(), "Subtitle file missing, skipped: {}", &[&sub.display().to_string()]));
                    continue;
                }
                // 找无字幕源的任务挂载
                let target = self.queue.jobs.iter_mut().find(|j| matches!(j.subtitles.source, crate::subtitles::SubtitleSource::None));
                match target {
                    Some(job) => {
                        job.subtitles.source = crate::subtitles::SubtitleSource::External(sub.clone());
                        // v0.5.1 审计修复：pending 挂载必须可见——跨时间挂载（先拖字幕后拖视频）
                        // 无日志会让用户困惑字幕哪来的。（先取名再释放可变借用，后日志）
                        let name = sub.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                        let jname = job.file_name();
                        pending_logs.push((jname, name));
                    }
                    None => {
                        // 没空位——放回队首等下一批
                        self.pending_subtitles.push_front(sub);
                        break;
                    }
                }
            }
            for (jname, name) in pending_logs {
                let lang = self.lang();
                self.log(crate::i18n::trf(lang, "Pending subtitle attached to {}: {}", &[&jname, &name]));
            }
        }
    }

    /// 单个字幕的挂载决策：
    /// 1. 文件名 stem 精确匹配某个视频任务 → 挂该任务
    /// 2. 单个拖入且非匹配 → 挂当前选中（允许覆盖——用户故意替换）
    /// 3. 批量拖入 → 挂第一个还没有字幕的任务
    /// 4. 无空位 → pending 队列（不再互相覆盖丢失）
    fn attach_subtitle(&mut self, sub: PathBuf, multi: bool) {
        let stem = sub.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        // 1. 文件名匹配——精确优先；语言标记前缀兜底（2026-12-16 审计实证修复）：
        // `Ep02.chs.srt` 的 stem 是 `ep02.chs` 永不在精确层命中 `ep02`，
        // 批量场景落"首个无字幕任务"分支=错挂级联（Ep04.chs 挂 Ep03 头上）。
        // 正确语义：视频 stem 是字幕 stem 的**点分前缀**即语言标记变体——
        // 取最长视频 stem（最具体防误中）；边界必须 `.`（Ep01x 不命中 Ep01）
        let vstem = |j: &crate::queue::Job| j.input.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        let exact = self.queue.jobs.iter().find(|j| Some(vstem(j)) == Some(stem.clone())).map(|j| j.id);
        let matched_id = exact.or_else(|| {
            self.queue.jobs.iter()
                .filter(|j| {
                    let vs = vstem(j);
                    !vs.is_empty()
                        && stem.len() > vs.len()
                        && stem.starts_with(&vs)
                        && stem.as_bytes()[vs.len()] == b'.'
                })
                .max_by_key(|j| vstem(j).len())
                .map(|j| j.id)
        });
        // 2/3. 目标选择
        let target = matched_id
            .or(if multi {
                // 批量：首个无字幕任务
                self.queue.jobs.iter().find(|j| matches!(j.subtitles.source, crate::subtitles::SubtitleSource::None)).map(|j| j.id)
            } else {
                // 单个（v0.9.17）：**正在播放的任务最优先**——用户实证场景：
                // 看着片忽然拖入字幕，意图百分百是"给这部配字幕"。
                // 其后才是选中或最新（允许覆盖替换）
                let playing = self.lan_server.as_ref()
                    .and_then(|srv| crate::lanserver::infer_playback(&srv.shared).first().map(|p| p.item));
                playing
                    .or(self.selected)
                    .or_else(|| self.queue.jobs.last().map(|j| j.id))
            });
        if let Some(id) = target
            && let Some(job) = self.queue.get_mut(id) {
                job.subtitles.source = crate::subtitles::SubtitleSource::External(sub.clone());
                let lang = self.lang();
                let name = sub.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                self.log(crate::i18n::trf(lang, "Subtitle attached: {}", &[&name]));
                return;
            }
        // 4. 无目标——入 pending 队列
        self.pending_subtitles.push_back(sub);
    }

    // ——— LAN 串流（v0.8）———

    /// 开/关串流服务器——ffmpeg 路径缺失时报日志不启动。
    /// 语义按运行态而非对象存在性裁决（v1.0.18 审计修复）：存在但未运行
    /// =bind 失败/启动中途——此时用户看到的是「Start」，点击必须一键重试；
    /// 旧实现按 is_some 判停，错误态重试要点两次（首击空drop无任何反馈）
    pub fn toggle_lan_server(&mut self) {
        let running = self.lan_server.as_ref().is_some_and(|s| s.is_running());
        if running {
            self.lan_server = None; // Drop 自动停
            self.log("[lan] server stopped");
            return;
        }
        let Some(bins) = &self.bins else {
            self.log("[lan] ffmpeg unavailable, cannot start server");
            return;
        };
        // 丢弃失败/半成品服务器再重建——Drop 清理链（kill_all/join）照旧
        self.lan_server = None;
        let srv = crate::lanserver::LanServer::start(bins.ffmpeg.clone(), bins.ffprobe.clone(), self.settings.lan_port);
        self.lan_server = Some(srv);
        self.sync_stream_library();
        self.sync_online_state();
        self.log("[lan] server starting");
    }

    /// settings→在线注册表同步（URL Relay）——推送书签/快捷词/代理配置镜像。
    /// 推送元数据在推送时解析持久化（书签语义）；注册幂等键=URL 天然去重
    pub fn sync_online_state(&mut self) {
        let Some(srv) = &self.lan_server else { return };
        use crate::lanserver::remote::Site;
        *srv.shared.online.proxy_prefs.lock().unwrap() =
            crate::lanserver::proxysense::ProxyPrefs::from_settings(&self.settings);
        {
            let mut terms = srv.shared.online.quick_terms.lock().unwrap();
            terms.insert(Site::YouTube, self.settings.quick_terms_youtube.clone());
            terms.insert(Site::Bilibili, self.settings.quick_terms_bilibili.clone());
        }
    }

    /// 读取单站代理配置（UI 显示/持久化）
    pub fn proxy_setting(&self, site: crate::lanserver::remote::Site) -> &str {
        use crate::lanserver::remote::Site;
        match site {
            Site::YouTube => &self.settings.proxy_mode,
            Site::Bilibili => &self.settings.proxy_bilibili,
        }
    }

    /// 修改单站代理配置——立即落盘 + 失效旧出口解析缓存（CDN 直链绑 IP，
    /// 不清则新代理设置不会即时生效且旧观测 IP 派生的链接随机 403）+ 镜像运行中服务器
    pub fn set_proxy_setting(&mut self, site: crate::lanserver::remote::Site, value: String) {
        use crate::lanserver::remote::Site;
        {
            let slot = match site {
                Site::YouTube => &mut self.settings.proxy_mode,
                Site::Bilibili => &mut self.settings.proxy_bilibili,
            };
            if *slot == value {
                return;
            }
            *slot = value;
        }
        if let Err(e) = self.settings.save() {
            tracing::warn!("保存代理设置失败: {e}");
        }
        for job in &mut self.queue.jobs {
            if job.remote.as_ref().is_some_and(|r| r.site == site) {
                job.remote_rv = None;
            }
        }
        if let Some(srv) = &self.lan_server {
            let shared = &srv.shared;
            if let Ok(mut cache) = shared.resolve_cache.lock() {
                cache.retain(|url, _| crate::lanserver::remote::detect_site(url) != Some(site));
            }
            if let Ok(entries) = shared.online.entries.lock() {
                for e in entries.values() {
                    if e.meta.site == site {
                        *e.resolved.lock().unwrap() = None;
                    }
                }
            }
        }
        self.sync_online_state();
    }

    /// 启动恢复——settings.online_pushes → 远程队列条目（URL Relay 队列合并）。
    /// 幂等键=URL：已存在的条目跳过（server 重启重建场景不重复入队）
    pub fn restore_remote_jobs(&mut self) {
        use crate::lanserver::remote::{RemoteEntry, Site};
        let pushes = self.settings.online_pushes.clone();
        for push in pushes {
            if self.queue.jobs.iter().any(|j| j.remote.as_ref().map(|r| r.url.as_str()) == Some(push.url.as_str())) {
                continue;
            }
            let Some(site) = (match push.site.as_str() {
                "youtube" => Some(Site::YouTube),
                "bilibili" => Some(Site::Bilibili),
                _ => None,
            }) else { continue };
            let preset = push.preset_id.clone().unwrap_or_else(|| self.settings.default_preset.clone());
            let id = self.queue.add_remote(RemoteEntry {
                site,
                vid: push.vid.clone(),
                url: push.url.clone(),
                title: push.title.clone(),
                duration_secs: push.duration_secs,
                uploader: push.uploader.clone(),
            }, &preset, None);
            if let Some(j) = self.queue.get_mut(id) {
                if let Some(f) = push.input3d {
                    j.input3d = f;
                }
                if let Some(f) = push.output3d {
                    j.output3d = f;
                }
            }
        }
    }

    /// 推送在线视频——解析元数据（阻塞数秒，worker 化于 UI 层调度）、
    /// 注册+持久化。返回错误或 None=成功（UI 层反馈用）
    pub fn push_online_url(&mut self, entry: crate::lanserver::remote::RemoteEntry) {
        // 队列合并裁决——推送即入队（视频队列一等条目）：
        // 标题/详情参数编辑/串流投影全部走本地文件同款管道；
        // 持久化由 sync_remote_persistence 镜像自动完成
        if self.queue.jobs.iter().any(|j| j.remote.as_ref().map(|r| r.url.as_str()) == Some(entry.url.as_str())) {
            self.log("[online] already in queue");
            return;
        }
        let preset = self.settings.default_preset.clone();
        let id = self.queue.add_remote(entry, &preset, None);
        self.selected = Some(id);
        self.sync_stream_library();
    }

    /// 启动推送解析 worker——URL 站点白名单校验在 UI 线程前置，
    /// yt-dlp 解析出 worker 线程（数秒阻塞不可上 UI）
    pub fn start_online_push(&mut self) {
        let url = self.online_push_input.trim().to_string();
        crate::lanserver::transcode::slog(&format!("[online] push start: len={} busy={}", url.len(), self.online_push_busy));
        if url.is_empty() || self.online_push_busy {
            return;
        }
        if crate::lanserver::remote::detect_site(&url).is_none() {
            crate::lanserver::transcode::slog("[online] push reject: unsupported site");
            self.online_push_error = Some("unsupported site (YouTube/bilibili only)".into());
            return;
        }
        // 队列合并后解析不再依赖服务器运行态——yt-dlp+代理配置即全部前提
        // （URL 输入口在队列面板，用户加书签与串流开关无关）
        let Some(ytdlp) = crate::lanserver::remote::locate_ytdlp() else {
            crate::lanserver::transcode::slog("[online] push reject: yt-dlp missing");
            self.online_push_error = Some("yt-dlp missing".into());
            return;
        };
        crate::lanserver::transcode::slog(&format!("[online] push worker spawn: {}", ytdlp.display()));
        let proxy_prefs = crate::lanserver::proxysense::ProxyPrefs::from_settings(&self.settings);
        let (tx, rx) = std::sync::mpsc::channel();
        self.online_push_busy = true;
        self.online_push_error = None;
        self.online_push_rx = Some(rx);
        std::thread::spawn(move || {
            let site = crate::lanserver::remote::detect_site(&url).unwrap();
            let proxy = crate::lanserver::proxysense::for_site(site, &proxy_prefs);
            let r = crate::lanserver::remote::resolve(&ytdlp, &url, proxy.as_deref())
                .map(|rv| rv.entry)
                .map_err(|e| match e {
                    crate::lanserver::remote::RemoteError::Unavailable => "video unavailable (removed/private)".to_string(),
                    crate::lanserver::remote::RemoteError::Restricted => "video restricted (region/age/login)".to_string(),
                    crate::lanserver::remote::RemoteError::Verification => "video verification required (not a bot)".to_string(),
                    crate::lanserver::remote::RemoteError::Network(m) => format!("resolve failed: {m}"),
                });
            crate::lanserver::transcode::slog(&format!("[online] resolve result: {}", if r.is_ok() { "ok" } else { "err" }));
            let _ = tx.send(r);
        });
    }

    /// 推送结果轮询——每帧（串流面板 show 驱动）
    pub fn poll_online_push(&mut self) {
        let Some(rx) = &self.online_push_rx else { return };
        match rx.try_recv() {
            Ok(Ok(entry)) => {
                self.online_push_rx = None;
                self.online_push_busy = false;
                self.online_push_input.clear();
                crate::lanserver::transcode::slog(&format!("[online] register: {}", &entry.title));
                self.push_online_url(entry);
                self.log("[online] pushed");
            }
            Ok(Err(e)) => {
                self.online_push_rx = None;
                self.online_push_busy = false;
                self.online_push_error = Some(e);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.online_push_rx = None;
                self.online_push_busy = false;
            }
        }
    }

    /// 远程条目 3D 检测扫描派发（v1.2）——资格:远程+Auto+未检测+未派发。
    /// 统一覆盖 URL输入/机上入队/settings恢复书签三路径;串行worker
    /// 自然限速,启动时书签恢复潮也不会形成并发风暴
    pub fn scan_detect3d(&mut self) {
        if self.bins.is_none() {
            return; // ffmpeg 缺失——检测无从谈起,不派发
        }
        for job in &self.queue.jobs {
            let Some(rmeta) = &job.remote else { continue };
            let need_detect = matches!(job.input3d, crate::input3d::Input3DFormat::Auto)
                && job.detected3d.is_none();
            // 解析缓存缺失=预览/转换的 8.9s 重复付费——检测无关也预解析
            let need_resolve = job.remote_rv.is_none();
            if (!need_detect && !need_resolve) || self.detect3d_queued.contains(&job.id) {
                continue;
            }
            self.detect3d_queued.insert(job.id);
            let _ = self.detect3d_tx.send(Detect3dRequest {
                id: job.id,
                url: rmeta.url.clone(),
                site: rmeta.site,
                proxy_prefs: crate::lanserver::proxysense::ProxyPrefs::from_settings(&self.settings),
                need_detect,
            });
        }
    }

    /// 检测写回排水——仅当用户未手工覆盖且仍 Auto 时写入
    /// （检测耗时数秒~数十秒,期间用户可能已手动指定——手工永远优先）。
    /// 写回后刷投影——串流 ServeItem 的 stereo 随 resolved_input3d 更新,
    /// 布局失配弃旧重建机制会纠正已开会话
    pub fn drain_detect3d(&mut self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.detect3d_rx.try_recv() {
            // 直链缓存写回——与检测独立（手工格式用户也享预解析零等待）
            if let Some(rv) = ev.rv
                && let Some(job) = self.queue.get_mut(ev.id)
                    && job.remote_rv.is_none() {
                        job.remote_rv = Some(rv);
                        changed = true;
                    }
            let Some(d) = ev.detected else { continue };
            let Some(job) = self.queue.get_mut(ev.id) else { continue };
            if matches!(job.input3d, crate::input3d::Input3DFormat::Auto) && job.detected3d.is_none() {
                job.detected3d = Some(d);
                self.log(crate::i18n::trf(self.lang(), "3D format detected: {}", &[&format!("{d:?}")]));
                changed = true;
            }
        }
        if changed {
            self.sync_stream_library();
        }
        changed
    }

    /// 删除推送（兼容入口——机上解钉路径）——队列拔除即持久化拔除
    pub fn unpin_online(&mut self, id: u64) {
        if let Some(srv) = &self.lan_server {
            if let Some(e) = srv.shared.online.get(id) {
                let url = e.meta.url.clone();
                srv.shared.online.unpin(id);
                self.settings.online_pushes.retain(|p| p.url != url);
                let _ = self.settings.save();
            }
        }
    }

    /// 队列→服务库投影同步——输入为内容源，完成产物优先直发
    /// 每帧调用成本低（N 小+写锁无争用问题）
    pub fn sync_stream_library(&mut self) {
        let Some(srv) = &self.lan_server else { return };
        let items: Vec<crate::lanserver::ServeItem> = self
            .queue
            .jobs
            .iter()
            // demo 任务照常投影——v1.0.2 实证事故：试转后 demo_secs 永久置位
            // （is_demo），旧实现整项过滤=用户试转完文件从串流页消失。
            // 正确语义：条目保留、仅屏蔽其半截产物（output_path=None 回退
            // 实时转码原始输入），3DS 恒走 input_path 本就不受影响
            .map(|j| {
                let output = if matches!(j.status, crate::queue::JobStatus::Done) && !j.is_demo() {
                    j.output_path.clone().filter(|p| p.exists())
                } else {
                    None
                };
                let subtitle = match &j.subtitles.source {
                    crate::subtitles::SubtitleSource::None => crate::lanserver::SubtitleProjection::None,
                    crate::subtitles::SubtitleSource::Embedded { track } => crate::lanserver::SubtitleProjection::Embedded(*track),
                    crate::subtitles::SubtitleSource::External(p) => crate::lanserver::SubtitleProjection::External(p.clone()),
                };
                // 立体排布投影——输入/输出任一族归属即采纳（转码输入随 decide
                // 在两者间动态选择，绝大多数 sbs→sbs 同族，边角误差用户浏览器 3D 菜单可修）
                let stereo = {
                    use crate::input3d::Input3DFormat as I;
                    use crate::input3d::Output3DFormat as O;
                    // resolved_input3d——Auto 必须解析到 detected3d（probe 异步回填），
                    // 裸读 input3d 则 Auto 永不命中任何族，stereo 永远 None——
                    // v0.9.11 首日实证：Avatar HSBS 转码命令无 frame-packing，
                    // server.log 裁决证据（用户播放的分片 SEI 缺失）
                    let resolved = j.resolved_input3d();
                    let sbs_in = matches!(resolved, I::Sbs | I::SbsReversed | I::SbsHalf | I::SbsHalfReversed);
                    let ou_in = matches!(resolved, I::Ou | I::OuReversed | I::OuHalf | I::OuHalfReversed);
                    let sbs_out = matches!(j.output3d, O::Sbs | O::SbsReversed | O::SbsHalf | O::SbsHalfReversed);
                    let ou_out = matches!(j.output3d, O::Ou | O::OuReversed | O::OuHalf | O::OuHalfReversed);
                    if sbs_in || sbs_out {
                        crate::lanserver::StereoKind::Sbs
                    } else if ou_in || ou_out {
                        crate::lanserver::StereoKind::Ou
                    } else {
                        crate::lanserver::StereoKind::None
                    }
                };
                // 转码布局投影——与 stereo 提示解耦：输入/输出各自的真实布局，
                // http 层按 tc_input 实际来源取用（见 ServeItem.input3d 注释）
                let input3d = j.resolved_input3d();
                let preset_requires_sbs = self
                    .registry
                    .get(&j.preset_id)
                    .map(|p| p.meta.requires_sbs)
                    .unwrap_or(false);
                let output3d = j.output3d.resolve(preset_requires_sbs);
                crate::lanserver::ServeItem {
                    id: j.id,
                    name: j.file_name(),
                    input_path: j.input.clone(),
                    output_path: output,
                    subtitle,
                    stereo,
                    input3d,
                    output3d,
                    remote: j.remote.clone(),
                }
            })
            .collect();
        let mut lib = srv.shared.library.write().unwrap();
        if *lib != items {
            *lib = items;
        }
        drop(lib);
        self.sync_remote_persistence();
    }

    /// 平台字幕缓存目录——config/websubs（持久小文件，跨会话复用）
    pub fn websub_cache_dir() -> std::path::PathBuf {
        let base = crate::settings::Settings::path().parent().map(|p| p.to_path_buf())
            .unwrap_or_else(|| std::env::temp_dir());
        base.join("websubs")
    }

    /// 启动平台字幕拉取（详情面板远程条目）——yt-dlp 重活在 worker 线程，
    /// 完成经 poll_subtitle_fetch 置为外挂字幕源（下游烧录/mux/vtt 全链零分叉）
    pub fn start_subtitle_fetch(&mut self, id: u64) {
        if self.sub_fetch_busy {
            return;
        }
        let Some(job) = self.queue.get(id) else { return };
        let Some(rmeta) = job.remote.clone() else { return };
        let Some(ytdlp) = crate::lanserver::remote::locate_ytdlp() else {
            self.log("[subs] yt-dlp missing");
            return;
        };
        // canonical 名——站点+vid 消毒（文件名安全字符集）
        let stem = format!("{}-{}", rmeta.site.key(), rmeta.vid.replace(|c: char| !c.is_alphanumeric(), "_"));
        let cache = Self::websub_cache_dir();
        let proxy_prefs = crate::lanserver::proxysense::ProxyPrefs::from_settings(&self.settings);
        let (tx, rx) = std::sync::mpsc::channel();
        self.sub_fetch_busy = true;
        self.sub_fetch_rx = Some(rx);
        std::thread::spawn(move || {
            let proxy = crate::lanserver::proxysense::for_site(rmeta.site, &proxy_prefs);
            let r = crate::lanserver::remote::fetch_subtitles(&ytdlp, &rmeta.url, proxy.as_deref(), &cache, &stem);
            let _ = tx.send((id, r));
        });
    }

    pub fn poll_subtitle_fetch(&mut self) {
        let Some(rx) = &self.sub_fetch_rx else { return };
        match rx.try_recv() {
            Ok((id, Ok(Some(path)))) => {
                self.sub_fetch_rx = None;
                self.sub_fetch_busy = false;
                if let Some(j) = self.queue.get_mut(id) {
                    j.subtitles.source = crate::subtitles::SubtitleSource::External(path.clone());
                    // 外挂池登记——下拉框可见性
                    if !self.external_subtitles.contains(&path) {
                        self.external_subtitles.push(path);
                    }
                }
                self.log("[subs] platform subtitles ready");
            }
            Ok((_id, Ok(None))) => {
                self.sub_fetch_rx = None;
                self.sub_fetch_busy = false;
                self.log("[subs] no platform subtitles available");
            }
            Ok((_id, Err(e))) => {
                self.sub_fetch_rx = None;
                self.sub_fetch_busy = false;
                self.log(format!("[subs] fetch failed: {e}"));
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.sub_fetch_rx = None;
                self.sub_fetch_busy = false;
            }
        }
    }

    /// 机上入队排水（URL Relay 队列合并）——lanserver 信箱里的
    /// (预分配id, 书签) 逐一落成真队列条目。幂等键=URL：
    /// 机上重复点同一结果不产生队列垃圾
    pub fn drain_remote_inbox(&mut self) -> bool {
        let Some(srv) = &self.lan_server else { return false };
        let pending: Vec<_> = std::mem::take(&mut *srv.shared.remote_add_inbox.lock().unwrap());
        if pending.is_empty() {
            return false;
        }
        let preset = self.settings.default_preset.clone();
        for (id, entry) in pending {
            if self.queue.jobs.iter().any(|j| j.remote.as_ref().map(|r| r.url.as_str()) == Some(entry.url.as_str())) {
                continue;
            }
            self.queue.add_remote(entry, &preset, Some(id));
        }
        self.sync_stream_library();
        true
    }

    /// 远程队列条目 → settings.online_pushes 镜像持久化（URL Relay 队列合并）：
    /// 队列即真相——条目增删/参数修改（预设/3D 格式）全部按书签语义落盘，
    /// 下次启动原样恢复。指纹比对防抖，逐帧调用成本可忽略
    pub fn sync_remote_persistence(&mut self) {
        let mut pushes: Vec<crate::settings::OnlinePush> = Vec::new();
        for j in &self.queue.jobs {
            let Some(r) = &j.remote else { continue };
            pushes.push(crate::settings::OnlinePush {
                url: r.url.clone(),
                site: r.site.key().to_string(),
                title: r.title.clone(),
                duration_secs: r.duration_secs,
                uploader: r.uploader.clone(),
                vid: r.vid.clone(),
                preset_id: Some(j.preset_id.clone()),
                input3d: if matches!(j.input3d, crate::input3d::Input3DFormat::Auto) { None } else { Some(j.input3d) },
                output3d: if matches!(j.output3d, crate::input3d::Output3DFormat::Auto) { None } else { Some(j.output3d) },
            });
        }
        // 指纹比对——内容同则不写盘（逐帧调用的写放大防御）
        let same = pushes.len() == self.settings.online_pushes.len()
            && pushes.iter().zip(self.settings.online_pushes.iter()).all(|(a, b)| {
                a.url == b.url && a.title == b.title && a.input3d == b.input3d
                    && a.preset_id == b.preset_id && a.output3d == b.output3d
                    && a.vid == b.vid
            });
        if !same {
            // 启动恢复前的空队列不得清掉书签——restore 还没跑完的竞态防御
            // （restore 在 new() 内同步完成，此防线是双保险）
            let restoring_empty = pushes.is_empty() && !self.settings.online_pushes.is_empty()
                && self.queue.jobs.iter().any(|j| j.remote.is_some());
            if !restoring_empty {
                self.settings.online_pushes = pushes;
                let _ = self.settings.save();
            }
        }
    }

    /// 添加文件入队：probe + 3D 自动识别。返回成功添加数
    pub fn add_files(&mut self, paths: Vec<PathBuf>) -> usize {
        let mut added = 0;
        let default_preset = self.settings.default_preset.clone();
        for path in paths {
            if !is_video_file(&path) {
                self.log(crate::i18n::trf(self.lang(), "Skipped non-video: {}", &[&path.display().to_string()]));
                continue;
            }
            // 活跃态重复入队防御（v1.0.1 审计）：同路径已在排队/转换中=
            // 几乎必是重复误拖——同 preset 批量碰撞即使移位保护也是纯浪费
            // （双倍 CPU+双倍磁盘）。完成/失败/取消态不拦——重转是合法操作
            let dup_active = self.queue.jobs.iter().any(|j| {
                j.input == path && matches!(j.status, crate::queue::JobStatus::Queued | crate::queue::JobStatus::Running)
            });
            if dup_active {
                self.log(crate::i18n::trf(self.lang(), "Already in queue, skipped: {}", &[&path.display().to_string()]));
                continue;
            }
            let id = self.queue.add(path.clone(), &default_preset);
            added += 1;
            // v0.5.0：probe+3D 识别异步化——ffprobe+抽帧识别每文件 100-400ms，
            // 同步执行批量拖入冻结 UI。入队即返，结果经 handle_probe_events 回填
            if self.bins.is_some()
                && self.probe_tx.send((id, path.clone())).is_err() {
                    // probe 线程不可用（极端：ffmpeg 缺失）——保持未 probe 态，
                    // start_job 的同步兜底会再试
                    tracing::warn!("probe 线程不可用");
                }
            self.log(crate::i18n::trf(self.lang(), "Added: {}", &[&path.display().to_string()]));
        }
        if added > 0 {
            // 选中新拖入的（本批最后入队项）——用户拖入即想操作（v0.9.13 前仅空选中时
            // 才自动选首个，再拖入的视频永远不被选中，用户实证困惑）。
            // 用反向查找取本批最后一个入队项=最新拖入——jobs 追加序
            if let Some(job) = self.queue.jobs.last() {
                self.selected = Some(job.id);
            }
        }
        added
    }

    /// 构建任务的完整转换参数
    pub fn build_task(&self, job_id: u64) -> Option<ConversionTask> {
        let mut job = self.queue.get(job_id)?.clone();
        let mut preset = self.registry.get(&job.preset_id)?.clone();
        // v0.5.0：异步 probe 竞态兜底——用户可能在 probe 完成前点转换
        // （probe 通常 <400ms，但慢盘/大文件不保证）。缺失时同步补探一次，
        // 保证零尺寸预设/61% 试转起点的输入数据完整
        let fallback_probe;
        // 远程条目（URL Relay）——input 是 URL 非文件，probe 链无通路：
        // 时长/几何元数据已由 yt-dlp 书签携带，转换时 worker 下载相
        // 对落盘的真文件补 probe（fill_input_geometry 在 worker 重填）
        let probe_ref = if job.remote.is_some() {
            None
        } else {
            match self.probes.get(&job_id) {
            Some(pr) => Some(pr),
            None => {
                fallback_probe = self.bins.as_ref()
                    .and_then(|b| Converter::new(b.clone()).probe(&job.input).ok());
                // v1.0.1 竞态根修——兜底必须镜像 probe worker 全链（probe+detect）：
                // 异步回填把检测与 probe 打包同一事件——probes 表缺席=检测也未完成。
                // 此前兜底只 probe 不 detect：快手用户秒点转换时 detected3d=None，
                // Auto 解析落 Flat2D——真 3D 片按平面转换=SBS 内容错几何静默产出。
                // 结果只注入本地克隆（&self 不可写队列）——异步回填终会覆盖真值，
                // 此处只为本次转换的 input3d 解析正确性
                if matches!(job.input3d, crate::input3d::Input3DFormat::Auto)
                    && job.detected3d.is_none()
                    && let (Some(b), Some(pr)) = (self.bins.as_ref(), fallback_probe.as_ref()) {
                        job.detected3d = Some(
                            Converter::new(b.clone())
                                .detect_input3d(&job.input, pr)
                                .unwrap_or(crate::input3d::Input3DFormat::Flat2D),
                        );
                    }
                fallback_probe.as_ref()
            }
        }
        };
        // 3d-convert 类预设 width/height=0=跟随源尺寸——单点解析：probe 尺寸回填，
        // 下游（命令构建/ASS 布局/预览比例）全部自动正确
        if (preset.video.width == 0 || preset.video.height == 0)
            && let Some(pr) = probe_ref {
                if preset.video.width == 0 { preset.video.width = pr.width.max(2); }
                if preset.video.height == 0 { preset.video.height = pr.height.max(2); }
            }
        let output = resolve_output_path(&job, &preset, &self.settings.output_dir);
        // v0.5.0 审计修复：pid 隔离——两个 RetroVid 实例 job id 都从 1 起，
        // 共享目录会互相覆盖 burn_1.ass（字幕串台/烧录损坏）
        // 预创建占位防护（CWE-377——linux 共享 /tmp symlink 换位面，见 tempclean 文档）
        let work_dir = crate::tempclean::secure_temp_subdir("retrovid-subs");
        let spec = ConvertSpec {
            input: job.input.clone(),
            input_headers: None,
            audio_input: None, // 远程分离轨时 worker 下载相填充
            output: output.clone(),
            preset: preset.clone(),
            audio_track: job.audio_track,
            input3d: job.resolved_input3d(),
            output3d: job.output3d.resolve(preset.meta.requires_sbs),
            // 试转模式默认起点=61% 片长（用户需求——片头常是黑屏/OP/字幕组信息，
            // 不具代表性；61% 处是正片代表内容）。钳制保证 seek+demo 不越界；
            // 完整转换不受影响的条件：job.seek_secs 目前仅测试弹窗显式定位才为 Some
            seek_secs: job.seek_secs.or_else(|| {
                job.demo_secs.and_then(|demo| {
                    // 远程条目无 probe——时长书签（yt-dlp 元数据）同数学
                    let dur = probe_ref.map(|pr| pr.duration_secs)
                        .or_else(|| if job.remote.is_some() && job.duration_us > 0 {
                            Some(job.duration_us as f64 / 1e6)
                        } else {
                            None
                        });
                    dur.map(|dsecs| {
                        let max_start = (dsecs - demo as f64 - 1.0).max(0.0);
                        (dsecs * 0.61).clamp(0.0, max_start)
                    })
                })
            }),
            duration_secs: job.demo_secs.map(|d| d as f64),
            subtitles: job.subtitles.clone(),
            burn_ass_file: None, // worker 准备字幕后填充
            mux_ass_file: None,
            // 几何填充走共享单点 fill_input_geometry（构造后调用——去重
            // 单点化：test_dialog 与本处锁步，防再漂移出保真缺口）
            input_width: 0,
            input_height: 0,
            input_rotation: 0,
            input_interlaced: false,
            final_style: final_style(&job, &preset),
            overwrite_ok: job.is_demo(),
        };
        let mut spec = spec;
        crate::ffmpeg::command::fill_input_geometry(&mut spec, probe_ref);
        let remote_ctx = if job.remote.is_some() {
            crate::lanserver::remote::locate_ytdlp().map(|yd| {
                (yd, crate::lanserver::proxysense::ProxyPrefs::from_settings(&self.settings))
            })
        } else {
            None
        };
        Some(ConversionTask { job_id, job, preset, spec, work_dir, remote_ctx })
    }

    /// 开始全部排队任务
    pub fn start_all(&mut self) {
        // 同 start_job——取消消费权归 worker 任务起点，派发侧永不重置
        let queued_ids: Vec<u64> = self.queue.jobs.iter()
            .filter(|j| j.status == JobStatus::Queued)
            .map(|j| j.id)
            .collect();
        let mut dispatched = 0;
        for id in queued_ids {
            if let Some(task) = self.build_task(id)
                && self.task_tx.send(task).is_ok() {
                    dispatched += 1;
                }
        }
        if dispatched > 0 {
            self.log(crate::i18n::trf(self.lang(), "Dispatched {} task(s)", &[&dispatched]));
        }
    }

    /// 单个任务开始（完整转换或试转）
    pub fn start_job(&mut self, id: u64, demo_secs: Option<u64>) {
        // cancel_flag 不在此重置（v1.0.1 竞态根修）——取消语义归 worker 消费：
        // 任务起点才清零。若在派发侧重置，用户取消后立刻启动新任务会把
        // 尚未被 worker 观察到的取消抹掉——旧转换僵尸化烧满全程
        // 重置状态
        if let Some(job) = self.queue.get_mut(id) {
            job.demo_secs = demo_secs;
            job.status = JobStatus::Queued;
            job.progress = 0.0;
            job.error = None;
        }
        if let Some(task) = self.build_task(id)
            && self.task_tx.send(task).is_ok() {
                let lang = self.lang();
                let kind = if let Some(s) = demo_secs {
                    crate::i18n::trf(lang, "test {}s", &[&s])
                } else {
                    crate::i18n::tr(lang, "full conversion").into()
                };
                let name = self.queue.get(id).map(|j| j.file_name()).unwrap_or_default();
                self.log(crate::i18n::trf(lang, "Dispatched {}: {}", &[&kind, &name]));
            }
    }

    pub fn cancel_running(&mut self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        self.log(crate::i18n::tr(self.lang(), "Cancel requested").to_string());
    }

    /// 排水 probe 结果（v0.5.0 异步 probe 回填）。返回是否有变更
    pub fn handle_probe_events(&mut self) -> bool {
        let mut changed = false;
        while let Ok(ev) = self.probe_rx.try_recv() {
            changed = true;
            match ev.result {
                Ok((pr, detected)) => {
                    let duration_us = (pr.duration_secs * 1e6) as u64;
                    if let Some(job) = self.queue.get_mut(ev.id) {
                        job.duration_us = duration_us;
                        if matches!(job.input3d, crate::input3d::Input3DFormat::Auto) {
                            job.detected3d = Some(detected.unwrap_or(crate::input3d::Input3DFormat::Flat2D));
                        }
                    }
                    self.probes.insert(ev.id, pr);
                }
                Err(e) => {
                    // 任务可能已被移除——静默丢弃即可。先取输入路径再改状态，
                    // 避免 queue.get_mut 与 self.log 的借用冲突
                    let input_name = self.queue.get(ev.id).map(|j| j.input.display().to_string());
                    if let Some(job) = self.queue.get_mut(ev.id) {
                        job.status = JobStatus::Failed;
                        job.error = Some(format!("ffprobe 失败: {e}"));
                    }
                    if let Some(name) = input_name {
                        self.log(crate::i18n::trf(self.lang(), "Probe failed {}: {}", &[&name, &e]));
                    }
                }
            }
        }
        changed
    }

    /// 启动一次更新检查——manual=false 时每日至多一次（成败都计，持久化防重）
    /// 用户裁决语义：任何失败=无新版——不做 GitHub fallback，不打扰用户
    pub fn start_update_check(&mut self, manual: bool) {
        if self.update_rx.is_some() {
            return; // 已在检查中
        }
        let today = crate::updatecheck::utc_day(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        );
        if !manual {
            if self.settings.update_last_attempt_day == today {
                return; // 今日已查（成败都计——插件管道同纪律）
            }
            self.settings.update_last_attempt_day = today.clone();
            let _ = self.settings.save();
        }
        // iid 惰性生成+持久化——首跑即固定
        if self.settings.install_id.is_none() {
            self.settings.ensure_install_id();
            let _ = self.settings.save();
        }
        let iid = self.settings.install_id.clone().unwrap_or_default();
        let version = env!("CARGO_PKG_VERSION").to_string();
        // 统计上报的是宿主系统语言，不是应用内 UI 语言（手动切换 UI 语言
        // 不应污染语言分布）；UI 语言只用于响应公告渲染，由服务端全量下发。
        let lang = crate::i18n::host_lang();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let info = crate::updatecheck::check_once(&version, &lang, &iid, &today);
            let _ = tx.send(info); // 接收端销毁=app 退出，静默丢弃
        });
        self.update_rx = Some(rx);
        self.update_check_manual = manual;
        self.update_state = UpdateState::Checking;
    }

    /// 轮询更新检查结果——有新版则与当前版本宽松 semver 比对裁决
    fn poll_update_check(&mut self) -> bool {
        let Some(rx) = &self.update_rx else { return false };
        match rx.try_recv() {
            Ok(info) => {
                self.update_rx = None;
                let manual = self.update_check_manual;
                self.finish_update_check(info, manual);
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(mpsc::TryRecvError::Disconnected) => {
                // 线程异常死亡——按无新版收官（用户裁决语义）
                self.update_rx = None;
                self.update_state = UpdateState::Done(None);
                true
            }
        }
    }

    /// 检查完成收官——manual=显式意图：有新版绕过一次性门闩直弹升级窗
    /// 并关上设置浮窗让出视线（弹窗在主窗居中，浮窗可能遮挡）；
    /// 自动检查走 maybe_autoprompt 门闩路径（每次启动至多自动打扰一次）
    pub fn finish_update_check(&mut self, info: Option<crate::updatecheck::UpdateInfo>, manual: bool) {
        let current = env!("CARGO_PKG_VERSION");
        let newer = info.as_ref().and_then(|i| {
            crate::updatecheck::compare_semver(&i.latest, current)
        }).is_some_and(|ord| ord == std::cmp::Ordering::Greater);
        self.update_state = UpdateState::Done(if newer { info } else { None });
        if newer && manual {
            self.open_selfupdate_dialog();
            self.show_settings = false;
        } else {
            self.maybe_autoprompt_selfupdate();
        }
    }

    // —— 自升级（v1.0.4）：发现新版→问询→是→全自动走完 ——

    /// 当前可升级的新版信息——skip 版本视为不存在（徽标/弹窗同源抑制）
    pub fn update_available(&self) -> Option<&crate::updatecheck::UpdateInfo> {
        match &self.update_state {
            UpdateState::Done(Some(info)) if self.settings.update_skip_version != info.latest => Some(info),
            _ => None,
        }
    }

    /// 发现新版且未跳过→自动弹窗一次/启动（Later 后不自动复扰；徽标仍可手动开）
    fn maybe_autoprompt_selfupdate(&mut self) {
        if self.selfupdate_autoshown || self.selfupdate_open {
            return;
        }
        if self.update_available().is_some() {
            self.selfupdate_autoshown = true;
            self.selfupdate_stage = Some(SelfUpdateStage::Prompt);
            self.selfupdate_open = true;
        }
    }

    /// 徽标点击手动开弹窗——无 active 流程时回到问询态
    pub fn open_selfupdate_dialog(&mut self) {
        if self.update_available().is_none() {
            return;
        }
        if self.selfupdate_stage.is_none() {
            self.selfupdate_stage = Some(SelfUpdateStage::Prompt);
        }
        self.selfupdate_open = true;
    }

    /// 用户裁决"立即升级"——spawn worker：下载→核验→平台替换准备→拉起
    /// updater。macOS=sh 安装脚本；Windows=payload exe --apply-update 自举；
    /// 其他平台 UI 层只给浏览器下载兜底不进此
    pub fn begin_selfupdate(&mut self) {
        let Some(info) = self.update_available().cloned() else { return };
        if self.selfupdate_rx.is_some() {
            return; // 已在流程中
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = cancel.clone();
        std::thread::spawn(move || {
            crate::selfupdate::run(&info, None, cancel_worker, tx);
        });
        self.selfupdate_started_at = Some(std::time::Instant::now());
        self.selfupdate_rx = Some(rx);
        self.selfupdate_cancel = Some(cancel);
        self.selfupdate_stage = Some(SelfUpdateStage::Downloading { downloaded: 0, total: 0, bps: 0.0, elapsed_secs: 0.0 });
    }

    /// 取消下载——worker 每 chunk 检查旗，staging 自清（半成品无续传价值）
    pub fn cancel_selfupdate(&mut self) {
        if let Some(flag) = &self.selfupdate_cancel {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// 用户裁决"跳过此版本"——持久化抑制（徽标+弹窗同源消失），新版发布自然解锁
    pub fn skip_selfupdate_version(&mut self) {
        if let Some(info) = self.update_available() {
            self.settings.update_skip_version = info.latest.clone();
            let _ = self.settings.save();
        }
        self.selfupdate_open = false;
        self.selfupdate_stage = None;
    }

    /// Later/关窗——下载在途则取消（关窗=中止裁决语义）；流程状态复位
    pub fn dismiss_selfupdate(&mut self) {
        if matches!(self.selfupdate_stage, Some(SelfUpdateStage::Downloading { .. }) | Some(SelfUpdateStage::Preparing)) {
            self.cancel_selfupdate();
        }
        self.selfupdate_open = false;
        // Failed/Prompt 态关闭即弃置——重开走 open_selfupdate_dialog 回 Prompt
        if !matches!(self.selfupdate_stage, Some(SelfUpdateStage::Downloading { .. }) | Some(SelfUpdateStage::Preparing)) {
            self.selfupdate_stage = None;
        }
    }

    /// 轮询自升级 worker 事件。返回是否有变更。
    /// ReadyToRelaunch=updater spawn（macOS=安装脚本/Windows=--apply-update
    /// 自举 exe）+置 pending_relaunch_quit——UI 层下一帧走正常关 app 链
    /// （on_exit ffmpeg 清扫），updater 等 pid 死透后替换重启
    fn poll_selfupdate(&mut self) -> bool {
        let Some(rx) = &self.selfupdate_rx else { return false };
        match rx.try_recv() {
            Ok(crate::selfupdate::SelfUpdateEvent::Progress { downloaded, total }) => {
                let elapsed = self.selfupdate_started_at.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0);
                let bps = if elapsed > 0.05 { downloaded as f64 / elapsed } else { 0.0 };
                self.selfupdate_stage = Some(SelfUpdateStage::Downloading { downloaded, total, bps, elapsed_secs: elapsed });
                true
            }
            Ok(crate::selfupdate::SelfUpdateEvent::Preparing) => {
                self.selfupdate_stage = Some(SelfUpdateStage::Preparing);
                true
            }
            Ok(crate::selfupdate::SelfUpdateEvent::ReadyToRelaunch { program, args }) => {
                self.selfupdate_rx = None;
                // 取消语义归属 worker——挂载/清场生命周期只有那里有完整知识；
                // 此处到手即装（worker 已终审 cancel 旗，见 run_inner 尾部检查）
                match crate::selfupdate::spawn_installer(&program, &args) {
                    Ok(()) => {
                        self.pending_relaunch_quit = true;
                        let _ = self.settings.save();
                        self.log(crate::i18n::tr(self.lang(), "Update ready — restarting to install"));
                    }
                    Err(e) => {
                        self.selfupdate_stage = Some(SelfUpdateStage::Failed(crate::selfupdate::SelfUpdateError::SpawnFailed(e.to_string())));
                        self.selfupdate_open = true;
                    }
                }
                true
            }
            Ok(crate::selfupdate::SelfUpdateEvent::Failed(e)) => {
                self.selfupdate_rx = None;
                self.selfupdate_cancel = None;
                if e == crate::selfupdate::SelfUpdateError::Cancelled {
                    // 取消非错误——静默回 Prompt（用户主动裁决不产生报错噪音）
                    self.selfupdate_stage = Some(SelfUpdateStage::Prompt);
                } else {
                    self.selfupdate_stage = Some(SelfUpdateStage::Failed(e));
                    self.selfupdate_open = true; // 失败必见——哪怕用户关了窗也重新拉开
                }
                true
            }
            Err(mpsc::TryRecvError::Empty) => {
                // 下载已起动而 stage 还在初始=进 Preparing 前的下载展示由 Progress 驱动；
                // 无事件无变更
                false
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                // worker panic/异常死亡——按失败收官给出兜底（绝不静默挂起进度条）
                self.selfupdate_rx = None;
                self.selfupdate_cancel = None;
                self.selfupdate_stage = Some(SelfUpdateStage::Failed(crate::selfupdate::SelfUpdateError::Download("worker thread died".into())));
                self.selfupdate_open = true;
                true
            }
        }
    }

    /// 流程活跃判定——供 UI 维持重绘节拍（egui 按需重绘，进度事件需 100ms 泵）
    pub fn selfupdate_inflight(&self) -> bool {
        self.selfupdate_rx.is_some()
    }

    /// 处理 worker 事件，更新队列状态。返回是否有变更
    pub fn handle_events(&mut self) -> bool {
        let mut changed = self.poll_update_check();
        changed |= self.poll_selfupdate();
        changed |= self.handle_probe_events();
        // 推送解析+机上入队排水（URL Relay——原依附串流面板开合，
        // 队列合并后输入口在队列面板，轮询必须逐帧无条件）
        self.poll_online_push();
        self.poll_subtitle_fetch();
        changed |= self.drain_remote_inbox();
        self.scan_detect3d();
        changed |= self.drain_detect3d();
        while let Ok(ev) = self.event_rx.try_recv() {
            changed = true;
            match ev {
                JobEvent::Progress { id, progress, out_time_us, eta_secs } => {
                    if let Some(job) = self.queue.get_mut(id) {
                        job.progress = progress;
                        job.out_time_us = out_time_us;
                        job.eta_secs = eta_secs;
                        if job.status != JobStatus::Running {
                            job.status = JobStatus::Running;
                            self.running_job = Some(id);
                        }
                    }
                }
                JobEvent::Done { id, output } => {
                    if let Some(job) = self.queue.get_mut(id) {
                        job.status = JobStatus::Done;
                        job.progress = 1.0;
                        job.output_path = Some(output.clone());
                    }
                    if self.running_job == Some(id) {
                        self.running_job = None;
                    }
                    self.log(crate::i18n::trf(self.lang(), "Done: {}", &[&output.display().to_string()]));
                }
                JobEvent::Failed { id, error } => {
                    if let Some(job) = self.queue.get_mut(id) {
                        job.status = JobStatus::Failed;
                        job.error = Some(error.clone());
                    }
                    if self.running_job == Some(id) {
                        self.running_job = None;
                    }
                    self.log(crate::i18n::trf(self.lang(), "Failed: {error}", &[&error]));
                }
                JobEvent::Cancelled { id } => {
                    if let Some(job) = self.queue.get_mut(id) {
                        job.status = JobStatus::Cancelled;
                    }
                    if self.running_job == Some(id) {
                        self.running_job = None;
                    }
                    self.log(crate::i18n::tr(self.lang(), "Cancelled").to_string());
                }
                JobEvent::Log { id, line } => {
                    let name = self.queue.get(id).map(|j| j.file_name()).unwrap_or_default();
                    self.log(format!("[{name}] {line}"));
                }
            }
        }
        changed
    }

    /// 移除任务（运行中不可移除）
    /// 应用退出时终止进行中的转换（v0.5.4 审计五轮）——
    /// 否则 ffmpeg 子进程成孤儿继续烧 CPU（父死不归 unix 管）
    pub fn shutdown_conversions(&self) {
        if self.running_job.is_some() {
            self.cancel_flag.store(true, Ordering::Relaxed);
        }
    }

    /// 是否有进行中的转换（on_exit 宽限判断用）
    pub fn is_converting(&self) -> bool {
        self.running_job.is_some()
    }

    pub fn remove_job(&mut self, id: u64) {
        if self.queue.remove(id) {
            self.probes.remove(&id);
            if self.selected == Some(id) {
                self.selected = self.queue.jobs.first().map(|j| j.id);
            }
        }
    }

    pub fn clear_finished(&mut self) {
        let done_ids: Vec<u64> = self.queue.jobs.iter()
            .filter(|j| matches!(j.status, JobStatus::Done | JobStatus::Failed | JobStatus::Cancelled))
            .map(|j| j.id)
            .collect();
        for id in done_ids {
            self.probes.remove(&id);
        }
        self.queue.clear_finished();
    }

    /// 状态栏摘要
    /// 当前界面语言（settings.language 解析，auto 走系统检测）
    pub fn lang(&self) -> crate::i18n::Lang {
        crate::i18n::Lang::resolve(&self.settings.language)
    }

    pub fn status_summary(&self) -> String {
        let total = self.queue.jobs.len();
        let active = self.queue.active_count();
        let done = self.queue.finished_count();
        let lang = self.lang();
        if total == 0 {
            crate::i18n::tr(lang, "Ready — drag video files to start").into()
        } else if let Some(id) = self.running_job {
            let name = self.queue.get(id).map(|j| j.file_name()).unwrap_or_default();
            crate::i18n::trf(lang, "Converting: {name} · {} task(s) · {} done", &[&name, &total, &done])
        } else {
            crate::i18n::trf(lang, "{} task(s) · {} queued · {} done", &[&total, &active, &done])
        }
    }
}

/// worker 线程主循环：顺序消费任务
fn worker_loop(
    rx: Receiver<ConversionTask>,
    tx: Sender<JobEvent>,
    bins: FFmpegBins,
    cancel: Arc<AtomicBool>,
    pid_slot: Arc<std::sync::atomic::AtomicU32>,
) {
    let converter = Converter::new(bins).with_pid_slot(pid_slot);
    for task in rx {
        let id = task.job_id;
        // 取消消费点（v1.0.1 竞态根修）：stale cancel 在任务起点清零——
        // 语义="取消派发时正在运行的那个转换"。上一任务的取消已被其死亡
        // 消费，不得污染后继任务；任务运行中新到的取消在清零之后置位，
        // 读循环必然观察到——时序无洞
        cancel.store(false, Ordering::Relaxed);
        // v0.5.3 审计四轮：panic 隔离——worker 线程 panic 不再静默杀死整个转换系统
        // （线程死后 job 永卡 Running+队列后续全灭）。单任务 panic 降级为该任务失败
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            process_task(&converter, task, &tx, &cancel);
        })) {
            let msg = payload.downcast_ref::<&str>().map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "未知 panic".into());
            tracing::error!("worker 任务 panic（已隔离）: {msg}");
            let _ = tx.send(JobEvent::Failed { id, error: format!("内部错误（已隔离，队列继续）: {msg}") });
        }
    }
}

/// 单任务处理（v0.5.3 从 worker_loop 提取——catch_unwind 隔离边界）
fn process_task(
    converter: &Converter,
    task: ConversionTask,
    tx: &Sender<JobEvent>,
    cancel: &Arc<AtomicBool>,
) {
    {
        let id = task.job_id;
        let mut spec = task.spec.clone();
        // 0. 远程下载相（URL Relay 队列合并——job.remote 存在时）：
        //    解析页面 URL（新鲜签名）→窗口化顺序落盘→spec 改指本地真文件。
        //    此后 probe/几何/字幕/转码全部走本地文件既有机理零分叉
        let mut dl_temps: Vec<std::path::PathBuf> = Vec::new();
        if let Some(rmeta) = &task.job.remote {
            let phase_result = (|| -> Result<(), String> {
                let Some((ytdlp, proxy_prefs)) = &task.remote_ctx else {
                    return Err("yt-dlp missing — cannot resolve remote video".into());
                };
                let _ = tx.send(JobEvent::Log { id, line: format!("resolving {} …", rmeta.url) });
                let proxy = crate::lanserver::proxysense::for_site(rmeta.site, proxy_prefs);
                let rv = crate::lanserver::remote::resolve(ytdlp, &rmeta.url, proxy.as_deref())
                    .map_err(|e| match e {
                        crate::lanserver::remote::RemoteError::Unavailable => "video unavailable (removed/private)".to_string(),
                        crate::lanserver::remote::RemoteError::Restricted => "video restricted (region/age/login)".to_string(),
                        crate::lanserver::remote::RemoteError::Verification => "video verification required (not a bot)".to_string(),
                        crate::lanserver::remote::RemoteError::Network(m) => format!("resolve failed: {m}"),
                    })?;
                // 窗口化下载——上游头/代理三态与串流桥同规；进度映射 0~30%
                let headers = crate::lanserver::relaybridge::parse_ffmpeg_headers(&rv.headers);
                let vdest = task.work_dir.join(format!("dl_{}_v", id));
                let txp = tx.clone();
                let cancel_v = cancel.clone();
                let target = crate::lanserver::relaybridge::UpstreamTarget {
                    url: rv.video_url.clone(),
                    headers: headers.clone(),
                    proxy: proxy.clone(),
                };
                let downloaded = crate::lanserver::relaybridge::download_to_file(
                    &target, &vdest, &cancel_v,
                    move |done, total| {
                        if let Some(t) = total.filter(|t| *t > 0) {
                            let frac = (done as f32 / t as f32).min(1.0) * 0.3;
                            let _ = txp.send(JobEvent::Progress { id, progress: frac, out_time_us: 0, eta_secs: None });
                        }
                    },
                );
                let nbytes = match downloaded {
                    Ok(n) => n,
                    Err(e) if e == "cancelled" => return Err("cancelled".into()),
                    Err(e) => return Err(format!("download failed: {e}")),
                };
                let _ = tx.send(JobEvent::Log { id, line: format!("downloaded {:.1} MB", nbytes as f64 / 1048576.0) });
                dl_temps.push(vdest.clone());
                spec.input = vdest.clone();
                // 分离音频轨——同规下载，spec.audio_input 配对
                if let Some(aurl) = &rv.audio_url {
                    let adest = task.work_dir.join(format!("dl_{}_a", id));
                    let atarget = crate::lanserver::relaybridge::UpstreamTarget {
                        url: aurl.clone(),
                        headers,
                        proxy,
                    };
                    crate::lanserver::relaybridge::download_to_file(&atarget, &adest, cancel, |_, _| {})
                        .map_err(|e| if e == "cancelled" { "cancelled".into() } else { format!("audio download failed: {e}") })?;
                    dl_temps.push(adest.clone());
                    spec.audio_input = Some(adest);
                }
                // 真文件补 probe——zimg 几何/隔行标记以落盘实物为准
                if let Ok(pr) = converter.probe(&vdest) {
                    crate::ffmpeg::command::fill_input_geometry(&mut spec, Some(&pr));
                }
                Ok(())
            })();
            if let Err(e) = phase_result {
                for f in &dl_temps {
                    let _ = std::fs::remove_file(f);
                }
                if e == "cancelled" {
                    let _ = tx.send(JobEvent::Cancelled { id });
                } else {
                    let _ = tx.send(JobEvent::Failed { id, error: e });
                }
                return;
            }
        }
        // 1. 字幕准备（抽取/生成 ASS）——远程条目同链：用户拖入/平台拉取的
        //   字幕都是本地文件路径，下载相后 spec.input 已是本地实物零分叉
        let prep = converter.prepare_subtitles(&spec.input, &task.job, &task.preset, &task.work_dir);
        match prep {
            Ok(p) => {
                if let Some(warn) = p.warning {
                    let _ = tx.send(JobEvent::Log { id, line: format!("⚠️ {warn}") });
                }
                spec.burn_ass_file = p.burn_ass;
                spec.mux_ass_file = p.mux_ass;
                // burn 模式但没生成 ass（无有效源）→ 降级无字幕继续
                if task.job.subtitles.mode.needs_burn()
                    && task.job.subtitles.has_subtitles()
                    && spec.burn_ass_file.is_none()
                {
                    let _ = tx.send(JobEvent::Log { id, line: "⚠️ 字幕烧录源无效，按无字幕转换".into() });
                }
            }
            Err(e) => {
                let _ = tx.send(JobEvent::Failed { id, error: format!("字幕准备失败: {e}") });
                return;
            }
        }

        // 2. 执行转换
        let txp = tx.clone();
        let txl = tx.clone();
        let is_remote = task.job.remote.is_some();
        let mut sink = FnSink {
            progress: move |p, t, eta| {
                // 远程任务进度权重：下载相已占 0~30%，转码相缩放 30~100%
                let p = if is_remote { 0.3 + p * 0.7 } else { p };
                let _ = txp.send(JobEvent::Progress { id, progress: p, out_time_us: t, eta_secs: eta });
            },
            log: move |line| {
                let _ = txl.send(JobEvent::Log { id, line: line.to_string() });
            },
        };
        match converter.convert(&spec, cancel, &mut sink) {
            Ok(output) => {
                let _ = tx.send(JobEvent::Done { id, output });
            }
            Err(e) => {
                // 类型化分类——取消不再是字符串匹配的伪失败
                if e.downcast_ref::<crate::worker::ConversionCancelled>().is_some() {
                    let _ = tx.send(JobEvent::Cancelled { id });
                } else {
                    let _ = tx.send(JobEvent::Failed { id, error: e.to_string() });
                }
            }
        }
        // v0.5.0 审计修复：取消标志消费后复位——原实现标志残留导致队列后续
        // 任务全部级联取消（点一次 Cancel 整批死）。"取消"语义=仅当前任务；
        // 想全停可再点——每次按键精确杀一个
        cancel.store(false, Ordering::Relaxed);
        // 3. 清理字幕临时文件（v0.5.0 审计：删掉了"重新 prepare 只为 drop"的
        // 荒谬块——它对大文件会白白再做一遍内嵌轨抽取+ASS 生成）
        for f in [task.work_dir.join(format!("burn_{}.ass", task.job.id)),
                  task.work_dir.join(format!("mux_{}.ass", task.job.id)),
                  task.work_dir.join(format!("extracted_{}.srt", task.job.id)),
                  task.work_dir.join(format!("dl_{}_v", task.job.id)),
                  task.work_dir.join(format!("dl_{}_a", task.job.id))] {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// 简易时间戳（避免引入 chrono 依赖）
pub fn chrono_lite_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let (h, m, s) = crate::local_hms(secs);
    format!("{h:02}:{m:02}:{s:02}")
}

/// 人类可读文件大小
pub fn human_size(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.2} GB", bytes as f64 / (1 << 30) as f64)
    } else if bytes >= 1 << 20 {
        format!("{:.1} MB", bytes as f64 / (1 << 20) as f64)
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// 人类可读时长（秒 → mm:ss 或 h:mm:ss）
pub fn human_duration(secs: f64) -> String {
    let total = secs as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// 输出路径决策（纯函数可测）——demo 产物跳过 dedupe 直接覆盖：试转是
/// 一次性预览而非资产，同片重复试转增殖 _1/_2/_3 编号副本是纯浪费
/// （v1.0.1 实证：用户 Avatar 试转已增殖 3 份 3.4MB 副本）。
/// 完整转换保留 dedupe 防误覆盖——那是真正的用户资产
pub fn resolve_output_path(job: &crate::queue::Job, preset: &crate::presets::Preset, output_dir: &std::path::Path) -> std::path::PathBuf {
    let raw = output_path_for(job, preset, output_dir);
    if job.is_demo() { raw } else { dedupe_output_path(&raw) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 拖入选中回归哨兵——用户实证：拖入视频1后再拖视频2，选中仍停在1。
    /// 拖入即想操作——最新拖入必须成为选中（v0.9.14）
    #[test]
    fn add_files_selects_latest() {
        let mut app = crate::app::AppState::default();
        app.queue.add(std::path::PathBuf::from("/tmp/v1.mp4"), "3ds-sbs");
        // 模拟首批后的选中（如用户已选中 v1）
        let id1 = app.queue.jobs[0].id;
        app.selected = Some(id1);
        // 再拖入 v2——无 ffmpeg 时 probe 线程空跑不影响入队
        let _ = app.add_files(vec![std::path::PathBuf::from("/tmp/v2.mp4")]);
        let id2 = app.queue.jobs.last().unwrap().id;
        assert_ne!(id1, id2, "两文件应不同 id");
        assert_eq!(app.selected, Some(id2), "最新拖入必须成为选中——用户拖入即想操作");
    }


    /// 远程条目持久化往返（URL Relay 队列合并核心不变量）——
    /// 入队→镜像落 settings→清空队列→恢复=书签参数（3D 格式/预设）原样复活
    #[test]
    fn remote_job_persistence_roundtrip() {
        crate::test_support::isolate_config();
        use crate::lanserver::remote::{RemoteEntry, Site};
        let mut app = crate::app::AppState::default();
        // isolate_config 纪律——不碰真实 settings.toml
        app.settings.online_pushes.clear();
        let entry = RemoteEntry {
            site: Site::Bilibili,
            vid: "170001".into(),
            url: "https://www.bilibili.com/video/av170001".into(),
            title: "TestVR".into(),
            duration_secs: 923,
            uploader: "up".into(),
        };
        let id = app.queue.add_remote(entry, "3ds-sbs", None);
        // 用户详情面板设定——持久化必须携带
        if let Some(j) = app.queue.get_mut(id) {
            j.input3d = crate::input3d::Input3DFormat::SbsHalf;
        }
        app.sync_remote_persistence();
        assert_eq!(app.settings.online_pushes.len(), 1, "镜像必须落 settings");
        assert_eq!(app.settings.online_pushes[0].title, "TestVR");
        assert_eq!(app.settings.online_pushes[0].input3d, Some(crate::input3d::Input3DFormat::SbsHalf));
        assert_eq!(app.settings.online_pushes[0].vid, "170001");
        // 清空队列模拟重启——恢复后书签参数原样
        app.queue.jobs.clear();
        app.restore_remote_jobs();
        let j = app.queue.jobs.iter().find(|j| j.remote.is_some()).expect("必须恢复入队");
        assert_eq!(j.input3d, crate::input3d::Input3DFormat::SbsHalf, "3D 设定必须随书签复活");
        assert_eq!(j.preset_id, "3ds-sbs");
        assert_eq!(j.duration_us, 923 * 1_000_000, "时长书签必须就位（probe 无通路）");
    }

    /// 远程条目幂等——同 URL 推送/恢复不得重复入队
    #[test]
    fn remote_job_dedupe_by_url() {
        crate::test_support::isolate_config();
        use crate::lanserver::remote::{RemoteEntry, Site};
        let mut app = crate::app::AppState::default();
        app.settings.online_pushes.clear();
        let mk = || RemoteEntry {
            site: Site::YouTube,
            vid: "x".into(),
            url: "https://www.youtube.com/watch?v=x".into(),
            title: "t".into(),
            duration_secs: 10,
            uploader: "u".into(),
        };
        app.push_online_url(mk());
        app.push_online_url(mk());
        assert_eq!(app.queue.jobs.iter().filter(|j| j.remote.is_some()).count(), 1, "同 URL 幂等");
    }

    /// 远程投影——ServeItem 必须携带书签+布局解析（串流链的 3D 真相源）
    #[test]
    fn remote_projection_carries_layout() {
        crate::test_support::isolate_config();
        use crate::lanserver::remote::{RemoteEntry, Site};
        let mut app = crate::app::AppState::default();
        app.settings.online_pushes.clear();
        let entry = RemoteEntry {
            site: Site::Bilibili,
            vid: "v".into(),
            url: "https://www.bilibili.com/video/av1".into(),
            title: "VR".into(),
            duration_secs: 100,
            uploader: "u".into(),
        };
        let id = app.queue.add_remote(entry, "3ds-sbs", None);
        if let Some(j) = app.queue.get_mut(id) {
            j.input3d = crate::input3d::Input3DFormat::SbsHalf;
        }
        // 需 LAN 服务器投影——测试环境直启
        app.toggle_lan_server();
        if app.lan_server.is_none() {
            eprintln!("skip: ffmpeg missing");
            return;
        }
        let lib = app.lan_server.as_ref().unwrap().shared.library.read().unwrap().clone();
        let it = lib.iter().find(|i| i.id == id).expect("必须投影");
        assert!(it.remote.is_some(), "书签必须随行");
        assert_eq!(it.input3d, crate::input3d::Input3DFormat::SbsHalf, "布局必须解析投影——串流 3D 的命根");
        assert_eq!(it.name, "VR", "投影名必须是标题非 URL");
        app.lan_server = None;
    }

    /// stereo 投影回归哨兵——v0.9.11 首日事故：probe 检测结果写在 detected3d，
    /// 而 sync_stream_library 裸读 input3d（Auto 永不命中任何族），导致 3D 片
    /// stereo 永远 None、frame-packing SEI 从未注入、3DS 自动 3D 全灭。
    /// server.log 实证转码命令缺 frame-packing——此测试锁死该断链
    #[test]
    fn stereo_projection_resolves_auto() {
        crate::test_support::isolate_config();
        use crate::input3d::Input3DFormat;
        // 启 LAN 服务——sync_stream_library 的前提
        let mut app = crate::app::AppState {
            lan_server: Some(crate::lanserver::LanServer::start(
                std::path::PathBuf::from("/bin/true"), std::path::PathBuf::from("/bin/true"), 0,
            )),
            ..Default::default()
        };
        // 构造 job：用户从未手设（Auto）+probe 检测出 HSBS——Avatar 实景
        let id = app.queue.add(std::path::PathBuf::from("/tmp/x.mp4"), "3ds-sbs");
        if let Some(job) = app.queue.get_mut(id) {
            job.input3d = Input3DFormat::Auto;
            job.detected3d = Some(Input3DFormat::SbsHalf);
        }
        app.sync_stream_library();
        let lib = app.lan_server.as_ref().unwrap().shared.library.read().unwrap().clone();
        let item = lib.iter().find(|i| i.id == id).expect("job 应投影进服务库");
        assert_eq!(item.stereo, crate::lanserver::StereoKind::Sbs,
            "Auto+detected3d=SbsHalf 必须投影为 Sbs——否则 SEI 永无注入机会");
        // 对照：2D 平面片不投影立体
        let id2 = app.queue.add(std::path::PathBuf::from("/tmp/y.mp4"), "3ds-sbs");
        if let Some(job) = app.queue.get_mut(id2) {
            job.input3d = Input3DFormat::Auto;
            job.detected3d = Some(Input3DFormat::Flat2D);
        }
        app.sync_stream_library();
        let lib = app.lan_server.as_ref().unwrap().shared.library.read().unwrap().clone();
        let item2 = lib.iter().find(|i| i.id == id2).unwrap();
        assert_eq!(item2.stereo, crate::lanserver::StereoKind::None, "Flat2D 不得注入 SEI");
        // OU 族投影
        let id3 = app.queue.add(std::path::PathBuf::from("/tmp/z.mp4"), "3ds-sbs");
        if let Some(job) = app.queue.get_mut(id3) {
            job.input3d = Input3DFormat::Auto;
            job.detected3d = Some(Input3DFormat::OuHalf);
        }
        app.sync_stream_library();
        let lib = app.lan_server.as_ref().unwrap().shared.library.read().unwrap().clone();
        let item3 = lib.iter().find(|i| i.id == id3).unwrap();
        assert_eq!(item3.stereo, crate::lanserver::StereoKind::Ou, "OU 族应投影 Ou");
        // 用户显式设置优先于检测——显式 Flat2D 压过 SBS 检测
        let id4 = app.queue.add(std::path::PathBuf::from("/tmp/w.mp4"), "3ds-sbs");
        if let Some(job) = app.queue.get_mut(id4) {
            job.input3d = Input3DFormat::Flat2D;
            job.detected3d = Some(Input3DFormat::Sbs);
        }
        app.sync_stream_library();
        let lib = app.lan_server.as_ref().unwrap().shared.library.read().unwrap().clone();
        let item4 = lib.iter().find(|i| i.id == id4).unwrap();
        assert_eq!(item4.stereo, crate::lanserver::StereoKind::None, "显式 Flat2D 必须压过误检");
    }

    /// demo 任务串流投影回归哨兵——v1.0.2 实证事故：试转后 demo_secs 永久置位
    /// （is_demo=true），sync_stream_library 旧实现整项过滤=用户试转完文件从
    /// 串流页/3DS 索引消失。正确语义：条目保留+半截产物屏蔽（回退实时转码输入）
    #[test]
    fn demo_job_still_projects_to_stream_library() {
        crate::test_support::isolate_config();
        let mut app = crate::app::AppState {
            lan_server: Some(crate::lanserver::LanServer::start(
                std::path::PathBuf::from("/bin/true"), std::path::PathBuf::from("/bin/true"), 0,
            )),
            ..Default::default()
        };
        // demo 任务：demo_secs=Some（试转后残留态）+ Done + 产物文件真实存在
        let id = app.queue.add(std::path::PathBuf::from("/tmp/demo_src.mp4"), "3ds-sbs");
        let out = std::env::temp_dir().join(format!("retrovid-test-demo-out-{}.mp4", std::process::id()));
        std::fs::write(&out, b"fake").unwrap();
        if let Some(job) = app.queue.get_mut(id) {
            job.demo_secs = Some(30);
            job.status = crate::queue::JobStatus::Done;
            job.output_path = Some(out.clone());
        }
        app.sync_stream_library();
        let lib = app.lan_server.as_ref().unwrap().shared.library.read().unwrap().clone();
        let item = lib.iter().find(|i| i.id == id)
            .expect("demo 任务必须投影进服务库——试转不得让文件从串流消失");
        assert!(item.output_path.is_none(),
            "demo 半截产物不得暴露给直发路径——必须回退实时转码原始输入");
        // 对照：完整转换 Done 任务产物照常暴露（直发优化不受影响）
        let id2 = app.queue.add(std::path::PathBuf::from("/tmp/full_src.mp4"), "3ds-sbs");
        let out2 = std::env::temp_dir().join(format!("retrovid-test-full-out-{}.mp4", std::process::id()));
        std::fs::write(&out2, b"fake").unwrap();
        if let Some(job) = app.queue.get_mut(id2) {
            job.status = crate::queue::JobStatus::Done;
            job.output_path = Some(out2.clone());
        }
        app.sync_stream_library();
        let lib = app.lan_server.as_ref().unwrap().shared.library.read().unwrap().clone();
        let item2 = lib.iter().find(|i| i.id == id2).unwrap();
        assert_eq!(item2.output_path.as_deref(), Some(out2.as_path()),
            "完整转换产物必须照常暴露");
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(&out2);
    }

    #[test]
    fn video_extension_check() {
        assert!(is_video_file(std::path::Path::new("/a/b.mkv")));
        assert!(is_video_file(std::path::Path::new("/a/b.MP4")));
        assert!(!is_video_file(std::path::Path::new("/a/b.srt")));
        assert!(!is_video_file(std::path::Path::new("/a/b.txt")));
        assert!(!is_video_file(std::path::Path::new("/a/noext")));
        // v1.0.1 补全格式回归——DVD/老动漫/摄像机实体格式不得静默跳过
        for ext in ["vob", "rmvb", "rm", "mts", "ogv", "ogm"] {
            assert!(is_video_file(std::path::Path::new(&format!("/a/b.{ext}"))), "{ext} 必须识别");
        }
    }

    #[test]
    fn human_formatting() {
        assert_eq!(human_size(3_300_000_000), "3.07 GB");
        assert_eq!(human_size(95_000_000), "90.6 MB");
        assert_eq!(human_size(500), "500 B");
        assert_eq!(human_duration(9694.0), "2:41:34");
        assert_eq!(human_duration(754.0), "12:34");
        assert_eq!(human_duration(65.0), "01:05");
    }

    #[test]
    fn status_summary_empty() {
        // 不依赖 ffmpeg 的纯逻辑
        let q = JobQueue::new();
        assert_eq!(q.active_count(), 0);
    }
}
