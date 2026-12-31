//! 字幕 WebVTT 管线——浏览器 track 路线（3DS 官方规格含 "Video Subtitle"）
//!
//! 三种来源统一到 vtt：
//!   外挂 srt —— 纯文本转换（时间码逗号→点，免 ffmpeg）
//!   外挂 ass/ssa —— ffmpeg 转封装
//!   内嵌字幕轨 —— ffmpeg 提取转 vtt
//! 缓存键 = 源路径+轨道+mtime——内容变了重转，避免陈旧字幕
use std::path::{Path, PathBuf};

use super::{ServeItem, SubtitleProjection};

fn cache_dir() -> PathBuf {
    // 安全临时目录（2026-12-31 审计根修）——旧实现可预测 pid 目录无所有权
    // 校验，linux 共享 /tmp 下本地攻击者可预创建/替换（CWE-377）；统一走
    // secure_temp_subdir（所有权+symlink 拒绝+随机盐退化，tempclean pid 协议兼容）
    crate::tempclean::secure_temp_subdir("retrovid-subvtt")
}

/// srt→vtt 纯文本转换——srt 与 vtt 时间码只差小数点符号（','→'.'）
/// 序号行 vtt 允许保留（作为 cue identifier）。字符集上游已保证 utf8
/// 时间戳行判定（2026-12-16 审计修复）——必须**行首锚定**时间戳形态：
/// 修复前 `contains(" --> ")` 判据把含箭头的**对话文本行**误当时间轴行，
/// 行内逗号全被转点=文本腐蚀（"Well, actually --> no"→"Well. actually --> no"）
fn is_timestamp_line(line: &str) -> bool {
    // SRT 时间轴行形态：`00:00:01,000 --> 00:00:02,000`（行首数字+冒号结构）
    let bytes = line.as_bytes();
    bytes.len() >= 29
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2] == b':'
        && line.contains(" --> ")
}

pub fn srt_to_vtt(srt: &str) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for line in srt.lines() {
        if is_timestamp_line(line) {
            // 时间码行：00:00:01,000 → 00:00:01.000
            out.push_str(&line.replace(',', "."));
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// 准备 vtt——返回缓存文件路径；不需要字幕或失败返回 None
/// 同步执行（ffmpeg 提取 100ms 级）——HTTP 处理器内 tokio 阻塞可接受（局域网小规模）
pub fn ensure_vtt(item: &ServeItem, ffmpeg: &Path) -> Option<PathBuf> {
    let (kind, src_path, track) = match &item.subtitle {
        SubtitleProjection::None => return None,
        SubtitleProjection::External(p) => {
            let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
            (ext, p.clone(), 0u32)
        }
        SubtitleProjection::Embedded(t) => ("embedded".to_string(), item.input_path.clone(), *t),
    };
    if !src_path.exists() {
        return None;
    }
    // 缓存键——源 mtime 参与，内容变重转
    let mtime = std::fs::metadata(&src_path).ok()?.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    let key = format!("{}-{}-{}-{track}.vtt", item.id, kind, mtime);
    let out = cache_dir().join(&key);
    if out.exists() {
        return Some(out);
    }

    // 原子写（v1.0.1 审计修复——对齐本库 temp_file 标准）：双请求并发
    // 或写中途崩溃时，直写路径会留下半成品 vtt 被命中缓存的读者服务——
    // 浏览器解析失败静默无字幕。tmp+rename 读者只见全部或全无；
    // tmp 带 pid 防同进程并发的 tmp 互踩（rename 后败者 rename 失败无害）
    // tmp 唯一性=进程 id+调用计数——pid  alone 不区分同进程并发请求
    // （tokio handler 真实并发形态），双写者各有独立 tmp，rename 最后
    // 胜者完整覆盖（同参数请求产物字节相同，谁胜都正确）
    // 失败负缓存（2026-12-16 审计修复）——修复前抽取失败每次请求重跑
    // ffmpeg（最长 120s 超时）：LAN 多客户端轮询/浏览器 track 重试场景
    // 叠加放大的无谓 CPU。key 含 mtime——文件变更自然失效重试，
    // 无状态腐烂面。仅记 ffmpeg 路径失败（srt 直转无外部进程成本）
    static FAIL_CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    let fail_cache = FAIL_CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    if kind != "srt" && fail_cache.lock().unwrap().contains(&key) {
        return None;
    }

    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = cache_dir().join(format!(".{}-{}-{seq}.tmp", item.id, std::process::id()));
    let result = if kind == "srt" {
        // 纯文本快路径——字符集可能非 utf8，复用 subtitles 模块检测
        let raw = crate::subtitles::read_file_limited(
            &src_path,
            crate::subtitles::MAX_SUBTITLE_FILE_BYTES,
        ).ok()?;
        let text = crate::subtitles::decode_to_utf8(&raw);
        let vtt = srt_to_vtt(&text);
        std::fs::write(&tmp, vtt).ok()
            .and_then(|_| std::fs::rename(&tmp, &out).ok())
            .map(|_| ())
    } else {
        // ass/ssa 外挂 or 内嵌轨——ffmpeg 转换/提取
        let mut args: Vec<std::ffi::OsString> = vec!["-y".into(), "-hide_banner".into(), "-loglevel".into(), "error".into()];
        if kind == "embedded" {
            args.push("-i".into());
            args.push(src_path.clone().into());
            args.push("-map".into());
            args.push(format!("0:s:{track}").into());
            args.push("-c:s".into());
            args.push("webvtt".into());
        } else {
            args.push("-i".into());
            args.push(src_path.clone().into());
            args.push("-c:s".into());
            args.push("webvtt".into());
        }
        // -f 显式 muxer（v1.0.1 回归实证）——原子写改造后输出路径是
        // 无 .vtt 后缀的 tmp，ffmpeg 按扩展名推断格式会失败：
        // "Unable to find a suitable output format"。格式语义本就该显式
        args.push("-f".into());
        args.push("webvtt".into());
        args.push(tmp.clone().into());
        // run_capture_timeout（v1.0.1 挂死根修）——本函数在 tokio HTTP handler
        // 内同步执行：病理输入无限阻塞会钉死 worker 线程。内嵌抽取读全文件
        // 远非注释旧称的"100ms 级"——健康大文件也需秒级~分钟级，120s 上限
        // 覆盖真实最慢情形同时钉死病理挂死
        crate::ffmpeg::run_capture_timeout(
            &ffmpeg.to_path_buf(), &args, std::time::Duration::from_secs(120),
        ).ok().and_then(|(_, _, success)| {
            if success { Some(()) } else { None }
        }).and_then(|_| std::fs::rename(&tmp, &out).ok())
    };
    let r = result.and_then(|_| if out.exists() { Some(out) } else { None });
    if r.is_none() && kind != "srt" {
        // 负缓存防脱界——长期运行多烂文件场景的内存上限（超界清仓重建，
        // 代价仅是最多一轮重试——正确性不依赖内容）
        let mut g = fail_cache.lock().unwrap();
        if g.len() > 256 {
            g.clear(); // 超界清仓（含本次 key 也无妨——最多一轮重试）
        }
        g.insert(key.clone());
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 箭头对话腐蚀回归锁（2026-12-16 审计修复）——时间轴判定必须行首锚定
    #[test]
    fn arrow_in_dialogue_not_corrupted() {
        // 对话行含 " --> " +逗号——修复前逗号被误转点=文本腐蚀
        let srt = "1\n00:00:01,000 --> 00:00:02,000\nWell, actually --> no, thanks\n\n";
        let vtt = srt_to_vtt(srt);
        assert!(vtt.contains("Well, actually --> no, thanks"), "对话行原文必须保留: {vtt}");
        // 时间轴行照常转换（行首锚定不误伤正主）
        assert!(vtt.contains("00:00:01.000 --> 00:00:02.000"), "时间轴行必须转换: {vtt}");
    }

    #[test]
    fn srt_conversion() {
        let srt = "1\n00:00:01,000 --> 00:00:03,500\n你好世界\n\n2\n00:00:04,000 --> 00:00:06,000\n第二句\n";
        let vtt = srt_to_vtt(srt);
        assert!(vtt.starts_with("WEBVTT\n"));
        assert!(vtt.contains("00:00:01.000 --> 00:00:03.500"), "逗号必须转点: {vtt}");
        assert!(vtt.contains("你好世界"));
        assert!(!vtt.contains("00:00:01,000"), "不得残留逗号时间码");
    }

    #[test]
    fn srt_crlf_and_empty() {
        assert!(srt_to_vtt("").starts_with("WEBVTT"));
        let vtt = srt_to_vtt("1\r\n00:00:01,000 --> 00:00:02,000\r\nx\r\n");
        assert!(vtt.contains("00:00:01.000"));
    }
}
