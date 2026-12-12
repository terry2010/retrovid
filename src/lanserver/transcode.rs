//! HLS 边转边播会话管理——点播触发 ffmpeg 实时转码，分片随产随播
//!
//! 关键语义：
//! - 同一 (item, device) 全局只转一次——多客户端共享会话目录
//! - 不加 -re：尽速转码，播放列表快速增长，播放器可seek已产部分
//! - hls_playlist_type event：无 ENDLIST 前是直播语义，完结自然转 VOD
//! - 关键帧对齐分片（4s）——老解码器在分片边界不花屏的前提
//! - 闲置过期：无访问 5 分钟且转码未完→杀；完成产物 30 分钟清

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::device::{self, DeviceKind};

pub const SEG_SECS: u32 = 4;
const IDLE_KILL: Duration = Duration::from_secs(300);
const DONE_KEEP: Duration = Duration::from_secs(1800);

pub struct Session {
    pub dir: PathBuf,
    pub started: Instant,
    pub last_touch: Instant,
    pub done: bool,
    pub failed: bool,
    child: Option<Child>,
    pub stderr_tail: std::sync::Arc<Mutex<String>>,
    /// 输入时长（probe 一次缓存）——进度估算分母；probe 失败为 None（降级不显示百分比）
    pub input_secs: Option<f64>,
}

impl Session {
    /// 转码进度 0-100——数已产分片×4s/时长；完成=100
    /// 无法估算（时长未知）返回 None
    pub fn progress_pct(&self) -> Option<u32> {
        if self.done {
            return Some(100);
        }
        let total = self.input_secs?;
        if total <= 0.0 {
            return None;
        }
        let segs = std::fs::read_dir(&self.dir)
            .ok()?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("seg"))
            .count() as f64;
        let pct = (segs * SEG_SECS as f64 / total * 100.0).min(99.0);
        Some(pct as u32)
    }
}

impl Session {
    pub fn playlist(&self) -> PathBuf {
        self.dir.join("index.m3u8")
    }

    /// remux 完成的 faststart 点播文件——存在即 seek 完美的 progressive 可用
    pub fn vod(&self) -> PathBuf {
        self.dir.join("vod.mp4")
    }
}

/// 转码完成后 remux HLS→faststart mp4（流拷贝，I/O 限速秒级）
/// 边转边播只是桥——vod.mp4 才是 seek 友好的终态（v0.8.2 真机教训：
/// 移动端播放器对 event/live HLS 基本不可拖进度）
fn remux_vod(ffmpeg: &Path, playlist: &Path, vod_tmp: &Path, vod: &Path) -> Result<(), String> {
    let st = Command::new(ffmpeg)
        .args([
            "-y", "-hide_banner", "-loglevel", "error",
            "-allowed_extensions", "ALL",
            "-i", playlist.to_str().ok_or("playlist 路径非 utf8")?,
            "-c", "copy",
            "-movflags", "+faststart",
            vod_tmp.to_str().ok_or("tmp 路径非 utf8")?,
        ])
        .output()
        .map_err(|e| format!("remux spawn: {e}"))?;
    if !st.status.success() {
        return Err(format!("remux 失败: {}", String::from_utf8_lossy(&st.stderr).chars().take(200).collect::<String>()));
    }
    std::fs::rename(vod_tmp, vod).map_err(|e| format!("rename: {e}"))?;
    Ok(())
}

/// 会话表——(文件 id, 设备档) 为键
type SessionMap = HashMap<(u64, DeviceKind), std::sync::Arc<Mutex<Session>>>;

pub struct TranscodeManager {
    sessions: Mutex<SessionMap>,
}

/// 会话快照——(键, done, failed, elapsed, progress_pct)
pub type SessionSnapshot = ((u64, DeviceKind), bool, bool, Duration, Option<u32>);

impl Default for TranscodeManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TranscodeManager {
    pub fn new() -> Self {
        Self { sessions: Mutex::new(HashMap::new()) }
    }

    /// 已完成 remux 的 vod 路径——存在即 progressive 可播（决策层优先于 live）
    pub fn vod_of(&self, item: u64, dev: DeviceKind) -> Option<PathBuf> {
        let map = self.sessions.lock().unwrap();
        let s = map.get(&(item, dev))?;
        let vod = s.lock().unwrap().vod();
        if vod.exists() { Some(vod) } else { None }
    }

    /// 确保会话存在——返回会话 Arc（调用方读 playlist/segment 路径）
    /// input 不存在或 ffmpeg spawn 失败返回 Err
    pub fn ensure(
        &self,
        item: u64,
        dev: DeviceKind,
        input: &Path,
        ffmpeg: &Path,
        stereo: super::StereoKind,
        input_secs: Option<f64>,
    ) -> Result<std::sync::Arc<Mutex<Session>>, String> {
        self.ensure_inner(item, dev, input, ffmpeg, stereo, input_secs, false)
    }

    /// remux 切片模式——codec 兼容输入免重编码直接分片：
    /// -c:v copy（视频零成本）+音频转 aac/loudnorm（便宜），I/O 限速秒级出完整 VOD。
    /// v0.9.0 架构核心：3DS progressive seek 已证死亡，切片是把任意兼容文件
    /// 秒变可拖 HLS VOD 的唯一正解（vs 转码 15-30 分钟）
    pub fn ensure_remux(
        &self,
        item: u64,
        dev: DeviceKind,
        input: &Path,
        ffmpeg: &Path,
        input_secs: Option<f64>,
    ) -> Result<std::sync::Arc<Mutex<Session>>, String> {
        self.ensure_inner(item, dev, input, ffmpeg, super::StereoKind::None, input_secs, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_inner(
        &self,
        item: u64,
        dev: DeviceKind,
        input: &Path,
        ffmpeg: &Path,
        stereo: super::StereoKind,
        input_secs: Option<f64>,
        remux: bool,
    ) -> Result<std::sync::Arc<Mutex<Session>>, String> {
        // 快路径：已存在
        {
            let map = self.sessions.lock().unwrap();
            if let Some(s) = map.get(&(item, dev)) {
                s.lock().unwrap().last_touch = Instant::now();
                return Ok(s.clone());
            }
        }
        if !input.exists() {
            return Err(format!("输入不存在: {}", input.display()));
        }

        let dir = session_dir(item, dev);
        let _ = std::fs::remove_dir_all(&dir); // 前次残骸
        std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir: {e}"))?;

        let prof = device::profile(dev);
        if remux {
            return self.spawn_remux(item, dev, input, ffmpeg, input_secs, &dir);
        }
        // 缩放：装盒等比+偶数对齐——超档才缩，小的不放大
        let vf = format!(
            "scale='min({maxw},iw)':'min({maxh},ih)':force_original_aspect_ratio=decrease:force_divisible_by=2",
            maxw = prof.max_w, maxh = prof.max_h
        );
        let segpat = dir.join("seg%05d.ts");
        let playlist = dir.join("index.m3u8");
        let mut args: Vec<std::ffi::OsString> = vec![
            "-hide_banner".into(), "-nostdin".into(),
            "-i".into(), input.into(),
            "-map".into(), "0:v:0".into(), "-map".into(), "0:a:0?".into(),
            "-c:v".into(), "libx264".into(),
            // superfast 而非 veryfast——边转边播的瓶颈是就绪等待时间（v0.8.4 真机实证：
            // 2.5h 1080p 片 veryfast 需 15-30 分钟），240p 小屏上画质差异不可见而速度差 1.5-2x
            "-preset".into(), "superfast".into(),
            "-profile:v".into(), prof.vprofile.into(),
            "-level".into(), prof.level.into(),
            "-crf".into(), prof.crf.to_string().into(),
            "-pix_fmt".into(), "yuv420p".into(),
            "-vf".into(), vf.into(),
        ];
        // x264-params 合并：设备档约束（PSP ref/bframes）与 frame-packing SEI 并存——
        // SEI 是编码层 3D 信号，容器无关，HLS 的 TS 分片同样携带；
        // 浏览器解码栈若识别即自动 3D（v0.8.3 实证 payloadType 45 写入）
        let mut xp = prof.x264_params.to_string();
        if let Some(fp) = stereo.frame_packing() {
            if !xp.is_empty() {
                xp.push(':');
            }
            xp.push_str(&format!("frame-packing={fp}"));
        }
        if !xp.is_empty() {
            args.push("-x264-params".into());
            args.push(xp.into());
        }
        // 关键帧对齐分片边界——独立于 fps 的强制表达
        for a in [
            "-force_key_frames", "expr:gte(t,n_forced*4)",
            "-c:a", "aac", "-b:a", prof.audio_bitrate, "-ac", "2",
            // 响度归一化——对齐转换链（EBU R128 单 pass 动态模式）：
            // 3DS/PSP 小扬声器+嘈杂环境需要响度余量；aformat 先定声道 loudnorm 测最终格式
            "-af", "aformat=channel_layouts=stereo:sample_rates=48000,loudnorm=I=-14:TP=-1.5:LRA=11",
            "-ar", "48000",
            "-f", "hls",
            "-hls_time", &SEG_SECS.to_string(),
            "-hls_list_size", "0",
            "-hls_playlist_type", "event",
            "-hls_flags", "independent_segments",
            "-hls_segment_filename",
        ] {
            args.push(a.into());
        }
        args.push(segpat.into());
        args.push(playlist.into());

        let mut child = Command::new(ffmpeg)
            .args(&args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ffmpeg spawn: {e}"))?;

        // stderr 消费线程——防线id锁死（worker 同款模式，防管道撑满死锁）
        let stderr_tail = std::sync::Arc::new(Mutex::new(String::new()));
        if let Some(err) = child.stderr.take() {
            let tail = stderr_tail.clone();
            std::thread::spawn(move || {
                use std::io::Read;
                let mut rdr = err;
                let mut buf = [0u8; 4096];
                loop {
                    match rdr.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut t = tail.lock().unwrap();
                            t.push_str(&String::from_utf8_lossy(&buf[..n]));
                            // 只留尾 4KB——排障证据，防内存膨胀
                            if t.len() > 4096 {
                                let cut = t.len() - 4096;
                                t.drain(..cut);
                            }
                        }
                    }
                }
            });
        }

        let sess = std::sync::Arc::new(Mutex::new(Session {
            dir,
            started: Instant::now(),
            last_touch: Instant::now(),
            done: false,
            failed: false,
            child: Some(child),
            stderr_tail,
            input_secs,
        }));

        // 监控线程——wait 标记 done/failed
        let ffmpeg_path = ffmpeg.to_path_buf();
        let sess_weak = std::sync::Arc::downgrade(&sess);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(300));
                let Some(s) = sess_weak.upgrade() else { break };
                let mut sg = s.lock().unwrap();
                if let Some(c) = sg.child.as_mut() {
                    match c.try_wait() {
                        Ok(Some(st)) => {
                            sg.done = st.success();
                            sg.failed = !st.success();
                            sg.child = None;
                            if st.success() {
                                // remux faststart vod——独立线程，失败不致命（维持 HLS 桥）
                                let (ff, pl, vod, tmp) = (ffmpeg_path.clone(), sg.playlist(), sg.vod(), sg.dir.join("vod.tmp.mp4"));
                                std::thread::spawn(move || {
                                    if let Err(e) = remux_vod(&ff, &pl, &tmp, &vod) {
                                        tracing::warn!("vod remux 失败（HLS 桥维持）: {e}");
                                    }
                                });
                            }
                            break;
                        }
                        Ok(None) => {}
                        Err(_) => {
                            sg.failed = true;
                            sg.child = None;
                            break;
                        }
                    }
                } else {
                    break;
                }
            }
        });

        let mut map = self.sessions.lock().unwrap();
        // 竞态收口：双人同时 ensure——后到者杀掉自己的，用先到者
        if let Some(existing) = map.get(&(item, dev)) {
            drop_session(sess);
            existing.lock().unwrap().last_touch = Instant::now();
            return Ok(existing.clone());
        }
        map.insert((item, dev), sess.clone());
        drop(map);
        self.evict();
        Ok(sess)
    }

    /// remux 切片 spawn——共享会话骨架但命令极简：视频 copy 音频转码
    fn spawn_remux(
        &self,
        item: u64,
        dev: DeviceKind,
        input: &Path,
        ffmpeg: &Path,
        input_secs: Option<f64>,
        dir: &Path,
    ) -> Result<std::sync::Arc<Mutex<Session>>, String> {
        let segpat = dir.join("seg%05d.ts");
        let playlist = dir.join("index.m3u8");
        let mut args: Vec<std::ffi::OsString> = Vec::new();
        for a in [
            "-hide_banner", "-nostdin",
            "-i",
        ] {
            args.push(a.into());
        }
        args.push(input.into());
        for a in [
            "-map", "0:v:0", "-map", "0:a:0?",
            "-c:v", "copy",
            // 音频统一 aac+loudnorm——vorbis/mp3/ac3 源全拉齐（便宜且音量红利照拿）
            "-c:a", "aac", "-b:a", "128k", "-ac", "2",
            "-af", "aformat=channel_layouts=stereo:sample_rates=48000,loudnorm=I=-14:TP=-1.5:LRA=11",
            "-ar", "48000",
            "-f", "hls",
            "-hls_list_size", "0",
            // vod 类型——一次性切片必然 ENDLIST，出生即完全可拖
            "-hls_playlist_type", "vod",
        ] {
            args.push(a.into());
        }
        args.push("-hls_time".into());
        args.push(SEG_SECS.to_string().into());
        args.push("-hls_segment_filename".into());
        args.push(segpat.into());
        args.push(playlist.into());
        let mut child = Command::new(ffmpeg)
            .args(&args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("remux spawn: {e}"))?;

        let stderr_tail = std::sync::Arc::new(Mutex::new(String::new()));
        if let Some(err) = child.stderr.take() {
            let tail = stderr_tail.clone();
            std::thread::spawn(move || {
                use std::io::Read;
                let mut rdr = err;
                let mut buf = [0u8; 4096];
                loop {
                    match rdr.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut t = tail.lock().unwrap();
                            t.push_str(&String::from_utf8_lossy(&buf[..n]));
                            if t.len() > 4096 {
                                let cut = t.len() - 4096;
                                t.drain(..cut);
                            }
                        }
                    }
                }
            });
        }

        let sess = std::sync::Arc::new(Mutex::new(Session {
            dir: dir.to_path_buf(),
            started: Instant::now(),
            last_touch: Instant::now(),
            done: false,
            failed: false,
            child: Some(child),
            stderr_tail,
            input_secs,
        }));

        // 监控线程——同款 wait 标记（remux 模式不产 vod.mp4：源即 mp4 无须复制）
        let sess_weak = std::sync::Arc::downgrade(&sess);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(300));
                let Some(s) = sess_weak.upgrade() else { break };
                let mut sg = s.lock().unwrap();
                if let Some(c) = sg.child.as_mut() {
                    match c.try_wait() {
                        Ok(Some(st)) => {
                            sg.done = st.success();
                            sg.failed = !st.success();
                            sg.child = None;
                            break;
                        }
                        Ok(None) => {}
                        Err(_) => {
                            sg.failed = true;
                            sg.child = None;
                            break;
                        }
                    }
                } else {
                    break;
                }
            }
        });

        let mut map = self.sessions.lock().unwrap();
        if let Some(existing) = map.get(&(item, dev)) {
            drop_session(sess);
            existing.lock().unwrap().last_touch = Instant::now();
            return Ok(existing.clone());
        }
        map.insert((item, dev), sess.clone());
        drop(map);
        self.evict();
        Ok(sess)
    }

    /// 触碰会话（segment 请求=活跃证据）
    /// 访问刷新——vod/分片消费必须 touch，否则长片播放中被 evict 断播
    pub fn touch(&self, item: u64, dev: DeviceKind) {
        if let Some(s) = self.sessions.lock().unwrap().get(&(item, dev)) {
            s.lock().unwrap().last_touch = Instant::now();
        }
    }

    /// 清理：闲置超时未完的杀掉，完成超龄的删目录
    pub fn evict(&self) {
        let mut dead = Vec::new();
        {
            let map = self.sessions.lock().unwrap();
            for (k, s) in map.iter() {
                let sg = s.lock().unwrap();
                let idle = sg.last_touch.elapsed() > IDLE_KILL;
                // 删除基准是最后访问而非转码完成——长片播放时长常超 30min，
                // 播放中删 vod=断播事故（v0.8.2 审查发现）
                let aged_done = sg.done && sg.last_touch.elapsed() > DONE_KEEP;
                let failed_old = sg.failed && sg.last_touch.elapsed() > Duration::from_secs(60);
                if (idle && !sg.done) || aged_done || failed_old {
                    dead.push(*k);
                }
            }
        }
        if dead.is_empty() {
            return;
        }
        let mut map = self.sessions.lock().unwrap();
        for k in dead {
            if let Some(s) = map.remove(&k) {
                drop_session(s);
            }
        }
    }

    pub fn kill_all(&self) {
        let mut map = self.sessions.lock().unwrap();
        for (_, s) in map.drain() {
            drop_session(s);
        }
    }

    /// 会话状态快照（UI 显示用）
    /// 已产分片数——playlist 手术/跳转链接生成的进度快照
    pub fn seg_count_of(&self, item: u64, dev: DeviceKind) -> Option<u32> {
        let map = self.sessions.lock().unwrap();
        let sg = map.get(&(item, dev))?.lock().unwrap();
        let n = std::fs::read_dir(&sg.dir)
            .ok()?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("seg"))
            .count() as u32;
        Some(n)
    }

    /// 单会话进度查询——(done, pct)；无会话 None
    pub fn progress_of(&self, item: u64, dev: DeviceKind) -> Option<(bool, Option<u32>)> {
        let map = self.sessions.lock().unwrap();
        let s = map.get(&(item, dev))?;
        let sg = s.lock().unwrap();
        Some((sg.done, sg.progress_pct()))
    }

    /// (键, done, failed, elapsed, progress_pct)——pct 供索引页/player 页状态可见性
    pub fn snapshot(&self) -> Vec<SessionSnapshot> {
        let map = self.sessions.lock().unwrap();
        map.iter()
            .map(|(k, s)| {
                let sg = s.lock().unwrap();
                (*k, sg.done, sg.failed, sg.started.elapsed(), sg.progress_pct())
            })
            .collect()
    }

}

fn drop_session(s: std::sync::Arc<Mutex<Session>>) {
    let mut sg = s.lock().unwrap();
    if let Some(mut c) = sg.child.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
    let _ = std::fs::remove_dir_all(&sg.dir);
}

/// 会话目录——tempclean 同族命名（死 PID 清扫免费获得）
fn session_dir(item: u64, dev: DeviceKind) -> PathBuf {
    static BASE: OnceLock<PathBuf> = OnceLock::new();
    let base = BASE.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("retrovid-live-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        d
    });
    base.join(format!("{item}-{}", dev.key()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    /// 测试用 bins——与 e2e 同语义：bundled 优先，找不到就跳过（None）
    fn test_bins() -> Option<(PathBuf, PathBuf)> {
        crate::ffmpeg::locate(None).ok().map(|b| (b.ffmpeg, b.ffprobe))
    }

    #[test]
    fn session_dir_naming() {
        let d = session_dir(42, DeviceKind::Psp);
        assert!(d.to_string_lossy().contains("retrovid-live-"));
        assert!(d.to_string_lossy().ends_with("42-psp"));
    }

    #[test]
    fn ensure_requires_existing_input() {
        let m = TranscodeManager::new();
        let r = m.ensure(1, DeviceKind::Psp, Path::new("/nonexistent/x.mp4"), Path::new("/bin/true"), crate::lanserver::StereoKind::None, None);
        assert!(r.is_err());
    }

    /// 真实转码实证——小片源走完整会话生命周期
    #[test]
    fn live_session_produces_hls() {
        let Some((ff, _probe)) = test_bins() else { return };
        let dir = std::env::temp_dir().join("retrovid-e2e-assets");
        let input = dir.join("2d.mkv");
        if !input.exists() {
            return; // 资产不在则跳过（e2e 会先生成）
        }
        let m = TranscodeManager::new();
        let sess = m.ensure(999, DeviceKind::Psp, &input, &ff, crate::lanserver::StereoKind::None, None).expect("会话创建");
        // 等 playlist 出现——veryfast 下数秒内
        let pl = sess.lock().unwrap().playlist();
        let mut waited = 0;
        while !pl.exists() && waited < 150 {
            std::thread::sleep(Duration::from_millis(100));
            waited += 1;
        }
        assert!(pl.exists(), "15s 内 playlist 应产出");
        // 转码自然完成（资产 2s——一眨眼）
        for _ in 0..100 {
            if sess.lock().unwrap().done {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let sg = sess.lock().unwrap();
        assert!(sg.done, "2s 片源应转完: tail={}", sg.stderr_tail.lock().unwrap());
        // playlist 内容合法——ENDLIST 已写（完结转 VOD）
        let text = std::fs::read_to_string(&pl).unwrap();
        assert!(text.contains("#EXTM3U"));
        assert!(text.contains("#EXT-X-ENDLIST"), "完结后应有 ENDLIST");
        assert!(text.contains("seg00000.ts"), "首个分片在列");
        drop(sg);
        m.kill_all();
        assert!(!pl.exists(), "kill_all 应清目录");
    }
}
