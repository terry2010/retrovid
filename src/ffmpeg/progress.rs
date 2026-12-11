/// ffmpeg -progress pipe 输出解析器

#[derive(Debug, Clone, PartialEq)]
pub struct ProgressUpdate {
    pub frame: u64,
    pub fps: f64,
    /// 已输出时长（微秒——ffmpeg 的 out_time_ms 历史命名实为 µs）
    pub out_time_us: u64,
    pub total_size: u64,
    pub finished: bool,
}

impl Default for ProgressUpdate {
    fn default() -> Self {
        Self { frame: 0, fps: 0.0, out_time_us: 0, total_size: 0, finished: false }
    }
}

/// 增量解析器：按行喂入，维护最新状态
#[derive(Debug, Default)]
pub struct ProgressParser {
    buf: String,
    pub latest: ProgressUpdate,
}

impl ProgressParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂入一段 stdout 字节流，返回本次产生的新状态（若有完整 key=value 更新）
    pub fn feed(&mut self, chunk: &str) -> Option<ProgressUpdate> {
        self.buf.push_str(chunk);
        let mut updated = false;
        while let Some(pos) = self.buf.find('\n') {
            let line: String = self.buf.drain(..=pos).collect();
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                let k = k.trim();
                let v = v.trim();
                match k {
                    "frame" => {
                        self.latest.frame = v.parse().unwrap_or(self.latest.frame);
                        updated = true;
                    }
                    "fps" => {
                        self.latest.fps = v.parse().unwrap_or(self.latest.fps);
                        updated = true;
                    }
                    // 两键兼容：out_time_ms（ffmpeg 历史命名，实为微秒）/ out_time_us（ffmpeg7+）
                    "out_time_ms" | "out_time_us" => {
                        self.latest.out_time_us = v.parse().unwrap_or(self.latest.out_time_us);
                        updated = true;
                    }
                    "total_size" => {
                        self.latest.total_size = v.parse().unwrap_or(self.latest.total_size);
                        updated = true;
                    }
                    "progress" => {
                        if v == "end" {
                            self.latest.finished = true;
                        }
                        updated = true;
                    }
                    _ => {}
                }
            }
        }
        if updated { Some(self.latest.clone()) } else { None }
    }
}

/// 计算进度百分比（0.0-1.0）
pub fn calc_progress(out_time_us: u64, duration_us: u64) -> f32 {
    if duration_us == 0 {
        return 0.0;
    }
    (out_time_us as f64 / duration_us as f64).clamp(0.0, 1.0) as f32
}

/// 估算剩余秒数
pub fn calc_eta(out_time_us: u64, duration_us: u64, elapsed_secs: f64) -> Option<u64> {
    if out_time_us == 0 || elapsed_secs <= 0.0 {
        return None;
    }
    let speed = out_time_us as f64 / 1e6 / elapsed_secs; // 每秒处理的视频秒数
    if speed <= 0.0 {
        return None;
    }
    let remaining_video_secs = (duration_us.saturating_sub(out_time_us)) as f64 / 1e6;
    Some((remaining_video_secs / speed).ceil() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic_progress() {
        let mut p = ProgressParser::new();
        let u = p.feed("frame=100\nfps=24.0\nout_time_ms=5000000\ntotal_size=1024\nprogress=continue\n").unwrap();
        assert_eq!(u.frame, 100);
        assert!((u.fps - 24.0).abs() < 0.01);
        assert_eq!(u.out_time_us, 5_000_000);
        assert_eq!(u.total_size, 1024);
        assert!(!u.finished);
    }

    #[test]
    fn parse_out_time_us_alias() {
        let mut p = ProgressParser::new();
        let u = p.feed("out_time_us=3000000\n").unwrap();
        assert_eq!(u.out_time_us, 3_000_000);
    }

    #[test]
    fn parse_end() {
        let mut p = ProgressParser::new();
        let u = p.feed("progress=end\n").unwrap();
        assert!(u.finished);
    }

    #[test]
    fn incremental_chunks() {
        let mut p = ProgressParser::new();
        assert!(p.feed("out_time_m").is_none());
        let u = p.feed("s=7000000\n").unwrap();
        assert_eq!(u.out_time_us, 7_000_000);
    }

    #[test]
    fn progress_calc() {
        assert!((calc_progress(5_000_000, 10_000_000) - 0.5).abs() < 0.001);
        assert_eq!(calc_progress(1, 0), 0.0);
        assert_eq!(calc_progress(20_000_000, 10_000_000), 1.0); // clamp
    }

    #[test]
    fn eta_calc() {
        // 10s 视频转了 5s 用时 5s（1x 速度）→ 剩余 5s
        assert_eq!(calc_eta(5_000_000, 10_000_000, 5.0), Some(5));
        assert_eq!(calc_eta(0, 10_000_000, 5.0), None);
        // 2x 速度：转了 8s 用时 4s，剩 2s → 1s
        assert_eq!(calc_eta(8_000_000, 10_000_000, 4.0), Some(1));
    }
}
