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
    let d = std::env::temp_dir().join(format!("retrovid-subvtt-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&d);
    d
}

/// srt→vtt 纯文本转换——srt 与 vtt 时间码只差小数点符号（','→'.'）
/// 序号行 vtt 允许保留（作为 cue identifier）。字符集上游已保证 utf8
pub fn srt_to_vtt(srt: &str) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for line in srt.lines() {
        if line.contains(" --> ") {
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
    let out = cache_dir().join(key);
    if out.exists() {
        return Some(out);
    }

    let result = if kind == "srt" {
        // 纯文本快路径——字符集可能非 utf8，复用 subtitles 模块检测
        let raw = std::fs::read(&src_path).ok()?;
        let text = crate::subtitles::decode_to_utf8(&raw);
        let vtt = srt_to_vtt(&text);
        std::fs::write(&out, vtt).ok().map(|_| ())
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
        args.push(out.clone().into());
        // run_capture_timeout（v1.0.1 挂死根修）——本函数在 tokio HTTP handler
        // 内同步执行：病理输入无限阻塞会钉死 worker 线程。内嵌抽取读全文件
        // 远非注释旧称的"100ms 级"——健康大文件也需秒级~分钟级，120s 上限
        // 覆盖真实最慢情形同时钉死病理挂死
        crate::ffmpeg::run_capture_timeout(
            &ffmpeg.to_path_buf(), &args, std::time::Duration::from_secs(120),
        ).ok().and_then(|(_, _, success)| {
            if success { Some(()) } else { None }
        })
    };
    result.and_then(|_| if out.exists() { Some(out) } else { None })
}

#[cfg(test)]
mod tests {
    use super::*;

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
