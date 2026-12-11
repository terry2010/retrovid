use super::srt::{ass_timestamp, SubtitleEvent};

/// 生成 ASS 的样式参数（来自预设/Job 合并后的最终值）
#[derive(Debug, Clone)]
pub struct AssStyleSpec {
    pub font_name: String,
    pub font_size: u32,
    pub primary_color: String,   // ASS &HAABBGGRR
    pub outline_color: String,
    pub outline_width: f32,
    pub margin_v: u32,
    pub bold: bool,
}

impl Default for AssStyleSpec {
    fn default() -> Self {
        Self {
            font_name: "sans-serif".into(),
            font_size: 32,
            primary_color: "&H00FFFFFF".into(),
            outline_color: "&H00000000".into(),
            outline_width: 2.0,
            margin_v: 20,
            bold: true,
        }
    }
}

/// 输出布局
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AssLayout {
    /// 2D 平面输出：width × height
    Flat { width: u32, height: u32 },
    /// SBS 3D 输出：总 width × height，每眼 width/2；
    /// depth_px 正=出屏（负视差：左副本右移/右副本左移），负=入屏
    Sbs { width: u32, height: u32, depth_px: i32 },
}

/// 生成布局感知的 ASS 文档
///
/// - 2D：每条字幕一条 Dialogue，底部居中
/// - SBS：每条字幕**两条 Dialogue**——左右半区各一份（屏幕平面 + depth_px 视差）
pub fn generate_ass(events: &[SubtitleEvent], layout: AssLayout, style: &AssStyleSpec) -> String {
    let (width, height) = match layout {
        AssLayout::Flat { width, height } => (width, height),
        AssLayout::Sbs { width, height, .. } => (width, height),
    };

    let bold = if style.bold { -1 } else { 0 };
    let mut out = format!(
        "[Script Info]\n\
Title: RetroVid generated\n\
ScriptType: v4.00+\n\
PlayResX: {width}\n\
PlayResY: {height}\n\
ScaledBorderAndShadow: yes\n\
\n\
[V4+ Styles]\n\
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, \
Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, \
Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n\
Style: Default,{font},{size},{primary},&H000000FF,{outline},&H00000000,\
{bold},0,0,0,100,100,0,0,1,{ow:.1},0,2,20,20,{mv},1\n\
\n\
[Events]\n\
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
        font = style.font_name,
        size = style.font_size,
        primary = style.primary_color,
        outline = style.outline_color,
        ow = style.outline_width,
        mv = style.margin_v,
    );

    for ev in events {
        let positions = dialogue_positions(layout, style.margin_v);
        for (x, y) in positions {
            let text = escape_ass_text(&ev.text_ass());
            out.push_str(&format!(
                "Dialogue: 0,{},{},Default,,0,0,0,,{{\\an2\\pos({:.0},{:.0})}}{}\n",
                ass_timestamp(ev.start_ms),
                ass_timestamp(ev.end_ms),
                x, y,
                text,
            ));
        }
    }
    out
}

/// 计算每条字幕的 (x,y) 位置列表（2D=一个位置，SBS=左右眼两个位置）
fn dialogue_positions(layout: AssLayout, margin_v: u32) -> Vec<(f32, f32)> {
    match layout {
        AssLayout::Flat { width, height } => {
            vec![(width as f32 / 2.0, height as f32 - margin_v as f32)]
        }
        AssLayout::Sbs { width, height, depth_px } => {
            let eye_w = width as f32 / 2.0;
            let y = height as f32 - margin_v as f32;
            let shift = depth_px as f32 / 2.0;
            // 正 depth = 出屏 = 负视差：左副本右移(+shift)，右副本左移(-shift)
            let left_cx = eye_w / 2.0;
            let right_cx = eye_w + eye_w / 2.0;
            vec![
                (left_cx + shift, y),
                (right_cx - shift, y),
            ]
        }
    }
}

/// ASS 文本转义：花括号等特殊字符
fn escape_ass_text(text: &str) -> String {
    // ASS 中 {} 是覆盖标签定界符；字幕文本中的字面花括号需替换
    text.replace('{', "（").replace('}', "）")
}

/// libass force_style 字符串（注入用户样式覆盖）
pub fn force_style_string(style: &AssStyleSpec) -> String {
    format!(
        "FontName={},FontSize={},PrimaryColour={},OutlineColour={},Outline={:.1},Bold={},MarginV={}",
        style.font_name,
        style.font_size,
        style.primary_color,
        style.outline_color,
        style.outline_width,
        if style.bold { 1 } else { 0 },
        style.margin_v,
    )
}

/// ffmpeg filtergraph 中的文件名转义（subtitles 滤镜用）
/// 规则：\ : ' % 需反斜杠转义，整体单引号包裹
pub fn escape_filter_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 8);
    for c in path.chars() {
        match c {
            '\\' | ':' | '\'' | '%' | ',' | '[' | ']' | ';' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_events() -> Vec<SubtitleEvent> {
        vec![
            SubtitleEvent { start_ms: 1000, end_ms: 3000, lines: vec!["你好".into()] },
            SubtitleEvent { start_ms: 4000, end_ms: 6000, lines: vec!["两行".into(), "测试".into()] },
        ]
    }

    #[test]
    fn flat_layout_single_dialogue() {
        let ass = generate_ass(&sample_events(), AssLayout::Flat { width: 960, height: 544 }, &AssStyleSpec::default());
        assert!(ass.contains("PlayResX: 960"));
        assert!(ass.contains("PlayResY: 544"));
        // 2 条事件 = 2 行 Dialogue
        assert_eq!(ass.matches("Dialogue:").count(), 2);
        assert!(ass.contains("\\pos(480,"));
        // 多行用 \N 连接
        assert!(ass.contains("两行\\N测试"));
        // 时间格式正确
        assert!(ass.contains("0:00:01.00"));
        assert!(ass.contains("0:00:03.00"));
    }

    #[test]
    fn sbs_layout_doubles_dialogues() {
        let ass = generate_ass(
            &sample_events(),
            AssLayout::Sbs { width: 800, height: 240, depth_px: 0 },
            &AssStyleSpec::default(),
        );
        assert_eq!(ass.matches("Dialogue:").count(), 4); // 每事件两份
        assert!(ass.contains("\\pos(200,"));  // 左眼中心
        assert!(ass.contains("\\pos(600,"));  // 右眼中心
    }

    #[test]
    fn sbs_depth_shifts_positions() {
        // depth = +20（出屏）：左副本 +10 → 210，右副本 -10 → 590
        let ass = generate_ass(
            &sample_events(),
            AssLayout::Sbs { width: 800, height: 240, depth_px: 20 },
            &AssStyleSpec::default(),
        );
        assert!(ass.contains("\\pos(210,"), "左副本右移: {}", ass);
        assert!(ass.contains("\\pos(590,"), "右副本左移");
        // depth = -20（入屏）：左副本 190，右副本 610
        let ass2 = generate_ass(
            &sample_events(),
            AssLayout::Sbs { width: 800, height: 240, depth_px: -20 },
            &AssStyleSpec::default(),
        );
        assert!(ass2.contains("\\pos(190,"));
        assert!(ass2.contains("\\pos(610,"));
    }

    #[test]
    fn force_style() {
        let s = force_style_string(&AssStyleSpec::default());
        assert!(s.contains("FontSize=32"));
        assert!(s.contains("PrimaryColour=&H00FFFFFF"));
    }

    #[test]
    fn filter_path_escaping() {
        assert_eq!(escape_filter_path("/normal/path.srt"), "/normal/path.srt");
        assert_eq!(escape_filter_path("/path with space/a.srt"), "/path with space/a.srt");
        assert_eq!(escape_filter_path("C:\\subs\\a.srt"), "C\\:\\\\subs\\\\a.srt");
        assert_eq!(escape_filter_path("/weird:name/a.srt"), "/weird\\:name/a.srt");
    }
}
