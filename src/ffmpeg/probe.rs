use crate::ffmpeg::run_ffprobe;
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// ffprobe 探测结果（全流枚举）
#[derive(Debug, Clone, Default)]
pub struct ProbeResult {
    pub duration_secs: f64,
    pub size_bytes: u64,
    pub format_name: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub video_codec: String,
    /// 视频像素格式（yuv420p/yuv420p10le…）——位深判定的唯一可靠证据：
    /// hi10p（10-bit）的 codec_name 同样是 "h264" 但全平台消费级解码器全灭，
    /// remux/直发门必须看它而不是 codec 名（v1.0.1 审计实证缺口）
    pub video_pix_fmt: String,
    /// 视频 profile 原文（"High 10"/"Main"…）——诊断面展示+未来 profile 门用
    pub video_profile: String,
    /// MKV/MP4 stereo_mode side data（如有）
    pub stereo_mode: Option<String>,
    /// 显示矩阵旋转角度（90/180/270，手机片常见）——ffmpeg autorotate 会
    /// 在滤镜链前插入 transpose，几何计算必须按旋转后尺寸（zimg 链实证需要）
    pub rotation: i32,
    /// 隔行扫描标记（v1.0.1 实证轮）——field_order ∈ {tt,bb,tb,bt} 时置位。
    /// DVD/mpeg2 广播源的硬隔行若不反交错直接缩放编码=梳齿纹烧进成品。
    /// progressive/unknown 均置 false（yadif 白插入渐进源是画质净损失，
    /// 保守默认不反交错）
    pub interlaced: bool,
    pub audio_streams: Vec<AudioStreamInfo>,
    pub subtitle_streams: Vec<SubtitleStreamInfo>,
}

#[derive(Debug, Clone)]
pub struct AudioStreamInfo {
    pub index: u32,        // 音频流中的序号（0:a:N 的 N）
    pub abs_index: u32,    // 容器内绝对流 index
    pub codec: String,
    pub channels: u32,
    pub language: Option<String>,
    pub title: Option<String>,
}

impl AudioStreamInfo {
    pub fn label(&self) -> String {
        let lang = self.language.clone().unwrap_or_else(|| "und".into());
        let title = self.title.clone().map(|t| format!(" {t}")).unwrap_or_default();
        format!("{}: {} {}ch {}{}", self.index, self.codec, self.channels, lang, title)
    }
}

#[derive(Debug, Clone)]
pub struct SubtitleStreamInfo {
    pub index: u32,        // 字幕流中的序号（0:s:N 的 N）
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub is_image: bool,    // PGS/VobSub 图片字幕
}

impl SubtitleStreamInfo {
    pub fn label(&self) -> String {
        let lang = self.language.clone().unwrap_or_else(|| "und".into());
        let kind = if self.is_image { "图片" } else { "文本" };
        format!("{}: {} [{}] {}", self.index, self.codec, kind, lang)
    }
}

#[derive(Deserialize)]
struct FfprobeJson {
    #[serde(default)]
    format: Option<FormatJson>,
    #[serde(default)]
    streams: Vec<StreamJson>,
}

#[derive(Deserialize)]
struct FormatJson {
    #[serde(default)]
    duration: Option<String>,
    #[serde(default)]
    size: Option<String>,
    #[serde(default)]
    format_name: Option<String>,
}

#[derive(Deserialize)]
struct StreamJson {
    #[serde(default)]
    disposition: Option<DispositionJson>,
    #[serde(default)]
    index: u32,
    #[serde(default)]
    codec_type: Option<String>,
    #[serde(default)]
    codec_name: Option<String>,
    #[serde(default)]
    pix_fmt: Option<String>,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    r_frame_rate: Option<String>,
    #[serde(default)]
    field_order: Option<String>,
    #[serde(default)]
    channels: Option<u32>,
    #[serde(default)]
    tags: Option<serde_json::Value>,
    #[serde(default)]
    side_data_list: Option<Vec<SideDataJson>>,
}

#[derive(Deserialize)]
struct DispositionJson {
    #[serde(default)]
    attached_pic: u32,
}

#[derive(Deserialize)]
struct SideDataJson {
    #[serde(default)]
    side_data_type: Option<String>,
    #[serde(default)]
    rotation: Option<i32>,
    #[serde(default)]
    stereo_mode: Option<String>,
    // ffprobe 对 stereo mode 的表示：type 为 "Stereo 3D" 时类型字段含具体值
    #[serde(rename = "type", default)]
    type_field: Option<String>,
}

fn parse_fps(rate: &str) -> f64 {
    let mut parts = rate.split('/');
    let num: f64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let den: f64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1.0);
    if den == 0.0 { 0.0 } else { num / den }
}

fn tag_string(tags: &Option<serde_json::Value>, key: &str) -> Option<String> {
    tags.as_ref()?.get(key)?.as_str().map(|s| s.to_string())
}

pub fn parse_probe_json(json: &str) -> anyhow::Result<ProbeResult> {
    let parsed: FfprobeJson = serde_json::from_str(json)?;
    let mut result = ProbeResult::default();

    if let Some(fmt) = &parsed.format {
        // 有限性过滤（2026-12-16 五轮审计实证修复）——ffprobe 对破损/直播型
        // 文件可输出 inf/nan 时长串，Rust parse 照单全收；下游 fullwindow
        // 放大循环/进度比计算全部病理化。非有限=无时长语义，归零（=未知）
        let parsed: f64 = fmt.duration.as_deref().unwrap_or("0").parse().unwrap_or(0.0);
        result.duration_secs = if parsed.is_finite() { parsed } else { 0.0 };
        result.size_bytes = fmt.size.as_deref().unwrap_or("0").parse().unwrap_or(0);
        result.format_name = fmt.format_name.clone().unwrap_or_default();
    }

    let mut audio_idx = 0u32;
    let mut sub_idx = 0u32;
    let mut saw_video = false;
    for stream in &parsed.streams {
        match stream.codec_type.as_deref() {
            Some("video") => {
                saw_video = true;
                // 跳过封面图等 attached_pic——disposition.attached_pic 是唯一
                // 权威信号（2026-12-16 实证：真实 mkv 封面 fps=90000/1 非 0/0，
                // 旧 mjpeg+0/0 启发式对真文件完全失效）；启发式降级为兜底
                let by_disposition = stream.disposition.as_ref()
                    .map(|d| d.attached_pic != 0).unwrap_or(false);
                let is_attached = by_disposition
                    || tag_string(&stream.tags, "comment")
                        .is_some_and(|c| c.contains("cover"))
                    || stream.r_frame_rate.as_deref() == Some("0/0")
                        && stream.codec_name.as_deref() == Some("mjpeg");
                if result.width == 0 && !is_attached {
                    result.width = stream.width.unwrap_or(0);
                    result.height = stream.height.unwrap_or(0);
                    result.video_codec = stream.codec_name.clone().unwrap_or_default();
                    result.video_pix_fmt = stream.pix_fmt.clone().unwrap_or_default();
                    result.video_profile = stream.profile.clone().unwrap_or_default();
                    result.fps = stream.r_frame_rate.as_deref().map(parse_fps).unwrap_or(0.0);
                    result.interlaced = matches!(
                        stream.field_order.as_deref(),
                        Some("tt") | Some("bb") | Some("tb") | Some("bt")
                    );
                    // stereo_mode + display matrix rotation side data
                    if let Some(sides) = &stream.side_data_list {
                        for sd in sides {
                            let sdtype = sd.side_data_type.as_deref().unwrap_or("").to_lowercase();
                            if sdtype.contains("stereo")
                                && let Some(m) = sd.stereo_mode.clone().or(sd.type_field.clone()) {
                                    result.stereo_mode = Some(m);
                                }
                            if (sdtype.contains("display matrix") || sdtype.contains("displaymatrix"))
                                && let Some(r) = sd.rotation {
                                    result.rotation = r;
                                }
                        }
                    }
                    //  legacy tags.rotate（旧 mp4 写法）兜底
                    if result.rotation == 0
                        && let Some(r) = tag_string(&stream.tags, "rotate")
                            .and_then(|s| s.parse::<i32>().ok()) {
                            result.rotation = r;
                        }
                }
            }
            Some("audio") => {
                result.audio_streams.push(AudioStreamInfo {
                    index: audio_idx,
                    abs_index: stream.index,
                    codec: stream.codec_name.clone().unwrap_or_default(),
                    channels: stream.channels.unwrap_or(0),
                    language: tag_string(&stream.tags, "language"),
                    title: tag_string(&stream.tags, "title"),
                });
                audio_idx += 1;
            }
            Some("subtitle") => {
                let codec = stream.codec_name.clone().unwrap_or_default();
                let is_image = matches!(codec.as_str(), "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub");
                result.subtitle_streams.push(SubtitleStreamInfo {
                    index: sub_idx,
                    codec,
                    language: tag_string(&stream.tags, "language"),
                    title: tag_string(&stream.tags, "title"),
                    is_image,
                });
                sub_idx += 1;
            }
            _ => {}
        }
    }
        // 无视频流=无效视频输入（v1.0.1 fuzz 实证修复）——ffprobe 对全零/随机
    // 垃圾输出空 json 且 exit 0：缺失本检查则 ProbeResult 全零"成功"，
    // 垃圾文件合法入队到转换期才谜之失败——拒绝必须在 probe 边界
    if !saw_video {
        anyhow::bail!("无视频流——不是有效视频文件");
    }
    Ok(result)
}

/// 对输入文件执行完整探测
pub fn probe(ffprobe: &PathBuf, input: &Path) -> anyhow::Result<ProbeResult> {
    let args = vec![
        "-v".into(), "error".into(),
        "-print_format".into(), "json".into(),
        "-show_format".into(),
        "-show_streams".into(),
        input.to_string_lossy().to_string(),
    ];
    let out = run_ffprobe(ffprobe, &args)?;
    parse_probe_json(&out)
}

/// 仅测时长（秒）
pub fn probe_duration(ffprobe: &PathBuf, input: &Path) -> anyhow::Result<f64> {
    let args = vec![
        "-v".into(), "error".into(),
        "-show_entries".into(), "format=duration".into(),
        "-of".into(), "csv=p=0".into(),
        input.to_string_lossy().to_string(),
    ];
    let out = run_ffprobe(ffprobe, &args)?;
    let parsed: f64 = out.trim().parse().unwrap_or(0.0);
    Ok(if parsed.is_finite() { parsed } else { 0.0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"{
        "streams": [
            {
                "index": 0, "codec_name": "h264", "codec_type": "video",
                "pix_fmt": "yuv420p", "profile": "High",
                "width": 1916, "height": 1078, "r_frame_rate": "24/1",
                "side_data_list": [{"side_data_type": "Stereo 3D", "type": "side by side"}]
            },
            {
                "index": 1, "codec_name": "ac3", "codec_type": "audio",
                "channels": 6, "tags": {"language": "eng", "title": "DolbyD"}
            },
            {
                "index": 2, "codec_name": "aac", "codec_type": "audio",
                "channels": 2, "tags": {"language": "chi"}
            },
            {
                "index": 3, "codec_name": "subrip", "codec_type": "subtitle",
                "tags": {"language": "eng"}
            },
            {
                "index": 4, "codec_name": "hdmv_pgs_subtitle", "codec_type": "subtitle",
                "tags": {"language": "chi"}
            }
        ],
        "format": {"duration": "9694.0", "size": "3300000000", "format_name": "matroska,webm"}
    }"##;

    #[test]
    fn parse_full_sample() {
        let r = parse_probe_json(SAMPLE).unwrap();
        // v1.0.1 位深门证据链——pix_fmt/profile 必须从 ffprobe json 真实捕获
        assert_eq!(r.video_pix_fmt, "yuv420p");
        assert_eq!(r.video_profile, "High");
        assert_eq!(r.width, 1916);
        assert_eq!(r.height, 1078);
        assert_eq!(r.video_codec, "h264");
        assert!((r.fps - 24.0).abs() < 0.01);
        assert!((r.duration_secs - 9694.0).abs() < 0.1);
        assert_eq!(r.size_bytes, 3300000000);
        assert_eq!(r.audio_streams.len(), 2);
        assert_eq!(r.audio_streams[0].index, 0);
        assert_eq!(r.audio_streams[0].channels, 6);
        assert_eq!(r.audio_streams[1].index, 1);
        assert_eq!(r.audio_streams[1].language.as_deref(), Some("chi"));
        assert_eq!(r.subtitle_streams.len(), 2);
        assert!(!r.subtitle_streams[0].is_image);
        assert!(r.subtitle_streams[1].is_image); // PGS
        assert_eq!(r.stereo_mode.as_deref(), Some("side by side"));
    }

    /// attached_pic 权威识别回归锁（2026-12-16 审计实证根修）——
    /// 真实 ffprobe 输出实证：mkv 封面 fps=90000/1 而非旧启发式假设的 0/0，
    /// 唯一可靠信号是 disposition.attached_pic=1。封面前置 mkv（真实存在）
    /// 若漏检=封面被当正片探测：几何/编解码/remux 判定全错
    #[test]
    fn attached_pic_cover_never_hijacks_main_video() {
        // 封面前置危险形态——真实 ffprobe json 骨架重排（disposition 全字段
        // 删减保留关键位，其余字段 ffprobe 缺省语义不变）
        let cover_first = r##"{
            "streams": [
                {
                    "index": 0, "codec_name": "mjpeg", "codec_type": "video",
                    "pix_fmt": "yuvj420p", "width": 100, "height": 100,
                    "r_frame_rate": "90000/1",
                    "disposition": {"attached_pic": 1}
                },
                {
                    "index": 1, "codec_name": "h264", "codec_type": "video",
                    "pix_fmt": "yuv420p", "width": 1920, "height": 1080,
                    "r_frame_rate": "24/1",
                    "disposition": {"attached_pic": 0}
                }
            ],
            "format": {"duration": "120.0", "format_name": "matroska,webm"}
        }"##;
        let r = parse_probe_json(cover_first).unwrap();
        assert_eq!(r.width, 1920, "正片宽度必须胜出一—封面 100px 劫持=几何全错");
        assert_eq!(r.height, 1080);
        assert_eq!(r.video_codec, "h264", "mjpeg 封面不得篡位 codec");
    }

    #[test]
    fn parse_minimal_json() {
        // v1.0.1 fuzz 实证根修后语义翻转：无视频流=无效视频=Err。
        // 此前空流 json 静默产出全零 ProbeResult——垃圾/纯音频文件合法
        // 入队直到转换期才谜之失败（拒绝必须在 probe 边界，本测试即门）
        let r = parse_probe_json(r#"{"streams":[],"format":{"duration":"1.5"}}"#);
        assert!(r.is_err(), "无视频流必须拒绝而非全零假成功");
        // 有视频流但尺寸缺失的奇异文件仍容忍（codec_type=video 即有效输入）
        let r2 = parse_probe_json(r#"{"streams":[{"codec_type":"video","codec_name":"h264"}],"format":{"duration":"1.5"}}"#).unwrap();
        assert!((r2.duration_secs - 1.5).abs() < 0.01);
    }

    #[test]
    fn fps_parsing() {
        assert!((parse_fps("24000/1001") - 23.976).abs() < 0.01);
        assert_eq!(parse_fps("0/0"), 0.0);
        assert_eq!(parse_fps("30/1"), 30.0);
    }

    #[test]
    fn audio_label() {
        let a = AudioStreamInfo {
            index: 1, abs_index: 3, codec: "aac".into(), channels: 2,
            language: Some("jpn".into()), title: None,
        };
        assert!(a.label().contains("aac"));
        assert!(a.label().contains("jpn"));
    }
}
