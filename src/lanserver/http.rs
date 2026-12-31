//! axum HTTP 服务层——路由/UA 分流/直发决策/转码触发/访问日志
//!
//! 路由：
//!   GET /                      UA 嗅探索引页
//!   GET /{dev}                 手动设备索引页（3ds|vita|psp|pc）
//!   GET /player/{id}           播放器页（video 标签+直链双保险）
//!   GET /file/{id}             渐进文件——Range 支持（tower-http ServeFile）
//!   GET /live/{id}/{dev}/index.m3u8   HLS 播放列表（触发/等待转码会话）
//!   GET /live/{id}/{dev}/{seg}        HLS 分片
//!   GET /healthz               自检

use std::path::PathBuf;
use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::device::{self, DeviceKind};
use super::{Access, AccessKind, ServeItem, Shared, log_access, pages, remote};

/// 服务主入口——端口占用自动 +1 重试 10 次；rx 关闭即停
pub async fn serve(shared: Arc<Shared>, base_port: u16, rx: tokio::sync::oneshot::Receiver<()>) {
    let app = build_app(shared.clone());
    for port in base_port..base_port.saturating_add(10) {
        let listener = match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
            Ok(l) => l,
            Err(_) => continue,
        };
        // 实际端口以监听器为准——base=0 时 OS 分配临时端口（测试路径）
        let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
        {
            let mut st = shared.status.write().unwrap();
            st.running = true;
            st.port = actual_port;
            st.ip = super::lan_ip();
            st.error = None;
        }
        let sh = shared.clone();
        axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .with_graceful_shutdown(async move {
                let _ = rx.await;
                sh.status.write().unwrap().running = false;
            })
            .await
            .ok();
        return;
    }
    shared.status.write().unwrap().error = Some(format!("ports {}-{} all in use", base_port, base_port.saturating_add(9)));
}

fn build_app(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/", get(index_auto))
        .route("/healthz", get(|| async { "ok" }))
        .route("/player/{id}", get(player_page))
        .route("/file/{id}", get(file_serve))
        .route("/sub/{id}", get(subtitle_serve))
        .route("/substatus/{id}", get(subtitle_status))
        .route("/vod/{id}/{dev}", get(vod_serve))
        .route("/vodstatus/{id}/{dev}", get(vod_status))
        .route("/diag", get(diag_page))
        .route("/diag/asset.mp4", get(diag_mp4))
        .route("/diag/hls/index.m3u8", get(diag_hls_playlist))
        .route("/diag/hls/{seg}", get(diag_hls_seg))
        .route("/diag/log", get(diag_log))
        .route("/live/{id}/{dev}/index.m3u8", get(hls_playlist))
        .route("/jumpbar/{id}/{dev}", get(jumpbar))
        .route("/livestat/{id}/{dev}", get(livestat))
        .route("/live/{id}/{dev}/{seg}", get(hls_segment))
        .route("/online/{site}", get(online_site_page))
        .route("/online/{site}/search", get(online_search))
        .route("/online/enqueue/{oid}", get(online_enqueue))
        .route("/relay/up/{key}", get(super::relaybridge::relay_upstream))
        .route("/online/related/{oid}", get(online_related_page))
        .route("/{dev}", get(index_manual))
        .with_state(shared)
}

// ———— 工具 ————

fn ua_dev(headers: &HeaderMap) -> DeviceKind {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(device::sniff)
        .unwrap_or(DeviceKind::Pc)
}

fn parse_dev(s: &str) -> DeviceKind {
    match s {
        "3ds" => DeviceKind::N3ds,
        "vita" => DeviceKind::Vita,
        "psp" => DeviceKind::Psp,
        _ => DeviceKind::Pc,
    }
}

fn item_by_id(shared: &Shared, id: u64) -> Option<ServeItem> {
    shared.library.read().unwrap().iter().find(|i| i.id == id).cloned()
}

/// probe 缓存——(mtime_secs, 结果)；mtime 变化即重探
fn probe_cached(shared: &Shared, path: &std::path::Path) -> Option<crate::ffmpeg::probe::ProbeResult> {
    let mtime = std::fs::metadata(path).ok()?.modified().ok()?
        .duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    {
        let cache = shared.probe_cache.lock().unwrap();
        if let Some((mt, pr)) = cache.get(path)
            && *mt == mtime {
                return Some(pr.clone());
            }
    }
    let pr = crate::ffmpeg::probe::probe(&shared.ffprobe, path).ok()?;
    let mut cache = shared.probe_cache.lock().unwrap();
    // 容量上限（v1.0.1 实证轮）——key 含路径+mtime 失效即重算，条目 ~200B；
    // 512 远超片库常规规模，溢出全清重建是最简正确策略（cache 语义允许）
    if cache.len() >= 512 {
        cache.clear();
    }
    cache.insert(path.to_path_buf(), (mtime, pr.clone()));
    Some(pr)
}

/// 播放决策——返回 (模式, 源文件)
/// 优先转换产物（设备兼容时），其次输入直发，最后实时转码
enum PlayPlan {
    Progressive(PathBuf),
    LiveTranscode(PathBuf),
}

fn acodec_of(pr: &crate::ffmpeg::probe::ProbeResult) -> &str {
    pr.audio_streams.first().map(|a| a.codec.as_str()).unwrap_or("")
}

fn decide(shared: &Shared, item: &ServeItem, dev: DeviceKind) -> PlayPlan {
    // 远程条目（URL Relay 队列合并）——唯一通路实时转码：
    // 无本地文件可直发可 remux，probe 链对 URL 路径无意义。
    // 显式分支而非依赖 probe 失败的 incidental 正确性
    if item.remote.is_some() {
        return PlayPlan::LiveTranscode(item.input_path.clone());
    }
    // v0.9.0 架构转向：3DS 永远 HLS——diag 实证 progressive seek 在该平台
    // 结构性死亡（seeked 事件说谎、位置纹丝不动），HLS VOD 是唯一可拖通路。
    // 切片免重编码把就绪压到分钟级，progressive 在 3DS 无任何存在价值
    if dev == DeviceKind::N3ds {
        return PlayPlan::LiveTranscode(item.input_path.clone());
    }
    // 转换产物优先——已按设备预设转好且带 faststart，最理想的流
    if let Some(out) = &item.output_path
        && out.exists()
        && let Some(pr) = probe_cached(shared, out)
        && device::direct_play_ok(dev, &pr.format_name, &pr.video_codec, pr.width, pr.height, acodec_of(&pr), &pr.video_pix_fmt, pr.fps) {
            return PlayPlan::Progressive(out.clone());
        }
    // 实时转码的 remux 产物——边转边播桥接完成后的 seek 友好终态
    if let Some(vod) = shared.transcoder.vod_of(item.id, dev)
        && vod.exists() {
            return PlayPlan::Progressive(vod);
        }
    // 输入直发——除格式兼容外必须 faststart：
    // moov 在尾部时 stagefright/浏览器无法建帧索引=seek 死+起播慢，
    // 这种"假兼容"文件走转码链路反而体验正确（v0.8.2 真机教训）
    if let Some(pr) = probe_cached(shared, &item.input_path)
        && device::direct_play_ok(dev, &pr.format_name, &pr.video_codec, pr.width, pr.height, acodec_of(&pr), &pr.video_pix_fmt, pr.fps)
        && crate::lanserver::mp4fast::is_faststart(&item.input_path) {
            return PlayPlan::Progressive(item.input_path.clone());
        }
    // 转码输入选产物优先：mkv 容器浏览器不认但产物已缩放+响度归一——
    // 实时转码的计算量大降（1080p 源 vs 800x240 产物），音量也更稳
    if let Some(out) = &item.output_path
        && out.exists() {
            return PlayPlan::LiveTranscode(out.clone());
        }
    PlayPlan::LiveTranscode(item.input_path.clone())
}

fn rows_for(shared: &Shared, dev: DeviceKind) -> Vec<pages::Row> {
    let items = shared.library.read().unwrap().clone();
    items
        .iter()
        .map(|it| {
            let (badge, pct): (&'static str, Option<u8>) = match decide(shared, it, dev) {
                PlayPlan::Progressive(_) => ("direct", None),
                PlayPlan::LiveTranscode(_) => {
                    // 转码状态可见性——v0.8.4 诊断实证：vod 就绪前 live 不可拖是协议本质，
                    // 用户不知情才会报告"无法拖动"——就绪状态必须一眼可见
                    match shared.transcoder.progress_of(it.id, dev) {
                        Some((true, _)) => ("ready", Some(100u8)),
                        Some((false, p)) => ("live", p.map(|v| v as u8)),
                        None => ("live", None),
                    }
                }
            };
            pages::Row {
                id: it.id,
                name: it.name.clone(),
                player_url: format!("/player/{}", it.id),
                badge,
                converting_pct: pct,
            }
        })
        .collect()
}

// ———— 处理器 ————

async fn index_auto(State(shared): State<Arc<Shared>>, headers: HeaderMap, ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>) -> Response {
    let dev = ua_dev(&headers);
    respond_index(&shared, dev, peer)
}

async fn index_manual(State(shared): State<Arc<Shared>>, Path(dev): Path<String>, headers: HeaderMap, ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>) -> Response {
    let _ = headers;
    let d = parse_dev(&dev);
    if dev != "3ds" && dev != "vita" && dev != "psp" && dev != "pc" {
        return (StatusCode::NOT_FOUND, "unknown device path").into_response();
    }
    respond_index(&shared, d, peer)
}

fn respond_index(shared: &Arc<Shared>, dev: DeviceKind, peer: std::net::SocketAddr) -> Response {
    log_access(shared, Access {
        ts: std::time::Instant::now(),
        client: peer.ip().to_string(),
        device: dev,
        kind: AccessKind::Index,
    });
    let rows = rows_for(shared, dev);
    let url = shared.status.read().unwrap().url().unwrap_or_default();
    Html(pages::index(dev, &rows, &url)).into_response()
}

async fn player_page(
    State(shared): State<Arc<Shared>>,
    Path(id): Path<u64>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let dev = ua_dev(&headers);
    let Some(item) = item_by_id(&shared, id) else {
        return (StatusCode::NOT_FOUND, "no such item").into_response();
    };
    let plan = decide(&shared, &item, dev);
    let seek_seg = params.get("seg").and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let src = match &plan {
        PlayPlan::Progressive(p) => {
            // vod remux 产物走 /vod 路由——其余直发走 /file
            if shared.transcoder.vod_of(id, dev).is_some_and(|v| &v == p) {
                format!("/vod/{id}/{}", dev.key())
            } else {
                format!("/file/{id}")
            }
        }
        PlayPlan::LiveTranscode(_) => {
            let base = format!("/live/{id}/{}/index.m3u8", dev.key());
            if seek_seg > 0 { format!("{base}?seg={seek_seg}") } else { base }
        }
    };
    // 有字幕源即注入 track——vtt 懒转换失败时 404，浏览器静默忽略不影响播放。
    // label/srclang 真实化（v0.9.11）：外挂文件名语言标记（chs/zh-TW/eng…）→友好名；
    // 内嵌轨 probe 元数据 language+title——3DS 字幕菜单不再清一色 "Subtitles"
    let track = match &item.subtitle {
        super::SubtitleProjection::None => None,
        super::SubtitleProjection::External(p) => {
            let (label, srclang) = sub_label(p);
            Some(pages::SubTrack { url: format!("/sub/{id}"), label, srclang: srclang.to_string() })
        }
        super::SubtitleProjection::Embedded(idx) => {
            // 内嵌轨——probe 元数据 language+title；srclang 取 ISO 码原样
            let (label, srclang) = probe_cached(&shared, &item.input_path)
                .and_then(|pr| {
                    pr.subtitle_streams.iter().find(|s| s.index == *idx).map(|s| {
                        embedded_track_label(s.language.as_deref(), s.title.as_deref())
                    })
                })
                .unwrap_or_else(|| (format!("Track {idx}"), "und".into()));
            Some(pages::SubTrack { url: format!("/sub/{id}"), label, srclang })
        }
    };
    // 初始 live 时注入升级轮询——vod 就绪自动切换 progressive（v0.8.3 核心修复：
    // 静态页面决策导致转码完成前打开的播放整场锁死 HLS 直播语义=全程不可拖）
    let upgrade = if matches!(plan, PlayPlan::LiveTranscode(_)) {
        Some(pages::PlayerUpgrade {
            livestat_url: format!("/livestat/{id}/{}", dev.key()),
            jumpbar_url: format!("/jumpbar/{id}/{}", dev.key()),
            playlist_url: format!("/live/{id}/{}/index.m3u8", dev.key()),
        })
    } else {
        None
    };
    let stereo = !matches!(item.stereo, super::StereoKind::None);
    // 跳转链接排——playlist 手术的 UI 面：按已产分片进度生成时间点，
    // 转码中也可跳到任意已产位置（伪拖动——3DS 平台死穴的服务器端解法）
    let jumps = if matches!(plan, PlayPlan::LiveTranscode(_)) {
        jump_links(&shared, id, dev)
    } else {
        Vec::new()
    };
    // no-store 必须显式——Html 裸响应不含缓存头，3DS 会缓存旧版本页面
    // （扩窗引擎永远到不了设备的死里逃生路径——v0.9.6 嫌犯）
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-cache, no-store")],
        pages::player(&item.name, &src, dev, track, upgrade.as_ref(), stereo, &jumps, ""),
    ).into_response()
}

/// 跳转刻度链接生成——player 页静态渲染与 /jumpbar 动态刷新的单一逻辑来源
fn jump_links(shared: &Shared, id: u64, dev: DeviceKind) -> Vec<(String, u32)> {
    // v0.9.8 全长架构——刻度分布全片（总时长优先），不再限于已产区域：
    // 挂起服务兜底未产分片，任何刻度都是合法跳转目标。
    // probe 失败降级已产区域分布（旧语义）
    let total_secs = shared.transcoder.input_secs_of(id, dev);
    let span = if let Some(t) = total_secs.filter(|t| *t > 8.0) {
        t as u32
    } else {
        let n = shared.transcoder.seg_count_of(id, dev).unwrap_or(0);
        if n < 2 {
            return Vec::new();
        }
        (n - 1) * super::transcode::SEG_SECS
    };
    let mut out: Vec<(String, u32)> = Vec::new();
    for i in 0..8u32 {
        // u64 中间算术（2026-12-16 五轮审计）——span 源自 probe 时长 as u32
        // 饱和转换，136 年级损坏头合法有限值即可让 span*i u32 溢出
        // （debug panic/release 错标签）——放大无（循环恒 8 次）但算术要正确
        let secs = (span as u64 * i as u64 / 7).min(u32::MAX as u64) as u32;
        let label = format!("{}:{:02}", secs / 60, secs % 60);
        if out.iter().any(|(l, _)| l == &label) {
            continue;
        }
        out.push((label, secs));
    }
    out
}

/// 转码生产进度微端点——player 页扩窗轮询的唯一数据源（v0.9.6）。
/// 响应体 `已产秒数|done|分片数`——纯文本一行，ES5 解析零负担
async fn livestat(State(shared): State<Arc<Shared>>, Path((id, dev)): Path<(u64, String)>) -> Response {
    let d = parse_dev(&dev);
    let segs = shared.transcoder.seg_count_of(id, d).unwrap_or(0);
    let done = shared.transcoder.progress_of(id, d).map(|(dn, _)| dn).unwrap_or(false);
    let total = shared.transcoder.input_secs_of(id, d).unwrap_or(0.0) as u32;
    let body = format!("{}|{}|{}|{}", segs * super::transcode::SEG_SECS, if done { 1 } else { 0 }, segs, total);
    (
        [(header::CONTENT_TYPE, "text/plain"), (header::CACHE_CONTROL, "no-cache, no-store")],
        body,
    ).into_response()
}

/// jump 排 HTML fragment——ES5 轮询 innerHTML 替换的载体。
/// v0.9.5 核心交互修正：v0.9.1 的 jump 排是页面加载瞬间的静态快照——
/// 用户点播放时转码刚开始（0-1 分片）排为空，之后转码推进页面永不变，
/// 用户从来不知道 jump 排的存在（"还是无法拖动"的真凶不是协议是可见性）
async fn jumpbar(State(shared): State<Arc<Shared>>, Path((id, dev)): Path<(u64, String)>) -> Response {
    let d = parse_dev(&dev);
    let jumps = jump_links(&shared, id, d);
    let mut html = String::new();
    if jumps.len() > 1 {
        html.push_str("jump: ");
        for (label, secs) in &jumps {
            // 纯 JS 定点跳（v0.9.6）——窗内直接 currentTime 秒跳（diag 实证能力），
            // 窗外 reload 扩窗后落点——不再整页重载（v0.9.1 手术链接形态退役）
            // label 当前是纯数字时间戳不可注入，但仍过 esc——与 pages.rs
            // jump_inner 同数据双渲染路径的转义卫生一元化（2026-12-16 审计）
            html.push_str(&format!(
                "<a style=\"color:#8cf;text-decoration:none;padding:4px 6px\" href=\"#\" onclick=\"jumpTo({secs});return false\">{}</a> ",
                super::pages::esc_pub(label)
            ));
        }
    }
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-cache, no-store")],
        html,
    ).into_response()
}

async fn file_serve(State(shared): State<Arc<Shared>>, Path(id): Path<u64>, ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>, req: Request) -> Response {
    let dev = ua_dev(req.headers());
    let Some(item) = item_by_id(&shared, id) else {
        return (StatusCode::NOT_FOUND, "no such item").into_response();
    };
    // 决策同 player——直发模式才该到这里；转码决策下的 file 请求也放行（用户手动构造）
    let path = match decide(&shared, &item, dev) {
        PlayPlan::Progressive(p) => p,
        PlayPlan::LiveTranscode(p) => p, // 直发原文件兜底
    };
    if !path.exists() {
        return (StatusCode::NOT_FOUND, "file gone").into_response();
    }
    // Range 偏移——播放进度推断
    let total = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let offset = req
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("bytes="))
        .and_then(|s| s.split('-').next())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    log_access(&shared, Access {
        ts: std::time::Instant::now(),
        client: peer.ip().to_string(),
        device: dev,
        kind: AccessKind::Progressive { item: id, offset, total },
    });
    serve_file_req(&path, req).await
}

/// ServeFile 转发——Range/HEAD/ETag 语义全由 tower-http 承载
async fn serve_file_req(path: &std::path::Path, req: Request) -> Response {
    match ServeFile::new(path).oneshot(req.map(|_b: Body| ())).await {
        Ok(res) => res.into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "io error").into_response(),
    }
}

/// 字幕 vtt 服务——懒转换+缓存（外挂 srt 纯文本/ffmpeg，内嵌轨 ffmpeg 提取）
/// 字幕状态轻量端点（v0.9.17 播放中字幕后挂场景）——
/// 播放器页 JS 守望轮询：无 track 加载的页面每 10s 问一次，
/// 挂载发生即提示用户手动重载（动态注入字幕轨在 3DS 冻结内核无解——
/// addTextTrack API 2012-01 才进 WebKit，晚于其内核冻结点；
/// 原生字幕菜单更不会动态刷新——这是平台限制不是产品缺陷）
async fn subtitle_status(State(shared): State<Arc<Shared>>, Path(id): Path<u64>) -> Response {
    match item_by_id(&shared, id) {
        Some(item) if !matches!(item.subtitle, super::SubtitleProjection::None) => {
            (StatusCode::OK, "1").into_response()
        }
        _ => (StatusCode::OK, "0").into_response(),
    }
}

async fn subtitle_serve(State(shared): State<Arc<Shared>>, Path(id): Path<u64>) -> Response {
    let Some(item) = item_by_id(&shared, id) else {
        return (StatusCode::NOT_FOUND, "no such item").into_response();
    };
    let Some(vtt) = super::subtitlevtt::ensure_vtt(&item, &shared.ffmpeg) else {
        return (StatusCode::NOT_FOUND, "no subtitle").into_response();
    };
    let vtt_cap = crate::subtitles::MAX_SUBTITLE_FILE_BYTES.saturating_mul(2);
    match crate::subtitles::read_file_limited(&vtt, vtt_cap) {
        Ok(bytes) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/vtt; charset=utf-8"), (header::CACHE_CONTROL, "no-cache")],
            bytes,
        ).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "io error").into_response(),
    }
}

/// vod.mp4 服务——Range 语义同 file（remux 产物，seek 完美的终态）
async fn vod_serve(State(shared): State<Arc<Shared>>, Path((id, dev)): Path<(u64, String)>, ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>, req: Request) -> Response {
    let d = parse_dev(&dev);
    let Some(vod) = shared.transcoder.vod_of(id, d) else {
        return (StatusCode::NOT_FOUND, "vod not ready").into_response();
    };
    // seek 会产生密集 Range 请求——每次访问都是活跃证据
    shared.transcoder.touch(id, d);
    let total = std::fs::metadata(&vod).map(|m| m.len()).unwrap_or(0);
    let offset = req
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("bytes="))
        .and_then(|s| s.split('-').next())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    log_access(&shared, Access {
        ts: std::time::Instant::now(),
        client: peer.ip().to_string(),
        device: ua_dev(req.headers()),
        kind: AccessKind::Progressive { item: id, offset, total },
    });
    serve_file_req(&vod, req).await
}

/// vod 就绪轮询端点——player 页 JS 升级机制的探针（"1"/"0" 文本）
async fn vod_status(State(shared): State<Arc<Shared>>, Path((id, dev)): Path<(u64, String)>) -> Response {
    let d = parse_dev(&dev);
    // 语义 v0.9.0：会话完成（HLS 转 VOD 可拖）即就绪——不再以 vod.mp4 为据
    // （progressive seek 在 3DS 已证死亡，播放器升级目标是 HLS 重载不是 mp4）
    let ready = shared.transcoder.progress_of(id, d).map(|(done, _)| done).unwrap_or(false)
        || shared.transcoder.vod_of(id, d).is_some();
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain"), (header::CACHE_CONTROL, "no-cache, no-store")],
        if ready { "1" } else { "0" },
    ).into_response()
}

// ———— 诊断端点（v0.8.4 平台实证）————

async fn diag_page() -> Response {
    Html(super::diag::page()).into_response()
}

/// 诊断资产生成是阻塞子进程链（含超时）——出 tokio 工作线程避免卡全服务器
async fn diag_assets_blocking(shared: &Arc<Shared>) -> Option<super::diag::DiagAssets> {
    let ffmpeg = shared.ffmpeg.clone();
    tokio::task::spawn_blocking(move || super::diag::ensure_assets(&ffmpeg))
        .await
        .ok()
        .flatten()
}

async fn diag_mp4(State(shared): State<Arc<Shared>>, req: Request) -> Response {
    let Some(a) = diag_assets_blocking(&shared).await else {
        return (StatusCode::SERVICE_UNAVAILABLE, "asset gen failed").into_response();
    };
    serve_file_req(&a.mp4, req).await
}

async fn diag_hls_playlist(State(shared): State<Arc<Shared>>) -> Response {
    let Some(a) = diag_assets_blocking(&shared).await else {
        return (StatusCode::SERVICE_UNAVAILABLE, "asset gen failed").into_response();
    };
    serve_hls_file(&a.hls_dir.join("index.m3u8"), false).await
}

async fn diag_hls_seg(State(shared): State<Arc<Shared>>, Path(seg): Path<String>) -> Response {
    if !seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-') || seg.contains("..") {
        return (StatusCode::BAD_REQUEST, "bad segment").into_response();
    }
    let Some(a) = diag_assets_blocking(&shared).await else {
        return (StatusCode::SERVICE_UNAVAILABLE, "asset gen failed").into_response();
    };
    serve_hls_file(&a.hls_dir.join(&seg), false).await
}

/// 信标消息消毒（2026-12-16 审计修复）——`/diag/log?m=` 是 LAN 无认证写入面：
/// 修复前原文进 server.log+stderr+访问环三通道——①换行符=日志行伪造/注入
/// （一条请求任意捏造多行假信标，污染事后取证链）②无界长度=磁盘放大
/// （server.log append-only，spyware 级刷屏）。
/// 合法信标是单行短文本（viddim/postseek 实测最长百余字符）——
/// 512 封顶+控制字符剥离不损任何正当用途
pub(crate) fn sanitize_beacon(m: &str) -> String {
    m.chars()
        .filter(|c| !c.is_control())
        .take(512)
        .collect()
}

/// 搜索词长度上限——LAN 无认证查询参数放大面（yt-dlp 命令行/页面回显）
pub(crate) fn sanitize_search_query(q: &str) -> String {
    q.chars().take(200).collect()
}

/// 诊断信标——3DS 实验结果回传：访问日志环+stderr 双通道
/// （stderr 给终端盯梢，日志环给串流窗口 UI——用户任选通路发回）
async fn diag_log(
    State(shared): State<Arc<Shared>>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let m = sanitize_beacon(&params.get("m").cloned().unwrap_or_default());
    // 容错写——HTTP handler 内 panic 虽被 tokio 隔离但杀任务即断 diag 链；
    // 管道截断/关闭 stderr 场景 eprintln 自身会 panic（v1.0.1 崩溃报告教训）
    {
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr().lock(), "[3DS-DIAG] {m}");
    }
    // 持久化到 server.log——stderr 在 .app 场景不可回收，slog 是唯一
    // 可事后取证的通道（v1.0.3 立体黑边诊断实证需求）
    super::transcode::slog(&format!("[3DS-DIAG] {m}"));
    log_access(&shared, Access {
        ts: std::time::Instant::now(),
        client: peer.ip().to_string(),
        device: DeviceKind::N3ds,
        kind: AccessKind::Diag(m),
    });
    (StatusCode::OK, [(header::CACHE_CONTROL, "no-cache, no-store")], "ok").into_response()
}

async fn hls_playlist(
    State(shared): State<Arc<Shared>>,
    Path((id, dev)): Path<(u64, String)>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    _headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let d = parse_dev(&dev);
    // 队列合并后无 id 高位分流（v1.1.0 拆除）——一切条目经库投影裁决：
    // 注册表瞬态播放已死（搜索/相关结果点击一律先入队转正），
    // 高位入队 id 与注册表 id 在此不再具有路由意义
    let Some(item) = item_by_id(&shared, id) else {
        return (StatusCode::NOT_FOUND, "no such item").into_response();
    };
    // 远程条目分支（URL Relay 队列合并）——唯一通路=解析→桥→实时转码；
    // 无直发无 remux（input_path 是 URL 非文件，probe/直发链碰它会死）
    if item.remote.is_some() {
        return hls_playlist_remote(shared, item, id, d, peer, params).await;
    }
    // 触发/复用会话
    // 转码输入：产物优先——已按设备预设缩放+loudnorm，转码负载大降且音量稳定；
    // 产物不存在/不兼容时退回原始输入（decide 同款选择逻辑）
    let tc_input = match decide(&shared, &item, d) {
        PlayPlan::LiveTranscode(p) => p,
        PlayPlan::Progressive(_) => item.input_path.clone(),
    };
    // probe 一次三用（cached 单实探）——时长/兼容判定/隔行标记同渠
    let tc_probe = probe_cached(&shared, &tc_input);
    let input_secs = tc_probe.as_ref().map(|pr| pr.duration_secs);
    let interlaced = tc_probe.as_ref().map(|pr| pr.interlaced).unwrap_or(false);
    // remux/转码分流（v0.9.0 核心）：codec+尺寸达标即切片免重编码——
    // mkv 里的 h264 同样 copy 得动（容器无关），Avatar 类场景就绪时间 15-30min→1-2min
    let can_remux = probe_cached(&shared, &tc_input)
        .map(|pr| device::remux_ok(d, &pr.video_codec, pr.width, pr.height, &pr.video_pix_fmt, pr.fps))
        .unwrap_or(false);
    // 转码布局实况——tc_input 的真实 3D 几何按来源取任务侧真相：
    // 原始输入→resolved_input3d；产物→output3d（我们产的文件布局自知，
    // 不靠容器元数据猜——half 变体 mkv stereo_mode 无法区分）。
    // v1.0.2 实证：Ou 输入+Sbs 输出预设时旧 stereo 混淆投影=Sbs，
    // OU 帧被按 SBS 解释强制 scale=横向腰斩变形
    let tc_layout = if tc_input == item.input_path {
        item.input3d
    } else {
        item.output3d.as_input3d()
    };
    let src_fps = tc_probe.as_ref().map(|pr| pr.fps).unwrap_or(0.0);
    // Mono2D 输出偏好贯通串流（v1.2）——3D片临时按2D看的需求落地：
    // 立体输入时 Mono2D 偏好=单眼提取输出；平面输入时归一化为 false
    // （输出本来无异,避免无谓缓存分裂/重建抖动）。
    // remux 被其否决——copy 无 vf 可挂单眼提取,单眼化必须重编码
    let out_mono = matches!(item.output3d, crate::input3d::Output3DFormat::Mono2D)
        && tc_layout.is_packed_stereo();
    let sess = if can_remux && !out_mono {
        shared.transcoder.ensure_remux(id, d, &tc_input, &shared.ffmpeg, input_secs)
    } else {
        shared.transcoder.ensure(id, d, &tc_input, &shared.ffmpeg, tc_layout, input_secs, interlaced, src_fps, out_mono)
    };
    let sess = match sess {
        Ok(s) => s,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    };
    serve_playlist_tail(&shared, sess, id, d, peer, &params).await
}

/// hls_playlist 的共享尾——本地/relay 输入无差异段：
/// 访问日志+playlist 等待+手术/vodify/全长预写全套
async fn serve_playlist_tail(
    shared: &Arc<Shared>,
    sess: std::sync::Arc<std::sync::Mutex<super::transcode::Session>>,
    id: u64,
    d: DeviceKind,
    peer: std::net::SocketAddr,
    params: &std::collections::HashMap<String, String>,
) -> Response {
    log_access(shared, Access {
        ts: std::time::Instant::now(),
        client: peer.ip().to_string(),
        device: d,
        kind: AccessKind::HlsPlaylist { item: id },
    });
    // 等 playlist 产出——首个分片约 1~2s（veryfast 数倍实时）；上限 12s
    // relay 输入首片更慢（网络 RTT+重连）——放宽到 30s（网络链路的物理）
    let wait_cap = if sess.lock().unwrap().ephemeral { 300 } else { 120 };
    let pl = sess.lock().unwrap().playlist();
    let mut waited = 0u32;
    while !pl.exists() && waited < wait_cap {
        // ffmpeg 已死就别等了
        if sess.lock().unwrap().failed {
            let tail = sess.lock().unwrap().stderr_tail.lock().unwrap().clone();
            return (StatusCode::INTERNAL_SERVER_ERROR, format!("transcode failed: {}", tail.chars().rev().take(300).collect::<String>().chars().rev().collect::<String>())).into_response();
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        waited += 1;
    }
    if !pl.exists() {
        return (StatusCode::SERVICE_UNAVAILABLE, "transcode warmup timeout").into_response();
    }
    // playlist 手术——?seg=N 从任意分片起播（pseudo-streaming 伪拖动核心）
    // VOD 伪装窗（v0.9.6）——转码中也以"完整短片"形态供片，原生进度条
    // 从第一分钟可拖。全设备统一：JS 死亡平台的退化代价仅是停在窗边（ended
    // 前内容无损），而 event 锁死是确定性的零收益——统一形态维护性压倒
    let fake_vod = true;
    let merged = pl.parent().and_then(super::transcode::merged_playlist);
    // 全长预写判定——转码进行中才预写（完成后 ffmpeg 清单即真理，
    // probe 时长与真实尾片的细微误差不配污染完成态）
    let (sess_done, sess_total) = {
        let s = sess.lock().unwrap();
        (s.done, s.input_secs)
    };
    let windowed = |text: &str, min_seq: u32| -> String {
        if sess_done {
            text.to_string()
        } else if let Some(t) = sess_total {
            fullwindow(text, t, min_seq)
        } else {
            text.to_string()
        }
    };
    if let Some(n) = params.get("seg").and_then(|s| s.parse::<u32>().ok())
        && n > 0
        && let Some(mt) = merged.as_deref()
        && let Some(rewritten) = rewrite_playlist_text(mt, n)
    {
        let rewritten = windowed(&rewritten, n);
        let body = if fake_vod { vodify(&rewritten) } else { rewritten };
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl"), (header::CACHE_CONTROL, "no-cache, no-store")],
            body,
        ).into_response();
    }
    if fake_vod
        && let Some(dir) = pl.parent()
        && let Some(text) = super::transcode::merged_playlist(dir)
    {
        return (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/vnd.apple.mpegurl"), (header::CACHE_CONTROL, "no-cache, no-store")],
            vodify(&windowed(&text, 0)),
        ).into_response();
    }
    serve_hls_file(&pl, true).await
}

async fn hls_segment(State(shared): State<Arc<Shared>>, Path((id, dev, seg)): Path<(u64, String, String)>, ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>, headers: HeaderMap) -> Response {
    let d = parse_dev(&dev);
    // 分片名白名单——防路径穿越（虽然是固定目录，paranoid 层不省）
    if !seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-') || seg.contains("..") {
        return (StatusCode::BAD_REQUEST, "bad segment").into_response();
    }
    // .tmp 显式拒绝——temp_file 原子写的纵深：写入中半成品分片即使被
    // 手工构造 URL 直探也不服务（清单永不引用 .tmp——正常客户端无此流量）
    if seg.ends_with(".tmp") {
        return (StatusCode::NOT_FOUND, "segment in progress").into_response();
    }
    shared.transcoder.touch(id, d);
    // 播放进度推断：seg00042.ts → 42
    if let Some(numstr) = seg.strip_prefix("seg").and_then(|s| s.strip_suffix(".ts"))
        && let Ok(seq) = numstr.parse::<u32>() {
            let dev_ua = ua_dev(&headers);
            log_access(&shared, Access {
                ts: std::time::Instant::now(),
                client: peer.ip().to_string(),
                device: dev_ua,
                kind: AccessKind::HlsSegment { item: id, seq },
            });
            // 位置保留重建输入证据（v1.2）——失配重建按最近请求序号续转,
            // 用户改格式不再从零重转丢失播放位置
            shared.transcoder.note_seg_req(id, d, seq);
        }
    // 目录必须来自会话——缓存 hash 不可重建（v0.9.2 架构）
    let Some(dir) = shared.transcoder.dir_of(id, d) else {
        return (StatusCode::NOT_FOUND, "no session").into_response();
    };
    // 可变绑定（v1.2 审计实证）——失配重建换代后新会话目录不同
    // （layout/mono 双维都在 key），等待循环检查旧路径永假=
    // 在途请求必吃 90s 超时。播放管线恒有 2-4 个在途请求,
    // 翻转几乎必触发停滞——位置保留的无缝性被其对消
    let mut path: PathBuf = dir.join(&seg);
    if !path.exists() {
        // 未来分片挂起服务（v0.9.8）+跳转驱动转码（v0.9.9）：
        // 近未来（gap 小）——挂起等顺序追赶，几秒收敛；
        // 远未来（gap 大）——顺序追赶要几分钟，3DS 浏览器等不起必死。
        // 触发 seek_restart：ffmpeg 被拉到跳转点开始转，空洞记账事后回填。
        // 用户 2:18 跳转死因（90s 上限+顺序追 6min）的结构性根治
        let req_seq = seg.strip_prefix("seg").and_then(|s| s.strip_suffix(".ts")).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
        let waited0 = std::time::Instant::now();
        let mut restarted = false;
        super::transcode::slog(&format!("seg wait: item={id} {} seq={req_seq}", d.key()));
        loop {
            // 存在性优先于死亡判决（v1.2 发版关门审计第三层竞态）——
            // 末片产出与 done 标记近乎同时,抢占调度下迭代顶部先见 done
            // 会 404 错杀已存在分片（片尾请求真实用户必踩）。
            // 文件即真相: 存在即服务,无论生产者什么状态
            if let Some(d2) = shared.transcoder.dir_of(id, d) {
                path = d2.join(&seg);
            }
            if path.exists() {
                super::transcode::slog(&format!("seg served-after-wait: item={id} seq={req_seq} waited {:?}", waited0.elapsed()));
                break;
            }
            // 缺席≠死亡（v1.2 发版关门实证——CI 慢机抓获）——失配重建的
            // victim remove→drop_session 杀进程→spawn→insert 链条非同锁原子,
            // 间隙内 map 无会话,旧版 unwrap_or((true,true)) 把瞬态解包成
            // 死亡=在途请求重建存活链的第二层洞（路径层同病已于前轮根修）。
            // None=换代间隙瞬态,等 insert 落地后 state_of 自愈;
            // 真消亡（条目删除/服务器停）由 90s deadline 同口径兜底
            if let Some((done, failed)) = shared.transcoder.state_of(id, d)
                && (done || failed) {
                super::transcode::slog(&format!("seg 404: item={id} seq={req_seq} producer done/failed"));
                return (StatusCode::NOT_FOUND, "segment never produced").into_response();
            }
            if std::time::Instant::now() >= deadline {
                super::transcode::slog(&format!("seg TIMEOUT: item={id} seq={req_seq} after {:?}", waited0.elapsed()));
                return (StatusCode::SERVICE_UNAVAILABLE, "segment wait timeout").into_response();
            }
            // 远 future 判定——gap 阈值 45 片（3min 内容）：
            // 顺序追 8s+ vs 重启 2-3s+空洞代价——重启赢。
            // 每圈重算：转码推进中 gap 动态收敛，能等到的绝不跳
            if !restarted && req_seq > 0 {
                let frontier = shared.transcoder.frontier_of(id, d).unwrap_or(0);
                // 远未来（等不起）或洞内（回填计划外）——两者都跳。
                // 回拉无害：ffmpeg 向片尾推进天然覆盖沿途（回填的另一种形态）
                let in_hole = req_seq < frontier;
                // 被拒不标记 restarted——防抖窗口过后下圈重试（1.5s 内必定
                // 解禁）。永久放弃=洞内死等 90 秒的实证 bug；不可跳情形
                // （remux/无 child）重试无副作用——seek_restart 内部早退
                if (in_hole || req_seq.saturating_sub(frontier) > 45)
                    && shared.transcoder.seek_restart(id, d, req_seq)
                {
                    restarted = true;
                    super::transcode::slog(&format!("seg jump-triggered: item={id} seq={req_seq} frontier was {frontier}"));
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        }
    }
    serve_hls_file(&path, false).await
}

/// VOD 伪装（v0.9.6 核心）——event 播放列表改写为"完整 VOD"形态：
/// diag 实证 3DS 对带 ENDLIST 的播放列表原生可拖（hls:postseek=OK），
/// 对 event 直播流则协议级锁死。服务器撒谎=转码中原生条也可拖——
/// 窗口只含已产分片，配合 player 页 JS 轮询扩窗补足生长。
/// "边转边看且可拖"——用户核心诉求的最终形态
/// 字幕标签解析（v0.9.11）——用户痛点：3DS 字幕菜单显示写死的 "Subtitles"，
/// 多语版本/多字幕文件时无法分辨。从外挂文件名语言标记推断友好名：
/// movie.chs.srt→简体中文、movie.zh-TW.srt→繁體中文、movie.eng.srt→English……
/// 未知标记保留原文（用户自己的命名最亲切），无标记用文件名主体
/// 内嵌字幕轨标签映射（纯函数可测）——ISO 语言码→友好名+title 拼接。
/// 返回 (label, srclang)：友好标签给用户看，srclang 原码给播放器 track 元素
pub(crate) fn embedded_track_label(lang: Option<&str>, title: Option<&str>) -> (String, String) {
    let lang = lang.unwrap_or("und");
    let label = match lang {
        "chi" | "zho" | "zh" | "chs" => "中文".to_string(),
        "eng" | "en" => "English".to_string(),
        "jpn" | "ja" => "日本語".to_string(),
        other => other.to_string(),
    };
    let title = title.map(|t| format!(" {t}")).unwrap_or_default();
    (format!("{label}{title}"), lang.to_string())
}

pub(crate) fn sub_label(path: &std::path::Path) -> (String, &'static str) {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
    // 最后一段 `.` 分隔作为语言标记候选——chs/zh-CN/eng/简体…
    // 主视频名与字幕名同前缀时标记即差异段，通用规则不依赖视频名
    let marker = stem.rsplit('.').next().unwrap_or("").to_string();
    let lower = marker.to_lowercase();
    // 已知映射——覆盖国人资源站主流命名约定
    let known: &[(&str, &str, &'static str)] = &[
        ("chs", "简体中文", "zh-Hans"), ("gb", "简体中文", "zh-Hans"), ("gb2312", "简体中文", "zh-Hans"),
        ("zh-cn", "简体中文", "zh-Hans"), ("zh-hans", "简体中文", "zh-Hans"), ("sc", "简体中文", "zh-Hans"),
        ("chi", "简体中文", "zh-Hans"), ("zhs", "简体中文", "zh-Hans"),
        ("cht", "繁體中文", "zh-Hant"), ("big5", "繁體中文", "zh-Hant"),
        ("zh-tw", "繁體中文", "zh-Hant"), ("zh-hk", "繁體中文", "zh-Hant"), ("zh-hant", "繁體中文", "zh-Hant"),
        ("tc", "繁體中文", "zh-Hant"), ("zht", "繁體中文", "zh-Hant"),
        ("eng", "English", "en"), ("en", "English", "en"), ("en-us", "English", "en"), ("us", "English", "en"),
        ("jpn", "日本語", "ja"), ("ja", "日本語", "ja"), ("jp", "日本語", "ja"),
        ("kor", "한국어", "ko"), ("ko", "한국어", "ko"), ("kr", "한국어", "ko"),
        ("fra", "Français", "fr"), ("fre", "Français", "fr"), ("fr", "Français", "fr"),
        ("spa", "Español", "es"), ("es", "Español", "es"),
        ("ger", "Deutsch", "de"), ("de", "Deutsch", "de"),
        ("rus", "", "ru"), ("ru", "", "ru"),
        ("ara", "العربية", "ar"), ("ar", "العربية", "ar"),
        ("por", "Português", "pt"), ("pt", "Português", "pt"),
        ("ita", "Italiano", "it"), ("it", "Italiano", "it"),
        ("tha", "ไทย", "th"), ("th", "ไทย", "th"),
        ("vie", "Tiếng Việt", "vi"), ("vi", "Tiếng Việt", "vi"),
    ];
    // 中文直写直接命中（简体/繁体/简繁/国语/中字等）
    let zh_direct: &[(&str, &str, &'static str)] = &[
        ("简体", "简体中文", "zh-Hans"), ("简中", "简体中文", "zh-Hans"), ("简", "简体中文", "zh-Hans"),
        ("簡體", "简体中文", "zh-Hans"), ("簡中", "简体中文", "zh-Hans"), ("簡", "简体中文", "zh-Hans"),
        ("繁体", "繁體中文", "zh-Hant"), ("繁中", "繁體中文", "zh-Hant"), ("繁", "繁體中文", "zh-Hant"),
        ("繁體", "繁體中文", "zh-Hant"),
        ("中文", "中文", "zh"), ("中字", "中文", "zh"), ("国语", "中文", "zh"), ("國語", "中文", "zh"),
        ("英语", "English", "en"), ("英文", "English", "en"), ("英", "English", "en"), ("英語", "English", "en"),
        ("日语", "日本語", "ja"), ("日文", "日本語", "ja"), ("日", "日本語", "ja"), ("日語", "日本語", "ja"), ("日本語", "日本語", "ja"),
    ];
    // 组合标记拆分——chs&eng/简&英/cht+eng 形态
    for sep in ["&", "+", "_"] {
        if lower.contains(sep) {
            let mut names: Vec<String> = Vec::new();
            let mut first_lang: &'static str = "und";
            for part in lower.split(sep) {
                let part = part.trim();
                if let Some((_, n, l)) = known.iter().find(|(k, _, _)| *k == part) {
                    if first_lang == "und" { first_lang = l; }
                    if !names.contains(&n.to_string()) { names.push(n.to_string()); }
                    continue;
                }
                // 中文直写部分匹配
                let mut hit = false;
                for (k, n, l) in zh_direct {
                    if part == *k {
                        if first_lang == "und" { first_lang = l; }
                        if !names.contains(&n.to_string()) { names.push(n.to_string()); }
                        hit = true;
                        break;
                    }
                }
                if !hit && !part.is_empty() {
                    names.push(part.to_string());
                }
            }
            if !names.is_empty() {
                return (names.join("+"), first_lang);
            }
        }
    }
    // 单一标记——精确命中
    if let Some((_, n, l)) = known.iter().find(|(k, _, _)| *k == lower) {
        return (n.to_string(), l);
    }
    for (k, n, l) in zh_direct {
        if marker == *k {
            return (n.to_string(), l);
        }
    }
    // 未知但像语言标记（≤10 字符非空且不是主名）——保留原文；
    // 无标记（movie.srt——stem 无点）——用文件名主体
    if stem.contains('.') && !marker.is_empty() && marker.len() <= 10 {
        return (marker, "und");
    }
    (stem, "und")
}

/// 全长预写（v0.9.8 核心）——转码未完成时把未产出分片也预写进清单：
/// force_key_frames 对齐使分片网格精确 4s（实测 EXTINF=4.000000 零误差），
/// 播放器开局即见全片时长——进度条不再是"生长中的窗口"，出生即终点。
/// 未产出分片的请求由 hls_segment 挂起服务兜底（等转码追上）。
/// 仅在转码进行中调用——完成后 ffmpeg 清单即真理，预写反而引入 probe 误差。
pub(crate) fn fullwindow(text: &str, total_secs: f64, min_seq: u32) -> String {
    // 输入卫生（2026-12-16 五轮审计实证修复）——ffprobe 对破损/直播型文件
    // 可输出 inf/nan 时长串而 Rust parse 照单全收：inf→n_total=u32::MAX→
    // 发射循环 40 亿迭代×35B=百 GB 级内存死亡（LAN 每请求一次=远程 DoS）；
    // NaN 更阴险——`<= 0.0` 比较恒假**绕过** guard，as u32=0 后 n_total-1
    // 下溢环绕同款结局。非有限输入无手术依据，原样返回
    if !total_secs.is_finite() || total_secs <= 0.0 {
        return text.to_string();
    }
    let seg_secs = super::transcode::SEG_SECS as f64;
    // 发射钳制——合法有限巨值（317 年损坏头）同患：发射成本=片数×35B/请求，
    // 播放器数秒一拉乘算放大。50000 片≈55 小时覆盖一切真实内容
    // （3DS 场景实际单篇≤4h）——超此值的时间轴垫片已无产品意义
    const MAX_PAD_SEGMENTS: u32 = 50000;
    let n_total = ((total_secs / seg_secs).ceil() as u32).min(MAX_PAD_SEGMENTS);
    // 条目解析——seq → (EXTINF 行, seg 行)；头部=首个 EXTINF 之前的所有行
    let mut entries: std::collections::BTreeMap<u32, (String, String)> = std::collections::BTreeMap::new();
    let mut head: Vec<&str> = Vec::new();
    let mut pending_extinf: Option<&str> = None;
    let mut in_head = true;
    for line in text.lines() {
        if in_head {
            if line.starts_with("#EXTINF") {
                pending_extinf = Some(line);
                in_head = false;
                continue;
            }
            head.push(line);
            continue;
        }
        // 非 seg 行不消费 pending——下方 EXTINF 检查照常生效
        // （畸形清单里相邻 EXTINF 不互吞——v1.0.1 审计补强）
        if let Some(e) = pending_extinf
            && line.starts_with("seg")
            && let Ok(seq) = line.trim_start_matches("seg").trim_end_matches(".ts").parse::<u32>()
        {
            entries.insert(seq, (e.to_string(), line.to_string()));
            pending_extinf = None;
            continue;
        }
        if line.starts_with("#EXTINF") {
            pending_extinf = Some(line);
        } else if !line.starts_with('#') {
            pending_extinf = None;
        }
    }
    let Some(&last) = entries.keys().next_back() else {
        return text.to_string(); // 空清单无可续——降级原样
    };
    // 完整性判定——min_seq..=last 连续且尾部已到 n_total 才原样返回。
    // 尾齐+中洞是回填窗口的真实状态（主转码先到尾、洞区后补）——
    // 只看尾部会漏修中洞（v1.0.1 审计补强）
    let contiguous = (min_seq..=last).all(|s| entries.contains_key(&s));
    if contiguous && last + 1 >= n_total {
        return text.to_string(); // 已齐/超产且无洞——无需手术
    }
    // 全时间轴补齐（v1.0.1 洞区 seek 事故根修）：HLS 播放器按 EXTINF 累计
    // 推时间轴——清单中部缺片（跳转空洞未回填）会让其后一切位置整体漂移，
    // 用户点 1:05:00 落在错误分片=“跳转无效”。洞区+尾部统一补占位条目，
    // 时间轴恒线性；占位分片请求走既有挂起/seek_restart 回填链自愈。
    // 占位时长=网格 4s（真值仅回填后可知，期间 ≤分钟级漂移，回填即消失）
    // 容量估算必须饱和算术（2026-12-16 审计实证修复）——probe 低估时长时
    // last 可超 n_total（容器 duration vs 实际流长失配真实存在），用户 seg
    // 参数抬高 min_seq 后裸减 u32 下溢：debug panic/release 环绕成 43 亿级
    // 乘 40B 的 with_capacity=alloc abort 进程级死亡——LAN 无认证 craft
    // 请求杀死整个 app 的 DoS 面（回归锁 fullwindow_survives）
    let cap_entries = n_total.saturating_sub(min_seq.min(last)) as usize;
    let mut out = String::with_capacity(text.len() + cap_entries.min(4096) * 40);
    for line in &head {
        if line.starts_with("#EXT-X-ENDLIST") {
            continue;
        }
        if line.starts_with("#EXT-X-MEDIA-SEQUENCE:") {
            out.push_str(&format!("#EXT-X-MEDIA-SEQUENCE:{min_seq}\n"));
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    let emit_end = last.max(n_total - 1);
    for seq in min_seq..=emit_end {
        if let Some((extinf, segline)) = entries.get(&seq) {
            out.push_str(extinf);
            out.push('\n');
            out.push_str(segline);
            out.push('\n');
            continue;
        }
        if seq >= n_total {
            continue; // 超产区不补占位——probe 低估的真实分片只有存在才发
        }
        let dur = if seq == n_total - 1 {
            total_secs - seg_secs * (n_total - 1) as f64
        } else {
            seg_secs
        };
        out.push_str(&format!("#EXTINF:{dur:.6},\nseg{seq:05}.ts\n"));
    }
    out
}

pub(crate) fn vodify(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    let mut type_seen = false;
    let mut endlist_seen = false;
    for line in text.lines() {
        if line.starts_with("#EXT-X-PLAYLIST-TYPE:") {
            out.push_str("#EXT-X-PLAYLIST-TYPE:VOD\n");
            type_seen = true;
            continue;
        }
        if line.starts_with("#EXT-X-ENDLIST") {
            endlist_seen = true;
        }
        out.push_str(line);
        out.push('\n');
    }
    if !type_seen {
        // ffmpeg 总会写 TYPE——此分支仅兜底手术/异常产物：插在 EXTM3U 后
        if let Some(pos) = out.find('\n') {
            out.insert_str(pos + 1, "#EXT-X-PLAYLIST-TYPE:VOD\n");
        }
    }
    if !endlist_seen {
        out.push_str("#EXT-X-ENDLIST\n");
    }
    out
}

/// playlist 手术——从第 N 分片起重写（pseudo-streaming 古典伎巧）：
/// 3DS 的 live 流无 seek 能力是平台死穴，但播放器不介意 playlist 从中间开始——
/// 服务器端重写即变相实现"跳转到任意点"，转码未完成时同样可用（v0.9.1 核心）
pub(crate) fn rewrite_playlist_text(text: &str, start_seg: u32) -> Option<String> {
    let text = text.to_string();
    let mut out = String::new();
    let lines = text.lines();
    // 头部直通到 MEDIA-SEQUENCE（含），sequence 改为起点
    let mut in_head = true;
    let mut pending_extinf: Option<&str> = None;
    let segname = |n: u32| format!("seg{:05}.ts", n);
    for line in lines {
        if in_head {
            if line.starts_with("#EXT-X-MEDIA-SEQUENCE:") {
                out.push_str(&format!("#EXT-X-MEDIA-SEQUENCE:{start_seg}\n"));
                in_head = false;
            } else if !line.starts_with("#EXTINF") && !line.starts_with("seg") {
                out.push_str(line);
                out.push('\n');
            }
            // 头部里混入的 EXTINF/seg 行（理论上 sequence 之前没有）丢弃
            continue;
        }
        if line.starts_with("#EXTINF") {
            pending_extinf = Some(line);
            continue;
        }
        if line.starts_with("seg") {
            // 序号从文件名解析——到达起点才开始输出
            let num = line.trim_start_matches("seg").trim_end_matches(".ts").parse::<u32>().unwrap_or(0);
            if num >= start_seg {
                if let Some(e) = pending_extinf.take() {
                    out.push_str(e);
                    out.push('\n');
                }
                out.push_str(line);
                out.push('\n');
            } else {
                pending_extinf = None;
            }
            continue;
        }
        // 其余标签行（ENDLIST/PLAYLIST-TYPE 等）一律直通——
        // PLAYLIST-TYPE:VOD 在 ffmpeg 输出里位于 SEQUENCE 之后，
        // 丢掉它客户端会回落 event 语义=seek 又死（单测抓出的真 bug）
        if line.starts_with('#') {
            out.push_str(line);
            out.push('\n');
        }
    }
    let _ = segname;
    Some(out)
}

/// HLS 文件服务——m3u8 禁缓存（直播语义核心），分片可短缓存
// ———— 在线观看（URL Relay）处理器群————

fn parse_site(s: &str) -> Option<remote::Site> {
    match s {
        "youtube" => Some(remote::Site::YouTube),
        "bilibili" => Some(remote::Site::Bilibili),
        _ => None,
    }
}

/// 站内页——搜索框+快捷词+推送列表
async fn online_site_page(State(shared): State<Arc<Shared>>, Path(site): Path<String>, headers: HeaderMap) -> Response {
    let Some(st) = parse_site(&site) else {
        return (StatusCode::NOT_FOUND, "unknown site").into_response();
    };
    let dev = ua_dev(&headers);
    let has_ytdlp = shared.online.ytdlp_path().is_some();
    let terms = shared.online.terms_for(st);
    // 推送区真相源迁移（URL Relay 队列合并）——库内远程条目即推送列表，
    // 直链标准播放页（不再是注册表瞬态条目：参数编辑/3D 几何全随队列）
    let rows: Vec<pages::OnlineRow> = shared.library.read().unwrap().iter()
        .filter_map(|it| {
            let r = it.remote.as_ref()?;
            if r.site != st {
                return None;
            }
            Some(pages::OnlineRow {
                id: it.id,
                title: r.title.clone(),
                duration: r.duration_fmt(),
                uploader: r.uploader.clone(),
            })
        }).collect();
    Html(pages::online_site(st, dev, has_ytdlp, &terms, &rows)).into_response()
}

/// 搜索——spawn_blocking 出工作线程（yt-dlp 2-8s 阻塞是物理常态）
async fn online_search(
    State(shared): State<Arc<Shared>>,
    Path(site): Path<String>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let Some(st) = parse_site(&site) else {
        return (StatusCode::NOT_FOUND, "unknown site").into_response();
    };
    let dev = ua_dev(&headers);
    let q = sanitize_search_query(&params.get("q").cloned().unwrap_or_default());
    let q_trim = q.trim().to_string();
    if q_trim.is_empty() {
        return Html(pages::online_results(st, dev, &q, &[], None)).into_response();
    }
    let Some(ytdlp) = shared.online.ytdlp_path() else {
        return Html(pages::online_results(st, dev, &q, &[], Some("yt-dlp missing — online search unavailable".into()))).into_response();
    };
    // LAN 无认证搜索闸（2026-12-31 审计根修）——每请求派生 yt-dlp 子进程，
    // 无上限并发可打爆阻塞线程池/进程数；满员即拒（无状态可重试）
    let Ok(_online_slot) = shared.online_slots.clone().try_acquire_owned() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "online busy — try again").into_response();
    };
    let proxy_prefs = shared.online.proxy_prefs.lock().unwrap().clone();
    let qc = q_trim.clone();
    let result = tokio::task::spawn_blocking(move || {
        let proxy = super::proxysense::for_site(st, &proxy_prefs);
        remote::search(&ytdlp, st, &qc, proxy.as_deref(), 8)
    })
    .await;
    match result {
        Ok(Ok(entries)) => {
            // 注册+渲染——注册是播放链接的前提（id 命名空间来源）
            let rows: Vec<pages::OnlineRow> = entries.into_iter().map(|e| {
                let reg = shared.online.register(e, false);
                pages::OnlineRow {
                    id: reg.id,
                    title: reg.meta.title.clone(),
                    duration: reg.meta.duration_fmt(),
                    uploader: reg.meta.uploader.clone(),
                }
            }).collect();
            Html(pages::online_results(st, dev, &q_trim, &rows, None)).into_response()
        }
        Ok(Err(e)) => {
            let msg = match e {
                remote::RemoteError::Unavailable => "search unavailable".to_string(),
                remote::RemoteError::Restricted => "search restricted".to_string(),
                remote::RemoteError::Verification => "search verification required".to_string(),
                remote::RemoteError::Network(_) => "search failed — check network/update".to_string(),
            };
            Html(pages::online_results(st, dev, &q_trim, &[], Some(msg))).into_response()
        }
        Err(e) => Html(pages::online_results(st, dev, &q_trim, &[], Some(format!("join: {e}")))).into_response(),
    }
}

/// 在线播放器页——恒 LiveTranscode 形态（远程源无直发语义）
/// 机上入队+播放（URL Relay 队列合并的统一入口）——
/// 搜索/相关推荐的结果点击都经此：条目落入桌面视频队列（书签持久化
/// 随行）后按库内一等条目播放。id 高位段预分配——desktop 自增 id
/// 在 add_remote forced-id 逻辑下被顶上去，双向零碰撞
async fn online_enqueue(State(shared): State<Arc<Shared>>, Path(oid): Path<u64>) -> Response {
    let Some(entry) = shared.online.get(oid) else {
        return (StatusCode::NOT_FOUND, "no such online entry").into_response();
    };
    // 幂等——URL 已在库（队列投影）即直跳既有条目：
    // 重复点同一搜索结果不产队列垃圾，且参数设定（3D 格式等）保留
    {
        let lib = shared.library.read().unwrap();
        if let Some(existing) = lib.iter().find(|it| it.remote.as_ref().map(|r| r.url.as_str()) == Some(entry.meta.url.as_str())) {
            return axum::response::Redirect::to(&format!("/player/{}", existing.id)).into_response();
        }
    }
    // 高位段预分配——ONLINE_ID_BASE 之上再开一层，
    // 与注册表 id（低位在线空间）/桌面自增 id 全不相交
    static NEXT_ENQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(super::online::ONLINE_ID_BASE + (1u64 << 40));
    let id = NEXT_ENQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    {
        // 无认证入队信箱有界（2026-12-31 审计根修）——app 未泵帧/客户端刷
        // enqueue 时 Vec 无界增长；满员 503 可重试
        let mut inbox = shared.remote_add_inbox.lock().unwrap();
        if inbox.len() >= MAX_REMOTE_ADD_INBOX {
            return (StatusCode::SERVICE_UNAVAILABLE, "queue busy — try again").into_response();
        }
        inbox.push((id, entry.meta.clone()));
    }
    axum::response::Redirect::to(&format!("/player/{id}")).into_response()
}

/// 机上入队信箱上限（无认证 LAN 写入面有界）
const MAX_REMOTE_ADD_INBOX: usize = 256;


/// 相关推荐页——B站 API 直连（无风控实证）；YouTube 404
async fn online_related_page(State(shared): State<Arc<Shared>>, Path(oid): Path<u64>, headers: HeaderMap) -> Response {
    let dev = ua_dev(&headers);
    let Some(entry) = shared.online.get(oid) else {
        return (StatusCode::NOT_FOUND, "no such online entry").into_response();
    };
    if entry.meta.site != remote::Site::Bilibili {
        return (StatusCode::NOT_FOUND, "related unavailable for this site").into_response();
    }
    let vid = entry.meta.vid.clone();
    let Ok(_online_slot) = shared.online_slots.clone().try_acquire_owned() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "online busy — try again").into_response();
    };
    let result = tokio::task::spawn_blocking(move || remote::bilibili_related(&vid)).await;
    match result {
        Ok(Ok(entries)) => {
            let rows: Vec<pages::OnlineRow> = entries.into_iter().map(|e| {
                let reg = shared.online.register(e, false);
                pages::OnlineRow {
                    id: reg.id,
                    title: reg.meta.title.clone(),
                    duration: reg.meta.duration_fmt(),
                    uploader: reg.meta.uploader.clone(),
                }
            }).collect();
            Html(pages::online_results(remote::Site::Bilibili, dev, "related", &rows, None)).into_response()
        }
        Ok(Err(e)) => Html(pages::online_results(remote::Site::Bilibili, dev, "related", &[], Some(format!("related failed: {e}")))).into_response(),
        Err(e) => Html(pages::online_results(remote::Site::Bilibili, dev, "related", &[], Some(format!("join: {e}")))).into_response(),
    }
}

/// 远程队列条目播放（URL Relay 队列合并的统一通路）——
/// 与本地条目的分叉仅在输入装配段：解析（缓存/TTL）→窗口化桥注册→
/// localhost URL 进 ensure_relay；布局取自条目投影（用户详情面板设定），
/// serve_playlist_tail 之后的路径与本地完全同管道
async fn hls_playlist_remote(
    shared: Arc<Shared>,
    item: ServeItem,
    id: u64,
    d: DeviceKind,
    peer: std::net::SocketAddr,
    params: std::collections::HashMap<String, String>,
) -> Response {
    let Some(rmeta) = item.remote.clone() else {
        return (StatusCode::NOT_FOUND, "not a remote item").into_response();
    };
    // 无 dir_of 短路（v1.1.0 自省根修）——解析经 1h TTL 缓存实质免费，
    // 而 ensure_relay 必须每次抵达：其内部布局失配弃旧重建是用户
    // 在详情面板改 3D 格式后的唯一生效通道，短路会让设定永远不落流
    {
        // 在线解析准入闸（2026-12-31 审计根修）——与搜索/相关共享并发上限，
        // 防无认证 LAN 客户端以 multipart 播放请求放大 yt-dlp 并发
        let Ok(online_slot) = shared.online_slots.clone().try_acquire_owned() else {
            return (StatusCode::SERVICE_UNAVAILABLE, "online busy — try again").into_response();
        };
        let ytdlp = shared.online.ytdlp_path();
        let proxy_prefs = shared.online.proxy_prefs.lock().unwrap().clone();
        let page_url = rmeta.url.clone();
        let site = rmeta.site;
        let shared_c = shared.clone();
        let resolved = tokio::task::spawn_blocking(move || {
            let _online_slot = online_slot;
            let shared = shared_c;
            // TTL 缓存——命中免 yt-dlp 重跑（2-8s）；过期重解析自愈签名过期
            {
                let cache = shared.resolve_cache.lock().unwrap();
                if let Some((rv, at)) = cache.get(&page_url)
                    && at.elapsed() < std::time::Duration::from_secs(3600) {
                        return Ok(rv.clone());
                    }
            }
            let Some(yd) = ytdlp else {
                return Err(remote::RemoteError::Network("yt-dlp missing".into()));
            };
            let proxy = super::proxysense::for_site(site, &proxy_prefs);
            let rv = remote::resolve(&yd, &page_url, proxy.as_deref())?;
            // 解析缓存有界（2026-12-31 审计根修）——书架/队列长期运行下
            // 无上限 HashMap 随 URL 增长；容量满先清过期再整清重建（语义允许）
            let mut cache = shared.resolve_cache.lock().unwrap();
            if cache.len() >= 64 {
                cache.retain(|_, (_, at)| at.elapsed() < std::time::Duration::from_secs(3600));
                if cache.len() >= 64 {
                    cache.clear();
                }
            }
            cache.insert(page_url, (rv.clone(), std::time::Instant::now()));
            Ok(rv)
        })
        .await;
        let rv = match resolved {
            Ok(Ok(rv)) => rv,
            Ok(Err(e)) => {
                let msg = match e {
                    remote::RemoteError::Unavailable => "video unavailable (removed/private)".to_string(),
                    remote::RemoteError::Restricted => "video restricted (region/age/login required)".to_string(),
                    remote::RemoteError::Verification => "video verification required (not a bot)".to_string(),
                    remote::RemoteError::Network(m) => format!("connection failed — check RetroVid update if persistent ({m})"),
                };
                return (StatusCode::BAD_GATEWAY, msg).into_response();
            }
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("join: {e}")).into_response(),
        };
        // 窗口化桥接管取流——上游目标注册，ffmpeg 只见 localhost 裸 HTTP
        let port = shared.status.read().unwrap().port;
        let upstream_of = |url: &str, proxy: Option<String>| {
            shared.bridge.register(super::relaybridge::UpstreamTarget {
                url: url.to_string(),
                headers: super::relaybridge::parse_ffmpeg_headers(&rv.headers),
                proxy,
            })
        };
        let proxy_prefs2 = shared.online.proxy_prefs.lock().unwrap().clone();
        let proxy = super::proxysense::for_site(rmeta.site, &proxy_prefs2);
        let vkey = upstream_of(&rv.video_url, proxy.clone());
        let vurl = format!("http://127.0.0.1:{port}/relay/up/{vkey}");
        let aurl = rv.audio_url.as_deref().map(|a| {
            let k = upstream_of(a, proxy);
            format!("http://127.0.0.1:{port}/relay/up/{k}")
        });
        // 布局=条目投影（详情面板用户设定 resolved_input3d）——3D 几何
        // 与 SEI 信令的正确性源头；用户改布局→投影更新→会话失配重建
        // out_mono 同本地路径推导——远程条目 Mono2D 偏好同等贯通
        let out_mono = matches!(item.output3d, crate::input3d::Output3DFormat::Mono2D)
            && item.input3d.is_packed_stereo();
        let sess = shared.transcoder.ensure_relay(
            id,
            d,
            &vurl,
            aurl.as_deref(),
            "",
            &shared.ffmpeg,
            item.input3d,
            Some(rv.entry.duration_secs as f64),
            rv.fps,
            out_mono,
        );
        match sess {
            Ok(s) => serve_playlist_tail(&shared, s, id, d, peer, &params).await,
            Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
        }
    }
}



async fn serve_hls_file(path: &std::path::Path, no_cache: bool) -> Response {
    let req = Request::new(Body::empty());
    let mut res = serve_file_req(path, req).await;
    if no_cache {
        res.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-cache, no-store"));
    }
    res
}

#[cfg(test)]
mod tests {
    // 集成测试走 tests/lanserver_it.rs——真实起服务器+reqwest 断言

    /// fullwindow 容量算术下溢回归锁（2026-12-16 审计实证修复）——
    /// probe 低估时长（容器 duration vs 实际流长失配是真实存在）时
    /// last 可超 n_total；用户 seg 参数把 min_seq 抬过 n_total 后
    /// `n_total - min_seq.min(last)` u32 下溢：debug panic/release 环绕
    /// 成 ~43 亿×40字节=171GB with_capacity=alloc abort**进程级死亡**。
    /// LAN 无认证触达面——一个 craft 请求杀死整个 app
    #[test]
    fn fullwindow_survives_probe_underestimate() {
        // 真实分片到 seg100，但 probe 时长只对应 90 片（低估场景）
        let mut text = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n");
        for i in [95, 96, 98, 99, 100] {
            // 故意缺 97——中洞绕过"连续且尾齐"提前返回，手术路径必达
            text.push_str(&format!("#EXTINF:4.000000,\nseg{i:05}.ts\n"));
        }
        let total_secs = 90.0 * 4.0; // n_total=90 < last=100——probe 低估
        // 不得 panic/abort——输出合理降级
        let out = super::fullwindow(&text, total_secs, 95);
        assert!(out.contains("seg00095.ts"), "实存分片必须保留");
        // 超产区分片存在照发（注释语义）
        assert!(out.contains("seg00100.ts"));
    }

    /// playlist 手术文本逻辑——直接合成 playlist 覆盖：
    /// 头部直通/sequence 改写/起点前剔除/ENDLIST 保留/边缘（单分片/越界）
    /// 信标消毒回归锁（2026-12-16 审计修复）——换行注入+无界写入双面
    #[test]
    fn beacon_sanitized_against_injection() {
        // 换行伪造——一条请求不得写多行（取证链完整性）
        let dirty = "viddim cw=320\n[3DS-DIAG] forged-line evil";
        let clean = super::sanitize_beacon(dirty);
        assert!(!clean.contains('\n'), "换行必须剥离: {clean:?}");
        assert!(!clean.contains("forged-line evil\n"), "注入行不得成型");
        // 控制字符全剥离（\r \t \0 同族）
        assert_eq!(super::sanitize_beacon("a\rb\tc\0d"), "abcd");
        // 长度封顶——512 字符截断
        let long = "x".repeat(5000);
        assert_eq!(super::sanitize_beacon(&long).chars().count(), 512);
        // 正当信标原文无损——viddim 真实形态（ASCII+空格+等号无控制符）
        let legit = "viddim cw=320 ch=96 vw=320 vh=240 iw=800 sw=320";
        assert_eq!(super::sanitize_beacon(legit), legit);
        // 中文信标保留（非控制符）
        assert_eq!(super::sanitize_beacon("测试信标"), "测试信标");
    }

    #[test]
    fn embedded_track_label_mapping() {
        // ISO 三字母/两字母同族归一——国人资源内嵌轨实测分布
        assert_eq!(super::embedded_track_label(Some("chi"), None).0, "中文");
        assert_eq!(super::embedded_track_label(Some("zho"), None).0, "中文");
        assert_eq!(super::embedded_track_label(Some("eng"), None).0, "English");
        assert_eq!(super::embedded_track_label(Some("jpn"), None).0, "日本語");
        // title 拼接——碟片轨常带 "BD PGS" 类注释
        let (l, s) = super::embedded_track_label(Some("eng"), Some("SDH"));
        assert_eq!(l, "English SDH");
        assert_eq!(s, "eng");
        // und/缺失轨——语言码原样透出+und 兜底
        assert_eq!(super::embedded_track_label(None, None).1, "und");
        assert_eq!(super::embedded_track_label(Some("kor"), None).0, "kor");
    }

    #[test]
    fn sub_label_filename_parsing() {
        use std::path::Path;
        // 国人资源站主流命名——映射友好名+正确 srclang
        let (l, s) = super::sub_label(Path::new("/v/Movie.2024.chs.srt"));
        assert_eq!((l.as_str(), s), ("简体中文", "zh-Hans"));
        let (l, s) = super::sub_label(Path::new("/v/Movie.zh-TW.srt"));
        assert_eq!((l.as_str(), s), ("繁體中文", "zh-Hant"));
        let (l, s) = super::sub_label(Path::new("/v/Movie.eng.srt"));
        assert_eq!((l.as_str(), s), ("English", "en"));
        let (l, s) = super::sub_label(Path::new("/v/Movie.jpn.srt"));
        assert_eq!((l.as_str(), s), ("日本語", "ja"));
        // 中文直写
        let (l, s) = super::sub_label(Path::new("/v/Movie.简体.srt"));
        assert_eq!((l.as_str(), s), ("简体中文", "zh-Hans"));
        let (l, s) = super::sub_label(Path::new("/v/Movie.中字.srt"));
        assert_eq!((l.as_str(), s), ("中文", "zh"));
        // 组合标记——双语字幕文件
        let (l, s) = super::sub_label(Path::new("/v/Movie.chs&eng.srt"));
        assert_eq!((l.as_str(), s), ("简体中文+English", "zh-Hans"));
        // 无标记——文件名主体兜底（不再是写死的 Subtitles）
        let (l, s) = super::sub_label(Path::new("/v/我的字幕.srt"));
        assert_eq!((l.as_str(), s), ("我的字幕", "und"));
        // 未知短标记——保留原文（用户自己的命名最亲切）
        let (l, s) = super::sub_label(Path::new("/v/Movie.director-cut.srt"));
        assert_eq!(s, "und");
        assert!(!l.is_empty(), "任何情况 label 非空——3DS 菜单不再清一色 Subtitles");
    }

    /// sub_label 组合标记深分支（v1.0.1 覆盖率攻坚）——中文直写组合、
    /// 已知+未知混合、分隔符变体
    #[test]
    fn sub_label_combo_deep_branches() {
        use std::path::Path;
        // 中文直写组合——zh_direct 内环必须命中且首语言取中文
        let (l, s) = super::sub_label(Path::new("/v/Movie.简体&eng.srt"));
        assert!(l.contains("简体中文"), "中文组合段: {l}");
        assert!(l.contains("English"), "英文段并存: {l}");
        assert_eq!(s, "zh-Hans", "首语言取中文");
        // 已知+未知混合——未知段原文保留（用户命名最亲切原则）
        let (l, _) = super::sub_label(Path::new("/v/Movie.chs&director.srt"));
        assert!(l.contains("简体中文"), "已知段: {l}");
        assert!(l.contains("director"), "未知段原文保留: {l}");
        // 中文直写单独命中——zh_direct 外环
        let (l, s) = super::sub_label(Path::new("/v/Movie.繁體.srt"));
        assert_eq!((l.as_str(), s), ("繁體中文", "zh-Hant"));
    }

    #[test]
    fn playlist_surgery_unit() {
        let dir = std::env::temp_dir().join(format!("plsx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pl = dir.join("index.m3u8");
        std::fs::write(&pl, "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXTINF:4.0,\nseg00000.ts\n#EXTINF:4.0,\nseg00001.ts\n#EXTINF:2.0,\nseg00002.ts\n#EXT-X-ENDLIST\n").unwrap();
        // 中段起播
        let out = super::rewrite_playlist_text(&std::fs::read_to_string(&pl).unwrap(), 1).unwrap();
        assert!(out.contains("#EXT-X-MEDIA-SEQUENCE:1"), "sequence 改写: {out}");
        assert!(!out.contains("seg00000"), "起点前剔除: {out}");
        assert!(out.contains("seg00001") && out.contains("seg00002"), "起点后保留: {out}");
        assert!(out.contains("#EXT-X-ENDLIST"), "ENDLIST 保留: {out}");
        assert!(out.contains("#EXT-X-PLAYLIST-TYPE:VOD"), "类型标签保留: {out}");
        assert_eq!(out.matches("#EXTINF").count(), 2, "EXTINF 与分片配对: {out}");
        // 越界——全剔除但结构完整
        let out2 = super::rewrite_playlist_text(&std::fs::read_to_string(&pl).unwrap(), 99).unwrap();
        assert!(!out2.contains("seg0000"), "越界全剔");
        // 0=不手术
        let out3 = super::rewrite_playlist_text(&std::fs::read_to_string(&pl).unwrap(), 0).unwrap();
        assert!(out3.contains("seg00000"), "seg0 全保留");
    }

    #[test]
    fn vodify_rewrites_event_to_vod() {
        // event 原型（ffmpeg 实况——完成后 TYPE 头也不变）必须改写为 VOD+补 ENDLIST
        let ev = "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXTINF:4.0,\nseg00000.ts\n";
        let out = super::vodify(ev);
        assert!(out.contains("#EXT-X-PLAYLIST-TYPE:VOD"), "TYPE 改写: {out}");
        assert!(!out.contains("TYPE:EVENT"), "EVENT 绝迹: {out}");
        assert!(out.trim_end().ends_with("#EXT-X-ENDLIST"), "ENDLIST 补尾: {out}");
        // 已有 ENDLIST 不得重复
        let done = format!("{ev}#EXT-X-ENDLIST\n");
        let out2 = super::vodify(&done);
        assert_eq!(out2.matches("#EXT-X-ENDLIST").count(), 1, "ENDLIST 不重复: {out2}");
        // 无 TYPE 行的兜底插入
        let notype = "#EXTM3U\n#EXT-X-VERSION:3\n#EXTINF:4.0,\nseg00000.ts\n";
        let out3 = super::vodify(notype);
        assert!(out3.contains("#EXT-X-PLAYLIST-TYPE:VOD"), "兜底插入: {out3}");
    }

    /// 全长预写（v0.9.8 核心）——未产分片补足到全片时长：
    /// EXTINF 网格精确 4s、末片余数、ENDLIST 摘除（vodify 统一加回）、
    /// 转码完成/超产后不画蛇添足
    #[test]
    fn fullwindow_prewrites_future_segments() {
        // 转码到一半：3 片已产（12s），全片 26.5s——应补到 7 片（ceil(26.5/4)=7）
        let partial = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4.000000,\nseg00000.ts\n#EXTINF:4.000000,\nseg00001.ts\n#EXTINF:4.000000,\nseg00002.ts\n";
        let out = super::fullwindow(partial, 26.5, 0);
        for seq in 3..7 {
            assert!(out.contains(&format!("seg{seq:05}.ts")), "预写 seg{seq}: {out}");
        }
        // 末片余数：26.5 - 4*6 = 2.5
        assert!(out.contains("#EXTINF:2.500000,"), "末片余数: {out}");
        // 中部片全部精确 4s
        assert_eq!(out.matches("#EXTINF:4.000000,").count(), 6, "网格精度: {out}");
        // 输入无 ENDLIST 输出亦无（vodify 职责）
        assert!(!out.contains("ENDLIST"));
    }

    #[test]
    fn fullwindow_strips_endlist_before_padding() {
        // event 清单带 ENDLIST（续转代际合并产物可能如此）——预写必须插在它前面
        let with_end = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4.000000,\nseg00000.ts\n#EXT-X-ENDLIST\n";
        let out = super::fullwindow(with_end, 12.0, 0);
        assert!(!out.contains("ENDLIST"), "ENDLIST 摘除: {out}");
        assert!(out.contains("seg00001.ts") && out.contains("seg00002.ts"), "补足: {out}");
    }

    #[test]
    fn fullwindow_fills_middle_holes_keeps_timeline_linear() {
        // v1.0.1 Lion King 事故回归锁：跳转洞区 [2,5) 未回填时，
        // 清单中部缺片让 EXTINF 累计时间轴整体漂移——用户点 1:05:00
        // 落在错误分片=跳转无效。补齐后时间轴恒线性
        let holed = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n\
                     #EXTINF:4.000000,\nseg00000.ts\n#EXTINF:4.000000,\nseg00001.ts\n\
                     #EXTINF:4.000000,\nseg00005.ts\n#EXTINF:4.000000,\nseg00006.ts\n";
        let out = super::fullwindow(holed, 28.0, 0); // 28s→7 片
        // 洞区 [2,5) 全部补占位
        for seq in 0..7 {
            assert!(out.contains(&format!("seg{seq:05}.ts")), "seg{seq} 应在清单: {out}");
        }
        // 顺序严格递增——时间轴线性不变量
        let mut seqs: Vec<u32> = out.lines()
            .filter(|l| l.starts_with("seg"))
            .filter_map(|l| l.trim_start_matches("seg").trim_end_matches(".ts").parse::<u32>().ok())
            .collect();
        seqs.dedup();
        assert_eq!(seqs, (0..7).collect::<Vec<_>>(), "序号必须 0..7 连续: {seqs:?}");
        // 现有条目 EXTINF 原样保留（真值优先于占位）
        assert!(out.contains("#EXTINF:4.000000,\nseg00001.ts"), "现有条目不被改写");
        // MEDIA-SEQUENCE 对齐 min_seq=0
        assert!(out.contains("#EXT-X-MEDIA-SEQUENCE:0"));
    }

    #[test]
    fn fullwindow_tail_complete_middle_hole_still_filled() {
        // 回填窗口真实状态：主转码已到尾（last=n_total-1）但中洞未补——
        // 旧逻辑 last+1>=n_total 早退漏修中洞，时间轴照样断
        let tail_done_holed = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n\
                     #EXTINF:4.000000,\nseg00000.ts\n\
                     #EXTINF:4.000000,\nseg00003.ts\n#EXTINF:4.000000,\nseg00004.ts\n#EXTINF:2.000000,\nseg00005.ts\n";
        let out = super::fullwindow(tail_done_holed, 22.0, 0); // 22s→6 片，洞 [1,3)
        let mut seqs: Vec<u32> = out.lines()
            .filter(|l| l.starts_with("seg"))
            .filter_map(|l| l.trim_start_matches("seg").trim_end_matches(".ts").parse::<u32>().ok())
            .collect();
        seqs.dedup();
        assert_eq!(seqs, (0..6).collect::<Vec<_>>(), "尾齐中洞也必须补齐: {seqs:?}");
        // 末片余数真值保留
        assert!(out.contains("#EXTINF:2.000000,\nseg00005.ts"));
    }

    #[test]
    fn fullwindow_min_seq_respected_for_seg_rewrite() {
        // ?seg=N 伪流起播路径——min_seq=N 时 N 以下不补（起播语义=从 N 看起）
        let holed = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:3\n\
                     #EXTINF:4.000000,\nseg00003.ts\n#EXTINF:4.000000,\nseg00004.ts\n";
        let out = super::fullwindow(holed, 28.0, 3); // 7 片全长，起播 3
        assert!(!out.contains("seg00000.ts") && !out.contains("seg00001.ts") && !out.contains("seg00002.ts"),
                "min_seq 以下不得出现: {out}");
        assert!(out.contains("#EXT-X-MEDIA-SEQUENCE:3"), "SEQUENCE 对齐起播点");
        for seq in 3..7 {
            assert!(out.contains(&format!("seg{seq:05}.ts")), "seg{seq} 应补齐: {out}");
        }
    }

    /// 病理 duration 输入的放大免疫（2026-12-16 五轮审计实证修复）——
    /// ffprobe 对破损/直播型文件可输出 inf/nan 时长串，Rust parse 照单全收：
    /// inf→n_total=u32::MAX→发射循环 40 亿迭代=无界内存死亡（LAN 每请求一次）；
    /// NaN 过 <=0.0 检查（IEEE 比较恒假）→as u32=0→n_total-1 release 环绕同款。
    /// 修复=非有限输入直拒+发射上限钳制
    #[test]
    fn fullwindow_immune_to_pathological_duration() {
        let partial = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4.000000,\nseg00000.ts\n";
        // inf——u32::MAX 放大源
        let out = super::fullwindow(partial, f64::INFINITY, 0);
        assert!(out.len() < 100_000, "inf 输入不得放大: len={}", out.len());
        // NaN——绕过 <=0.0 检查的环绕源
        let out = super::fullwindow(partial, f64::NAN, 0);
        assert!(out.len() < 100_000, "NaN 输入不得放大: len={}", out.len());
        // 317 年合法有限值——发射钳制兜底
        let out = super::fullwindow(partial, 1e10, 0);
        assert!(out.len() < 8_000_000, "巨值输入不得无界放大: len={}", out.len());
        // 正常 2 小时片——功能不退化（1800 片全垫）
        let out = super::fullwindow(partial, 7200.0, 0);
        assert!(out.contains("seg01799.ts"), "正常时长垫片功能不得退化");
    }

    #[test]
    fn search_query_length_is_capped() {
        let long = "a".repeat(500);
        assert_eq!(super::sanitize_search_query(&long).chars().count(), 200);
        assert_eq!(super::sanitize_search_query("中文 搜索"), "中文 搜索");
    }

    #[test]
    fn fullwindow_noop_when_complete_or_unknown() {
        let full = "#EXTM3U\n#EXTINF:4.000000,\nseg00000.ts\n#EXTINF:4.000000,\nseg00001.ts\n";
        // 8s 片已齐（2 片×4s）——原样
        assert_eq!(super::fullwindow(full, 8.0, 0), full);
        // 0/负时长——原样降级
        assert_eq!(super::fullwindow(full, 0.0, 0), full);
        // 超产（probe 低估）——原样不裁
        assert_eq!(super::fullwindow(full, 4.0, 0), full);
    }
}


