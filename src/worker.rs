use crate::procx::HideConsole;
use crate::ffmpeg::command::{build_args, ConvertSpec};
use crate::ffmpeg::probe::{self, ProbeResult};
use crate::ffmpeg::progress::{calc_eta, calc_progress, ProgressParser};
use crate::ffmpeg::FFmpegBins;
use crate::input3d::Input3DFormat;
use crate::presets::Preset;
use crate::queue::Job;
use crate::subtitles::ass_generate::generate_for_job;
use crate::subtitles::SubtitleSource;
use anyhow::{anyhow, Context};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// 转换进度回调
pub trait ProgressSink: Send {
    fn on_progress(&mut self, progress: f32, out_time_us: u64, eta_secs: Option<u64>);
    fn on_log(&mut self, line: &str);
}

/// 简单闭包适配
pub struct FnSink<F: FnMut(f32, u64, Option<u64>) + Send, L: FnMut(&str) + Send> {
    pub progress: F,
    pub log: L,
}

impl<F: FnMut(f32, u64, Option<u64>) + Send, L: FnMut(&str) + Send> ProgressSink for FnSink<F, L> {
    fn on_progress(&mut self, p: f32, t: u64, eta: Option<u64>) {
        (self.progress)(p, t, eta);
    }
    fn on_log(&mut self, line: &str) {
        (self.log)(line);
    }
}

/// 取消看门狗（2026-12-20 审计根修）——转换主循环的取消观察**不得**依赖
/// read 循环：ffmpeg 挂死/无输出（病理输入 demuxer 循环、FIFO/无响应介质）
/// 时 `read()` 永久阻塞=cancel 永不被观察=用户取消完全失效（AGENTS.md 纪律
/// #1 只为 shutdown 闭环了 pid 直杀，用户主动取消同洞未闭）。看门狗 100ms
/// 轮询直杀子进程 pid，与 read 循环内检查互为冗余——挂死场景它是唯一通道。
///
/// 无竞态论据（宁可多等不可误杀纪律）：unix 子进程在 `wait()` 回收前是僵尸，
/// pid 不可复用；windows 由 Rust Child 持有进程句柄同理。调用方必须在 EOF 后、
/// wait() 前置位 done 并 join——任何已发出的 kill 都作用于未回收的本体，
/// 绝不存在"回收后 pid 复用+看门狗迟到一发误杀无辜"的窗口
fn spawn_cancel_watchdog(cancel: &Arc<AtomicBool>, pid: u32) -> (Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let done = Arc::new(AtomicBool::new(false));
    let done_in = done.clone();
    let cancel = cancel.clone();
    let handle = std::thread::spawn(move || loop {
        if done_in.load(Ordering::Relaxed) {
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            crate::procx::kill_pid_gracefully(pid);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    });
    (done, handle)
}

/// 取消错误的类型化标记（v1.0.1 stringly-typed 根修）——downcast 分类
/// 替代 error 字符串包含检查，重构/改文案不再 silently 破坏取消语义
#[derive(Debug)]
pub struct ConversionCancelled;

impl std::fmt::Display for ConversionCancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "conversion cancelled")
    }
}

impl std::error::Error for ConversionCancelled {}

pub struct Converter {
    pub bins: FFmpegBins,
    /// ffmpeg 子进程 pid 注册槽（v1.0.1 shutdown 竞态根修）——spawn 即登记、
    /// wait 后清零。on_exit 直读直杀：不再依赖 worker 读循环的观察延迟
    /// （-progress 输出间隔可达秒级，固定 400ms 宽限会把 ffmpeg 孤儿化）
    pid_slot: Option<Arc<std::sync::atomic::AtomicU32>>,
}

/// 字幕准备结果
#[derive(Debug)]
pub struct SubtitlePrep {
    /// burn 用生成的 ASS 文件
    pub burn_ass: Option<PathBuf>,
    pub mux_ass: Option<PathBuf>,
    /// 需要清理的临时文件
    pub temp_files: Vec<PathBuf>,
    /// PGS 等图片字幕警告
    pub warning: Option<String>,
}

impl Converter {
    pub fn new(bins: FFmpegBins) -> Self {
        Self { bins, pid_slot: None }
    }

    /// 挂载 pid 注册槽——worker 主链专用（probe/测试对话框无 shutdown 竞态不挂）
    pub fn with_pid_slot(mut self, slot: Arc<std::sync::atomic::AtomicU32>) -> Self {
        self.pid_slot = Some(slot);
        self
    }

    /// 探测输入文件
    pub fn probe(&self, input: &Path) -> anyhow::Result<ProbeResult> {
        probe::probe(&self.bins.ffprobe, input)
    }

    /// 解析 3D 格式自动识别：stereo_mode → 文件名 → 内容启发
    pub fn detect_input3d(&self, input: &Path, probe: &ProbeResult) -> Option<Input3DFormat> {
        // 1. stereo_mode 元数据
        if let Some(sm) = &probe.stereo_mode
            && let Some(fmt) = Input3DFormat::from_stereo_mode(sm) {
                return Some(fmt);
            }
        // 2. 文件名关键词
        let name = input.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if let Some(fmt) = Input3DFormat::from_filename(&name) {
            return Some(fmt);
        }
        // 3. 内容启发：抽帧分析左右/上下半幅相关性。
        // 时长地板——duration≈0(坏probe/流式容器)时全部采样点塌缩为同帧,
        // 重复计票假一致违反独立性假设(v1.2审计);本地成本极低故地板低于远程4s
        if probe.width >= 640 && probe.height >= 240 && probe.duration_secs >= 1.0
            && let Some(fmt) = self.detect_by_content(input, probe) {
                return Some(fmt);
            }
        None
    }

    /// 内容启发识别（v1.2 换引擎——docs/STEREO_DETECT.md）：
    /// 多帧采样+stereodetect 网格NCC偏移搜索+投票表决,
    /// 替换 v0.5.x 单帧零偏移 Pearson 旧链（零偏移对高视差场景假阴性、
    /// 对对称构图假阳性,是其 v0.5.4 阈值被迫调紧 0.85 的实战根源）
    fn detect_by_content(&self, input: &Path, probe: &ProbeResult) -> Option<Input3DFormat> {
        self.detect_content_stereo(&input.to_string_lossy(), probe.duration_secs, None)
    }

    /// 内容级立体检测主入口——本地路径/远程URL同形(ffmpeg -i 无差别)。
    /// 逐帧喂投票器带早停:≥3有效样本且全票同向即收工
    /// （典型3帧vs旧链1帧,成本增幅3倍可接受;疑难片才跑满6帧序列——
    /// probe 串行队列成本纪律见 docs/STEREO_DETECT.md §2.3）。
    /// headers: 远程直链反爬头(ffmpeg -headers 串,yt-dlp JSON同源);
    /// 本地 None——网络重连装甲也随之不注入
    pub fn detect_content_stereo(&self, input: &str, duration_secs: f64, headers: Option<&str>) -> Option<Input3DFormat> {
        use crate::stereodetect::{analyze_frame, StereoVote};
        // 采样点:时长×[0.30,0.42,0.50,0.618,0.70,0.80]——61.8%黄金分割在列
        const FRACS: [f64; 6] = [0.30, 0.42, 0.50, 0.618, 0.70, 0.80];
        let mut vote = StereoVote::default();
        // 远程取帧每次seek拉1-3MB纯网络,超时放宽;本地秒回
        let timeout = std::time::Duration::from_secs(if headers.is_some() { 30 } else { 15 });
        for f in FRACS {
            let t = duration_secs * f;
            let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
            if let Some(h) = headers {
                args.push("-headers".into());
                args.push(h.to_string());
                for kv in ["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "5"] {
                    args.push(kv.into());
                }
            }
            args.extend([
                "-ss".into(), format!("{t:.1}"),
                "-i".into(), input.to_string(),
                "-frames:v".into(), "1".into(),
                // 定宽变高——★不得pad(Gee标本校准实证):pad补黑占帧高50%
                // 触发maxCropFrac超限回退,裁剪作废→活跃AR恒1.78→万片皆half。
                // scale=320:-2保宽比,字节数len/320=height仍可解析;
                // 真实内嵌黑边由letterbox裁剪处理(40%回退语义正确保护)
                "-vf".into(), "scale=320:-2,format=gray".into(),
                "-f".into(), "rawvideo".into(), "-pix_fmt".into(), "gray".into(), "-".into(),
            ]);
            // 远程TLS证书束修正——静态ffmpeg openssl默认搜索路径在macOS不存在,
            // 缺注入则CDN全链tls verify failed误诊为零票(live链首战实证,
            // 与relay链历史同一坑);本地无TLS不需要
            let cert = if headers.is_some() {
                crate::ffmpeg::ssl_cert_file_env()
            } else {
                None
            };
            let envv: Vec<(&str, &std::ffi::OsStr)> = cert.as_ref()
                .map(|(k, v)| (*k, v.as_os_str())).into_iter().collect();
            let Ok((out, _, ok)) = crate::ffmpeg::run_capture_timeout_env(&self.bins.ffmpeg, &args, timeout, &envv) else { continue };
            if !ok || out.len() % 320 != 0 {
                continue; // 取帧失败/宽度异常——该帧不算票,不绑架判决
            }
            let fh = out.len() / 320;
            if !(16..=1024).contains(&fh) {
                continue; // 退化尺寸
            }
            vote.add(analyze_frame(&out, 320, fh));
            if vote.samples() >= StereoVote::VOTE_MIN && vote.unanimous() {
                break; // 早停——全票同向,成本纪律的承重墙
            }
        }
        vote.detected_format()
    }

    /// 准备字幕：抽取内嵌轨 / 生成布局 ASS。返回 (prep, 解析后的文本事件数)
    pub fn prepare_subtitles(
        &self,
        input: &Path,
        job: &Job,
        preset: &Preset,
        work_dir: &Path,
    ) -> anyhow::Result<SubtitlePrep> {
        let mut prep = SubtitlePrep { burn_ass: None, mux_ass: None, temp_files: vec![], warning: None };
        if !job.subtitles.has_subtitles() {
            return Ok(prep);
        }
        std::fs::create_dir_all(work_dir).ok();

        // 获取字幕源文件（内嵌轨先抽取为 srt）
        let source_file: Option<PathBuf> = match &job.subtitles.source {
            SubtitleSource::None => None,
            SubtitleSource::External(p) => Some(p.clone()),
            SubtitleSource::Embedded { track } => {
                // 检查图片字幕
                if let Ok(pr) = self.probe(input)
                    && let Some(st) = pr.subtitle_streams.iter().find(|s| s.index == *track)
                        && st.is_image {
                            prep.warning = Some(format!(
                                "字幕轨 {} 是图片字幕（{}），不支持烧录/封装，请改用文本字幕",
                                track, st.codec
                            ));
                            return Ok(prep);
                        }
                let out = work_dir.join(format!("extracted_{}.srt", job.id));
                // run_capture_timeout（v1.0.1 挂死根修）——抽取发生在 cancel 检查
                // 之前的准备阶段且不受取消影响：病理输入无限阻塞=转换永卡
                // Running 零进度+取消无响应+退出后 ffmpeg 孤儿三连。180s 上限
                // 覆盖最慢介质上的真实大文件抽取，超时降级为该任务失败
                let xargs: Vec<String> = [
                    "-hide_banner", "-loglevel", "error", "-y",
                    "-i", &input.to_string_lossy(),
                    "-map", &format!("0:s:{track}"),
                    "-f", "srt",
                    &out.to_string_lossy(),
                ].iter().map(|s| s.to_string()).collect();
                let (_, xerr, xsuccess) = crate::ffmpeg::run_capture_timeout(
                    &self.bins.ffmpeg, &xargs, std::time::Duration::from_secs(180),
                ).context("抽取内嵌字幕轨失败")?;
                if !xsuccess {
                    return Err(anyhow!(
                        "内嵌字幕轨 {} 抽取失败: {}",
                        track,
                        String::from_utf8_lossy(&xerr).chars().take(300).collect::<String>()
                    ));
                }
                prep.temp_files.push(out.clone());
                Some(out)
            }
        };

        // burn 模式：生成布局感知 ASS
        if job.subtitles.mode.needs_burn()
            && let Some(src) = &source_file {
                let ass_path = work_dir.join(format!("burn_{}.ass", job.id));
                generate_for_job(src, job, preset, &ass_path)?;
                prep.temp_files.push(ass_path.clone());
                prep.burn_ass = Some(ass_path);
            }
        // mux 模式：生成样式化 flat ASS 软轨（v0.4.9 #3——软字幕也要有样式）
        if job.subtitles.mode.needs_mux()
            && let Some(src) = &source_file {
                let ass_path = work_dir.join(format!("mux_{}.ass", job.id));
                if let Ok(n) = crate::subtitles::ass_generate::generate_for_mux(src, job, preset, &ass_path)
                    && n > 0 {
                        prep.temp_files.push(ass_path.clone());
                        prep.mux_ass = Some(ass_path);
                    }
            }
        Ok(prep)
    }

    /// 执行一次转换。返回输出路径。
    ///
    /// - `cancel` 置位时 kill 进程并清理 .part
    /// - 输出先写 `<output>.part`，完成后 rename
    pub fn convert<S: ProgressSink>(
        &self,
        spec: &ConvertSpec,
        cancel: &Arc<AtomicBool>,
        sink: &mut S,
    ) -> anyhow::Result<PathBuf> {
        let part_output = part_path(&spec.output);
        if let Some(parent) = part_output.parent() {
            std::fs::create_dir_all(parent).ok();
        }
        let mut spec2 = spec.clone();
        spec2.output = part_output.clone();
        let args = build_args(&spec2);
        sink.on_log(&format!("ffmpeg {}", args.join(" ")));

        let mut cmd = Command::new(&self.bins.ffmpeg);
        cmd.args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null())
            .hide_console();
        // 远程直链 SSL 证书束修正（在线片试转流式转换）——静态 ffmpeg openssl
        // 默认搜索路径在 macOS 不存在，缺注入 CDN 全链 tls verify failed
        // （detect 链 live 实证同一坑——v1.2.2 用户试转报错复现根因）
        if spec.input_headers.is_some()
            && let Some((k, v)) = crate::ffmpeg::ssl_cert_file_env() {
                cmd.env(k, v);
            }
        // burn 滤镜只引用裸文件名（filtergraph 转义无解——见 command.rs），
        // cwd 设为 ASS 所在目录使相对引用生效；输入/输出皆绝对路径不受影响
        if spec.burn_ass_file.is_some()
            && let Some(dir) = spec.burn_ass_file.as_ref().unwrap().parent() {
                cmd.current_dir(dir);
            }
        let mut child = cmd.spawn().context("无法启动 ffmpeg")?;
        // spawn 即登记 pid——on_exit 直杀通道（worker 观察延迟不再生死攸关）
        if let Some(slot) = &self.pid_slot {
            slot.store(child.id(), std::sync::atomic::Ordering::Relaxed);
        }
        // 取消看门狗——ffmpeg 挂死零输出时 read 永久阻塞，这是取消的唯一通道
        let (wd_done, wd_handle) = spawn_cancel_watchdog(cancel, child.id());

        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();

        // stderr 收集线程（尾部 20 行用于错误诊断）
        let stderr_tail = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let tail_clone = stderr_tail.clone();
        let stderr_thread = std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                let mut tail = tail_clone.lock().unwrap();
                if tail.len() >= 20 {
                    tail.remove(0);
                }
                tail.push(line);
            }
        });

        // 进度读取循环
        let is_remote_input = spec.input.to_string_lossy().starts_with("http");
        let duration_us = if is_remote_input {
            0 // 远程直链——probe 无 headers 必 403 白耗往返;时长兜底链正确覆盖
        } else {
            probe::probe(&self.bins.ffprobe, &spec.input)
                .map(|p| (p.duration_secs * 1e6) as u64)
                .unwrap_or(0)
        };
        let effective_duration_us = if let Some(t) = spec.duration_secs {
            let t_us = (t * 1e6) as u64;
            if duration_us > 0 { duration_us.min(t_us) } else { t_us }
        } else {
            duration_us
        };

        let start_time = std::time::Instant::now();
        let mut parser = ProgressParser::new();
        let mut reader = BufReader::new(stdout);
        let mut buf = [0u8; 4096];
        let mut killed = false;

        loop {
            if cancel.load(Ordering::Relaxed) && !killed {
                let _ = child.kill();
                killed = true;
            }
            match reader.read(&mut buf) {
                Ok(0) => break, // EOF
                Ok(n) => {
                    let chunk = String::from_utf8_lossy(&buf[..n]);
                    if let Some(u) = parser.feed(&chunk) {
                        let progress = calc_progress(u.out_time_us, effective_duration_us);
                        let eta = calc_eta(u.out_time_us, effective_duration_us, start_time.elapsed().as_secs_f64());
                        sink.on_progress(progress, u.out_time_us, eta);
                    }
                }
                Err(_) => break,
            }
        }

        // EOF=子进程已死/垂死——看门狗使命完成。必须在 wait() 回收前关停：
        // join 后任何已发出的 kill 都作用于未回收的僵尸本体，无 pid 复用窗口
        wd_done.store(true, Ordering::Relaxed);
        let _ = wd_handle.join();
        let status = child.wait().context("等待 ffmpeg 退出失败")?;
        // 进程已回收——注册槽清零（死后 pid 可被系统复用，必须即时摘牌）
        if let Some(slot) = &self.pid_slot {
            slot.store(0, std::sync::atomic::Ordering::Relaxed);
        }
        let _ = stderr_thread.join();
        let tail = stderr_tail.lock().unwrap().join("\n");

        if cancel.load(Ordering::Relaxed) || killed {
            let _ = std::fs::remove_file(&part_output);
            return Err(ConversionCancelled.into());
        }
        if !status.success() {
            let _ = std::fs::remove_file(&part_output);
            // v0.5.0 审计改进：burn 模式遇上无 libass 的 ffmpeg（如 homebrew 构建），
            // 原生错误是谜语"No such filter: 'subtitles'"——翻译成人话
            if spec.burn_ass_file.is_some() && tail.contains("No such filter") && tail.contains("subtitles") {
                return Err(anyhow!(
                    "当前 ffmpeg 缺少 libass（subtitles 滤镜不存在），无法烧录字幕。\
                    请改用内置 ffmpeg（设置→ffmpeg→auto/bundled），或换装含 libass 的构建。\
                    原始错误: {}",
                    tail.lines().last().unwrap_or("")
                ));
            }
            return Err(anyhow!("ffmpeg 失败 (exit {:?}):\n{}", status.code(), tail));
        }
        // 完成时目标终审（v1.0.1 批量碰撞根修）：派发时 dedupe 看不见
        // 未产出的姊妹任务（start_all 批量 build 时无任何 .part），串行
        // 完成至此目标可能已被姊妹占用——静默 rename 覆盖=变体丢失。
        // 完成是串行点——此刻重跑 dedupe=filesystem 终态真理；demo 覆盖语义豁免
        let final_output = if !spec.overwrite_ok && spec.output.exists() {
            let shifted = dedupe_output_path(&spec.output);
            sink.on_log(&format!("输出目标已被占用，移位保护: {}", shifted.display()));
            shifted
        } else {
            spec.output.clone()
        };
        // 完成：rename .part → 正式名
        if let Err(e) = std::fs::rename(&part_output, &final_output) {
            // 跨设备等情况退回复制
            std::fs::copy(&part_output, &final_output)
                .and_then(|_| std::fs::remove_file(&part_output))
                .with_context(|| format!("输出重命名失败: {e}"))?;
        }
        sink.on_progress(1.0, effective_duration_us, Some(0));
        Ok(final_output)
    }
}

/// `.part` 临时路径
pub fn part_path(output: &Path) -> PathBuf {
    let mut s = output.to_string_lossy().to_string();
    s.push_str(".part");
    PathBuf::from(s)
}

/// 输出路径冲突时追加 _1 _2 后缀
pub fn dedupe_output_path(path: &Path) -> PathBuf {
    // 陈旧 .part 回收（v1.0.1 审计修复）——crash/退出残留的半成品
    // 不可续传（单 pass 编码无续传语义）=纯垃圾：既白占磁盘（用户红线），
    // 又被 dedupe 误判为碰撞导致输出无谓移位增殖。判活标准对齐串流
    // in-progress 协议的 120s 语义：活跃 ffmpeg 持续写盘，mtime 超 120s
    // 未更新=写者已死。鲜 .part（他实例/本队列进行中）仍作碰撞保护
    fn part_is_collision(part: &Path) -> bool {
        let Ok(meta) = std::fs::metadata(part) else { return false };
        let fresh = meta.modified().ok()
            .and_then(|t| t.elapsed().ok())
            .map(|e| e.as_secs() < 120)
            .unwrap_or(false);
        if fresh {
            return true; // 活跃写入——真碰撞
        }
        // 陈旧垃圾——回收；删失败则保守视作碰撞（移位优于覆盖未知物）
        std::fs::remove_file(part).is_err()
    }
    if !path.exists() && !part_is_collision(&part_path(path)) {
        return path.to_path_buf();
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    for i in 1..1000 {
        let candidate = parent.join(format!("{stem}_{i}{ext}"));
        if !candidate.exists() && !part_is_collision(&part_path(&candidate)) {
            return candidate;
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 看门狗机制锁（2026-12-20 审计根修）——`/bin/sleep` 零输出永久挂死，
    /// 正是 ffmpeg 挂死时 read 循环永远观察不到 cancel 的形态：看门狗必须
    /// 在窗口内直杀，且未置位时绝不得误杀
    #[cfg(unix)]
    #[test]
    fn cancel_watchdog_kills_hung_process_and_never_misfires() {
        let mut child = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let (done, handle) = spawn_cancel_watchdog(&cancel, child.id());
        std::thread::sleep(std::time::Duration::from_millis(250));
        assert!(child.try_wait().unwrap().is_none(), "未置位 cancel 不得误杀");
        cancel.store(true, Ordering::Relaxed);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "看门狗必须在 2s 窗口内杀死挂死进程");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        done.store(true, Ordering::Relaxed);
        let _ = handle.join();
    }

    #[test]
    fn part_and_dedupe() {
        assert_eq!(part_path(Path::new("/out/a.mkv")), PathBuf::from("/out/a.mkv.part"));
        let dir = std::env::temp_dir().join(format!("rv-dedupe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.mkv");
        assert_eq!(dedupe_output_path(&p), p);
        std::fs::write(&p, b"x").unwrap();
        let p2 = dedupe_output_path(&p);
        assert_eq!(p2, dir.join("a_1.mkv"));
        std::fs::write(&p2, b"x").unwrap();
        assert_eq!(dedupe_output_path(&p), dir.join("a_2.mkv"));
        let _ = std::fs::remove_dir_all(&dir);
    }

}
