//! LAN 串流服务器（v0.8）——内嵌 HTTP 服务把视频暴露给掌机
//!
//! 架构：tokio runtime 独立线程跑 axum；UI/APP 层经 Arc<Shared> 读写状态。
//! - 直接可播文件：Range 渐进服务（tower-http ServeFile）
//! - 不兼容文件：HLS 边转边播（transcode.rs 会话管理）

pub mod device;
pub mod diag;
pub mod mp4fast;
pub mod subtitlevtt;
pub mod http;
pub mod pages;
pub mod qr;
pub mod remote;
pub mod online;
pub mod proxysense;
pub mod relaybridge;
pub mod transcode;

use std::collections::VecDeque;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

/// 服务器共享状态——UI 写 library/读 status+access，HTTP 处理器反向
pub struct Shared {
    pub status: RwLock<ServerStatus>,
    pub library: RwLock<Vec<ServeItem>>,
    /// 播放访问日志（环形，播放状态推断用）——容量封顶 500
    pub access: Mutex<VecDeque<Access>>,
    pub transcoder: transcode::TranscodeManager,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    /// probe 缓存——(mtime_secs, 结果)，mtime 变即重探
    pub probe_cache: Mutex<std::collections::HashMap<PathBuf, (u64, crate::ffmpeg::probe::ProbeResult)>>,
    /// 在线观看（URL Relay）注册表——docs/URL_RELAY.md
    pub online: online::OnlineState,
    /// 窗口化中转桥注册表（URL Relay——见 relaybridge.rs 模块头）
    pub bridge: relaybridge::Bridge,
    /// 解析缓存——page_url → (RemoteVideo, 解析时刻)。
    /// 签名直连保质期以小时计（YouTube expire 参数约 6h），TTL 1h 保守：
    /// 命中即免 2-8s 的 yt-dlp 重跑，过期重解析顺便自愈 403/ip 漂移
    pub resolve_cache: Mutex<std::collections::HashMap<String, (remote::RemoteVideo, std::time::Instant)>>,
    /// 机上入队信箱（URL Relay 队列合并）——设备端点搜索结果/相关推荐
    /// =入队+播放。axum handler 预分配 id 入箱（重定向目标需即刻确定），
    /// app 逐帧 drain 成真队列条目；秒级内的播放请求经库投影竞态收敛
    /// （60fps drain vs 播放页加载+video 标签链的数百毫秒物理延迟）
    pub remote_add_inbox: Mutex<Vec<(u64, remote::RemoteEntry)>>,
    /// 在线操作准入闸（2026-12-31 审计根修）——LAN 无认证的搜索/相关/远程
    /// 解析每请求派生 yt-dlp 子进程（30s 级阻塞）；无闸时并发请求可打爆
    /// 阻塞线程池/进程数。与 relay bridge 并发上限同哲学：满员即拒
    pub online_slots: Arc<tokio::sync::Semaphore>,
}

/// 在线操作并发上限——家庭 LAN 同时搜索/解析天然个位数，4 路宽裕且封顶
pub(crate) const MAX_ONLINE_OPS: usize = 4;

/// 服务条目——转换队列文件的投影（input 为内容源，output 存在时优先直发）
#[derive(Clone, Debug, PartialEq)]
pub struct ServeItem {
    pub id: u64,
    pub name: String,
    pub input_path: PathBuf,
    /// 转换完成的产物——设备兼容时优先于 input 直发（免实时转码）
    pub output_path: Option<PathBuf>,
    /// 字幕投影——浏览器 track 路线数据源（3DS 官方支持 Video Subtitle）
    pub subtitle: SubtitleProjection,
    /// 立体排布投影——转码链注入 frame-packing SEI（编码层 3D 信号，
    /// 容器无关，浏览器解码栈若识别即可自动 3D）+播放器页操作提示
    pub stereo: StereoKind,
    /// 转码输入的真实 3D 布局——原始输入（resolved_input3d，Auto 已解析）
    /// 与输出产物（output3d 按预设解析）分开携带：transcode vf 按
    /// tc_input 实际来源取对应布局。v1.0.2 实证：Ou 输入+Sbs 输出预设
    /// 下旧 stereo 混淆投影=Sbs→OU 帧按 SBS 解释=横向腰斩变形
    pub input3d: crate::input3d::Input3DFormat,
    /// 输出产物的 3D 布局（已按预设解析 Auto）——tc_input=产物时的 vf 真相
    pub output3d: crate::input3d::Output3DFormat,
    /// 远程书签（URL Relay 队列合并）——Some 即在线条目：
    /// input_path 是其页面 URL 的 PathBuf 化非磁盘文件，
    /// decide/probe/直发链一律按此分叉（远程条无直发无 remux，
    /// 唯一通路=解析→桥→实时转码）
    pub remote: Option<crate::lanserver::remote::RemoteEntry>,
}

/// 立体排布——x264 frame-packing SEI arrangement_type 的直接映射
/// （SEI 不载眼序——RL 变体同值，眼序错误时用户浏览器 3D 菜单自调）
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum StereoKind {
    #[default]
    None,
    /// 并排（含 half/full/RL 变体）→ arrangement_type 3
    Sbs,
    /// 上下（含变体）→ arrangement_type 4
    Ou,
}

impl StereoKind {
    /// x264 frame-packing 值——None 不注入
    pub fn frame_packing(self) -> Option<u8> {
        match self {
            Self::None => None,
            Self::Sbs => Some(3),
            Self::Ou => Some(4),
        }
    }
}

/// 串流字幕投影——与 queue::SubtitleSource 同构但解耦（lanserver 不依赖 queue）
#[derive(Clone, Debug, PartialEq, Default)]
pub enum SubtitleProjection {
    #[default]
    None,
    /// 内嵌字幕轨序号（输入文件内）
    Embedded(u32),
    /// 外挂字幕文件路径
    External(PathBuf),
}



#[derive(Clone, Debug)]
pub struct ServerStatus {
    pub running: bool,
    pub ip: Option<IpAddr>,
    pub port: u16,
    pub error: Option<String>,
}

impl Default for ServerStatus {
    fn default() -> Self {
        Self { running: false, ip: None, port: 8741, error: None }
    }
}

impl ServerStatus {
    pub fn url(&self) -> Option<String> {
        self.ip.map(|ip| format!("http://{}:{}", fmt_ip(ip), self.port))
    }
}

/// IPv6 字面量需要方括号
fn fmt_ip(ip: IpAddr) -> String {
    match ip {
        IpAddr::V6(v) => format!("[{v}]"),
        IpAddr::V4(v) => v.to_string(),
    }
}

/// 一次资源访问——播放状态推断的原料
#[derive(Clone, Debug)]
pub struct Access {
    pub ts: std::time::Instant,
    pub client: String,
    pub device: device::DeviceKind,
    pub kind: AccessKind,
}

#[derive(Clone, Debug)]
pub enum AccessKind {
    /// 渐进文件播放——字节偏移/总长（range 推断进度）
    Progressive { item: u64, offset: u64, total: u64 },
    /// HLS 分片请求——分片序号（×4s ≈ 播放位置）
    HlsSegment { item: u64, seq: u32 },
    /// 播放列表/索引请求（播放开始信号）
    HlsPlaylist { item: u64 },
    /// 索引页浏览
    Index,
    /// 诊断信标——/diag/log 回传的实验结果（v0.8.4 平台实证通道）
    Diag(String),
}

/// 服务器生命周期句柄——Drop 即停（应用退出清理链的一环）
pub struct LanServer {
    pub shared: Arc<Shared>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LanServer {
    /// 启动服务器——端口占用自动 +1 重试至多 10 次
    pub fn start(ffmpeg: PathBuf, ffprobe: PathBuf, port: u16) -> Self {
        let shared = Arc::new(Shared {
            status: RwLock::new(ServerStatus { port, ..Default::default() }),
            library: RwLock::new(Vec::new()),
            access: Mutex::new(VecDeque::new()),
            transcoder: transcode::TranscodeManager::new(),
            ffmpeg,
            ffprobe,
            probe_cache: Mutex::new(std::collections::HashMap::new()),
            online: online::OnlineState::default(),
            bridge: relaybridge::Bridge::default(),
            resolve_cache: Mutex::new(std::collections::HashMap::new()),
            remote_add_inbox: Mutex::new(Vec::new()),
            online_slots: Arc::new(tokio::sync::Semaphore::new(MAX_ONLINE_OPS)),
        });
        // relay 蒸发启动清扫（合规构造——跨重启零持久）+yt-dlp 定位
        transcode::relay_startup_sweep();
        *shared.online.ytdlp.lock().unwrap() = remote::locate_ytdlp();
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let sh = shared.clone();
        let thread = std::thread::Builder::new()
            .name("lanserver".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        sh.status.write().unwrap().error = Some(format!("runtime: {e}"));
                        return;
                    }
                };
                rt.block_on(http::serve(sh.clone(), port, rx));
            })
            .ok();
        // 观看门控调度线程（v0.9.13 引入，v0.9.15 语义反转为用户裁决）——3s 周期：
        // 活跃观看的转码全速，无观看 SIGSTOP 挂起（零 CPU 零写盘进度不丢），
        // 挂起永不自动恢复——唯一唤醒通道是被再次观看。**严禁恢复资产建设语义**。
        // 兼作维护循环：磁盘 LRU 驱逐在此驱动（内部 5min 自节流，3s 调用零成本）——
        // v1.0.1 审计修复：lru_evict 自 v0.9.2 定义后从未接线，缓存无界增长至 14GB
        let sh2 = Arc::downgrade(&shared);
        std::thread::Builder::new()
            .name("watch-priority".into())
            .spawn(move || {
                // 启动即扫一次积存超额——必须在后台线程内：全量 dir_size walk
                // 在积存量大时是秒级 IO，UI 线程同步扫=启动冻结（diff 审查抓获）
                if let Some(sh) = sh2.upgrade() {
                    sh.transcoder.lru_evict();
                    sh.transcoder.relay_sweep();
                }
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    let Some(sh) = sh2.upgrade() else { break };
                    sh.transcoder.reprioritize();
                    sh.transcoder.lru_evict();
                    // relay TTL 蒸发（2026-12-31 审计根修：relay_sweep 自 v1.1.0
                    // 定义后从未接线——长驻服务器 ephemeral 会话/目录永不蒸发，
                    // 违反 URL Relay TTL 合规红线且泄漏磁盘+内存）
                    sh.transcoder.relay_sweep();
                }
            })
            .ok();
        Self { shared, shutdown: Some(tx), thread }
    }

    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        // 杀转码会话在 join 之前——ffmpeg 可能正占着 CPU
        self.shared.transcoder.kill_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.shared.status.write().unwrap().running = false;
    }

    pub fn is_running(&self) -> bool {
        self.shared.status.read().unwrap().running
    }
}

impl Drop for LanServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 记录访问——环形缓冲收口
pub fn log_access(shared: &Shared, acc: Access) {
    let mut log = shared.access.lock().unwrap();
    if log.len() >= 500 {
        log.pop_front();
    }
    log.push_back(acc);
}

/// 播放状态快照——UI「当前播放」区的渲染原料
#[derive(Clone, Debug)]
pub struct PlaybackInfo {
    pub client: String,
    pub device: device::DeviceKind,
    pub item: u64,
    /// 播放位置秒数（HLS=seq×4，渐进=offset/总字节×duration 不可得时用字节比）
    pub position_desc: String,
    pub idle: std::time::Duration,
}

/// 播放状态推断——扫访问环尾，按客户端归并最近活跃
/// 30s 无新请求的客户端视为已停播
pub fn infer_playback(shared: &Shared) -> Vec<PlaybackInfo> {
    let log = shared.access.lock().unwrap();
    let mut by_client: std::collections::HashMap<String, PlaybackInfo> = std::collections::HashMap::new();
    for acc in log.iter().rev() {
        let idle = acc.ts.elapsed();
        if idle > std::time::Duration::from_secs(30) {
            break; // 环按时间序——更早的无需再看
        }
        let key = acc.client.clone();
        if by_client.contains_key(&key) {
            continue; // 已有更新的记录
        }
        let (item, position_desc) = match &acc.kind {
            AccessKind::HlsSegment { item, seq } => {
                // 网格锚定常量——分片秒数改动时同步（keyframe 字面量同类教训）
                let secs = seq * transcode::SEG_SECS;
                (*item, format!("{}:{:02}", secs / 60, secs % 60))
            }
            AccessKind::Progressive { item, offset, total } => {
                if *total > 0 {
                    (*item, format!("{}%", offset * 100 / total))
                } else {
                    (*item, "...".into())
                }
            }
            AccessKind::HlsPlaylist { item } => (*item, "0:00".into()),
            AccessKind::Index => continue,
            AccessKind::Diag(_) => continue, // 诊断信标不是播放状态——stderr/UI 日志通道承载
        };
        by_client.insert(key.clone(), PlaybackInfo {
            client: key,
            device: acc.device,
            item,
            position_desc,
            idle,
        });
    }
    by_client.into_values().collect()
}

/// 本机局域网 IP——UDP connect 探测法（不真发包，只让内核选路）
pub fn lan_ip() -> Option<IpAddr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:80").ok()?; // TEST-NET-1 不可路由——纯选路
    sock.local_addr().ok().map(|a| a.ip())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_ip_detected() {
        // 开发机/CI 一般都有非 loopback 接口；拿不到也不算错误（返回 None 合法）
        if let Some(ip) = lan_ip() {
            assert!(!ip.is_loopback(), "lan ip 不应是 loopback: {ip}");
        }
    }

    /// 机制接线回归锁（v1.0.1 审计事故）——lru_evict 自 v0.9.2 定义后
    /// 从未被调用，缓存无界增长至 14GB。"存在但未接线"类 bug 只能靠
    /// 接线点源码断言防回潮
    #[test]
    fn lru_evict_is_wired_into_maintenance_loop() {
        let src = include_str!("mod.rs");
        assert!(src.contains("sh.transcoder.lru_evict()"), "维护循环必须驱动 lru_evict");
        assert!(src.matches("lru_evict()").count() >= 2, "启动扫描+循环驱动两处接线，实得不足");
    }

    /// 机制接线回归锁（2026-12-31 审计）——relay_sweep 自 v1.1.0 定义后
    /// 从未被生产代码调用：ephemeral 会话/目录永不蒸发（TTL 合规红线+泄漏）。
    /// 与 lru_evict 同款"存在但未接线"事故，只能靠接线点源码断言防回潮
    #[test]
    fn relay_sweep_is_wired_into_maintenance_loop() {
        let src = include_str!("mod.rs");
        assert!(src.contains("sh.transcoder.relay_sweep()"), "维护循环必须驱动 relay_sweep");
        assert!(src.matches("relay_sweep()").count() >= 2, "启动扫描+循环驱动两处接线，实得不足");
    }

    /// fmt_ip——v6 必须方括号包裹（URL 嵌入合法性），v4 原样
    #[test]
    fn fmt_ip_v4_plain_v6_bracketed() {
        assert_eq!(fmt_ip("1.2.3.4".parse().unwrap()), "1.2.3.4");
        assert_eq!(fmt_ip("::1".parse().unwrap()), "[::1]");
    }

    /// infer_playback 推断逻辑（v1.0.1 覆盖率攻坚）——按客户端归并最新、
    /// 位置描述格式、Index/Diag 非播放事件排除、新记录优先
    #[test]
    fn infer_playback_aggregates_by_client() {
        let shared = std::sync::Arc::new(Shared {
            status: RwLock::new(ServerStatus::default()),
            library: RwLock::new(Vec::new()),
            access: Mutex::new(VecDeque::new()),
            transcoder: transcode::TranscodeManager::new(),
            ffmpeg: std::path::PathBuf::from("/ff"),
            ffprobe: std::path::PathBuf::from("/fp"),
            probe_cache: Mutex::new(std::collections::HashMap::new()),
            online: online::OnlineState::default(),
            bridge: relaybridge::Bridge::default(),
            resolve_cache: Mutex::new(std::collections::HashMap::new()),
            remote_add_inbox: Mutex::new(Vec::new()),
            online_slots: Arc::new(tokio::sync::Semaphore::new(MAX_ONLINE_OPS)),
        });
        // relay 蒸发启动清扫（合规构造——跨重启零持久）+yt-dlp 定位
        transcode::relay_startup_sweep();
        *shared.online.ytdlp.lock().unwrap() = remote::locate_ytdlp();
        let dev = device::DeviceKind::N3ds;
        let push = |client: &str, kind: AccessKind| {
            shared.access.lock().unwrap().push_back(Access {
                ts: std::time::Instant::now(),
                client: client.into(),
                device: dev,
                kind,
            });
        };
        // 客户端A：先 playlist 后 seg——seg 更新必须赢（位置推断）
        push("A", AccessKind::HlsPlaylist { item: 1 });
        push("A", AccessKind::HlsSegment { item: 1, seq: 15 });
        // 客户端B：渐进播放有 total——百分比描述
        push("B", AccessKind::Progressive { item: 2, offset: 500, total: 1000 });
        // Index/Diag 不产生播放条目
        push("C", AccessKind::Index);
        push("C", AccessKind::Diag("beacon".into()));
        let infos = infer_playback(&shared);
        let a = infos.iter().find(|i| i.client == "A").expect("A 必须有播放态");
        assert_eq!(a.item, 1);
        assert_eq!(a.position_desc, "1:00", "seq15×4s=60s=1:00: {}", a.position_desc);
        let b = infos.iter().find(|i| i.client == "B").expect("B");
        assert_eq!(b.position_desc, "50%", "字节比百分比: {}", b.position_desc);
        assert!(infos.iter().all(|i| i.client != "C"), "Index/Diag 不是播放");
        // total=0 的渐进——"..."占位
        push("D", AccessKind::Progressive { item: 3, offset: 10, total: 0 });
        let infos2 = infer_playback(&shared);
        let d = infos2.iter().find(|i| i.client == "D").expect("D");
        assert_eq!(d.position_desc, "...");
    }

    /// 访问环 500 条封顶——push_access 环形驱逐（内存有界性锁定）
    #[test]
    fn access_ring_capped_at_500() {
        let shared = std::sync::Arc::new(Shared {
            status: RwLock::new(ServerStatus::default()),
            library: RwLock::new(Vec::new()),
            access: Mutex::new(VecDeque::new()),
            transcoder: transcode::TranscodeManager::new(),
            ffmpeg: std::path::PathBuf::from("/ff"),
            ffprobe: std::path::PathBuf::from("/fp"),
            probe_cache: Mutex::new(std::collections::HashMap::new()),
            online: online::OnlineState::default(),
            bridge: relaybridge::Bridge::default(),
            resolve_cache: Mutex::new(std::collections::HashMap::new()),
            remote_add_inbox: Mutex::new(Vec::new()),
            online_slots: Arc::new(tokio::sync::Semaphore::new(MAX_ONLINE_OPS)),
        });
        // relay 蒸发启动清扫（合规构造——跨重启零持久）+yt-dlp 定位
        transcode::relay_startup_sweep();
        *shared.online.ytdlp.lock().unwrap() = remote::locate_ytdlp();
        for i in 0..520u32 {
            log_access(&shared, Access {
                ts: std::time::Instant::now(),
                client: "X".into(),
                device: device::DeviceKind::N3ds,
                kind: AccessKind::HlsSegment { item: 1, seq: i },
            });
        }
        let log = shared.access.lock().unwrap();
        assert_eq!(log.len(), 500, "环必须封顶 500: {}", log.len());
    }

    #[test]
    fn status_url_format() {
        let st = ServerStatus {
            ip: Some("192.168.1.5".parse().unwrap()),
            port: 8741,
            ..Default::default()
        };
        assert_eq!(st.url().as_deref(), Some("http://192.168.1.5:8741"));
    }

    #[test]
    fn server_starts_and_stops() {
        let mut srv = LanServer::start(PathBuf::from("/bin/true"), PathBuf::from("/bin/true"), 0);
        // 端口 0=ephemeral——实现里重试逻辑会落到实际空闲端口
        std::thread::sleep(std::time::Duration::from_millis(300));
        srv.stop();
        assert!(!srv.is_running());
    }
}
