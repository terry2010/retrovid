use crate::procx::HideConsole;
use crate::ffmpeg::FFmpegBins;
use crate::preview::Frame;
use anyhow::Context;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const PREVIEW_FPS: u32 = 15;

/// 视频预览管道：ffmpeg rawvideo → 帧通道
///
/// 节奏控制：reader 线程按帧间隔（1/15s）节流发送，管道背压自然限速 ffmpeg；
/// pause 时停止消费，ffmpeg 因管道写满自然暂停——无需信号控制。
pub struct VideoPipe {
    rx: mpsc::Receiver<Frame>,
    stop: Arc<AtomicBool>,
    pause_flag: Arc<AtomicBool>,
    child: Arc<std::sync::Mutex<Child>>,
    thread: Option<std::thread::JoinHandle<()>>,
    pub width: usize,
    pub height: usize,
}

/// 远程输入装甲注入（纯函数）——headers/重连参数插到 -i 前。
/// 与 worker detect 链同规三件套：-headers 反爬+reconnect 系+调用方
/// 负责 SSL 证书束 env（env 非参数面故不在此）。分离纯函数=参数序契约可测
pub fn apply_input_armor(args: &mut Vec<String>, headers: Option<&str>) {
    let Some(h) = headers else { return };
    args.push("-headers".into());
    args.push(h.to_string());
    for kv in ["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "5"] {
        args.push(kv.into());
    }
}

/// 预览 vf 链构造（纯函数）——filtergraph 转义单点化可测锁定。
/// 裸文件名+cwd 语义：目录成分不进入 filtergraph（撇号转义无解——
/// command.rs 同款纪律）；escape 恰一次（转义非幂等，双重应用必含
/// 反斜杠倍增序列=结构 bug 探针）
fn preview_vf(out_w: u32, out_h: u32, burn_ass: Option<&Path>) -> String {
    match burn_ass {
        Some(ass) => {
            let bare = ass.file_name().map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| ass.to_string_lossy().to_string());
            let esc = crate::subtitles::sbs_ass::escape_filter_path(&bare);
            format!("scale={out_w}:{out_h},subtitles='{esc}'")
        }
        None => format!("scale={out_w}:{out_h}"),
    }
}

impl VideoPipe {
    pub fn spawn(
        bins: &FFmpegBins,
        input: &Path,
        seek_secs: f64,
        out_w: u32,
        out_h: u32,
        stop: Arc<AtomicBool>,
        burn_ass: Option<&Path>,
        headers: Option<&str>,
    ) -> anyhow::Result<Self> {
        // -copyts：输入 seek 后帧仍携带原始时间轴 PTS——subtitles 滤镜按原始时间轴匹配事件，
        // 预览拖动/seek 无需重新生成 ASS（转换输出必须从 0 起所以走另一条 shift 路径）
        // v0.5.0 审计修复：同转换管线——filtergraph 撇号转义无解，裸文件名+cwd 规避
        // 预览帧缓冲有界（2026-12-31 全量审计根修）——病理尺寸不得触发
        // 巨量 Vec 分配 abort（配合调用侧 preview_scaled_dims 钳制双保险）
        const MAX_PREVIEW_FRAME_BYTES: usize = 64 * 1024 * 1024;
        let frame_size = (out_w as usize)
            .checked_mul(out_h as usize)
            .and_then(|n| n.checked_mul(4))
            .filter(|n| *n > 0 && *n <= MAX_PREVIEW_FRAME_BYTES)
            .ok_or_else(|| anyhow::anyhow!("非法预览帧尺寸: {out_w}x{out_h}"))?;
        let vf = preview_vf(out_w, out_h, burn_ass);
        let mut cmd = Command::new(&bins.ffmpeg);
        if let Some(ass) = burn_ass
            && let Some(dir) = ass.parent() {
                cmd.current_dir(dir);
            }
        // 远程直链装甲（测试弹窗在线片预览——worker detect 链同款三件套）：
        // -headers 反爬+reconnect 重连+SSL 证书束修正（静态 ffmpeg openssl
        // 默认搜索路径在 macOS 不存在——缺注入 CDN 全链 tls verify failed）
        let mut args: Vec<String> = vec![
            "-hide_banner".into(), "-loglevel".into(), "error".into(),
            "-ss".into(), format!("{seek_secs:.3}"),
        ];
        apply_input_armor(&mut args, headers);
        args.extend([
            "-copyts".into(),
            "-stream_loop".into(), "-1".into(),
            "-i".into(), input.to_string_lossy().to_string(),
            "-vf".into(), vf,
            "-r".into(), PREVIEW_FPS.to_string(),
            "-f".into(), "rawvideo".into(),
            "-pix_fmt".into(), "rgba".into(),
            "-".into(),
        ]);
        let cert = if headers.is_some() {
            crate::ffmpeg::ssl_cert_file_env()
        } else {
            None
        };
        if let Some((k, v)) = &cert {
            cmd.env(k, v);
        }
        let mut child = cmd
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .hide_console()
            .spawn()
            .context("视频预览管道启动失败")?;

        let mut stdout = child.stdout.take().context("无 stdout")?;
        let (tx, rx) = mpsc::sync_channel::<Frame>(2);
        let stop_thread = stop.clone();
        let pause_flag = Arc::new(AtomicBool::new(false));
        let pause_thread = pause_flag.clone();
        let child_handle = Arc::new(std::sync::Mutex::new(child));
        let child_thread = child_handle.clone();

        let w = out_w as usize;
        let h = out_h as usize;
        let thread = std::thread::spawn(move || {
            let frame_interval = Duration::from_secs_f64(1.0 / PREVIEW_FPS as f64);
            let mut buf = vec![0u8; frame_size];
            loop {
                if stop_thread.load(Ordering::Relaxed) {
                    break;
                }
                let started = Instant::now();
                // 读满一帧
                let mut filled = 0usize;
                while filled < frame_size {
                    match stdout.read(&mut buf[filled..]) {
                        Ok(0) => {
                            stop_thread.store(true, Ordering::Relaxed);
                            break;
                        }
                        Ok(n) => filled += n,
                        Err(_) => {
                            stop_thread.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
                if stop_thread.load(Ordering::Relaxed) {
                    break;
                }
                // 暂停时阻塞等待恢复（不消费新帧，ffmpeg 自然背压暂停）
                while pause_thread.load(Ordering::Relaxed) && !stop_thread.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(30));
                }
                let frame = Frame {
                    rgba: Arc::new(buf.clone()),
                    width: w,
                    height: h,
                };
                // 可中断背压送帧：通道满时轮询等待（保留 ffmpeg 侧背压=天然暂停），
                // 但 stop 置位时退出——避免消费者停读+shutdown join 的死锁
                let mut pending = Some(frame);
                let mut disconnected = false;
                while let Some(f) = pending.take() {
                    if stop_thread.load(Ordering::Relaxed) {
                        disconnected = true; // 借用此标志退出外层
                        break;
                    }
                    match tx.try_send(f) {
                        Ok(_) => {}
                        Err(std::sync::mpsc::TrySendError::Full(returned)) => {
                            pending = Some(returned);
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                            disconnected = true;
                        }
                    }
                    if disconnected {
                        break;
                    }
                }
                if disconnected {
                    break;
                }
                // 节流到帧率
                let elapsed = started.elapsed();
                if elapsed < frame_interval {
                    std::thread::sleep(frame_interval - elapsed);
                }
            }
            // 线程退出前确保进程被杀
            if let Ok(mut c) = child_thread.lock() {
                let _ = c.kill();
            }
        });

        Ok(Self {
            rx,
            stop,
            pause_flag,
            child: child_handle,
            thread: Some(thread),
            width: w,
            height: h,
        })
    }

    /// 取通道中最新一帧（丢弃旧帧）
    pub fn try_latest(&mut self) -> Option<Frame> {
        let mut latest = None;
        while let Ok(f) = self.rx.try_recv() {
            latest = Some(f);
        }
        latest
    }

    pub fn pause(&self) {
        self.pause_flag.store(true, Ordering::Relaxed);
    }

    pub fn resume(&self) {
        self.pause_flag.store(false, Ordering::Relaxed);
    }

    pub fn shutdown(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // v0.5.0 审计修复：kill 只发信号不收割——无 wait 子进程变僵尸，
        // 每次预览/seek 累积一个僵尸 ffmpeg（重度使用数十个）
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}


#[cfg(test)]
mod tests {
    use super::{apply_input_armor, preview_vf};
    use std::path::Path;

    /// 远程装甲参数序契约——headers/重连系必须在 -i 前（ffmpeg 输入选项
    /// 位置语义）且三件套齐全；None=零注入零分叉（本地行为不变性回归锁）
    #[test]
    fn apply_input_armor_contract() {
        let mut args: Vec<String> = vec!["-ss".into(), "1.0".into()];
        apply_input_armor(&mut args, None);
        assert_eq!(args.len(), 2, "None 零注入——本地零分叉");

        let mut args: Vec<String> = vec!["-ss".into(), "1.0".into()];
        apply_input_armor(&mut args, Some("User-Agent: X\r\n"));
        let joined = args.join(" ");
        assert!(joined.contains("-headers User-Agent: X"), "反爬头注入: {joined}");
        assert!(joined.contains("-reconnect 1"), "重连装甲: {joined}");
        assert!(joined.contains("-reconnect_streamed 1"), "流式重连: {joined}");
        assert!(joined.contains("-reconnect_delay_max 5"), "重连间隔上限: {joined}");
        // 模拟完整调用——装甲必须先于 -i
        args.push("-i".into());
        args.push("http://cdn/x".into());
        let ipos = args.iter().position(|a| a == "-i").unwrap();
        let hpos = args.iter().position(|a| a == "-headers").unwrap();
        assert!(hpos < ipos, "headers 必须在 -i 前（输入选项语义）");
    }

    /// 无烧录=纯 scale 链；烧录=bare 文件名恰一次转义（2026-12-20 审计根修——
    /// fallback 曾预转义致双重转义，与 command.rs 单点化纪律对齐的回归锁）
    #[test]
    fn preview_vf_escape_exactly_once() {
        assert_eq!(preview_vf(400, 240, None), "scale=400:240");
        // bare 文件名字符集安全——无转义需求
        let vf = preview_vf(400, 240, Some(Path::new("/tmp/x/burn_12345.ass")));
        assert!(vf.contains("subtitles='burn_12345.ass'"), "裸文件名+cwd 语义: {vf}");
        assert!(!vf.contains("/tmp"), "目录成分绝不进入 filtergraph: {vf}");
        // 含冒号文件名（unix 合法）——恰一层反斜杠，绝无倍增
        let vf = preview_vf(400, 240, Some(Path::new("/tmp/burn:a.ass")));
        assert!(vf.contains("subtitles='burn\\:a.ass'"), "恰一次转义: {vf}");
        assert!(!vf.contains("\\\\"), "双重转义必含反斜杠倍增=结构 bug: {vf}");
        // 无文件名 fallback（根路径）——不 panic 且单点转义语义不变
        let vf = preview_vf(400, 240, Some(Path::new("/")));
        assert!(vf.contains("subtitles="), "fallback 仍构造烧录链: {vf}");
        assert!(!vf.contains("\\\\"), "fallback 不得双重转义: {vf}");
    }
}
