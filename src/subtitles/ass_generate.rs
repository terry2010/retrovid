use crate::presets::Preset;
use crate::queue::Job;
use crate::subtitles::{decode_to_utf8, read_file_limited, MAX_SUBTITLE_FILE_BYTES};
use crate::subtitles::sbs_ass::{generate_ass, AssLayout, AssStyleSpec};
use crate::subtitles::srt::{parse_srt, SubtitleEvent};
use anyhow::{anyhow, Context};
use std::path::{Path, PathBuf};

/// 合并预设样式 + Job 覆盖 → 最终样式
pub fn final_style(job: &Job, preset: &Preset) -> AssStyleSpec {
    let spec = preset.subtitle_spec();
    let o = &job.subtitles;
    AssStyleSpec {
        font_name: o.font_name.clone().unwrap_or(spec.font_name),
        font_size: o.font_size.unwrap_or(spec.font_size),
        primary_color: o.primary_color.clone().unwrap_or(spec.primary_color),
        outline_color: o.outline_color.clone().unwrap_or(spec.outline_color),
        outline_width: o.outline_width.unwrap_or(spec.outline_width),
        margin_v: o.margin_v.unwrap_or(spec.margin_v),
        bold: o.bold.unwrap_or(spec.bold),
    }
}

/// 计算 ASS 布局（#4：按解析后的输出格式+有效最终帧尺寸——
/// 字幕在堆叠/压缩后烧录，PlayRes 必须匹配最终帧）
pub fn ass_layout(job: &Job, preset: &Preset) -> AssLayout {
    use crate::input3d::Output3DFormat;
    let w = preset.video.width.max(2);
    let h = preset.video.height.max(2);
    let out = job.output3d.resolve(preset.meta.requires_sbs);
    let depth = job.subtitles.depth_px.unwrap_or(0);
    match out {
        Output3DFormat::Sbs => AssLayout::Sbs { width: w, height: h, depth_px: depth },
        // HSBS：最终帧半宽——SBS 布局但按压缩后几何
        Output3DFormat::SbsHalf => AssLayout::Sbs { width: (w / 2).max(2), height: h, depth_px: depth / 2 },
        // OU 家族（v0.5.1 补全）：上下眼复制布局+水平视差——不再是平面近似
        Output3DFormat::Ou => AssLayout::Ou { width: w, height: h, depth_px: depth },
        // OuHalf 垂直压扁——水平视差不受垂直缩放影响，depth 不减半
        // （对比 HSBS：横向压扁播放时拉伸 2x 才需要减半补偿）
        Output3DFormat::OuHalf => AssLayout::Ou { width: w, height: h, depth_px: depth },
        // 红蓝/行交错/mono：全帧平面布局
        _ => AssLayout::Flat { width: w, height: h },
    }
}

/// 从字幕源文件（srt/ass/ssa，任意编码）生成布局感知 ASS 并写出
/// 共享事件准备：读取/解码/解析 + seek 时间轴平移（burn/mux 共用）
#[cfg(test)]
pub(crate) fn prepare_events_pub_for_test(src: &std::path::Path, seek: Option<f64>) -> anyhow::Result<Vec<crate::subtitles::srt::SubtitleEvent>> {
    prepare_events(src, seek)
}

fn prepare_events(src: &Path, seek_secs: Option<f64>) -> anyhow::Result<Vec<SubtitleEvent>> {
    let bytes = read_file_limited(src, MAX_SUBTITLE_FILE_BYTES)
        .with_context(|| format!("无法读取字幕文件: {}", src.display()))?;
    let text = decode_to_utf8(&bytes);
    let mut events = parse_any(&text, src)?;
    if events.is_empty() {
        return Err(anyhow!("字幕文件无有效事件: {}", src.display()));
    }
    // seek 时间轴平移：-ss 输入 seek 使输出视频时间戳从 0 起，
    // 字幕事件须同步前移，否则试转/测试弹窗里字幕永不出现
    if let Some(seek) = seek_secs
        && seek > 0.0 {
            let shift_ms = (seek * 1000.0) as i64;
            events = events
                .into_iter()
                .filter_map(|mut ev| {
                    // u64 无法表达负值，先转 i64 平移再截断
                    let start = ev.start_ms as i64 - shift_ms;
                    let end = ev.end_ms as i64 - shift_ms;
                    if end <= 0 {
                        return None; // 完全在 seek 点之前 → 丢弃
                    }
                    ev.start_ms = start.max(0) as u64;
                    ev.end_ms = end as u64;
                    Some(ev)
                })
                .collect();
            // v0.5.3 审计四轮：seek 窗口无字幕**不是错误**——静默场景比比皆是，
            // 61% 试转起点常落在无对白区。空事件集生成合法零 Dialogue ASS，
            // 转换优雅降级为无字幕（此前整个 job 失败——用户无故受损）
            if events.is_empty() {
                tracing::info!("seek 窗口内无字幕事件——按无字幕继续");
            }
        }
    Ok(events)
}

fn write_ass(out: &Path, ass: String) -> anyhow::Result<()> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::write(out, ass).with_context(|| format!("无法写入 ASS: {}", out.display()))?;
    Ok(())
}

pub fn generate_for_job(src: &Path, job: &Job, preset: &Preset, out: &Path) -> anyhow::Result<usize> {
    let events = prepare_events(src, job.seek_secs)?;
    let layout = ass_layout(job, preset);
    let style = final_style(job, preset);
    let ass = generate_ass(&events, layout, &style);
    write_ass(out, ass)?;
    Ok(events.len())
}

/// 封装软字幕专用 ASS（v0.4.9 #3）——单份 flat 布局（软轨不做双眼复制——
/// 3D 播放端的深度由播放器/显示设备处理，软轨复制会在普通播放器里出双份字幕），
/// 但**样式全量应用**（颜色/字号/描边——用户显式要求软字幕也要有样式）。
/// PlayRes=输出帧几何，字号等比输出尺寸——播放器渲染比例与烧录版一致
pub fn generate_for_mux(src: &Path, job: &Job, preset: &Preset, out: &Path) -> anyhow::Result<usize> {
    let events = prepare_events(src, job.seek_secs)?;
    let w = preset.video.width.max(2);
    let h = preset.video.height.max(2);
    let layout = AssLayout::Flat { width: w, height: h };
    let style = final_style(job, preset);
    let ass = generate_ass(&events, layout, &style);
    write_ass(out, ass)?;
    Ok(events.len())
}

/// 预览专用 ASS（#6）：按**源视频几何**布局——PlayRes=源尺寸、视差/字号按比例缩放。
/// 输出用 ASS 是按预设输出几何生成的；直接渲染在源帧上会因 aspect 失真
/// 导致换行失控/字号比例失调（用户截图的"满屏大字"）。预览必须独立布局。
///
/// - events 不做过期平移（预览管道 -copyts 保留原始时间轴）
/// - layout：SBS 源=左右眼边距盒（源坐标），其余=flat
/// - 字号/视差/边距按高度比缩放，保持与输出一致的视觉比例
pub fn generate_for_preview(
    src: &Path,
    job: &Job,
    preset: &Preset,
    src_w: u32,
    src_h: u32,
    out: &Path,
) -> anyhow::Result<usize> {
    use crate::subtitles::sbs_ass::{generate_ass, AssLayout};
    let bytes = read_file_limited(src, MAX_SUBTITLE_FILE_BYTES)
        .with_context(|| format!("无法读取字幕文件: {}", src.display()))?;
    let text = decode_to_utf8(&bytes);
    let events = parse_any(&text, src)?;
    if events.is_empty() {
        return Err(anyhow!("字幕文件无有效事件: {}", src.display()));
    }

    // #1：半宽/半高格式的存储帧压扁——预览管道会拉伸恢复正常宽高比，
    // ASS 必须按**拉伸后**几何生成，否则字幕字形随帧压扁（显乱根因）
    let (fx, fy) = job.effective_input3d().unsquish_factors();
    let geo_w = (src_w as f64 * fx) as u32;
    let geo_h = (src_h as f64 * fy) as u32;

    // 缩放因子：输出几何 → 源几何（垂直字号/边距用垂直比，水平视差用水平比）
    // 零尺寸预设（3d-convert 跟随源）：输出几何=源帧几何——src 尺寸即答案
    let out_h = if preset.video.height == 0 { src_h as f32 } else { preset.video.height.max(2) as f32 };
    let scale = (geo_h as f32 / out_h).max(0.1);
    let out_w = if preset.video.width == 0 { src_w as f32 } else { preset.video.width.max(2) as f32 };
    let scale_x = (geo_w as f32 / out_w).max(0.1);

    // 预览布局跟随**输入**几何：SBS 输入=双眼边距盒，其他=flat
    use crate::input3d::Input3DFormat as I3d;
    let input_is_sbs = matches!(
        job.effective_input3d(),
        I3d::Sbs | I3d::SbsReversed | I3d::SbsHalf | I3d::SbsHalfReversed | I3d::Auto
    ) && src_w >= src_h; // 宽 Frame 才是 SBS（Auto 时按几何启发）
    let depth_scaled = (job.subtitles.depth_px.unwrap_or(0) as f32 * scale_x) as i32;
    let layout = if preset.meta.requires_sbs && input_is_sbs {
        AssLayout::Sbs { width: geo_w, height: geo_h, depth_px: depth_scaled }
    } else {
        AssLayout::Flat { width: geo_w, height: geo_h }
    };

    // 字号/边距同比缩放——视觉比例与输出一致
    let mut style = final_style(job, preset);
    style.font_size = ((style.font_size as f32 * scale).round() as u32).max(8);
    style.margin_v = ((style.margin_v as f32 * scale).round() as u32).max(4);
    style.outline_width = (style.outline_width * scale).max(0.5);

    let ass = generate_ass(&events, layout, &style);
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::write(out, ass).with_context(|| format!("无法写入 ASS: {}", out.display()))?;
    Ok(events.len())
}

/// 按扩展名/内容解析字幕文本为事件列表
pub fn parse_any(text: &str, src: &Path) -> anyhow::Result<Vec<SubtitleEvent>> {
    let ext = src.extension().and_then(|e| e.to_str()).map(|s| s.to_lowercase());
    match ext.as_deref() {
        Some("ass") | Some("ssa") => parse_ass_dialogues(text),
        Some("srt") => parse_srt(text),
        _ => {
            // 内容嗅探：ASS 有 [Script Info]，SRT 有 --> 序号结构
            if text.contains("[Script Info]") || text.contains("[V4+ Styles]") || text.contains("[V4 Styles]") {
                parse_ass_dialogues(text)
            } else {
                parse_srt(text)
            }
        }
    }
}

/// 极简 ASS Dialogue 提取：开始/结束/文本（剥离覆盖标签）
/// 用于外挂 .ass 文件；复杂嵌入式样式不归一化，仅提取纯文本内容
pub fn parse_ass_dialogues(text: &str) -> anyhow::Result<Vec<SubtitleEvent>> {
    let mut events = Vec::new();
    let mut format_fields: Vec<String> = Vec::new();
    let mut in_events = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_events = trimmed.to_lowercase().starts_with("[events");
            continue;
        }
        if !in_events {
            continue;
        }
        if let Some(fmt) = trimmed.strip_prefix("Format:") {
            format_fields = fmt.split(',').map(|s| s.trim().to_lowercase()).collect();
            continue;
        }
        if let Some(dialogue) = trimmed.strip_prefix("Dialogue:")
            && let Some(ev) = parse_dialogue_line(dialogue, &format_fields) {
                events.push(ev);
            }
    }
    Ok(events)
}

fn parse_dialogue_line(line: &str, format_fields: &[String]) -> Option<SubtitleEvent> {
    // Dialogue: Layer,Start,End,Style,Name,MarginL,MarginR,MarginV,Effect,Text
    // Text 是最后一个字段，可能含逗号 —— 按 format 字段数分割
    let nfields = if format_fields.is_empty() { 10 } else { format_fields.len() };
    let parts: Vec<&str> = line.splitn(nfields, ',').collect();
    if parts.len() < nfields {
        return None;
    }
    let idx = |name: &str, default: usize| -> usize {
        format_fields.iter().position(|f| f == name).unwrap_or(default)
    };
    let start_idx = idx("start", 1);
    let end_idx = idx("end", 2);
    let text_idx = idx("text", nfields - 1);
    let start = parse_ass_time(parts.get(start_idx)?.trim())?;
    let end = parse_ass_time(parts.get(end_idx)?.trim())?;
    let raw_text = parts.get(text_idx)?;
    let clean = strip_ass_overrides(raw_text);
    if clean.trim().is_empty() {
        return None;
    }
    let lines: Vec<String> = clean.split("\\N").flat_map(|l| l.split("\\n")).map(|s| s.to_string()).collect();
    Some(SubtitleEvent { start_ms: start, end_ms: end, lines })
}

/// ASS 时间 "H:MM:SS.cc" → 毫秒
/// 小数部分语义：≤2 位=厘秒（ASS 规范）；≥3 位按十进制分数解析
/// （前两位厘秒+第三位起毫秒）——畸形 `.456` 若按整串当厘秒直乘会放大
/// ~10 倍（456cs=4.56s 而非 456ms，v1.0.12 审计修复）
pub fn parse_ass_time(ts: &str) -> Option<u64> {
    let mut parts = ts.splitn(2, '.');
    let hms = parts.next()?;
    let frac_ms: u64 = parts.next().map(|s| {
        let digits: String = s.chars().filter(|c| c.is_ascii_digit()).take(6).collect();
        if digits.is_empty() {
            return 0;
        }
        let n: u64 = digits.parse().unwrap_or(0);
        if digits.len() <= 2 {
            n * 10
        } else {
            n / 10u64.pow((digits.len() - 3) as u32)
        }
    }).unwrap_or(0);
    let segs: Vec<&str> = hms.split(':').collect();
    if segs.len() != 3 {
        return None;
    }
    let h: u64 = segs[0].trim().parse().ok()?;
    let m: u64 = segs[1].trim().parse().ok()?;
    let s: u64 = segs[2].trim().parse().ok()?;
    h.checked_mul(3_600_000)?
        .checked_add(m.checked_mul(60_000)?)?
        .checked_add(s.checked_mul(1_000)?)?
        .checked_add(frac_ms)
}

/// 剥离 ASS 覆盖标签 {\pos(100,200)} 等
fn strip_ass_overrides(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth: u32 = 0;
    for c in text.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// 确保输出目录存在并返回输出文件路径
/// 预设名描述标签（#10）：连字符分段反转点连——"3ds-sbs"→"sbs.3ds"，"psp"→"psp"
pub fn preset_name_tag(preset_id: &str) -> String {
    let mut parts: Vec<&str> = preset_id.split('-').collect();
    parts.reverse();
    parts.join(".")
}

/// 派生输出文件名（不含扩展名）：自定义优先，否则 输入stem.预设tag（#10）
/// 用户自定义输出名消毒——防路径穿越+非法字符（v0.5.0 审计）
pub fn sanitize_output_stem(s: &str) -> String {
    let mut out: String = s
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0'..='\x1f' => '_',
            other => other,
        })
        .collect();
    // .. 压平（防目录逃逸——分隔符已死但有边角：".."本身）
    while out.contains("..") {
        out = out.replace("..", "_");
    }
    // 前导点剥除（Unix 隐藏文件语义——用户不预期输出隐藏文件）
    let out = out.trim_start_matches('.').to_string();
    if out.is_empty() { "output".into() } else { out }
}

pub fn output_stem_for(job: &Job, preset: &Preset) -> String {
    if let Some(custom) = &job.output_name
        && !custom.trim().is_empty() {
            // v0.5.0 审计修复：用户输入直接拼路径——`/`、`\`、`..` 成分会逃逸
            // 输出目录（路径穿越）。macOS 用户尤其容易误输斜杠（Finder 文件名
            // 显示语义）。消毒：分隔符/控制字符→下划线，.. 压平，前导点剥除
            return sanitize_output_stem(custom.trim());
        }
    // 远程条目（URL Relay 队列合并）——input 是 URL 无文件茎，标题即命名；
    // 消毒同款不变量（标题可含 /\.. 等——B站标题啥都有）
    let stem = if let Some(r) = &job.remote {
        sanitize_output_stem(&r.title)
    } else {
        job.input.file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "output".into())
    };
    format!("{}.{}", stem, preset_name_tag(&preset.meta.id))
}

pub fn output_path_for(job: &Job, preset: &Preset, output_root: &Path) -> PathBuf {
    let stem = output_stem_for(job, preset);
    let suffix = if let Some(d) = job.demo_secs {
        format!("_demo{}s", d)
    } else {
        String::new()
    };
    let dir = if job.is_demo() {
        output_root.join("demo")
    } else {
        output_root.join(&preset.output.subdir)
    };
    dir.join(format!("{}{}.{}", stem, suffix, preset.container.extension))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_ASS: &str = r#"[Script Info]
Title: test

[V4+ Styles]
Format: Name, Fontname, Fontsize
Style: Default,Arial,20

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:01.00,0:00:03.00,Default,,0,0,0,,{\pos(100,200)}Hello, world
Dialogue: 0,0:00:04.00,0:00:06.50,Default,,0,0,0,,两行\N测试
"#;

    #[test]
    fn sanitize_output_stem_blocks_traversal() {
        // v0.5.0 审计回归：安全不变量——输出不含分隔符、不以前导点开头、非空
        for evil in ["../evil", "a/b\\c", "..", "...hidden", "../../etc/passwd", "a\x00b"] {
            let out = sanitize_output_stem(evil);
            assert!(!out.contains('/'), "{evil:?} → {out:?} 含斜杠");
            assert!(!out.contains('\\'), "{evil:?} → {out:?} 含反斜杠");
            assert!(!out.starts_with('.'), "{evil:?} → {out:?} 前导点");
            assert!(!out.contains(".."), "{evil:?} → {out:?} 残留双点");
            assert!(!out.is_empty(), "{evil:?} → 空");
        }
        // 正常名不受损
        assert_eq!(sanitize_output_stem("正常文件名"), "正常文件名");
        assert_eq!(sanitize_output_stem("movie.2024"), "movie.2024");
        assert_eq!(sanitize_output_stem("a b-c_d"), "a b-c_d");
        assert_eq!(sanitize_output_stem(""), "output");
    }

    #[test]
    fn parse_ass_events() {
        let events = parse_ass_dialogues(SAMPLE_ASS).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].start_ms, 1000);
        assert_eq!(events[0].end_ms, 3000);
        // 覆盖标签剥离，逗号保留（Text 字段完整）
        assert_eq!(events[0].lines, vec!["Hello, world"]);
        assert_eq!(events[1].lines.len(), 2);
        assert_eq!(events[1].end_ms, 6500);
    }

    #[test]
    fn ass_time_parsing() {
        assert_eq!(parse_ass_time("0:00:01.00"), Some(1000));
        assert_eq!(parse_ass_time("1:23:45.67"), Some(5_025_670));
        assert_eq!(parse_ass_time("bad"), None);
    }

    /// 畸形小数位回归锁（2026-12-17 审计修复）——≥3 位按十进制分数解析，
    /// 不得按整串当厘秒直乘（.456 曾=4.56s 错位）；≤2 位保持厘秒语义
    #[test]
    fn ass_time_fraction_digits() {
        assert_eq!(parse_ass_time("0:00:01.5"), Some(1050), "1 位=厘秒 5cs=50ms");
        assert_eq!(parse_ass_time("0:00:01.45"), Some(1450), "2 位=45cs=450ms");
        assert_eq!(parse_ass_time("0:00:01.456"), Some(1456), "3 位=456ms 非 4.56s");
        assert_eq!(parse_ass_time("0:00:01.4567"), Some(1456), "4+ 位截断到毫秒");
        assert_eq!(parse_ass_time("0:00:01.005"), Some(1005), "0.005s=5ms");
        assert_eq!(parse_ass_time("0:00:01."), Some(1000), "空小数=0");
        assert_eq!(parse_ass_time("9999999999999:00:00.00"), None,
            "小时换算溢出必须拒绝，不能 panic 或 wrap");
    }

    #[test]
    fn override_stripping() {
        assert_eq!(strip_ass_overrides("{\\pos(1,2)}text"), "text");
        assert_eq!(strip_ass_overrides("a{\\b1}b{\\b0}c"), "abc");
    }

    #[test]
    fn output_paths() {
        use crate::input3d::Input3DFormat;
        let reg = crate::presets::PresetRegistry::load_with_user_dir(PathBuf::from("/nonexistent")).unwrap();
        let preset = reg.get("3ds-sbs").unwrap();
        let mut job = Job::new(1, PathBuf::from("/movies/film name.mkv"), "3ds-sbs".into());
        job.input3d = Input3DFormat::Sbs;
        let root = Path::new("/out");
        // #10：默认派生名 = 输入stem.预设tag（3ds-sbs → sbs.3ds）
        let p = output_path_for(&job, preset, root);
        // v0.7.1：3ds-sbs 容器 mkv 化（StereoMode 元素唯一载体——mp4 保不住）
        assert_eq!(p, PathBuf::from("/out/3DS/film name.sbs.3ds.mkv"));
        job.demo_secs = Some(10);
        let p2 = output_path_for(&job, preset, root);
        assert_eq!(p2, PathBuf::from("/out/demo/film name.sbs.3ds_demo10s.mkv"));
        // 自定义输出名覆盖派生
        job.output_name = Some("我的电影.final".into());
        let p3 = output_path_for(&job, preset, root);
        assert_eq!(p3, PathBuf::from("/out/demo/我的电影.final_demo10s.mkv"));
        // 预设 tag 规则：连字符分段反转点连
        assert_eq!(preset_name_tag("3ds-sbs"), "sbs.3ds");
        assert_eq!(preset_name_tag("psp"), "psp");
        assert_eq!(preset_name_tag("3ds-2d"), "2d.3ds");
    }

    #[test]
    fn seek_shifts_subtitle_timeline() {
        let dir = std::env::temp_dir().join("retrovid-seekshift-test");
        std::fs::create_dir_all(&dir).unwrap();
        let srt = dir.join("in.srt");
        std::fs::write(&srt, "1
00:00:05,000 --> 00:00:08,000\n早事件

2
00:00:15,000 --> 00:00:18,000
晚事件
").unwrap();
        let out = dir.join("out.ass");
        let mut job = crate::queue::Job::new(1, std::path::PathBuf::from("/x.mkv"), "3ds-2d".into());
        job.seek_secs = Some(10.0);
        let reg = crate::presets::PresetRegistry::load_with_user_dir(std::path::PathBuf::from("/nonexistent")).unwrap();
        let preset = reg.get("3ds-2d").unwrap().clone();
        generate_for_job(&srt, &job, &preset, &out).unwrap();
        let ass = std::fs::read_to_string(&out).unwrap();
        assert!(!ass.contains("早事件"), "seek 前事件应被丢弃");
        assert!(ass.contains("晚事件"), "seek 后事件保留");
        assert!(ass.contains("0:00:05.00"), "事件平移到 5s");
    }

    #[test]
    fn seek_clamps_straddling_event() {
        let dir = std::env::temp_dir().join("retrovid-seekclamp-test");
        std::fs::create_dir_all(&dir).unwrap();
        let srt = dir.join("in.srt");
        std::fs::write(&srt, "1
00:00:08,000 --> 00:00:12,000
跨界
").unwrap();
        let out = dir.join("out.ass");
        let mut job = crate::queue::Job::new(1, std::path::PathBuf::from("/x.mkv"), "3ds-2d".into());
        job.seek_secs = Some(10.0);
        let reg = crate::presets::PresetRegistry::load_with_user_dir(std::path::PathBuf::from("/nonexistent")).unwrap();
        let preset = reg.get("3ds-2d").unwrap().clone();
        generate_for_job(&srt, &job, &preset, &out).unwrap();
        let ass = std::fs::read_to_string(&out).unwrap();
        assert!(ass.contains("0:00:00.00"), "跨界事件起始截断到 0");
        assert!(ass.contains("0:00:02.00"), "结束时间 12-10=2s");
    }
}

#[cfg(test)]
mod seek_window_tests {
    #[test]
    fn empty_seek_window_is_not_error() {
        // v0.5.3：字幕事件全部在 seek 点之前 → 优雅空而非报错
        let dir = std::env::temp_dir().join(format!("rv-seekwin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let srt = dir.join("early.srt");
        std::fs::write(&srt, "1\n00:00:01,000 --> 00:00:02,000\n早段字幕\n").unwrap();
        // seek 60s——字幕在 1-2s 全部在窗口前
        let job_seek = Some(60.0);
        let events = super::prepare_events_pub_for_test(&srt, job_seek);
        assert!(events.is_ok(), "空窗口不得报错: {:?}", events.err());
        assert!(events.unwrap().is_empty(), "事件应全被平移丢弃");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
