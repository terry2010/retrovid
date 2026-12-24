use crate::input3d::Input3DFormat;
use crate::lanserver::remote::RemoteEntry;
use crate::subtitles::SubtitleOptions;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Queued,
    Running,
    // Paused 变体 2026-12-16 审计摘除——全库无构造点=队列暂停功能
    // 不存在的幻影（P5 幻影同类）；恢复需求出现时随真实现一并回来
    Done,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: u64,
    pub input: PathBuf,
    pub preset_id: String,
    pub status: JobStatus,
    pub progress: f32,
    /// ffmpeg out_time（微秒）
    pub out_time_us: u64,
    /// ffprobe 总时长（微秒）
    pub duration_us: u64,
    pub eta_secs: Option<u64>,
    pub output_path: Option<PathBuf>,
    /// 试转模式秒数（None=完整转换）
    pub demo_secs: Option<u64>,
    pub subtitles: SubtitleOptions,
    /// 音轨选择：None=首轨
    pub audio_track: Option<u32>,
    pub input3d: Input3DFormat,
    /// 自动识别出的 3D 格式（供 UI 显示"自动→X"）
    pub detected3d: Option<Input3DFormat>,
    /// 测试区间起点
    pub seek_secs: Option<f64>,
    /// 自定义输出文件名（不含扩展名；None=按输入名+预设描述派生）（#10）
    pub output_name: Option<String>,
    /// 3D 输出格式覆盖（#4——Auto=按预设推导）
    pub output3d: crate::input3d::Output3DFormat,
    pub error: Option<String>,
    /// 远程书签（URL Relay 队列合并——Some 即在线条目）：
    /// 存页面 URL+元数据不存直连（签名 URL 会过期，播放/转换时重新解析）。
    /// input 字段对远程条目=页面 URL 的 PathBuf 化（仅身份/查重用途，
    /// 磁盘上不存在——probe/直发链必须按 remote 分叉，禁止拿它当文件）
    pub remote: Option<RemoteEntry>,
    /// 远程直链运行时缓存（不持久化）——检测/预览/转换三方共享：
    /// yt-dlp 解析 8.9s 实证是远程交互延迟的 84%，任一消费者解析后
    /// 写回即全员零等待（此前检测解析完丢弃、预览重新解析=双重付费）。
    /// CDN 签名时效小时级,会话内缓存安全;正式转换下载相恒新鲜解析不受影响
    pub remote_rv: Option<crate::lanserver::remote::RemoteVideo>,
}

impl Job {
    pub fn new(id: u64, input: PathBuf, preset_id: String) -> Self {
        Self {
            id,
            input,
            preset_id,
            status: JobStatus::Queued,
            progress: 0.0,
            out_time_us: 0,
            duration_us: 0,
            eta_secs: None,
            output_path: None,
            demo_secs: None,
            subtitles: SubtitleOptions::default(),
            audio_track: None,
            input3d: Input3DFormat::Auto,
            detected3d: None,
            seek_secs: None,
            output_name: None,
            output3d: crate::input3d::Output3DFormat::Auto,
            error: None,
            remote: None,
            remote_rv: None,
        }
    }

    /// 远程条目构造（URL Relay——docs/URL_RELAY.md 队列合并裁决）：
    /// 书签语义——页面 URL 即身份，元数据先入站（标题/时长），
    /// 直连解析延迟到播放/转换时（签名 URL 保质期以小时计，缓存无意义）
    pub fn new_remote(id: u64, entry: RemoteEntry, preset_id: String) -> Self {
        let mut j = Self::new(id, PathBuf::from(&entry.url), preset_id);
        // 时长元数据即 probe 真相——ffprobe 对远程无通路也不需要
        j.duration_us = entry.duration_secs * 1_000_000;
        j.remote = Some(entry);
        j
    }

    pub fn file_name(&self) -> String {
        if let Some(r) = &self.remote {
            return r.title.clone();
        }
        self.input.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.input.to_string_lossy().to_string())
    }

    pub fn is_demo(&self) -> bool {
        self.demo_secs.is_some()
    }

    /// 实际生效的 3D 格式（Auto → 检测结果 → 默认 SBS）
    /// 输入是否为 3D 片源（#4——显式格式或检测到；Flat2D/无检测=平面）
    pub fn input_is_3d(&self) -> bool {
        match self.input3d {
            Input3DFormat::Auto => self.detected3d.map(|d| !d.is_flat()).unwrap_or(false),
            Input3DFormat::Flat2D => false,
            _ => true,
        }
    }

    /// 显式/检测解析后的输入格式（不做 Sbs 兜底——#4 需要诚实区分平面）
    pub fn resolved_input3d(&self) -> Input3DFormat {
        match self.input3d {
            Input3DFormat::Auto => self.detected3d.unwrap_or(Input3DFormat::Flat2D),
            other => other,
        }
    }

    pub fn effective_input3d(&self) -> Input3DFormat {
        match self.input3d {
            Input3DFormat::Auto => self.detected3d.unwrap_or(Input3DFormat::Sbs),
            other => other,
        }
    }
}

/// 队列：纯逻辑，无 UI 依赖（可 headless 测试）
#[derive(Debug, Default)]
pub struct JobQueue {
    pub jobs: Vec<Job>,
    next_id: u64,
}

impl JobQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, input: PathBuf, preset_id: &str) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.jobs.push(Job::new(id, input, preset_id.to_string()));
        id
    }

    /// 远程条目入队——id 可外供（机上搜索入队路径预分配，
    /// 重定向到播放页时条目身份必须已确定）；None=自增
    pub fn add_remote(&mut self, entry: RemoteEntry, preset_id: &str, forced_id: Option<u64>) -> u64 {
        let id = forced_id.unwrap_or_else(|| {
            self.next_id += 1;
            self.next_id
        });
        if id > self.next_id {
            self.next_id = id;
        }
        self.jobs.push(Job::new_remote(id, entry, preset_id.to_string()));
        id
    }

    pub fn get(&self, id: u64) -> Option<&Job> {
        self.jobs.iter().find(|j| j.id == id)
    }

    pub fn get_mut(&mut self, id: u64) -> Option<&mut Job> {
        self.jobs.iter_mut().find(|j| j.id == id)
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let len_before = self.jobs.len();
        self.jobs.retain(|j| j.id != id || j.status == JobStatus::Running);
        self.jobs.len() != len_before
    }

    pub fn clear_finished(&mut self) {
        self.jobs.retain(|j| !matches!(j.status, JobStatus::Done | JobStatus::Failed | JobStatus::Cancelled));
    }

    /// 下一个待执行的任务
    pub fn next_queued(&self) -> Option<&Job> {
        self.jobs.iter().find(|j| j.status == JobStatus::Queued)
    }

    pub fn running(&self) -> Option<&Job> {
        self.jobs.iter().find(|j| j.status == JobStatus::Running)
    }

    pub fn active_count(&self) -> usize {
        self.jobs.iter().filter(|j| j.status.is_active()).count()
    }

    pub fn finished_count(&self) -> usize {
        self.jobs.iter().filter(|j| matches!(j.status, JobStatus::Done)).count()
    }
}

/// worker → UI 事件
#[derive(Debug, Clone)]
pub enum JobEvent {
    Progress { id: u64, progress: f32, out_time_us: u64, eta_secs: Option<u64> },
    Done { id: u64, output: PathBuf },
    Failed { id: u64, error: String },
    /// 用户取消的专用变体（v1.0.1 stringly-typed 根修）——取消不再伪装成
    /// "含特定字符串的失败"经 error 文本分类
    Cancelled { id: u64 },
    Log { id: u64, line: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_operations() {
        let mut q = JobQueue::new();
        let id1 = q.add(PathBuf::from("/a.mkv"), "psp");
        let id2 = q.add(PathBuf::from("/b.mkv"), "3ds-sbs");
        assert_eq!(q.jobs.len(), 2);
        assert_ne!(id1, id2);
        // 下一个排队的是第一个
        assert_eq!(q.next_queued().unwrap().id, id1);
        // 状态流转
        q.get_mut(id1).unwrap().status = JobStatus::Running;
        assert_eq!(q.running().unwrap().id, id1);
        assert_eq!(q.next_queued().unwrap().id, id2);
        q.get_mut(id1).unwrap().status = JobStatus::Done;
        assert_eq!(q.next_queued().unwrap().id, id2);
        assert_eq!(q.finished_count(), 1);
        // clear_finished
        q.clear_finished();
        assert_eq!(q.jobs.len(), 1);
        assert_eq!(q.jobs[0].id, id2);
        // remove
        assert!(q.remove(id2));
        assert!(q.jobs.is_empty());
        assert!(!q.remove(999));
    }

    #[test]
    fn running_job_cannot_be_removed() {
        let mut q = JobQueue::new();
        let id = q.add(PathBuf::from("/a.mkv"), "psp");
        q.get_mut(id).unwrap().status = JobStatus::Running;
        assert!(!q.remove(id));
        assert_eq!(q.jobs.len(), 1);
    }

    #[test]
    fn effective_input3d_resolution() {
        let mut job = Job::new(1, PathBuf::from("/x.mkv"), "3ds-sbs".into());
        // Auto 无检测 → 默认 SBS
        assert_eq!(job.effective_input3d(), Input3DFormat::Sbs);
        // Auto 有检测 → 检测结果
        job.detected3d = Some(Input3DFormat::SbsHalf);
        assert_eq!(job.effective_input3d(), Input3DFormat::SbsHalf);
        // 手动指定覆盖一切
        job.input3d = Input3DFormat::Ou;
        assert_eq!(job.effective_input3d(), Input3DFormat::Ou);
    }

}
