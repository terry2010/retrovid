use crate::procx::HideConsole;
use crate::ffmpeg::FFmpegBins;
use anyhow::Context;
use std::io::Read;
use std::num::NonZero;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;

const SAMPLE_RATE: u32 = 48000;
const CHANNELS: u16 = 2;
/// 音频块大小（样本数）：4096 样本 ≈ 42ms
const CHUNK_SAMPLES: usize = 4096;

/// 音频预览管道：ffmpeg PCM f32le → rodio
///
/// ffmpeg 输出 f32le 原生浮点（rodio 0.23 Sample=f32 直通无需转换）；
/// 背压通过 sync_channel 容量限制，ffmpeg 写满管道自然节流。
pub struct AudioPipe {
    player: Option<rodio::Player>,
    stream: Option<rodio::MixerDeviceSink>,
    stop: Arc<AtomicBool>,
    child: Arc<std::sync::Mutex<Child>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// PCM 流 Source：从通道拉取样本块，断供时输出静音防 underrun
struct PcmSource {
    rx: mpsc::Receiver<Vec<f32>>,
    current: std::collections::VecDeque<f32>,
}

impl Iterator for PcmSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.current.is_empty() {
            // 非阻塞拉取新块；没有则输出静音
            while let Ok(chunk) = self.rx.try_recv() {
                for s in chunk {
                    self.current.push_back(s);
                }
            }
        }
        Some(self.current.pop_front().unwrap_or(0.0))
    }
}

impl rodio::Source for PcmSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        NonZero::new(CHANNELS).unwrap()
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        NonZero::new(SAMPLE_RATE).unwrap()
    }

    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}

impl AudioPipe {
    pub fn spawn(
        bins: &FFmpegBins,
        input: &Path,
        seek_secs: f64,
        audio_track: Option<u32>,
        stop: Arc<AtomicBool>,
        headers: Option<&str>,
    ) -> anyhow::Result<Self> {
        // 打开声卡（无声卡环境直接失败 → 上层静默降级）
        let mut stream = rodio::DeviceSinkBuilder::open_default_sink()
            .context("无法打开默认音频输出设备")?;
        stream.log_on_drop(false);
        let player = rodio::Player::connect_new(stream.mixer());

        let map_arg = match audio_track {
            Some(n) => format!("0:a:{n}"),
            None => "0:a:0".to_string(),
        };

        // 远程直链装甲——与视频管道同规（headers/重连/证书束三件套）
        let mut args: Vec<String> = vec![
            "-hide_banner".into(), "-loglevel".into(), "error".into(),
            "-ss".into(), format!("{seek_secs:.3}"),
        ];
        crate::preview::video::apply_input_armor(&mut args, headers);
        args.extend([
            "-stream_loop".into(), "-1".into(),
            "-i".into(), input.to_string_lossy().to_string(),
            "-vn".into(),
            "-map".into(), map_arg,
            "-f".into(), "f32le".into(),
            "-acodec".into(), "pcm_f32le".into(),
            "-ar".into(), SAMPLE_RATE.to_string(),
            "-ac".into(), CHANNELS.to_string(),
            "-".into(),
        ]);
        let cert = if headers.is_some() {
            crate::ffmpeg::ssl_cert_file_env()
        } else {
            None
        };
        let mut cmd = Command::new(&bins.ffmpeg);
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
            .context("音频预览管道启动失败")?;

        let mut stdout = child.stdout.take().context("无 stdout")?;
        // 通道容量 24 块 ≈ 1 秒音频
        let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(24);
        let stop_thread = stop.clone();
        let child_handle = Arc::new(std::sync::Mutex::new(child));
        let child_thread = child_handle.clone();

        let thread = std::thread::spawn(move || {
            let chunk_bytes = CHUNK_SAMPLES * 4;
            let mut buf = vec![0u8; chunk_bytes];
            loop {
                if stop_thread.load(Ordering::Relaxed) {
                    break;
                }
                let mut filled = 0usize;
                while filled < chunk_bytes {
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
                // bytes → f32 样本
                let samples: Vec<f32> = buf
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                    .collect();
                // 可中断背压送样本：暂停时 rodio 停消费→通道满→ffmpeg 自然背压，
                // 但 stop 时必须能退出，否则 shutdown join 死锁
                let mut pending = Some(samples);
                let mut gone = false;
                while let Some(s) = pending.take() {
                    if stop_thread.load(Ordering::Relaxed) {
                        gone = true;
                        break;
                    }
                    match tx.try_send(s) {
                        Ok(_) => {}
                        Err(std::sync::mpsc::TrySendError::Full(returned)) => {
                            pending = Some(returned);
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                            gone = true;
                        }
                    }
                    if gone {
                        break;
                    }
                }
                if gone {
                    break;
                }
            }
            if let Ok(mut c) = child_thread.lock() {
                let _ = c.kill();
            }
        });

        let source = PcmSource { rx, current: std::collections::VecDeque::new() };
        player.append(source);

        Ok(Self {
            player: Some(player),
            stream: Some(stream),
            stop,
            child: child_handle,
            thread: Some(thread),
        })
    }

    /// 音量 0.0-1.0（rodio Player 线性增益）
    pub fn set_volume(&self, vol: f32) {
        if let Some(p) = &self.player {
            p.set_volume(vol);
        }
    }

    pub fn pause(&self) {
        if let Some(p) = &self.player {
            p.pause();
        }
    }

    pub fn resume(&self) {
        if let Some(p) = &self.player {
            p.play();
        }
    }

    pub fn shutdown(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(p) = self.player.take() {
            p.stop();
        }
        // v0.5.0 审计修复：同 video——kill 后必须 wait 收割，否则僵尸累积
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.stream = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rodio::Source;

    #[test]
    fn pcm_source_outputs_silence_when_empty() {
        let (_tx, rx) = mpsc::sync_channel::<Vec<f32>>(4);
        let mut src = PcmSource { rx, current: std::collections::VecDeque::new() };
        assert_eq!(src.next(), Some(0.0));
        assert_eq!(src.channels().get(), 2);
        assert_eq!(src.sample_rate().get(), 48000);
    }

    #[test]
    fn pcm_source_consumes_chunks() {
        let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(4);
        tx.send(vec![0.5, -0.5, 0.25]).unwrap();
        let mut src = PcmSource { rx, current: std::collections::VecDeque::new() };
        assert_eq!(src.next(), Some(0.5));
        assert_eq!(src.next(), Some(-0.5));
        assert_eq!(src.next(), Some(0.25));
        assert_eq!(src.next(), Some(0.0)); // 耗尽后静音
    }
}
