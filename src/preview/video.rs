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

impl VideoPipe {
    pub fn spawn(
        bins: &FFmpegBins,
        input: &Path,
        seek_secs: f64,
        out_w: u32,
        out_h: u32,
        stop: Arc<AtomicBool>,
    ) -> anyhow::Result<Self> {
        let mut child = Command::new(&bins.ffmpeg)
            .args([
                "-hide_banner", "-loglevel", "error",
                "-ss", &format!("{:.3}", seek_secs),
                "-stream_loop", "-1",
                "-i", &input.to_string_lossy(),
                "-vf", &format!("scale={out_w}:{out_h}"),
                "-r", &PREVIEW_FPS.to_string(),
                "-f", "rawvideo",
                "-pix_fmt", "rgba",
                "-",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .spawn()
            .context("视频预览管道启动失败")?;

        let mut stdout = child.stdout.take().context("无 stdout")?;
        let (tx, rx) = mpsc::sync_channel::<Frame>(2);
        let frame_size = out_w as usize * out_h as usize * 4;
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
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
