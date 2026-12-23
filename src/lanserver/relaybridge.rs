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
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// 上游窗口尺寸——googlevideo 实证上限内（§10：1MB 206 稳定/大窗 403）
const WINDOW: u64 = 1024 * 1024;
/// 单目标流量护栏——防异常上游/客户端把桥变黑洞（512MB 远超任何单片需求）
const MAX_RELAY_BYTES: u64 = 512 * 1024 * 1024;

/// 上游目标——一次解析的产物。headers 为解析后的键值对
/// （remote.rs 产出 ffmpeg 串格式，注册时拆回——单向管道不回流）
#[derive(Clone, Debug)]
pub struct UpstreamTarget {
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// 代理 URL（CONNECT/socks——ureq 形态）；None=直连
    pub proxy: Option<String>,
}

#[derive(Default)]
pub struct Bridge {
    targets: Mutex<HashMap<u64, Arc<UpstreamTarget>>>,
    next_key: AtomicU64,
}

impl Bridge {
    /// 注册上游目标返回键——键空间独立小整数十进位（URL 路径短，3DS 友好）。
    /// URL 幂等去重（v1.1.0 队列合并——播放列表每次重载都重注册：
    /// 解析缓存让签名 URL 稳定，同 URL+代理+头的目标恒等同，
    /// 不去重则注册表随 seek/重载无界膨胀）
    pub fn register(&self, t: UpstreamTarget) -> u64 {
        let mut map = self.targets.lock().unwrap();
        for (k, existing) in map.iter() {
            if existing.url == t.url && existing.proxy == t.proxy && existing.headers == t.headers {
                return *k;
            }
        }
        let key = self.next_key.fetch_add(1, Ordering::Relaxed) + 1;
        map.insert(key, Arc::new(t));
        key
    }

    pub fn unregister(&self, key: u64) {
        self.targets.lock().unwrap().remove(&key);
    }

    pub fn get(&self, key: u64) -> Option<Arc<UpstreamTarget>> {
        self.targets.lock().unwrap().get(&key).cloned()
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

/// Range 头解析——"bytes=123-" / "bytes=123-456" / None→(0,None)
/// 畸形按无 range 处理（容错优于拒绝——ffmpeg 不会发畸形，防御纵深）
pub fn parse_range(h: Option<&str>) -> (u64, Option<u64>) {
    let Some(h) = h else { return (0, None) };
    let Some(spec) = h.strip_prefix("bytes=") else { return (0, None) };
    let Some((a, b)) = spec.split_once('-') else { return (0, None) };
    let start = a.parse().unwrap_or(0);
    let end = if b.is_empty() { None } else { b.parse().ok() };
    (start, end)
}

/// 单次上游窗口拉取——返回 (状态码, 字节, 总长（content-range 解析）)
/// 网络/协议错误即 Err——调用方决定截断语义
pub(crate) fn fetch_window(
    target: &UpstreamTarget,
    start: u64,
    end: u64,
) -> Result<(u16, Vec<u8>, Option<u64>), String> {
    // 三态出口语义（与 yt-dlp 侧严格对齐——同出口是 ip= 绑定的命根）：
    // Some(url)=显式代理；Some("")=显式直连，必须 .proxy(None) 显式抹除——
    //   ureq Config::default() 自动读 env（实证源码 config.rs:1073），
    //   不抹则 B站恒直连纪律在 env 代理机器上无声失守；
    // None=自动——保留 env 回退（builder 默认值即 env 探测结果）
    let agent: ureq::Agent = match target.proxy.as_deref() {
        Some("") => ureq::Agent::config_builder().proxy(None).build().into(),
        Some(p) => {
            let proxy = ureq::Proxy::new(p).map_err(|e| format!("proxy parse: {e}"))?;
            ureq::Agent::config_builder().proxy(Some(proxy)).build().into()
        }
        None => ureq::Agent::config_builder().build().into(),
    };
    let mut req = agent.get(&target.url).header("Range", &format!("bytes={start}-{end}"));
    for (k, v) in &target.headers {
        req = req.header(k, v);
    }
    let mut resp = req.call().map_err(|e| format!("upstream: {e}"))?;
    let status = resp.status().as_u16();
    if status == 416 {
        return Ok((416, Vec::new(), None));
    }
    if !(200..300).contains(&status) {
        return Err(format!("upstream HTTP {status}"));
    }
    let total = resp.headers().get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.rsplit('/').next()?.parse::<u64>().ok());
    let mut body = Vec::with_capacity((end - start + 1) as usize);
    use std::io::Read;
    resp.body_mut().as_reader().read_to_end(&mut body).map_err(|e| format!("body: {e}"))?;
    Ok((status, body, total))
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
) {
    std::thread::spawn(move || {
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
            let bytes = if let Some(b) = pending_first.take() {
                b
            } else {
                let wend = (pos + WINDOW - 1).min(hard_end);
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
/// ffmpeg 的 range 诉求翻译成窗序列；无 range 即全流顺序推送
pub async fn relay_upstream(
    axum::extract::State(shared): axum::extract::State<Arc<super::Shared>>,
    axum::extract::Path(key): axum::extract::Path<u64>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let bridge = &shared.bridge;
    let Some(target) = bridge.get(key) else {
        return (axum::http::StatusCode::NOT_FOUND, "no such upstream").into_response();
    };
    let range_hdr = headers.get(axum::http::header::RANGE).and_then(|v| v.to_str().ok());
    let (start, end) = parse_range(range_hdr);

    // 首窗同步拉取——响应头（总长/状态）必须先于 Body 确定，
    // 且零浪费（窗字节直接复用为流首段）。阻塞段出 tokio 工作线程
    let first_end = (start + WINDOW - 1).min(end.unwrap_or(u64::MAX));
    let target_c = target.clone();
    let first = tokio::task::spawn_blocking(move || fetch_window(&target_c, start, first_end)).await;
    let (status_up, first_bytes, total) = match first {
        Ok(Ok(x)) => x,
        Ok(Err(e)) => return (axum::http::StatusCode::BAD_GATEWAY, format!("upstream: {e}")).into_response(),
        Err(e) => return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, format!("join: {e}")).into_response(),
    };
    if status_up == 416 {
        return axum::http::Response::builder()
            .status(416)
            .body(axum::body::Body::empty())
            .unwrap();
    }

    // 响应尺寸决算——total 缺省（上游不报）退化流式无长（seek 能力丧失
    // 但主序播放无碍；实证两站 CDN 都报 content-range 全长）
    let req_end = end.unwrap_or_else(|| total.map(|t| t.saturating_sub(1)).unwrap_or(u64::MAX));
    let len = if req_end == u64::MAX { None } else { Some(req_end - start + 1) };

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(4);
    stream_windows(target, start, end, total, tx, first_bytes);
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    let body = axum::body::Body::from_stream(stream);

    let mut b = axum::http::Response::builder()
        .header("Accept-Ranges", "bytes")
        .header("Content-Type", "video/mp4");
    if range_hdr.is_some() {
        b = b.status(206);
        if let Some(t) = total {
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
        let wend = pos + WINDOW - 1;
        let (status, body, t) = fetch_window(target, pos, wend)?;
        if status == 416 || body.is_empty() {
            break;
        }
        if t.is_some() {
            total = t;
        }
        f.write_all(&body).map_err(|e| format!("write: {e}"))?;
        pos += body.len() as u64;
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
        assert_eq!(parse_range(None), (0, None));
        assert_eq!(parse_range(Some("bytes=0-")), (0, None));
        assert_eq!(parse_range(Some("bytes=1024-")), (1024, None));
        assert_eq!(parse_range(Some("bytes=0-1048575")), (0, Some(1048575)));
        assert_eq!(parse_range(Some("garbage")), (0, None));
        assert_eq!(parse_range(Some("bytes=abc-def")), (0, None));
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

    #[test]
    fn bridge_register_unregister() {
        let b = Bridge::default();
        let k = b.register(UpstreamTarget { url: "http://x".into(), headers: vec![], proxy: None });
        assert!(b.get(k).is_some());
        b.unregister(k);
        assert!(b.get(k).is_none());
    }
}
