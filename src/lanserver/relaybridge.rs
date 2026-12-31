//! 窗口化中转桥（URL Relay 核心——docs/URL_RELAY.md §4/§11.3）——
//! 远程直链的统一取流层。ffmpeg 只跟 localhost 桥讲话（裸 HTTP 无 TLS
//! 无代理无反爬头），桥对上游完成全部脏活：
//!
//! ① YouTube googlevideo：开放/大窗 range 必 403——桥把字节流切成 1MB
//!    闭窗逐段上游（实证窗口尺寸见 §10）
//! ② B站 CDN：无 Range 裸 GET 必 567+完整浏览器头必需——桥的上游请求
//!    恒带 range+yt-dlp 原样头部
//! ③ ffmpeg 静态 openssl 的 CA 搜索路径缺陷/零 HTTPS 代理支持——rustls
//!    自带 webpki 根+ureq CONNECT 代理，全部结构性消失
//! ④ 错误自愈：上游中途失败时桥**故意截断**响应体（承诺 Content-Length
//!    不足额交付）——ffmpeg `-reconnect` 家族把不完整 EOF 当可重试错误，
//!    自动携当前位置 Range 重连，桥无状态服务新窗口=断流自愈合
//!
//! 无状态纪律：桥不缓存任何字节/不记会话——每个请求独立翻译，重连即新生。
//! 注册表只存上游目标（URL+头+代理），键过期随 relay 会话蒸发。

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex};

/// 上游窗口尺寸——googlevideo 实证上限内（§10：1MB 206 稳定/大窗 403）
const WINDOW: u64 = 1024 * 1024;
/// 单目标流量护栏——防异常上游/客户端把桥变黑洞（512MB 远超任何单片需求）
const MAX_RELAY_BYTES: u64 = 512 * 1024 * 1024;
/// 桥并发上限——每路流持有工作线程与上游连接，恶意/失控客户端不得无限开流
const MAX_CONCURRENT_RELAY: usize = 16;
/// 桥目标注册表上限（2026-12-31 审计根修）——每次远程解析/重载注册目标，
/// 无上限则长期运行/批量入队下含签名 URL 的表项无限增长；满额驱逐最久未用
const MAX_BRIDGE_TARGETS: usize = 512;
/// 目标空闲过期——超过此时间未被 /relay/up 访问视为陈旧，容量满时优先驱逐
const BRIDGE_TARGET_IDLE: std::time::Duration = std::time::Duration::from_secs(3600);

/// 上游目标——一次解析的产物。headers 为解析后的键值对
/// （remote.rs 产出 ffmpeg 串格式，注册时拆回——单向管道不回流）
#[derive(Clone, Debug)]
pub struct UpstreamTarget {
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// 代理 URL（CONNECT/socks——ureq 形态）；None=直连
    pub proxy: Option<String>,
}

/// 窗口化中转桥注册表。
///
/// key 必须是不可猜测的随机能力令牌：`/relay/up/{key}` 挂在 LAN 服务上，
/// 递增数字可被本机/局域网其他客户端枚举，从而借 RetroVid 的代理与上游
/// headers 取流。16 字节随机 hex 同时保持幂等注册。
struct TargetEntry {
    target: Arc<UpstreamTarget>,
    last_used: std::time::Instant,
}

pub struct Bridge {
    targets: Mutex<HashMap<String, TargetEntry>>,
    slots: Arc<tokio::sync::Semaphore>,
}

impl Default for Bridge {
    fn default() -> Self {
        Self {
            targets: Mutex::new(HashMap::new()),
            slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_RELAY)),
        }
    }
}

impl Bridge {
    /// 注册上游目标返回不可猜测 key——URL 幂等去重（v1.1.0 队列合并——
    /// 播放列表每次重载都重注册：解析缓存让签名 URL 稳定，同 URL+代理+头
    /// 的目标恒等同，不去重则注册表随 seek/重载无界膨胀）
    pub fn register(&self, t: UpstreamTarget) -> String {
        let mut map = self.targets.lock().unwrap();
        let now = std::time::Instant::now();
        for (k, existing) in map.iter_mut() {
            if existing.target.url == t.url
                && existing.target.proxy == t.proxy
                && existing.target.headers == t.headers
            {
                existing.last_used = now;
                return k.clone();
            }
        }
        if map.len() >= MAX_BRIDGE_TARGETS {
            map.retain(|_, e| now.duration_since(e.last_used) < BRIDGE_TARGET_IDLE);
            while map.len() >= MAX_BRIDGE_TARGETS {
                let Some(oldest_key) = map
                    .iter()
                    .min_by_key(|(_, e)| e.last_used)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                map.remove(&oldest_key);
            }
        }
        let target = Arc::new(t);
        loop {
            let mut raw = [0u8; 16];
            getrandom::fill(&mut raw).expect("OS randomness unavailable for relay bridge key");
            let key: String = raw.iter().map(|b| format!("{b:02x}")).collect();
            if !map.contains_key(&key) {
                map.insert(key.clone(), TargetEntry { target, last_used: now });
                return key;
            }
        }
    }

    pub fn unregister(&self, key: &str) {
        self.targets.lock().unwrap().remove(key);
    }

    pub fn get(&self, key: &str) -> Option<Arc<UpstreamTarget>> {
        let mut map = self.targets.lock().unwrap();
        let entry = map.get_mut(key)?;
        entry.last_used = std::time::Instant::now();
        Some(entry.target.clone())
    }

    /// 获取一个桥并发槽位——满员即拒绝而非排队（拒绝无状态可重试）
    pub fn try_acquire_slot(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        self.slots.clone().try_acquire_owned().ok()
    }
}

/// ffmpeg `-headers` 串（"K: v\r\n"×N）拆回键值对——桥注册的输入整形
pub fn parse_ffmpeg_headers(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in s.split("\r\n") {
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(": ") {
            // Range 注入是 ffmpeg 侧补丁——桥自己管理 range，剔除防重复
            if k.eq_ignore_ascii_case("range") {
                continue;
            }
            out.push((k.to_string(), v.to_string()));
        }
    }
    out
}

/// 客户端 Range 语义——后缀范围 `bytes=-N` 需要先探测上游总长才能求起点
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    Full,
    From { start: u64, end: Option<u64> },
    Suffix(u64),
}

/// Range 头解析——"bytes=123-" / "bytes=123-456" / "bytes=-N" / None→Full
/// 畸形按无 range 处理（容错优于拒绝——ffmpeg 不会发畸形，防御纵深）
pub fn parse_range(h: Option<&str>) -> ByteRange {
    let Some(h) = h else { return ByteRange::Full };
    let t = h.trim();
    let Some(spec) = t.strip_prefix("bytes=") else { return ByteRange::Full };
    let spec = spec.trim();
    if spec.contains(',') {
        return ByteRange::Full;
    }
    let Some((a, b)) = spec.split_once('-') else { return ByteRange::Full };
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        return match b.parse::<u64>() {
            Ok(n) if n > 0 => ByteRange::Suffix(n),
            _ => ByteRange::Full,
        };
    }
    let Ok(start) = a.parse::<u64>() else { return ByteRange::Full };
    let end = if b.is_empty() {
        None
    } else {
        match b.parse::<u64>() {
            Ok(e) if e >= start => Some(e),
            _ => return ByteRange::Full,
        }
    };
    ByteRange::From { start, end }
}

fn parse_content_range_total(value: &str) -> Option<u64> {
    let (_, total) = value.trim().rsplit_once('/')?;
    let total = total.trim();
    if total == "*" {
        None
    } else {
        total.parse::<u64>().ok()
    }
}

/// 严格解析 `bytes <start>-<end>/<total|*>` 的 start——206 必须与请求起点一致
fn parse_content_range_start(value: &str) -> Option<u64> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let (start, end) = (start.trim(), end.trim());
    if start.is_empty()
        || end.is_empty()
        || !start.chars().all(|c| c.is_ascii_digit())
        || !end.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let total = total.trim();
    if total != "*" && (total.is_empty() || !total.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let _end: u64 = end.parse().ok()?;
    start.parse::<u64>().ok()
}

/// 上游 HTTP 超时参数（2026-12-31 审计根修）——ureq 默认无超时：无响应/
/// 停滞上游会把桥/下载工作线程永久钉死（取消不响应、转换 worker 永久
/// 卡死、relay 槽位永不释放）。单窗口 1MB 上限内给足时间但不许无限拖
#[derive(Clone, Copy)]
struct FetchTimeouts {
    connect: std::time::Duration,
    recv_response: std::time::Duration,
    per_read: std::time::Duration,
    total: std::time::Duration,
}

const FETCH_TIMEOUTS: FetchTimeouts = FetchTimeouts {
    connect: std::time::Duration::from_secs(15),
    recv_response: std::time::Duration::from_secs(20),
    per_read: std::time::Duration::from_secs(15),
    total: std::time::Duration::from_secs(60),
};

/// 有界读取——最多消费 max 字节；超出部分留给调用方判错/丢弃连接
fn read_limited(reader: &mut impl Read, max: usize) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::with_capacity(max.min(64 * 1024));
    let mut buf = [0u8; 16 * 1024];
    while out.len() < max {
        let want = (max - out.len()).min(buf.len());
        let n = reader.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// 单次上游窗口拉取——返回 (状态码, 字节, 总长（content-range 解析）)
/// 网络/协议错误即 Err——调用方决定截断语义。
///
/// 安全/正确性不变量：
/// - 206 必须带匹配请求 start 的 Content-Range，否则拒绝（错位数据会毁掉流）；
/// - 200 仅在 start=0 且实体能装进单窗时可信；start>0 或超单窗说明上游忽略
///   Range，继续按窗口流会重复/错位，必须 fail closed；
/// - 读取量有界（单窗），恶意/异常超大响应不会把桥内存打爆。
pub(crate) fn fetch_window(
    target: &UpstreamTarget,
    start: u64,
    end: u64,
) -> Result<(u16, Vec<u8>, Option<u64>), String> {
    fetch_window_with(target, start, end, FETCH_TIMEOUTS)
}

fn fetch_window_with(
    target: &UpstreamTarget,
    start: u64,
    end: u64,
    timeouts: FetchTimeouts,
) -> Result<(u16, Vec<u8>, Option<u64>), String> {
    // 三态出口语义（与 yt-dlp 侧严格对齐——同出口是 ip= 绑定的命根）：
    // Some(url)=显式代理；Some("")=显式直连，必须 .proxy(None) 显式抹除——
    //   ureq Config::default() 自动读 env（实证源码 config.rs:1073），
    //   不抹则 B站恒直连纪律在 env 代理机器上无声失守；
    // None=自动——保留 env 回退（builder 默认值即 env 探测结果）
    let config = || {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(timeouts.connect))
            .timeout_recv_response(Some(timeouts.recv_response))
            .timeout_per_read(Some(timeouts.per_read))
            .timeout_global(Some(timeouts.total))
    };
    let agent: ureq::Agent = match target.proxy.as_deref() {
        Some("") => config().proxy(None).build().into(),
        Some(p) => {
            let proxy = ureq::Proxy::new(p).map_err(|e| format!("proxy parse: {e}"))?;
            config().proxy(Some(proxy)).build().into()
        }
        None => config().build().into(),
    };
    let mut req = agent.get(&target.url).header("Range", &format!("bytes={start}-{end}"))
        .header("Accept-Encoding", "identity");
    for (k, v) in &target.headers {
        req = req.header(k, v);
    }
    let mut resp = req.call().map_err(|e| format!("upstream: {e}"))?;
    let status = resp.status().as_u16();
    let cr = resp.headers().get("content-range")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let total = cr.as_deref().and_then(parse_content_range_total);
    if status == 416 {
        return Ok((416, Vec::new(), total));
    }
    if !(200..300).contains(&status) {
        return Err(format!("upstream HTTP {status}"));
    }
    let want = end.saturating_sub(start).saturating_add(1).clamp(1, WINDOW) as usize;
    let content_length = resp.headers().get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let mut reader = resp.body_mut().as_reader();
    match status {
        206 => {
            if parse_content_range_start(cr.as_deref().unwrap_or("")) != Some(start) {
                return Err("upstream range mismatch".into());
            }
            let body = read_limited(&mut reader, want).map_err(|e| format!("body: {e}"))?;
            Ok((status, body, total))
        }
        200 => {
            if start > 0 {
                return Err("upstream ignored Range".into());
            }
            // 200 响应只在整个实体能装进单个窗口时可用；否则 Range 被忽略，
            // 后续窗口会从 0 重新读=重复/错位流，必须 fail closed。
            let body = read_limited(&mut reader, want.saturating_add(1))
                .map_err(|e| format!("body: {e}"))?;
            if body.len() > want {
                return Err("upstream ignored Range".into());
            }
            let effective_total = total.or(content_length).unwrap_or(body.len() as u64);
            Ok((status, body, Some(effective_total)))
        }
        _ => {
            if start > 0 {
                return Err(format!("upstream unsupported status {status}"));
            }
            let body = read_limited(&mut reader, want.saturating_add(1))
                .map_err(|e| format!("body: {e}"))?;
            let body = if body.len() > want { body[..want].to_vec() } else { body };
            Ok((status, body, total.or(content_length)))
        }
    }
}

struct OpenWindow {
    status: u16,
    start: u64,
    end: Option<u64>,
    total: Option<u64>,
    bytes: Vec<u8>,
}

/// 打开首个窗口——含后缀 Range 的总长探测与端界钳制（与 Android 桥同语义）
fn open_first_window(target: &UpstreamTarget, range: ByteRange) -> Result<OpenWindow, String> {
    let mut start = match range {
        ByteRange::From { start, .. } => start,
        ByteRange::Full | ByteRange::Suffix(_) => 0,
    };
    let mut range_end = match range {
        ByteRange::From { end, .. } => end,
        ByteRange::Full | ByteRange::Suffix(_) => None,
    };
    let mut known_total = None;
    if let ByteRange::Suffix(n) = range {
        // 后缀范围无法凭空求起点：最小探测首字节拿 Content-Range 总长
        let probe = fetch_window(target, 0, 0)?;
        if probe.0 == 416 {
            return Ok(OpenWindow { status: 416, start: 0, end: None, total: probe.2, bytes: Vec::new() });
        }
        if !(200..300).contains(&probe.0) {
            return Err(format!("upstream HTTP {}", probe.0));
        }
        let Some(total) = probe.2 else {
            return Err("suffix range requires known total".into());
        };
        if total == 0 {
            return Ok(OpenWindow { status: 416, start: 0, end: None, total: Some(0), bytes: Vec::new() });
        }
        known_total = Some(total);
        start = total.saturating_sub(n);
        range_end = Some(total - 1);
    }
    let win_end = start.saturating_add(WINDOW - 1);
    let capped_end = range_end.map(|e| win_end.min(e)).unwrap_or(win_end);
    let (status, mut bytes, total) = fetch_window(target, start, capped_end)?;
    if status == 416 {
        return Ok(OpenWindow {
            status: 416,
            start,
            end: range_end,
            total: total.or(known_total),
            bytes: Vec::new(),
        });
    }
    let total = total.or(known_total);
    if let Some(t) = total
        && start >= t
    {
        return Ok(OpenWindow { status: 416, start, end: range_end, total: Some(t), bytes: Vec::new() });
    }
    let req_end = match (range_end, total) {
        (Some(e), Some(t)) => Some(e.min(t.saturating_sub(1))),
        (None, Some(t)) => Some(t.saturating_sub(1)),
        (Some(e), None) => Some(e),
        (None, None) => None,
    };
    if let Some(e) = req_end {
        let allowed = e.saturating_sub(start).saturating_add(1);
        if allowed < bytes.len() as u64 {
            bytes.truncate(allowed as usize);
        }
    }
    Ok(OpenWindow { status, start, end: req_end, total, bytes })
}

/// 桥响应体工作线程——窗口序列逐段上游，字节推 mpsc。
/// 承诺长度未达成即上游失败——故意截断触发 ffmpeg 重连（模块头注释④）
fn stream_windows(
    target: Arc<UpstreamTarget>,
    start: u64,
    end: Option<u64>,
    total: Option<u64>,
    tx: tokio::sync::mpsc::Sender<Result<bytes::Bytes, std::io::Error>>,
    // 首窗已同步拉取（处理器为定响应头必先取）——字节随线程首发，
    // pos 单记账：首窗 advance 自然推进，零重复请求且顺序天然正确
    first_bytes: Vec<u8>,
    // RAII 并发槽位：随线程存活，流结束/客户端断开即释放
    slot: tokio::sync::OwnedSemaphorePermit,
) {
    std::thread::spawn(move || {
        let _slot = slot;
        let mut pos = start;
        // 窗口上界钳制三源取严：客户端 range 尾/上游全长/硬护栏——
        // 末窗越界会被对抗性上游当大窗 403（mock 实证抓获）
        let hard_end = end.unwrap_or(u64::MAX)
            .min(total.map(|t| t.saturating_sub(1)).unwrap_or(u64::MAX));
        let mut pending_first = if first_bytes.is_empty() { None } else { Some(first_bytes) };
        let mut sent: u64 = 0;
        loop {
            if pos > hard_end || sent >= MAX_RELAY_BYTES {
                break;
            }
            let mut bytes = if let Some(b) = pending_first.take() {
                b
            } else {
                let wend = pos.saturating_add(WINDOW - 1).min(hard_end);
                match fetch_window(&target, pos, wend) {
                    Ok((416, _, _)) => break, // 上游尽头——干净收尾
                    Ok((_, b, _t)) => b,
                    Err(e) => {
                        super::transcode::slog(&format!("bridge upstream fail pos={pos}: {e}"));
                        break; // 截断——ffmpeg 重连自愈
                    }
                }
            };
            if bytes.is_empty() {
                break;
            }
            let remaining = MAX_RELAY_BYTES.saturating_sub(sent);
            if bytes.len() as u64 > remaining {
                bytes.truncate(remaining as usize);
            }
            if bytes.is_empty() {
                break;
            }
            let advance = bytes.len() as u64;
            sent += advance;
            if tx.blocking_send(Ok(bytes::Bytes::from(bytes))).is_err() {
                return; // 客户端（ffmpeg）断走——桥即弃疗，零清理负担
            }
            pos += advance;
            // 短读=上游 EOF 信号（末段不足窗）
            if advance < WINDOW && end.is_none() {
                break;
            }
        }
    });
}

/// axum 处理器——GET /relay/up/{key}
/// ffmpeg 的 range 诉求翻译成窗序列；无 range 即全流顺序推送。
/// 该端点只服务本机 ffmpeg（127.0.0.1）；LAN 侧连接一律拒绝，key 亦为随机令牌。
pub async fn relay_upstream(
    axum::extract::State(shared): axum::extract::State<Arc<super::Shared>>,
    axum::extract::Path(key): axum::extract::Path<String>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if !peer.ip().is_loopback() {
        return (axum::http::StatusCode::FORBIDDEN, "loopback only").into_response();
    }
    if key.len() != 32 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return (axum::http::StatusCode::NOT_FOUND, "no such upstream").into_response();
    }
    let bridge = &shared.bridge;
    let Some(target) = bridge.get(&key) else {
        return (axum::http::StatusCode::NOT_FOUND, "no such upstream").into_response();
    };
    let Some(slot) = bridge.try_acquire_slot() else {
        return (axum::http::StatusCode::SERVICE_UNAVAILABLE, "relay busy").into_response();
    };
    let range_hdr = headers.get(axum::http::header::RANGE).and_then(|v| v.to_str().ok());
    let range = parse_range(range_hdr);

    // 首窗同步拉取——响应头（总长/状态）必须先于 Body 确定，
    // 且零浪费（窗字节直接复用为流首段）。阻塞段出 tokio 工作线程
    let target_c = target.clone();
    let first = tokio::task::spawn_blocking(move || open_first_window(&target_c, range)).await;
    let opened = match first {
        Ok(Ok(x)) => x,
        Ok(Err(e)) => return (axum::http::StatusCode::BAD_GATEWAY, format!("upstream: {e}")).into_response(),
        Err(e) => return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, format!("join: {e}")).into_response(),
    };
    if opened.status == 416 {
        let mut b = axum::http::Response::builder().status(416);
        if let Some(t) = opened.total {
            b = b.header("Content-Range", format!("bytes */{t}"));
        }
        return b.body(axum::body::Body::empty()).unwrap_or_else(|_| {
            axum::http::Response::new(axum::body::Body::empty())
        });
    }
    let start = opened.start;
    let req_end = opened.end.unwrap_or(u64::MAX);
    let len = if req_end == u64::MAX { None } else { Some(req_end - start + 1) };

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(4);
    stream_windows(target, start, opened.end, opened.total, tx, opened.bytes, slot);
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    let body = axum::body::Body::from_stream(stream);

    let mut b = axum::http::Response::builder()
        .header("Accept-Ranges", "bytes")
        .header("Content-Type", "video/mp4");
    if range_hdr.is_some() {
        b = b.status(206);
        if let Some(t) = opened.total {
            b = b.header("Content-Range", format!("bytes {start}-{req_end}/{t}"));
        }
    }
    if let Some(l) = len {
        b = b.header("Content-Length", l.to_string());
    }
    b.body(body).unwrap_or_else(|_| axum::http::Response::new(axum::body::Body::empty()))
}

/// 顺序窗口化下载（URL Relay 队列合并——远程转换worker专用）：
/// 与 stream_windows 同一份窗口化原语，消费形态=顺序落盘而非流式喂 ffmpeg。
/// 顺序消费无重组复杂度——逐窗追加，短读即 EOF。
/// cancel 轮询粒度=窗口（1MB——取消响应亚秒级）；
/// progress(已下载字节, 总量)——总量自首窗 content-range 得知后稳定。
/// 返回总字节数；MAX_RELAY_BYTES 封顶与串流同规（蒸发尺寸纪律）
pub fn download_to_file(
    target: &UpstreamTarget,
    dest: &std::path::Path,
    cancel: &std::sync::atomic::AtomicBool,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<u64, String> {
    use std::io::Write;
    let mut f = std::fs::File::create(dest).map_err(|e| format!("create: {e}"))?;
    let mut pos = 0u64;
    let mut total = None;
    loop {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        let wend = pos.saturating_add(WINDOW - 1);
        let (status, mut body, t) = fetch_window(target, pos, wend)?;
        if status == 416 || body.is_empty() {
            break;
        }
        if t.is_some() {
            total = t;
        }
        if let Some(tt) = total {
            let remain_in_file = tt.saturating_sub(pos);
            if body.len() as u64 > remain_in_file {
                body.truncate(remain_in_file as usize);
            }
        }
        if body.is_empty() {
            break;
        }
        let next = pos.saturating_add(body.len() as u64);
        if next > MAX_RELAY_BYTES {
            return Err("download exceeds relay size cap".into());
        }
        f.write_all(&body).map_err(|e| format!("write: {e}"))?;
        pos = next;
        progress(pos, total);
        if (body.len() as u64) < WINDOW {
            break; // 短读=EOF
        }
        if let Some(tt) = total
            && pos >= tt {
                break;
            }
        if pos >= MAX_RELAY_BYTES {
            return Err("download exceeds relay size cap".into());
        }
    }
    f.flush().map_err(|e| format!("flush: {e}"))?;
    Ok(pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_range_shapes() {
        assert_eq!(parse_range(None), ByteRange::Full);
        assert_eq!(parse_range(Some("bytes=0-")), ByteRange::From { start: 0, end: None });
        assert_eq!(parse_range(Some("bytes=1024-")), ByteRange::From { start: 1024, end: None });
        assert_eq!(parse_range(Some("bytes=0-1048575")), ByteRange::From { start: 0, end: Some(1048575) });
        assert_eq!(parse_range(Some("bytes=-100")), ByteRange::Suffix(100));
        assert_eq!(parse_range(Some("bytes=-0")), ByteRange::Full);
        assert_eq!(parse_range(Some("bytes=10-5")), ByteRange::Full);
        assert_eq!(parse_range(Some("bytes=0-10,20-30")), ByteRange::Full);
        assert_eq!(parse_range(Some("garbage")), ByteRange::Full);
        assert_eq!(parse_range(Some("bytes=abc-def")), ByteRange::Full);
    }

    #[test]
    fn content_range_parsing() {
        assert_eq!(parse_content_range_total("bytes 0-1048575/2621440"), Some(2621440));
        assert_eq!(parse_content_range_total("bytes 0-100/*"), None);
        assert_eq!(parse_content_range_start("bytes 1048576-2097151/2621440"), Some(1048576));
        assert_eq!(parse_content_range_start("bytes */2621440"), None);
        assert_eq!(parse_content_range_start("bytes 0-100/*"), Some(0));
        assert_eq!(parse_content_range_start("bytes 0-100/abc"), None);
        assert_eq!(parse_content_range_start("garbage"), None);
    }

    #[test]
    fn parse_ffmpeg_headers_roundtrip() {
        let v = parse_ffmpeg_headers("User-Agent: Mozilla/5.0\r\nReferer: https://x\r\nRange: bytes=0-\r\n");
        assert_eq!(v.len(), 2, "Range 必须剔除——桥自管理");
        assert_eq!(v[0].0, "User-Agent");
        assert_eq!(v[1].1, "https://x");
    }

    /// Range 应答 mock 服务器——content-range 总量头+短读 EOF 形态
    /// 返回 (端口, 内容全长, 句柄)
    fn mock_range_server(payload_size: usize) -> (u16, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            // 服务固定请求数上限——窗口数+少量冗余,超时自退防挂
            for _ in 0..64 {
                let Ok((mut s, _)) = listener.accept() else { break };
                use std::io::{Read, Write};
                let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut buf = [0u8; 4096];
                let n = match s.read(&mut buf) { Ok(n) => n, Err(_) => continue };
                let req = String::from_utf8_lossy(&buf[..n]);
                // Range 解析——mock 只认 bytes=A-B
                let (mut start, mut end) = (0usize, payload_size - 1);
                for line in req.lines() {
                    if let Some(r) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        let mut it = r.trim_end().split('-');
                        start = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                        end = it.next().and_then(|x| x.parse().ok()).unwrap_or(payload_size - 1);
                    }
                }
                if start >= payload_size {
                    let resp = "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n";
                    let _ = s.write_all(resp.as_bytes());
                    continue;
                }
                let end = end.min(payload_size - 1);
                let len = end - start + 1;
                let body = vec![b'x'; len];
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {len}\r\nContent-Range: bytes {start}-{end}/{payload_size}\r\n\r\n"
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&body);
            }
        });
        (port, h)
    }

    #[test]
    fn download_to_file_full_chain() {
        let size = (super::WINDOW as usize) + 12345; // 1.x 窗口——跨窗续传路径
        let (port, _h) = mock_range_server(size);
        let dest = std::env::temp_dir().join(format!("relaydl-{}", std::process::id()));
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let target = UpstreamTarget {
            url: format!("http://127.0.0.1:{port}/v"),
            headers: vec![],
            proxy: None,
        };
        let mut progress_calls = 0u32;
        let mut last_total = None;
        let n = download_to_file(&target, &dest, &cancel, |_done, total| {
            progress_calls += 1;
            last_total = total;
        }).unwrap();
        assert_eq!(n as usize, size, "全量下载字节数");
        assert_eq!(std::fs::metadata(&dest).unwrap().len() as usize, size);
        assert!(progress_calls >= 2, "跨窗进度多次回报");
        assert_eq!(last_total, Some(size as u64), "总量自首窗 content-range 得知");
        let _ = std::fs::remove_file(&dest);
    }

    #[test]
    fn download_to_file_cancel_path() {
        let (port, _h) = mock_range_server((super::WINDOW as usize) * 4);
        let dest = std::env::temp_dir().join(format!("relaydl-cancel-{}", std::process::id()));
        let cancel = std::sync::atomic::AtomicBool::new(true); // 预置取消——首窗即撤
        let target = UpstreamTarget { url: format!("http://127.0.0.1:{port}/v"), headers: vec![], proxy: None };
        let r = download_to_file(&target, &dest, &cancel, |_, _| {});
        assert_eq!(r.unwrap_err(), "cancelled");
        let _ = std::fs::remove_file(&dest);
    }

    #[test]
    fn download_to_file_upstream_failure() {
        // 无服务器端口——连接失败必须 Err 非 panic
        let dest = std::env::temp_dir().join(format!("relaydl-fail-{}", std::process::id()));
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let target = UpstreamTarget { url: "http://127.0.0.1:1/v".into(), headers: vec![], proxy: None };
        let r = download_to_file(&target, &dest, &cancel, |_, _| {});
        assert!(r.is_err());
        let _ = std::fs::remove_file(&dest);
    }

    /// 上游停滞必须有界失败（2026-12-31 审计根修）——ureq 默认无超时，
    /// accept 后永不回包的服务器曾让 fetch_window 永久阻塞
    #[test]
    fn fetch_window_times_out_on_stalled_upstream() {
        use std::io::Read as _;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        });
        let target = UpstreamTarget {
            url: format!("http://127.0.0.1:{port}/x"),
            headers: Vec::new(),
            proxy: Some(String::new()),
        };
        let short = FetchTimeouts {
            connect: std::time::Duration::from_millis(200),
            recv_response: std::time::Duration::from_millis(200),
            per_read: std::time::Duration::from_millis(200),
            total: std::time::Duration::from_millis(800),
        };
        let t0 = std::time::Instant::now();
        let r = fetch_window_with(&target, 0, 1023, short);
        assert!(r.is_err(), "停滞上游必须有界失败而非永久阻塞");
        assert!(t0.elapsed() < std::time::Duration::from_secs(2), "超时窗内必须返回: {:?}", t0.elapsed());
        let _ = h.join();
    }

    #[test]
    fn bridge_register_unregister() {
        let b = Bridge::default();
        let k = b.register(UpstreamTarget { url: "http://x".into(), headers: vec![], proxy: None });
        assert!(b.get(&k).is_some());
        b.unregister(&k);
        assert!(b.get(&k).is_none());
    }

    #[test]
    fn bridge_registry_is_bounded_at_capacity() {
        let b = Bridge::default();
        let mut last = String::new();
        for i in 0..(MAX_BRIDGE_TARGETS + 8) {
            last = b.register(UpstreamTarget {
                url: format!("https://upstream.example/{i}"),
                headers: Vec::new(),
                proxy: Some(String::new()),
            });
        }
        assert_eq!(b.targets.lock().unwrap().len(), MAX_BRIDGE_TARGETS, "注册表必须封顶");
        assert!(b.get(&last).is_some(), "最新目标必须仍在册");
    }

    #[test]
    fn bridge_keys_are_random_unguessable_and_idempotent() {
        let b = Bridge::default();
        let a = b.register(UpstreamTarget { url: "http://x".into(), headers: vec![], proxy: None });
        let same = b.register(UpstreamTarget { url: "http://x".into(), headers: vec![], proxy: None });
        let c = b.register(UpstreamTarget { url: "http://y".into(), headers: vec![], proxy: None });
        assert_eq!(a, same, "同目标幂等复用 key");
        assert_ne!(a, c);
        assert_eq!(a.len(), 32, "128-bit hex token");
        assert!(a.bytes().all(|x| x.is_ascii_hexdigit()));
        assert!(a.parse::<u64>().is_err(), "旧递增十进制 key 形状不得回归");
    }

    #[test]
    fn open_first_window_supports_suffix_range() {
        let size = (super::WINDOW as usize) + 500;
        let (port, _h) = mock_range_server(size);
        let target = UpstreamTarget { url: format!("http://127.0.0.1:{port}/v"), headers: vec![], proxy: None };
        let opened = open_first_window(&target, ByteRange::Suffix(100)).unwrap();
        assert_eq!(opened.status, 206);
        assert_eq!(opened.start, size as u64 - 100);
        assert_eq!(opened.end, Some(size as u64 - 1));
        assert_eq!(opened.total, Some(size as u64));
        assert_eq!(opened.bytes.len(), 100);
    }

    #[test]
    fn fetch_window_rejects_upstream_ignoring_range_and_accepts_small_full() {
        use std::io::Write;
        let spawn_full = |body: Vec<u8>| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for _ in 0..16 {
                    let Ok((mut s, _)) = listener.accept() else { break };
                    let mut buf = [0u8; 4096];
                    let _ = std::io::Read::read(&mut s, &mut buf);
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: video/mp4\r\n\r\n",
                        body.len()
                    );
                    let _ = s.write_all(head.as_bytes());
                    let _ = s.write_all(&body);
                }
            });
            port
        };
        let target = |port: u16| UpstreamTarget {
            url: format!("http://127.0.0.1:{port}/v"),
            headers: vec![],
            proxy: None,
        };
        let port = spawn_full(b"0123456789".to_vec());
        let t = target(port);
        let (status, body, total) = fetch_window(&t, 0, super::WINDOW - 1).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"0123456789");
        assert_eq!(total, Some(10));
        let err = fetch_window(&t, 100, 199).unwrap_err();
        assert!(err.contains("ignored Range"), "err={err}");
        let port2 = spawn_full(vec![b'y'; super::WINDOW as usize + 1]);
        let t2 = target(port2);
        let err2 = fetch_window(&t2, 0, super::WINDOW - 1).unwrap_err();
        assert!(err2.contains("ignored Range"), "err={err2}");
    }

    #[test]
    fn fetch_window_rejects_content_range_start_mismatch_and_parses_416_total() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = std::io::Read::read(&mut s, &mut buf);
                let _ = s.write_all(
                    b"HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\nContent-Range: bytes 10-13/100\r\n\r\nabcd",
                );
            }
        });
        let target = UpstreamTarget { url: format!("http://127.0.0.1:{port}/v"), headers: vec![], proxy: None };
        let err = fetch_window(&target, 0, 3).unwrap_err();
        assert!(err.contains("range mismatch"), "err={err}");

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = std::io::Read::read(&mut s, &mut buf);
                let _ = s.write_all(
                    b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nContent-Range: bytes */4096\r\n\r\n",
                );
            }
        });
        let target = UpstreamTarget { url: format!("http://127.0.0.1:{port}/v"), headers: vec![], proxy: None };
        let (status, body, total) = fetch_window(&target, 5000, 5000).unwrap();
        assert_eq!(status, 416);
        assert!(body.is_empty());
        assert_eq!(total, Some(4096));
    }
}
