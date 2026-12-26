//! 在线观看（URL Relay）——注册表/路由处理器/播放触发编排
//! 设计全录 docs/URL_RELAY.md。关键架构决策：
//! - 在线条目用 u64 高位 id 空间——/live/{id}/{dev}/ 全部既有服务设施
//!   （分片/livestat/jumpbar/seek_restart）零改动复用，输入类型无感知
//! - 解析在播放触发时进行（不预解析：URL ip 绑定+6h 过期），会话内缓存
//! - yt-dlp 是阻塞子进程——必须 spawn_blocking 出 tokio 工作线程

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering};

use super::remote::{self, RemoteEntry, RemoteVideo, Site};

/// 在线 id 基址——队列 id 是个位数递增，永不碰撞
pub const ONLINE_ID_BASE: u64 = 1 << 40;

/// 单条目——注册即得 id；解析结果是会话内缓存（跨播放重解析纪律：
/// 仅在解析失败/缺失时重解，不主动过期——6h 自然寿命覆盖单次观看）
pub struct OnlineEntry {
    pub id: u64,
    pub meta: RemoteEntry,
    pub resolved: Mutex<Option<RemoteVideo>>,
    /// 推送来源标记——AtomicBool：unpin 拔钉不删实体（同 URL 可能仍被
    /// 搜索/相关引用），列表渲染只认 pinned_order+此标记
    pub pinned: std::sync::atomic::AtomicBool,
}

/// 在线区状态——Shared 托管
pub struct OnlineState {
    next_id: AtomicU64,
    pub entries: Mutex<HashMap<u64, Arc<OnlineEntry>>>,
    /// 推送条目的 id 序——机上列表渲染顺序（推送序=用户心智序）
    pub pinned_order: Mutex<Vec<u64>>,
    /// 快捷搜索词（分站）——桌面预配，持久化在 settings 经此处镜像
    pub quick_terms: Mutex<HashMap<Site, Vec<String>>>,
    /// yt-dlp 路径——启动时定位，None=功能禁用（页面给安装引导）
    pub ytdlp: Mutex<Option<std::path::PathBuf>>,
    /// 分站代理配置镜像（YouTube/Bilibili 各一份）——proxysense 裁决的输入
    pub proxy_prefs: Mutex<super::proxysense::ProxyPrefs>,
}

impl Default for OnlineState {
    fn default() -> Self {
        Self {
            next_id: AtomicU64::new(ONLINE_ID_BASE),
            entries: Mutex::new(HashMap::new()),
            pinned_order: Mutex::new(Vec::new()),
            quick_terms: Mutex::new(HashMap::new()),
            ytdlp: Mutex::new(None),
            proxy_prefs: Mutex::new(super::proxysense::ProxyPrefs::default()),
        }
    }
}

impl OnlineState {
    /// 注册条目——幂等键是规范化 URL（同 URL 复用同 id：搜索点过的片
    /// 再推送不产生双子）
    pub fn register(&self, meta: RemoteEntry, pinned: bool) -> Arc<OnlineEntry> {
        // 幂等命中——先找后决，避免锁内嵌套（entries/pinned_order 双锁序固定）
        let hit = {
            let map = self.entries.lock().unwrap();
            map.values().find(|e| e.meta.url == meta.url && e.meta.site == meta.site).cloned()
        };
        if let Some(e) = hit {
            if pinned && !e.pinned.swap(true, Ordering::Relaxed) {
                self.pinned_order.lock().unwrap().push(e.id);
            }
            return e;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let e = Arc::new(OnlineEntry {
            id,
            meta,
            resolved: Mutex::new(None),
            pinned: std::sync::atomic::AtomicBool::new(pinned),
        });
        self.entries.lock().unwrap().insert(id, e.clone());
        if pinned {
            self.pinned_order.lock().unwrap().push(id);
        }
        e
    }

    pub fn get(&self, id: u64) -> Option<Arc<OnlineEntry>> {
        self.entries.lock().unwrap().get(&id).cloned()
    }

    /// 推送条目有序列表
    pub fn pinned_entries(&self) -> Vec<Arc<OnlineEntry>> {
        let order = self.pinned_order.lock().unwrap();
        let map = self.entries.lock().unwrap();
        order.iter().filter_map(|id| map.get(id).cloned()).collect()
    }

    /// 删除推送项——拔 pinned 标记+出 pinned_order；实体留注册表无妨
    /// （同 URL 可能仍被搜索/相关结果引用，且注册表本身即会话内缓存）
    pub fn unpin(&self, id: u64) {
        self.pinned_order.lock().unwrap().retain(|x| *x != id);
        if let Some(e) = self.entries.lock().unwrap().get(&id) {
            e.pinned.store(false, Ordering::Relaxed);
        }
    }

    /// yt-dlp 可用性
    pub fn ytdlp_path(&self) -> Option<std::path::PathBuf> {
        self.ytdlp.lock().unwrap().clone()
    }

    /// 快捷词（站内）
    pub fn terms_for(&self, site: Site) -> Vec<String> {
        self.quick_terms.lock().unwrap().get(&site).cloned().unwrap_or_default()
    }
}

/// 解析编排——播放触发时的按需解析（阻塞！调用方负责 spawn_blocking）。
/// 会话内命中直接复用；两站各自读取独立代理配置（YouTube/Bilibili）
pub fn resolve_for_play(state: &OnlineState, entry: &OnlineEntry) -> Result<RemoteVideo, remote::RemoteError> {
    {
        let cached = entry.resolved.lock().unwrap();
        if let Some(rv) = cached.as_ref() {
            return Ok(rv.clone());
        }
    }
    let Some(ytdlp) = state.ytdlp_path() else {
        return Err(remote::RemoteError::Network("yt-dlp missing".into()));
    };
    let prefs = state.proxy_prefs.lock().unwrap().clone();
    let proxy = crate::lanserver::proxysense::for_site(entry.meta.site, &prefs);
    let rv = remote::resolve(&ytdlp, &entry.meta.url, proxy.as_deref())?;
    *entry.resolved.lock().unwrap() = Some(rv.clone());
    Ok(rv)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry_fixture() -> RemoteEntry {
        RemoteEntry {
            site: Site::Bilibili,
            vid: "av1".into(),
            url: "https://www.bilibili.com/video/av1".into(),
            title: "t".into(),
            duration_secs: 60,
            uploader: "u".into(),
        }
    }

    #[test]
    fn resolve_for_play_cached_hit_no_network() {
        // 缓存命中直返——零 yt-dlp 零网络（v1.2.2 战役）
        let state = OnlineState::default();
        let reg = state.register(entry_fixture(), false);
        let rv = RemoteVideo {
            entry: entry_fixture(),
            video_url: "https://cdn.example.com/v.mp4".into(),
            audio_url: None,
            fps: 30.0,
            width: 1920,
            height: 1080,
            headers: String::new(),
        };
        *reg.resolved.lock().unwrap() = Some(rv.clone());
        let got = resolve_for_play(&state, &reg).unwrap();
        assert_eq!(got.video_url, rv.video_url, "缓存命中原样返回");
    }

    #[test]
    fn resolve_for_play_missing_ytdlp_err() {
        // yt-dlp 缺席——Network 错误形态（不 panic 不联网）
        let state = OnlineState::default();
        let reg = state.register(entry_fixture(), false);
        match resolve_for_play(&state, &reg) {
            Err(remote::RemoteError::Network(m)) => assert!(m.contains("yt-dlp"), "错误文案: {m}"),
            other => panic!("应 Network 错误: {other:?}"),
        }
    }

    #[test]
    fn register_idempotent_same_url() {
        // 幂等键——同 URL 复用同 id 不双子
        let state = OnlineState::default();
        let a = state.register(entry_fixture(), false);
        let b = state.register(entry_fixture(), false);
        assert_eq!(a.id, b.id, "同 URL 幂等");
    }

    #[test]
    fn unpin_keeps_entity_clears_flag() {
        let state = OnlineState::default();
        let e = state.register(entry_fixture(), true);
        assert!(e.pinned.load(Ordering::Relaxed));
        state.unpin(e.id);
        assert!(!e.pinned.load(Ordering::Relaxed), "拔钉清标记");
        assert!(state.entries.lock().unwrap().contains_key(&e.id), "实体保留");
    }
}
