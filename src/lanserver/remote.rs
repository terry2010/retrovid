//! 远程视频解析服务——yt-dlp 子进程编排（URL Relay 核心，docs/URL_RELAY.md）
//!
//! 纪律：
//! - 站点白名单制（youtube/bilibili host 严格匹配）——不是通用抓取器，合规边界
//! - yt-dlp 永远显式 `--proxy` 传参（覆盖 env 继承的歧义）——B站恒直连空串
//! - 解析结果不跨会话缓存（URL ip 绑定+过期——跨会话必重解析）
//! - 网络失败三分类人话化——stderr 原文永不直接上屏

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::procx::HideConsole;

/// 外部命令输出上限——yt-dlp 理论上由我们调用，但自装/被替换的二进制
/// 可能异常吐巨量输出，排空线程不得无界吃内存
const MAX_CMD_STDOUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_CMD_STDERR_BYTES: usize = 1024 * 1024;
/// 站内公开 API JSON 响应上限（与 Android KotlinResolver 对齐）
const MAX_JSON_BODY_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SUBTITLE_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// 站点枚举——白名单全集合
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Site {
    YouTube,
    Bilibili,
}

impl Site {
    pub fn key(self) -> &'static str {
        match self {
            Self::YouTube => "youtube",
            Self::Bilibili => "bilibili",
        }
    }
    /// 机上徽标字符——自制字符牌（商标纪律：不用官方 logo）
    pub fn badge(self) -> &'static str {
        match self {
            Self::YouTube => "Y",
            Self::Bilibili => "B",
        }
    }
    /// 徽标配色（红底/粉底）
    pub fn badge_color(self) -> &'static str {
        match self {
            Self::YouTube => "#c00",
            Self::Bilibili => "#f69",
        }
    }
}

/// URL 站点识别——host 严格匹配白名单（含短链域）
pub fn detect_site(url: &str) -> Option<Site> {
    let host = url_host(url)?;
    let h = host.as_str();
    if h == "youtube.com" || h.ends_with(".youtube.com") || h == "youtu.be" || h == "m.youtube.com" {
        return Some(Site::YouTube);
    }
    if h == "bilibili.com" || h.ends_with(".bilibili.com") || h == "b23.tv" {
        return Some(Site::Bilibili);
    }
    None
}

/// host 提取——无依赖手写（URL 结构子集足够：scheme://host[:port]/path）
fn url_host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|x| x.1)?;
    let auth = rest.split('/').next()?;
    // user@host 形式剥凭据段——凭据出现在 URL 里也不是我们的事
    let hostport = auth.rsplit('@').next()?;
    // v6 字面量 [::1]:80——方括号段整体当 host（白名单反正不会命中，形态正确即可）
    if hostport.starts_with('[') {
        return Some(hostport.trim_start_matches('[').split(']').next()?.to_ascii_lowercase());
    }
    Some(hostport.split(':').next()?.to_ascii_lowercase())
}

/// 列表条目（搜索结果/推送项/相关推荐共用形态）
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteEntry {
    pub site: Site,
    /// 站内 id（YouTube video id / bilibili avid 或 bvid 原文）
    pub vid: String,
    /// 规范化视频页 URL——解析/播放的输入
    pub url: String,
    pub title: String,
    pub duration_secs: u64,
    pub uploader: String,
}

impl RemoteEntry {
    /// 机上时长格式化 m:ss / h:mm:ss
    pub fn duration_fmt(&self) -> String {
        fmt_duration(self.duration_secs)
    }
}

pub fn fmt_duration(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

/// 播放解析结果——转码链直接消费
#[derive(Clone, Debug)]
pub struct RemoteVideo {
    pub entry: RemoteEntry,
    /// 视频流直链（YouTube=googlevideo 经桥 / B站=CDN 直连）
    pub video_url: String,
    /// 音频流直链——分离轨时 Some（双输入转码）；合并轨 None（单输入）
    pub audio_url: Option<String>,
    /// 源帧率——转码 fps 封顶判定需要（yt-dlp formats 元数据）；0=未知
    pub fps: f64,
    /// 源几何——预览管道 aspect 正确性需要（formats 元数据免费字段，
    /// 免 probe 二次网络往返）；0=未知（调用方回退默认画幅）
    pub width: i64,
    pub height: i64,
    /// ffmpeg `-headers` 格式（"K: v\r\n" 串）——实证：B站 CDN 无浏览器
    /// UA+Referer 必 403（2026-12 探针矩阵：bare/Lavf/noref 全 403，
    /// browser+ref 206）。yt-dlp format JSON 自带所需头，照抄即浏览器形态
    pub headers: String,
}

/// yt-dlp http_headers JSON → ffmpeg -headers 串。
/// 纪律：剔除 Accept-Encoding（媒体流禁 gzip）；键/值内 CR/LF 剥离
/// （防头注入——来源虽是我们捆绑的 yt-dlp 输出，纵深防御不嫌多）
fn ffmpeg_headers(v: &serde_json::Value) -> String {
    let mut out = String::new();
    if let Some(obj) = v.get("http_headers").and_then(|x| x.as_object()) {
        for (k, val) in obj {
            if k.eq_ignore_ascii_case("accept-encoding") {
                continue;
            }
            let Some(vs) = val.as_str() else { continue };
            let k2 = k.replace(['\r', '\n'], "");
            let v2 = vs.replace(['\r', '\n'], "");
            out.push_str(&format!("{k2}: {v2}\r\n"));
        }
    }
    out
}

/// 错误三分类——人话化映射的输入（stderr 原文不上屏纪律）
#[derive(Clone, Debug, PartialEq)]
pub enum RemoteError {
    /// 视频不存在/被删/私密
    Unavailable,
    /// 地区限制/年龄门/登录墙
    Restricted,
    /// YouTube 要求人机验证/确认不是机器人（非地区/年龄限制，Android 1.0.0.25 对齐）
    Verification,
    /// 网络失败/解析超时/解析器失效窗口期——含 yt-dlp 进程级失败兜底
    Network(String),
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => write!(f, "unavailable"),
            Self::Restricted => write!(f, "restricted"),
            Self::Verification => write!(f, "verification"),
            Self::Network(m) => write!(f, "network: {m}"),
        }
    }
}

/// stderr 文本→错误分类（yt-dlp 错误文案模式匹配——只分类不上屏）
fn classify_stderr(stderr: &str) -> RemoteError {
    let s = stderr.to_ascii_lowercase();
    if s.contains("video unavailable") || s.contains("private video") || s.contains("404")
        || s.contains("does not exist") || s.contains("has been removed") || s.contains("premieres")
    {
        return RemoteError::Unavailable;
    }
    // 人机验证（"Sign in to confirm you're not a bot"）不是地区/年龄限制——
    // Android 1.0.0.25 同类误报修复：必须先于通用 sign in/login 判定
    if s.contains("not a bot") || s.contains("confirm you're not a bot") || s.contains("confirm you’re not a bot") {
        return RemoteError::Verification;
    }
    if s.contains("sign in") || s.contains("age") || s.contains("login") || s.contains("region")
        || s.contains("not available in your country") || s.contains("member")
    {
        return RemoteError::Restricted;
    }
    // 截断防巨串——分类标签用，原文进日志通道
    let tail: String = stderr.lines().last().unwrap_or("").chars().take(160).collect();
    RemoteError::Network(tail)
}

/// 子进程输出+超时装甲——超时即杀（挂死防护纪律：网络子进程不可裸 wait）
fn run_timeout(cmd: &mut Command, timeout: std::time::Duration) -> Result<std::process::Output, String> {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("spawn: {e}"))?;
    // 双管道引流线程——装甲的另一半（实证：YouTube 解析 JSON 500KB+
    // 撑爆 64KB 管道缓冲，子进程写阻塞永不退出=假超时；B站小 JSON
    // 恰好逃生让此缺陷隐蔽存活）。wait_with_output 只在 exit 后 drain
    // 来不及——引流必须与等待并行。
    // 有界存储但持续排空：超限后丢弃剩余字节（子进程仍不会因 pipe 满阻塞），
    // 返回 truncated 标记由调用方拒收截断输出。
    fn drain(pipe: impl std::io::Read + Send + 'static, cap: usize) -> std::thread::JoinHandle<(Vec<u8>, bool)> {
        std::thread::spawn(move || {
            let mut p = pipe;
            let mut buf = Vec::new();
            let mut truncated = false;
            let mut chunk = [0u8; 8192];
            loop {
                match std::io::Read::read(&mut p, &mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let room = cap.saturating_sub(buf.len());
                        if room > 0 {
                            let take = room.min(n);
                            buf.extend_from_slice(&chunk[..take]);
                            if take < n {
                                truncated = true;
                            }
                        } else {
                            truncated = true;
                        }
                    }
                }
            }
            (buf, truncated)
        })
    }
    let out_h = child.stdout.take().map(|p| drain(p, MAX_CMD_STDOUT_BYTES));
    let err_h = child.stderr.take().map(|p| drain(p, MAX_CMD_STDERR_BYTES));
    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("timeout".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => break Err(format!("wait: {e}")),
        }
    };
    let status = status?;
    let (stdout, out_trunc) = out_h.and_then(|h| h.join().ok()).unwrap_or_default();
    let (stderr, err_trunc) = err_h.and_then(|h| h.join().ok()).unwrap_or_default();
    if out_trunc || err_trunc {
        return Err("process output exceeds limit".into());
    }
    Ok(std::process::Output { status, stdout, stderr })
}

/// RFC 3986 UTF-8 percent-encoding（查询参数原件——防 & 注入额外参数）
fn urlencoded(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// yt-dlp 通用调用——显式 proxy 覆盖 env 歧义（空串=直连语义也是显式的）
fn ytdlp_cmd(ytdlp: &Path, proxy: Option<&str>) -> Command {
    let mut c = Command::new(ytdlp);
    // 三态语义（实证：None 传空串=显式禁代理，会杀死 env 回退——
    // GFW 机器上系统代理关闭+env 代理生效的 TUN/clash 场景全灭）：
    // None=省略旗标，yt-dlp 原生 env 探测生效；Some("")=显式直连；
    // Some(url)=显式代理
    if let Some(p) = proxy {
        c.arg("--proxy").arg(p);
    }
    // 不读用户配置——用户自装 yt-dlp 的配置可能含奇诡参数破坏输出形态
    c.arg("--no-config");
    // 颜色/进度全灭——stderr 解析与体积卫生
    c.arg("--no-color").arg("--quiet");
    // Windows 控制台黑窗纪律（2026-12-31 审计根修）——yt-dlp 是控制台子系统
    // 二进制，GUI 进程 spawn 不带 CREATE_NO_WINDOW 会为每次搜索/解析/字幕
    // 弹可见黑窗（AGENTS Windows 真相 #6：一切 spawn 点必须 hide_console）
    c.hide_console();
    c
}

/// 解析播放直链——每次播放实时调用（不缓存：ip 绑定+6h 过期纪律）
/// proxy: YouTube 走代理配置，Bilibili 调用方传 None（恒直连）
pub fn resolve(ytdlp: &Path, url: &str, proxy: Option<&str>) -> Result<RemoteVideo, RemoteError> {
    let out = run_timeout(
        ytdlp_cmd(ytdlp, proxy).arg("-j").arg("--no-playlist").arg(url),
        std::time::Duration::from_secs(30),
    )
    .map_err(|e| RemoteError::Network(e))?;
    if !out.status.success() {
        return Err(classify_stderr(&String::from_utf8_lossy(&out.stderr)));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next().ok_or_else(|| RemoteError::Network("empty output".into()))?;
    let v: serde_json::Value = serde_json::from_str(line).map_err(|e| RemoteError::Network(format!("json: {e}")))?;
    parse_resolved(&v, url)
}

/// yt-dlp 全量 JSON→RemoteVideo——格式选择逻辑集中在此（纯函数可测）
fn parse_resolved(v: &serde_json::Value, page_url: &str) -> Result<RemoteVideo, RemoteError> {
    let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("untitled").to_string();
    let vid = v.get("id").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let duration = v.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0) as u64;
    let uploader = v.get("uploader").or_else(|| v.get("channel")).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let site = detect_site(page_url).unwrap_or(Site::Bilibili);

    let formats = v.get("formats").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    if formats.is_empty() {
        return Err(RemoteError::Unavailable);
    }
    #[derive(Clone)]
    struct Fmt {
        url: String,
        width: i64,
        height: i64,
        vcodec: String,
        acodec: String,
        fps: f64,
        abr: f64,
        tbr: f64,
        headers: String,
    }
    let mut vids: Vec<Fmt> = Vec::new();
    let mut auds: Vec<Fmt> = Vec::new();
    for f in &formats {
        let url = f.get("url").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if url.is_empty() {
            continue;
        }
        // HLS 清单格式整类排除（实证：jNQXAC9IVRw 240p 池内 m3u8_native
        // 与 https 并存，同高分同 avc 排序无区分随机选中——ffmpeg 收到
        // 播放列表文本报 invalid data；更深处：m3u8 内嵌分片 URL 是
        // googlevideo 直链，ffmpeg 会绕桥直连，窗口化架构结构性失效）
        let proto = f.get("protocol").and_then(|x| x.as_str()).unwrap_or("");
        if proto.starts_with("m3u8") || proto.contains("m3u8") {
            continue;
        }
        let vc = f.get("vcodec").and_then(|x| x.as_str()).unwrap_or("none");
        let ac = f.get("acodec").and_then(|x| x.as_str()).unwrap_or("none");
        let e = Fmt {
            url,
            width: f.get("width").and_then(|x| x.as_i64()).unwrap_or(0),
            height: f.get("height").and_then(|x| x.as_i64()).unwrap_or(0),
            vcodec: vc.to_string(),
            acodec: ac.to_string(),
            fps: f.get("fps").and_then(|x| x.as_f64()).unwrap_or(0.0),
            abr: f.get("abr").and_then(|x| x.as_f64()).unwrap_or(0.0),
            tbr: f.get("tbr").and_then(|x| x.as_f64()).unwrap_or(0.0),
            headers: ffmpeg_headers(f),
        };
        let has_v = vc != "none";
        let has_a = ac != "none";
        if has_v {
            vids.push(e);
        } else if has_a {
            auds.push(e);
        }
    }
    if vids.is_empty() {
        return Err(RemoteError::Unavailable);
    }
    // 视频选型：
    // - Bilibili（Android 1.0.0.24 对齐）：取最高分辨率 AVC（无则取最高分辨率任意编码），
    //   yt-dlp 直出 1080P AVC；旧逻辑≤480P 上限会把 B 站压成 480P（比旧 App 720P 更糊）
    // - YouTube：保持 ≤480p 最高档优先（贴近设备上限=转码最轻），无则最小超档；
    //   同档 avc 优先（兼容性）、hevc/av01 靠后——ffmpeg 重编码无所谓但解码省心。
    // 合并轨（含音）与纯视频同池——选中纯视频才补音频轨
    let pick_max = |pool: &[Fmt]| -> Option<Fmt> {
        pool.iter()
            .max_by(|a, b| {
                a.height.cmp(&b.height)
                    .then_with(|| a.tbr.partial_cmp(&b.tbr).unwrap_or(std::cmp::Ordering::Equal))
            })
            .cloned()
    };
    let chosen = if site == Site::Bilibili {
        let avc: Vec<Fmt> = vids.iter().filter(|v| v.vcodec.starts_with("avc")).cloned().collect();
        pick_max(&avc).or_else(|| pick_max(&vids)).ok_or(RemoteError::Unavailable)?
    } else {
        let avc_score = |c: &str| if c.starts_with("avc") { 0 } else { 1 };
        let height_score = |h: i64| if h <= 480 && h > 0 { 0 } else { 1 };
        vids.sort_by(|a, b| {
            height_score(a.height).cmp(&height_score(b.height))
                .then_with(|| {
                    if height_score(a.height) == 0 {
                        b.height.cmp(&a.height) // ≤480 池内越高越好
                    } else {
                        a.height.cmp(&b.height) // 超档池内越低越好
                    }
                })
                .then_with(|| avc_score(&a.vcodec).cmp(&avc_score(&b.vcodec)))
        });
        vids[0].clone()
    };
    let has_audio = chosen.acodec != "none";
    let audio_url = if has_audio {
        None
    } else {
        auds.sort_by(|a, b| b.abr.partial_cmp(&a.abr).unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.tbr.partial_cmp(&a.tbr).unwrap_or(std::cmp::Ordering::Equal)));
        auds.first().map(|a| a.url.clone())
    };
    let mut headers = if !chosen.headers.is_empty() {
        chosen.headers.clone()
    } else {
        auds.first().map(|a| a.headers.clone()).unwrap_or_default()
    };
    // B站 CDN 硬约束（2026-12 探针矩阵实证）：无 Range 的裸 GET 一律
    // HTTP 567 拒答，任意 range 形态（开/闭）即 206。ffmpeg 初始请求
    // 原生不发 Range——经 -headers 注入补足（本地抓包实证 verbatim 到达）。
    // 已知边角：reconnect 重连时 ffmpeg 自发 Range 与本注入并存（双 Range
    // 头行为未定义）——长流重连是小概率路径，初连覆盖主场景，见 URL_RELAY.md
    if site == Site::Bilibili && !headers.is_empty() {
        headers.push_str("Range: bytes=0-\r\n");
    }
    Ok(RemoteVideo {
        headers,
        entry: RemoteEntry {
            site,
            vid,
            url: page_url.to_string(),
            title,
            duration_secs: duration,
            uploader,
        },
        video_url: chosen.url,
        audio_url,
        fps: chosen.fps,
        width: chosen.width,
        height: chosen.height,
    })
}

/// 搜索——YouTube flat 富元数据直出；Bilibili flat 裸 id+并行富化
pub fn search(ytdlp: &Path, site: Site, query: &str, proxy: Option<&str>, limit: usize) -> Result<Vec<RemoteEntry>, RemoteError> {
    match site {
        Site::YouTube => search_youtube(ytdlp, query, proxy, limit),
        Site::Bilibili => search_bilibili(ytdlp, query, limit),
    }
}

fn flat_entries(ytdlp: &Path, expr: &str, proxy: Option<&str>) -> Result<Vec<serde_json::Value>, RemoteError> {
    let out = run_timeout(
        ytdlp_cmd(ytdlp, proxy).arg("--flat-playlist").arg("-j").arg(expr),
        std::time::Duration::from_secs(30),
    )
    .map_err(RemoteError::Network)?;
    if !out.status.success() {
        return Err(classify_stderr(&String::from_utf8_lossy(&out.stderr)));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
}

fn search_youtube(ytdlp: &Path, query: &str, proxy: Option<&str>, limit: usize) -> Result<Vec<RemoteEntry>, RemoteError> {
    let entries = flat_entries(ytdlp, &format!("ytsearch{limit}:{query}"), proxy)?;
    let mut out = Vec::new();
    for e in entries.into_iter().take(limit) {
        let id = e.get("id").and_then(|x| x.as_str()).unwrap_or("");
        if id.is_empty() {
            continue;
        }
        out.push(RemoteEntry {
            site: Site::YouTube,
            vid: id.to_string(),
            url: format!("https://www.youtube.com/watch?v={id}"),
            title: e.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            duration_secs: e.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0) as u64,
            uploader: e.get("channel").or_else(|| e.get("uploader")).and_then(|x| x.as_str()).unwrap_or("").to_string(),
        });
    }
    Ok(out)
}

/// B 站搜索——flat 裸 id + 并行富化（docs/URL_RELAY.md 决策：
/// 直连 wbi API 风控对抗是兔子洞，yt-dlp 链已验证；并行把串行 2.3s/条压到总量 ~3s）
fn search_bilibili(ytdlp: &Path, query: &str, limit: usize) -> Result<Vec<RemoteEntry>, RemoteError> {
    let entries = flat_entries(ytdlp, &format!("bilisearch{limit}:{query}"), None)?;
    let ids: Vec<String> = entries
        .iter()
        .filter_map(|e| e.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
        .take(limit)
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    // 并行富化——每线程一条全量解析，超时各自独立；失败条目静默丢弃
    // （部分成功优于全灭——搜索是浏览行为不是事务）
    let mut handles = Vec::new();
    let ytdlp = ytdlp.to_path_buf();
    for avid in ids {
        let ytdlp = ytdlp.clone();
        handles.push(std::thread::spawn(move || {
            let url = format!("https://www.bilibili.com/video/av{avid}");
            resolve_meta_only(&ytdlp, &url).ok()
        }));
    }
    let mut out = Vec::new();
    for h in handles {
        if let Ok(Some(entry)) = h.join() {
            out.push(entry);
        }
    }
    Ok(out)
}

/// 元数据专用解析（富化用）——与 resolve 同链但只取 entry 字段丢弃直链
fn resolve_meta_only(ytdlp: &Path, url: &str) -> Result<RemoteEntry, RemoteError> {
    resolve(ytdlp, url, None).map(|rv| rv.entry)
}

/// B 站相关推荐——API 直连无风控（实证：aid 直出 40 条富元数据）。
/// 唯一绕开 yt-dlp 的通道——接口简单稳定，Rust 原生实现省进程开销
pub fn bilibili_related(aid_or_bvid: &str) -> Result<Vec<RemoteEntry>, RemoteError> {
    let param = if aid_or_bvid.starts_with("BV") || aid_or_bvid.starts_with("bv") {
        format!("bvid={}", urlencoded(aid_or_bvid))
    } else {
        format!("aid={}", urlencoded(aid_or_bvid))
    };
    let url = format!("https://api.bilibili.com/x/web-interface/archive/related?{param}");
    // 超时装甲（2026-12-31 审计根修）——ureq 默认无超时：无响应上游会永久
    // 阻塞 spawn_blocking 线程/挂起相关推荐页。与 updatecheck 同款显式超时
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_connect(Some(std::time::Duration::from_secs(10)))
            .timeout_global(Some(std::time::Duration::from_secs(15)))
            .build(),
    );
    let mut resp = agent
        .get(&url)
        .header("User-Agent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36")
        .header("Referer", "https://www.bilibili.com")
        .call()
        .map_err(|e| RemoteError::Network(format!("related: {e}")))?;
    if resp.status() != 200 {
        return Err(RemoteError::Network(format!("related http {}", resp.status())));
    }
    let text = resp
        .body_mut()
        .with_config()
        .limit(MAX_JSON_BODY_BYTES)
        .read_to_string()
        .map_err(|e| RemoteError::Network(format!("related body: {e}")))?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| RemoteError::Network(format!("related json: {e}")))?;
    if v.get("code").and_then(|x| x.as_i64()) != Some(0) {
        return Err(RemoteError::Network("related api non-zero".into()));
    }
    let arr = v.get("data").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let mut out = Vec::new();
    for x in arr.into_iter().take(12) {
        let aid = x.get("aid").and_then(|v| v.as_i64()).unwrap_or(0);
        if aid == 0 {
            continue;
        }
        out.push(RemoteEntry {
            site: Site::Bilibili,
            vid: aid.to_string(),
            url: format!("https://www.bilibili.com/video/av{aid}"),
            title: x.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            duration_secs: x.get("duration").and_then(|v| v.as_i64()).unwrap_or(0).max(0) as u64,
            uploader: x.get("owner").and_then(|o| o.get("name")).and_then(|v| v.as_str()).unwrap_or("").to_string(),
        });
    }
    Ok(out)
}

/// 多P/播放列表展开——flat 探条目数；>1 则逐条富化返回
/// 单视频返回 None（调用方按单曲处理）
pub fn expand_multi(ytdlp: &Path, url: &str, proxy: Option<&str>) -> Result<Option<Vec<RemoteEntry>>, RemoteError> {
    let entries = flat_entries(ytdlp, url, proxy)?;
    if entries.len() <= 1 {
        return Ok(None);
    }
    // 并行富化（与搜索同构——bare 条目的元数据靠单条解析补齐。
    // YouTube flat 已富——能命中 title 的跳过解析直接构条目）
    let ytdlp = ytdlp.to_path_buf();
    let proxy = proxy.map(|s| s.to_string());
    let mut handles = Vec::new();
    for e in entries {
        let ytdlp = ytdlp.clone();
        let proxy = proxy.clone();
        handles.push(std::thread::spawn(move || {
            entry_from_flat(&ytdlp, &e, proxy.as_deref())
        }));
    }
    let mut out = Vec::new();
    for h in handles {
        if let Ok(Some(e)) = h.join() {
            out.push(e);
        }
    }
    if out.is_empty() {
        return Ok(None);
    }
    Ok(Some(out))
}

/// flat 条目→RemoteEntry——富字段够直接构，不够则解析补齐
fn entry_from_flat(ytdlp: &Path, e: &serde_json::Value, proxy: Option<&str>) -> Option<RemoteEntry> {
    let url = e.get("url").and_then(|x| x.as_str()).unwrap_or("");
    let id = e.get("id").and_then(|x| x.as_str()).unwrap_or("");
    let ie = e.get("ie_key").and_then(|x| x.as_str()).unwrap_or("");
    // 规范化页 URL——flat 条目的 url 可能是短链/相对形态
    let page_url = if ie == "Youtube" || url.len() == 11 && !url.contains('/') {
        format!("https://www.youtube.com/watch?v={id}")
    } else if url.starts_with("http") {
        url.to_string()
    } else if !id.is_empty() {
        format!("https://www.bilibili.com/video/av{id}")
    } else {
        return None;
    };
    let title = e.get("title").and_then(|x| x.as_str()).unwrap_or("");
    let dur = e.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0);
    if !title.is_empty() && dur > 0.0 {
        let site = detect_site(&page_url)?;
        return Some(RemoteEntry {
            site,
            vid: id.to_string(),
            url: page_url,
            title: title.to_string(),
            duration_secs: dur as u64,
            uploader: e.get("channel").or_else(|| e.get("uploader")).and_then(|x| x.as_str()).unwrap_or("").to_string(),
        });
    }
    resolve(ytdlp, &page_url, proxy).ok().map(|rv| rv.entry)
}

/// yt-dlp 二进制定位——与 ffmpeg 同管道纪律（bundled 优先，dev 环境 bin/）
pub fn locate_ytdlp() -> Option<PathBuf> {
    // 显式指定最优先（RETROVID_YTDLP_PATH——自装路径定制+测试桩注入面，
    // 与 RETROVID_UPDATE_ENDPOINT 同哲学：显式配置 > 自动探测）
    if let Ok(p) = std::env::var("RETROVID_YTDLP_PATH") {
        let cand = PathBuf::from(p);
        if cand.exists() {
            return Some(cand);
        }
    }
    // 与 ffmpeg bundled_dir 同款走查（实证模式直接复刻）——exe 向上逐级
    // 找 bin/ 与 Resources/bin/：覆盖 target/debug、deps、.app 布局。
    // 初版只查三级固定相对路径，.app 的 Contents/Resources/bin 完全
    // 够不着——bundled 了也找不到=发布即死（打包审计抓获）
    let exe = std::env::current_exe().ok();
    let mut dir = exe.as_ref().and_then(|e| e.parent()).map(|p| p.to_path_buf());
    for _ in 0..6 {
        let Some(d) = dir.clone() else { break };
        for cand in [d.join("bin").join(exe_name()), d.join("Resources").join("bin").join(exe_name())] {
            if cand.exists() {
                return Some(cand);
            }
        }
        dir = d.parent().map(|p| p.to_path_buf());
    }
    // CWD/bin 兜底（cargo test 开发布局——测试二进制在 deps/ 深层）
    if let Ok(cwd) = std::env::current_dir() {
        let c = cwd.join("bin").join(exe_name());
        if c.exists() {
            return Some(c);
        }
    }
    // PATH 兜底——用户自装场景
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let cand = dir.join(exe_name());
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    None
}

fn exe_name() -> &'static str {
    if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" }
}

/// 平台原生字幕拉取（URL Relay 队列合并——用户裁决：远程条目字幕权益
/// 与本地对齐）——yt-dlp --write-subs --convert-subs srt 全机重活外包，
/// 优先级链 zh*>en*>ja*（CJK 用户主权语言优先），danmaku 伪轨天然
/// 不在链上（弹幕烧录是设计文档明示排除项）。
/// 成功返回缓存路径（canonical 命名——跨会话复用，重名即已拉取）；
/// 无可用轨=None（不是错误——很多片本来就没 CC）
pub fn fetch_subtitles(
    ytdlp: &std::path::Path,
    url: &str,
    proxy: Option<&str>,
    cache_dir: &std::path::Path,
    canonical_stem: &str,
) -> Result<Option<std::path::PathBuf>, String> {
    let safe_stem: String = canonical_stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' })
        .collect();
    let work = cache_dir.join(format!("fetch-{safe_stem}"));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| format!("mkdir: {e}"))?;
    let mut cmd = ytdlp_cmd(ytdlp, proxy);
    cmd.current_dir(&work);
    for a in [
        "--skip-download",
        "--write-subs",
        "--write-auto-subs",
        "--sub-langs", "zh-Hans*,zh-Hant*,zh*,en*,ja*",
        "--convert-subs", "srt",
        "--no-playlist",
        "-o", "subprobe.%(ext)s",
    ] {
        cmd.arg(a);
    }
    cmd.arg(url);
    let out = run_timeout(&mut cmd, std::time::Duration::from_secs(60))
        .map_err(|e| format!("yt-dlp subs: {e}"))?;
    if !out.status.success() {
        let tail = String::from_utf8_lossy(&out.stderr);
        let tail = tail.lines().last().unwrap_or("unknown");
        let _ = std::fs::remove_dir_all(&work);
        return Err(format!("subtitle fetch failed: {tail}"));
    }
    // 优先级择一——文件名形态 subprobe.<lang>.srt；多轨命中取链序最先
    let priority = ["zh-Hans", "zh-Hant", "zh", "en", "ja"];
    let mut picked: Option<std::path::PathBuf> = None;
    if let Ok(rd) = std::fs::read_dir(&work) {
        let files: Vec<_> = rd.flatten().map(|f| f.path()).collect();
        for lang in priority {
            // 精确 lang 或 lang-地区变体（en / en-US 皆中）
            if let Some(f) = files.iter().find(|f| {
                let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                name.starts_with("subprobe.") && name.ends_with(".srt")
                    && name.trim_start_matches("subprobe.").trim_end_matches(".srt").starts_with(lang)
            }) {
                picked = Some(f.clone());
                break;
            }
        }
    }
    let dest = cache_dir.join(format!("{safe_stem}.srt"));
    let result = if let Some(f) = picked {
        let bytes = crate::subtitles::read_file_limited(&f, MAX_SUBTITLE_FILE_BYTES)
            .map_err(|e| format!("cache copy: {e}"))?;
        std::fs::write(&dest, bytes).map_err(|e| format!("cache copy: {e}"))?;
        Some(dest)
    } else {
        None
    };
    let _ = std::fs::remove_dir_all(&work);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_site_whitelist_strict() {
        assert_eq!(detect_site("https://www.youtube.com/watch?v=abc"), Some(Site::YouTube));
        assert_eq!(detect_site("https://youtu.be/abc"), Some(Site::YouTube));
        assert_eq!(detect_site("https://m.youtube.com/watch?v=abc"), Some(Site::YouTube));
        assert_eq!(detect_site("https://www.bilibili.com/video/BV123"), Some(Site::Bilibili));
        assert_eq!(detect_site("https://b23.tv/xyz"), Some(Site::Bilibili));
        // 白名单外一律 None——伪装域不命中
        assert_eq!(detect_site("https://youtube.com.evil.com/x"), None);
        assert_eq!(detect_site("https://vimeo.com/123"), None);
        assert_eq!(detect_site("not a url"), None);
    }

    #[test]
    fn fmt_duration_shapes() {
        assert_eq!(fmt_duration(0), "0:00");
        assert_eq!(fmt_duration(65), "1:05");
        assert_eq!(fmt_duration(3600), "1:00:00");
        assert_eq!(fmt_duration(3661), "1:01:01");
    }

    #[test]
    fn urlencoded_percent_encodes_query_reserved() {
        assert_eq!(urlencoded("BV1 x&y=z"), "BV1%20x%26y%3Dz");
        assert_eq!(urlencoded("中文"), "%E4%B8%AD%E6%96%87");
        assert_eq!(urlencoded("av123"), "av123");
    }

    /// 格式选择逻辑——录制 fixture 形态构造（真网络测试留 --ignored 手动门）
    #[test]
    fn parse_resolved_prefers_480p_avc() {
        let v = serde_json::json!({
            "id": "x", "title": "t", "duration": 100.0, "uploader": "u",
            "formats": [
                {"url":"u720","height":720,"vcodec":"avc1.4d","acodec":"none","fps":30.0,"abr":0.0,"tbr":1000.0},
                {"url":"u480","height":480,"vcodec":"avc1.4d","acodec":"none","fps":30.0,"abr":0.0,"tbr":800.0},
                {"url":"u360mux","height":360,"vcodec":"avc1.4d","acodec":"mp4a","fps":30.0,"abr":96.0,"tbr":500.0},
                {"url":"u480vp9","height":480,"vcodec":"vp9","acodec":"none","fps":30.0,"abr":0.0,"tbr":700.0},
                {"url":"au","height":0,"vcodec":"none","acodec":"mp4a","fps":0.0,"abr":128.0,"tbr":128.0}
            ]
        });
        let rv = parse_resolved(&v, "https://www.youtube.com/watch?v=x").unwrap();
        assert_eq!(rv.video_url, "u480", "480p avc 应赢 720p（贴近设备上限）");
        assert_eq!(rv.audio_url.as_deref(), Some("au"), "纯视频须补音频轨");
        assert_eq!(rv.fps, 30.0);
    }

    #[test]
    fn parse_resolved_bilibili_prefers_highest_avc() {
        let v = serde_json::json!({
            "id": "BV1test", "title": "t", "duration": 100.0, "uploader": "u",
            "formats": [
                {"url":"u1080_avc","height":1080,"width":1920,"vcodec":"avc1.640032","acodec":"none","fps":30.0,"abr":0.0,"tbr":2859.0},
                {"url":"u1080_hev","height":1080,"width":1920,"vcodec":"hev1.1.6","acodec":"none","fps":30.0,"abr":0.0,"tbr":1893.0},
                {"url":"u720_avc","height":720,"width":1280,"vcodec":"avc1.640028","acodec":"none","fps":30.0,"abr":0.0,"tbr":1884.0},
                {"url":"u480_avc","height":480,"width":852,"vcodec":"avc1.64001F","acodec":"none","fps":30.0,"abr":0.0,"tbr":899.0},
                {"url":"a_best","height":0,"vcodec":"none","acodec":"mp4a.40.2","fps":0.0,"abr":194.8,"tbr":194.8}
            ]
        });
        let rv = parse_resolved(&v, "https://www.bilibili.com/video/BV1test").unwrap();
        assert_eq!(rv.video_url, "u1080_avc", "B 站必须优先最高分辨率 AVC（1080P）");
        assert_eq!(rv.audio_url.as_deref(), Some("a_best"));
        assert_eq!(rv.fps, 30.0);
        assert_eq!(rv.height, 1080);
    }

    #[test]
    fn parse_resolved_bilibili_avc_fallback_any() {
        let v = serde_json::json!({
            "id": "BV1test", "title": "t", "duration": 10.0,
            "formats": [
                {"url":"u1080_hev","height":1080,"vcodec":"hev1.1.6","acodec":"none","fps":30.0,"abr":0.0,"tbr":1000.0},
                {"url":"u720_vp9","height":720,"vcodec":"vp9","acodec":"none","fps":30.0,"abr":0.0,"tbr":800.0}
            ]
        });
        let rv = parse_resolved(&v, "https://www.bilibili.com/video/BV1test").unwrap();
        assert_eq!(rv.video_url, "u1080_hev", "无 AVC 时取最高分辨率任意编码");
    }

    #[test]
    fn parse_resolved_muxed_single_input() {
        let v = serde_json::json!({
            "id": "x", "title": "t", "duration": 10.0,
            "formats": [
                {"url":"mux360","height":360,"vcodec":"avc1","acodec":"mp4a","fps":24.0,"abr":96.0,"tbr":500.0}
            ]
        });
        let rv = parse_resolved(&v, "https://www.bilibili.com/video/av1").unwrap();
        assert_eq!(rv.video_url, "mux360");
        assert!(rv.audio_url.is_none(), "合并轨无独立音频输入");
    }

    #[test]
    fn parse_resolved_fallback_lowest_above_480() {
        let v = serde_json::json!({
            "id":"x","title":"t","duration":1.0,
            "formats":[
                {"url":"u1080","height":1080,"vcodec":"avc1","acodec":"none","fps":30.0,"abr":0.0,"tbr":2.0},
                {"url":"u720","height":720,"vcodec":"avc1","acodec":"none","fps":30.0,"abr":0.0,"tbr":1.0}
            ]
        });
        let rv = parse_resolved(&v, "https://www.youtube.com/watch?v=x").unwrap();
        assert_eq!(rv.video_url, "u720", "无 ≤480 时取最小超档");
    }

    #[test]
    fn classify_stderr_buckets() {
        assert_eq!(classify_stderr("ERROR: Video unavailable"), RemoteError::Unavailable);
        assert_eq!(classify_stderr("ERROR: Sign in to confirm your age"), RemoteError::Restricted);
        assert!(matches!(classify_stderr("ERROR: network unreachable"), RemoteError::Network(_)));
    }

    // ———— v1.2.2 覆盖率战役批量 ————

    /// 桩 yt-dlp 脚本构造——按参数形态分流输出固定 fixture。
    /// 覆盖进程链全路（ytdlp_cmd/run_timeout/解析）无需网络
    #[cfg(unix)]
    fn stub_ytdlp(dir: &std::path::Path) -> std::path::PathBuf {
        let p = dir.join("yt-dlp-stub");
        let script = r#"#!/bin/bash
# 字幕抓取形态——cwd 落 subprobe 文件后退出
for a in "$@"; do
  if [ "$a" = "--write-subs" ]; then
    echo "1,00:00:01,000 --> 00:00:02,000 x" > subprobe.zh-Hans.srt
    echo "en sub" > subprobe.en.srt
    exit 0
  fi
done
# flat 形态（搜索/多P展开）——逐行 JSON
for a in "$@"; do
  if [ "$a" = "--flat-playlist" ]; then
    last="${@: -1}"
    case "$last" in
      ytsearch*)
        echo '{"id":"yt1","title":"Video One","duration":61.0,"channel":"chanA"}'
        echo '{"id":"yt2","title":"","duration":0}'
        exit 0;;
      bilisearch*)
        echo '{"id":"111"}'
        echo '{"id":"222"}'
        exit 0;;
      *)
        # 多P/播放列表——两条目触发 expand
        echo '{"id":"aaa111bbb22","url":"aaa111bbb22","ie_key":"Youtube","title":"P1","duration":30.0,"channel":"up"}'
        echo '{"id":"ccc333ddd44","url":"ccc333ddd44","ie_key":"Youtube","title":"P2","duration":40.0,"channel":"up"}'
        exit 0;;
    esac
  fi
done
# 全量解析形态——单条大 JSON
echo '{"id":"x","title":"t","duration":100.0,"uploader":"u","channel":"c","formats":[{"url":"u480","height":480,"vcodec":"avc1.4d","acodec":"none","fps":30.0,"abr":0.0,"tbr":800.0,"protocol":"https"},{"url":"au","height":0,"vcodec":"none","acodec":"mp4a","fps":0.0,"abr":128.0,"tbr":128.0,"protocol":"https","http_headers":{"User-Agent":"test","Accept-Encoding":"gzip","Referer":"https://x"}}]}'
exit 0
"#;
        std::fs::write(&p, script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[cfg(unix)]
    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("remote-test-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(unix)]
    #[test]
    fn resolve_via_stub_end_to_end() {
        let d = tmpdir("resolve");
        let ytdlp = stub_ytdlp(&d);
        let rv = resolve(&ytdlp, "https://www.bilibili.com/video/av1", None).unwrap();
        assert_eq!(rv.video_url, "u480");
        assert_eq!(rv.audio_url.as_deref(), Some("au"));
        // B站 Range 注入实证——探针矩阵纪律在链上
        assert!(rv.headers.contains("Range: bytes=0-"), "B站必须注入 Range: {}", rv.headers);
        // Accept-Encoding 已剔除
        assert!(!rv.headers.contains("Accept-Encoding"), "媒体流禁 gzip: {}", rv.headers);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn search_youtube_via_stub() {
        let d = tmpdir("searchyt");
        let ytdlp = stub_ytdlp(&d);
        let out = search(&ytdlp, Site::YouTube, "test", None, 5).unwrap();
        assert!(!out.is_empty());
        assert_eq!(out[0].vid, "yt1");
        assert_eq!(out[0].title, "Video One");
        assert_eq!(out[0].duration_secs, 61);
        assert_eq!(out[0].uploader, "chanA");
        assert!(out[0].url.contains("youtube.com/watch?v=yt1"));
        // 空 id 条目被滤（yt2 title 空但仍入——id 非空即收）
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn search_bilibili_via_stub() {
        let d = tmpdir("searchbi");
        let ytdlp = stub_ytdlp(&d);
        // bilisearch flat id + 并行富化（富化也走桩——全量解析 JSON）
        let out = search(&ytdlp, Site::Bilibili, "test", None, 5).unwrap();
        assert!(!out.is_empty(), "富化链路应产出条目");
        assert_eq!(out[0].site, Site::Bilibili);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn expand_multi_via_stub() {
        let d = tmpdir("expand");
        let ytdlp = stub_ytdlp(&d);
        let out = expand_multi(&ytdlp, "https://www.youtube.com/playlist?list=x", None).unwrap();
        let entries = out.expect("两条目应触发 Some");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "P1");
        assert_eq!(entries[0].duration_secs, 30);
        assert!(entries[0].url.contains("youtube.com/watch"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn fetch_subtitles_via_stub() {
        let d = tmpdir("subs");
        let ytdlp = stub_ytdlp(&d);
        let cache = d.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let out = fetch_subtitles(&ytdlp, "https://www.youtube.com/watch?v=x", None, &cache, "stem1").unwrap();
        let p = out.expect("zh-Hans 优先命中");
        assert!(p.exists(), "字幕缓存文件应落盘");
        assert!(p.to_string_lossy().ends_with("stem1.srt"));
        // 工作目录已清理
        assert!(!cache.join("fetch-stem1").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_spawn_failure_is_network_error() {
        let rv = resolve(std::path::Path::new("/nonexistent-ytdlp"), "https://www.youtube.com/watch?v=x", None);
        assert!(matches!(rv, Err(RemoteError::Network(_))), "spawn 失败必须 Network 类");
    }

    #[cfg(unix)]
    #[test]
    fn resolve_failure_classifies() {
        let d = tmpdir("failcls");
        // 失败桩——stderr 输出错误文案+非零退出
        let p = d.join("yt-dlp-fail");
        std::fs::write(&p, "#!/bin/bash
echo 'ERROR: Video unavailable' >&2
exit 1
").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let rv = resolve(&p, "https://www.youtube.com/watch?v=x", None);
        assert_eq!(rv.unwrap_err(), RemoteError::Unavailable);
        let _ = std::fs::remove_dir_all(&d);
    }

    // ———— 纯函数 fixture 批 ————

    #[test]
    fn parse_resolved_m3u8_excluded() {
        let v = serde_json::json!({
            "id":"x","title":"t","duration":1.0,
            "formats":[
                {"url":"m3u8link","height":480,"vcodec":"avc1","acodec":"none","protocol":"m3u8_native","fps":30.0},
                {"url":"httpslink","height":360,"vcodec":"avc1","acodec":"mp4a","protocol":"https","fps":30.0}
            ]
        });
        let rv = parse_resolved(&v, "https://www.youtube.com/watch?v=x").unwrap();
        assert_eq!(rv.video_url, "httpslink", "m3u8 必须整类排除——桥架构结构性约束");
    }

    #[test]
    fn parse_resolved_empty_formats_unavailable() {
        let v = serde_json::json!({"id":"x","title":"t","formats":[]});
        assert_eq!(parse_resolved(&v, "https://x").unwrap_err(), RemoteError::Unavailable);
        let v2 = serde_json::json!({"id":"x","title":"t"});
        assert_eq!(parse_resolved(&v2, "https://x").unwrap_err(), RemoteError::Unavailable);
    }

    #[test]
    fn parse_resolved_no_video_formats_unavailable() {
        let v = serde_json::json!({
            "id":"x","title":"t",
            "formats":[{"url":"au","height":0,"vcodec":"none","acodec":"mp4a"}]
        });
        assert_eq!(parse_resolved(&v, "https://x").unwrap_err(), RemoteError::Unavailable);
    }

    #[test]
    fn parse_resolved_youtube_no_range_injection() {
        let v = serde_json::json!({
            "id":"x","title":"t","duration":1.0,
            "formats":[{"url":"u","height":360,"vcodec":"avc1","acodec":"mp4a","http_headers":{"User-Agent":"a"}}]
        });
        let rv = parse_resolved(&v, "https://www.youtube.com/watch?v=x").unwrap();
        assert!(!rv.headers.contains("Range"), "YouTube 不需要 Range 注入");
        assert!(rv.headers.contains("User-Agent: a"));
    }

    #[test]
    fn parse_resolved_headers_fallback_to_audio() {
        // 视频轨无头——回退音频轨的头
        let v = serde_json::json!({
            "id":"x","title":"t","duration":1.0,
            "formats":[
                {"url":"v","height":360,"vcodec":"avc1","acodec":"none"},
                {"url":"a","height":0,"vcodec":"none","acodec":"mp4a","abr":99.0,"http_headers":{"Referer":"r"}}
            ]
        });
        let rv = parse_resolved(&v, "https://www.bilibili.com/video/av1").unwrap();
        assert!(rv.headers.contains("Referer: r"), "头回退链: {}", rv.headers);
    }

    #[test]
    fn ffmpeg_headers_crlf_stripped() {
        let v = serde_json::json!({"http_headers":{"X-Bad":"va
Injected: evil","Good":"ok"}});
        let h = ffmpeg_headers(&v);
        assert!(!h.contains("Injected: evil
"), "CRLF 注入必须剥离: {h}");
        assert!(h.contains("Good: ok"));
    }

    #[test]
    fn entry_from_flat_normalization() {
        // YouTube 11 位裸 id 形态
        let e = serde_json::json!({"id":"abc12345678","url":"abc12345678","ie_key":"Youtube","title":"t","duration":10.0,"channel":"c"});
        let ytdlp = std::path::Path::new("/nonexistent");
        let r = entry_from_flat(ytdlp, &e, None).unwrap();
        assert_eq!(r.url, "https://www.youtube.com/watch?v=abc12345678");
        assert_eq!(r.site, Site::YouTube);
        // 完整 url 直用
        let e2 = serde_json::json!({"id":"999","url":"https://www.bilibili.com/video/av999","title":"t2","duration":5.0});
        let r2 = entry_from_flat(ytdlp, &e2, None).unwrap();
        assert_eq!(r2.url, "https://www.bilibili.com/video/av999");
        // bilibili 裸 id 回退
        let e3 = serde_json::json!({"id":"777","url":"","title":"t3","duration":5.0});
        let r3 = entry_from_flat(ytdlp, &e3, None).unwrap();
        assert!(r3.url.contains("av777"));
        // 无 id 无 url——None
        let e4 = serde_json::json!({"id":"","url":"","title":"t"});
        assert!(entry_from_flat(ytdlp, &e4, None).is_none());
    }

    #[test]
    fn classify_stderr_all_buckets() {
        assert_eq!(classify_stderr("ERROR: private video"), RemoteError::Unavailable);
        assert_eq!(classify_stderr("premieres in 3 hours"), RemoteError::Unavailable);
        assert_eq!(classify_stderr("Sign in to confirm your age"), RemoteError::Restricted);
        assert_eq!(classify_stderr("Sign in to confirm you're not a bot"), RemoteError::Verification);
        assert_eq!(classify_stderr("not available in your country"), RemoteError::Restricted);
        assert_eq!(classify_stderr("member only"), RemoteError::Restricted);
        assert!(matches!(classify_stderr("some random failure"), RemoteError::Network(_)));
        // 截断纪律——巨串只留 160
        let long = "x".repeat(500);
        if let RemoteError::Network(m) = classify_stderr(&long) {
            assert!(m.chars().count() <= 160);
        } else { panic!("应 Network") }
    }

    #[test]
    fn remote_error_display() {
        assert_eq!(format!("{}", RemoteError::Unavailable), "unavailable");
        assert_eq!(format!("{}", RemoteError::Restricted), "restricted");
        assert_eq!(format!("{}", RemoteError::Verification), "verification");
        assert_eq!(format!("{}", RemoteError::Network("x".into())), "network: x");
    }

    #[test]
    fn duration_fmt_method() {
        let e = RemoteEntry { site: Site::YouTube, vid: "v".into(), url: "u".into(), title: "t".into(), duration_secs: 61, uploader: "".into() };
        assert_eq!(e.duration_fmt(), "1:01");
    }

    #[test]
    fn url_host_edge_cases() {
        assert_eq!(url_host("https://user@youtube.com/x").as_deref(), Some("youtube.com"));
        assert_eq!(url_host("https://youtube.com:443/x").as_deref(), Some("youtube.com"));
        assert_eq!(url_host("https://[::1]:80/x").as_deref(), Some("::1"));
        assert_eq!(url_host("no-scheme"), None);
        assert_eq!(url_host("https://YOUTUBE.COM/").as_deref(), Some("youtube.com"));
    }

    /// Windows 黑窗纪律接线锁（2026-12-31 审计根修）——ytdlp_cmd 是全部
    /// 在线链（搜索/解析/字幕）的命令构造单点，必须挂 hide_console
    #[test]
    fn ytdlp_command_hides_console() {
        let src = include_str!("remote.rs");
        let body = src.split("fn ytdlp_cmd").nth(1).expect("ytdlp_cmd 定义");
        let body = body.split("/// 解析播放直链").next().unwrap_or(body);
        assert!(body.contains(".hide_console()"), "ytdlp_cmd 必须 hide_console（Windows 黑窗纪律）");
    }

    #[test]
    fn locate_ytdlp_finds_bundled_or_none() {
        // 开发布局 bin/yt-dlp 存在与否取决于环境——只验证不 panic+返回形态
        let r = locate_ytdlp();
        if let Some(p) = r {
            assert!(p.to_string_lossy().contains("yt-dlp"));
        }
    }

}
