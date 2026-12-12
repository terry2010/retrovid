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

const SEG_SECS: u32 = 4;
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
}

impl Session {
    pub fn playlist(&self) -> PathBuf {
        self.dir.join("index.m3u8")
    }
}

/// 会话表——(文件 id, 设备档) 为键
type SessionMap = HashMap<(u64, DeviceKind), std::sync::Arc<Mutex<Session>>>;

pub struct TranscodeManager {
    sessions: Mutex<SessionMap>,
}

impl Default for TranscodeManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TranscodeManager {
    pub fn new() -> Self {
        Self { sessions: Mutex::new(HashMap::new()) }
    }

    /// 确保会话存在——返回会话 Arc（调用方读 playlist/segment 路径）
    /// input 不存在或 ffmpeg spawn 失败返回 Err
    pub fn ensure(
        &self,
        item: u64,
        dev: DeviceKind,
        input: &Path,
        ffmpeg: &Path,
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
            "-preset".into(), "veryfast".into(),
            "-profile:v".into(), prof.vprofile.into(),
            "-level".into(), prof.level.into(),
            "-crf".into(), prof.crf.to_string().into(),
            "-pix_fmt".into(), "yuv420p".into(),
            "-vf".into(), vf.into(),
        ];
        if !prof.x264_params.is_empty() {
            args.push("-x264-params".into());
            args.push(prof.x264_params.into());
        }
        // 关键帧对齐分片边界——独立于 fps 的强制表达
        for a in [
            "-force_key_frames", "expr:gte(t,n_forced*4)",
            "-c:a", "aac", "-b:a", prof.audio_bitrate, "-ac", "2",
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
        }));

        // 监控线程——wait 标记 done/failed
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

    /// 触碰会话（segment 请求=活跃证据）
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
                let aged_done = sg.done && sg.started.elapsed() > DONE_KEEP;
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
    pub fn snapshot(&self) -> Vec<((u64, DeviceKind), bool, bool, Duration)> {
        let map = self.sessions.lock().unwrap();
        map.iter()
            .map(|(k, s)| {
                let sg = s.lock().unwrap();
                (*k, sg.done, sg.failed, sg.started.elapsed())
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
        let r = m.ensure(1, DeviceKind::Psp, Path::new("/nonexistent/x.mp4"), Path::new("/bin/true"));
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
        let sess = m.ensure(999, DeviceKind::Psp, &input, &ff).expect("会话创建");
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
