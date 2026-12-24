pub mod audio;
pub mod video;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::ffmpeg::FFmpegBins;

/// 一帧 RGBA 图像
#[derive(Clone)]
pub struct Frame {
    pub rgba: Arc<Vec<u8>>,
    pub width: usize,
    pub height: usize,
}

/// 预览播放器：视频+音频双管道管理
///
/// 生命周期：new() 创建空播放器 → open() 打开媒体 → play/pause/seek/stop
pub struct PreviewPlayer {
    video: Option<video::VideoPipe>,
    audio: Option<audio::AudioPipe>,
    playing: bool,
    stop_flag: Arc<AtomicBool>,
}

impl Default for PreviewPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl PreviewPlayer {
    pub fn new() -> Self {
        Self {
            video: None,
            audio: None,
            playing: false,
            stop_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 打开媒体文件，建立双管道
    ///
    /// - `audio_track`: None 表示无音频或静默跳过
    /// - `src_w/h`: 源分辨率（计算缩放后尺寸）
    pub fn open(
        &mut self,
        bins: &FFmpegBins,
        input: &Path,
        seek_secs: f64,
        audio_track: Option<u32>,
        src_w: u32,
        src_h: u32,
    ) -> anyhow::Result<()> {
        // 成品/普通文件按无压扁处理（Sbs 因子为 1.0）
        self.open_with_subtitles(bins, input, seek_secs, audio_track, src_w, src_h, None, crate::input3d::Input3DFormat::Sbs, None, None)
    }

    /// 带字幕烧录的打开——`burn_ass` 为布局感知 ASS（按原始时间轴，配合 -copyts）
    /// `headers`/`audio_input`：远程直链两件套（在线片测试预览）——
    /// headers 注入反爬+重连装甲+证书束；audio_input 分离轨时音频管道
    /// 改读独立音流 URL（B站 DASH 音视频分离），None 与视频同输入。
    /// 本地均 None——零行为分叉
    #[allow(clippy::too_many_arguments)] // 媒体管线装配参数成组出现，结构体重构收益低于可读性损失
    pub fn open_with_subtitles(
        &mut self,
        bins: &FFmpegBins,
        input: &Path,
        seek_secs: f64,
        audio_track: Option<u32>,
        src_w: u32,
        src_h: u32,
        burn_ass: Option<&Path>,
        input3d: crate::input3d::Input3DFormat,
        headers: Option<&str>,
        audio_input: Option<&Path>,
    ) -> anyhow::Result<()> {
        self.stop();
        self.stop_flag = Arc::new(AtomicBool::new(false));

        // 视频管道（单眼目标宽 640，保持比例，高度取偶）
        // #1：半宽/半高格式横向/纵向加倍拉伸——恢复正常宽高比（字幕字形随之正确）
        let (fx, fy) = input3d.unsquish_factors();
        let scale_w = ((640.0 * fx) as u32) / 2 * 2;
        let eff_w = (src_w as f64 * fx).max(1.0);
        let eff_h = (src_h as f64 * fy).max(1.0);
        let scale_h = ((eff_h * scale_w as f64 / eff_w) as u32) / 2 * 2;
        match video::VideoPipe::spawn(bins, input, seek_secs, scale_w, scale_h, self.stop_flag.clone(), burn_ass, headers) {
            Ok(vp) => self.video = Some(vp),
            Err(e) => tracing::warn!("视频预览管道失败: {e}"),
        }

        // 音频管道（无音轨/无声卡静默降级）——分离轨远程片读独立音流
        if audio_track.is_some() {
            let ainput = audio_input.unwrap_or(input);
            match audio::AudioPipe::spawn(bins, ainput, seek_secs, audio_track, self.stop_flag.clone(), headers) {
                Ok(ap) => self.audio = Some(ap),
                Err(e) => tracing::warn!("音频预览管道失败（静默降级）: {e}"),
            }
        }
        self.playing = true;
        Ok(())
    }

    /// 取最新帧（若有）
    pub fn latest_frame(&mut self) -> Option<Frame> {
        self.video.as_mut().and_then(|v| v.try_latest())
    }

    pub fn pause(&mut self) {
        if let Some(a) = &self.audio {
            a.pause();
        }
        if let Some(v) = &self.video {
            v.pause();
        }
        self.playing = false;
    }

    pub fn resume(&mut self) {
        if let Some(a) = &self.audio {
            a.resume();
        }
        if let Some(v) = &self.video {
            v.resume();
        }
        self.playing = true;
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    /// 音量 0.0-1.0
    pub fn set_volume(&self, vol: f32) {
        if let Some(a) = &self.audio {
            a.set_volume(vol);
        }
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(v) = self.video.take() {
            v.shutdown();
        }
        if let Some(a) = self.audio.take() {
            a.shutdown();
        }
        self.playing = false;
    }

    pub fn is_open(&self) -> bool {
        self.video.is_some()
    }
}

impl Drop for PreviewPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}
