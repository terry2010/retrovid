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
    /// OU 3D 输出（v0.5.1 补全）：总 width × height，每眼 height/2 上下堆叠。
    /// 深度视差**恒为水平方向**（与眼图排布无关——人眼是水平间距）：
    /// 上=左眼副本右移，下=右眼副本左移
    Ou { width: u32, height: u32, depth_px: i32 },
}

/// 生成布局感知的 ASS 文档
///
/// - 2D：每条字幕一条 Dialogue，底部居中
/// - SBS：每条字幕**两条 Dialogue**——左右半区各一份（屏幕平面 + depth_px 视差）
pub fn generate_ass(events: &[SubtitleEvent], layout: AssLayout, style: &AssStyleSpec) -> String {
    let style = &sanitize_style(style);
    let (width, height) = match layout {
        AssLayout::Flat { width, height } => (width, height),
        AssLayout::Sbs { width, height, .. } => (width, height),
        AssLayout::Ou { width, height, .. } => (width, height),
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
        font = sanitize_font_name(&style.font_name),
        size = style.font_size,
        primary = style.primary_color,
        outline = style.outline_color,
        ow = style.outline_width,
        mv = style.margin_v,
    );

    for ev in events {
        // 边距约束定位（不用 \\pos）：libass 在边距盒内换行+居中——
        // 长行限制在单眼宽度内，杜绝两眼副本中间重叠（\\pos 不换行会溢出）
        let margin_sets = dialogue_margins(layout, style.margin_v);
        for (ml, mr, mv) in margin_sets {
            let text = escape_ass_text(&ev.text_ass());
            out.push_str(&format!(
                "Dialogue: 0,{},{},Default,,{},{},{},,{{\\an2}}{}\n",
                ass_timestamp(ev.start_ms),
                ass_timestamp(ev.end_ms),
                ml, mr, mv,
                text,
            ));
        }
    }
    out
}

/// 计算每条字幕的 (MarginL, MarginR, MarginV) 列表（2D=一组，SBS=左右眼两组）
/// 边距盒限定在单眼区域内→libass 自动换行且居中于该眼；
/// 视差通过边距盒整体平移实现
fn dialogue_margins(layout: AssLayout, margin_v: u32) -> Vec<(i32, i32, i32)> {
    match layout {
        AssLayout::Flat { .. } => {
            vec![(20, 20, margin_v as i32)]
        }
        AssLayout::Sbs { width, depth_px, .. } => {
            let eye_w = (width / 2) as i32;
            let side = 12; // 眼内侧边距
            let shift = depth_px / 2;
            let mv = margin_v as i32;
            // 正 depth = 出屏 = 负视差：左眼边距盒右移，右眼边距盒左移
            vec![
                (side + shift, eye_w + side - shift, mv),           // 左眼盒：[side+s, eye_w-side+s]
                (eye_w + side - shift, side + shift, mv),           // 右眼盒：[eye_w+side-s, w-side-s]
            ]
        }
        AssLayout::Ou { height, depth_px, .. } => {
            let side = 20;
            let shift = depth_px / 2;
            let mv = margin_v as i32;
            let eye_h = (height / 2) as i32;
            // 视差水平方向（人眼水平间距——与上下排布无关）：
            // 上=左眼，盒右移；下=右眼，盒左移。垂直定位用 MarginV：
            // \an2 底对齐——下眼 MarginV=mv（距帧底），上眼须抬到上半区底部=eye_h+mv
            vec![
                (side + shift, side - shift, eye_h + mv),   // 上眼（左）：上半区底+水平右移
                (side - shift, side + shift, mv),           // 下眼（右）：帧底+水平左移
            ]
        }
    }
}

/// ASS 文本转义：花括号等特殊字符
fn escape_ass_text(text: &str) -> String {
    // ASS 中 {} 是覆盖标签定界符——字面花括号须替换否则被 libass 吞作标签。
    // 用全角花括号（U+FF5B/FF5D）——视觉与原字符几乎一致，保真度最高的通行做法
    text.replace('{', "｛").replace('}', "｝")
}

/// 字体名消毒——ASS Style 行与 force_style 串均为逗号分隔结构，
/// 用户可编辑字段含逗号/换行/冒号/控制字符会破坏整体格式或注入额外行。
/// 剔除结构性字符与控制字符而非拒绝——字体名几乎不可能合法含这些字符
pub fn sanitize_font_name(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, ',' | '\n' | '\r' | ':' | ';' | '=') && *c >= ' ' && *c != '\x7f')
        .collect()
}

/// ASS 颜色字段消毒——只接受 `&H[0-9A-Fa-f]{1,8}&?`；非法值回退默认色。
/// Style 行是逗号分隔结构，颜色字段原样拼接时换行/逗号可注入额外 Style/Event 行。
pub fn sanitize_color(value: &str, fallback: &str) -> String {
    let t = value.trim();
    let Some(rest) = t.strip_prefix("&H") else { return fallback.to_string() };
    let hex = rest.strip_suffix('&').unwrap_or(rest);
    if hex.is_empty() || hex.len() > 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return fallback.to_string();
    }
    t.to_string()
}

fn sanitize_outline_width(width: f32) -> f32 {
    if width.is_finite() { width.clamp(0.0, 100.0) } else { 2.0 }
}

/// 生成/覆盖前统一夹紧样式数值与净化字符串（与 Android AssGenerator 对齐）
pub fn sanitize_style(style: &AssStyleSpec) -> AssStyleSpec {
    AssStyleSpec {
        font_name: sanitize_font_name(&style.font_name),
        font_size: style.font_size.clamp(1, 512),
        primary_color: sanitize_color(&style.primary_color, "&H00FFFFFF"),
        outline_color: sanitize_color(&style.outline_color, "&H00000000"),
        outline_width: sanitize_outline_width(style.outline_width),
        margin_v: style.margin_v.clamp(0, 4096),
        bold: style.bold,
    }
}

/// libass force_style 字符串（注入用户样式覆盖）
pub fn force_style_string(style: &AssStyleSpec) -> String {
    let style = sanitize_style(style);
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
    /// escape_filter_path 语义锁（2026-12-16 八轮审计）——bare 字符集
    /// [a-z0-9_.] 恒等；特殊字符恰一次转义（双重应用必产生 \\ 序列=
    /// 调用侧结构 bug 的探针——command.rs fallback 双重转义修复的锁定）
    #[test]
    fn escape_filter_path_single_application_semantics() {
        use super::escape_filter_path;
        // bare 文件名字符集恒等（生产可达路径——设计保证无转义需求）
        assert_eq!(escape_filter_path("burn_12345.ass"), "burn_12345.ass");
        // 特殊字符恰一层反斜杠
        assert_eq!(escape_filter_path("a:b"), "a\\:b");
        assert_eq!(escape_filter_path("it's"), "it\\'s");
        // 双重应用产生双倍反斜杠——证明不可叠加（结构纪律：调用点单点转义）
        let once = escape_filter_path("a:b");
        let twice = escape_filter_path(&once);
        assert_ne!(once, twice, "转义非幂等——调用点必须恰一次");
        assert!(twice.contains("\\\\"), "双重应用必含反斜杠倍增");
    }

    #[test]
    fn font_name_sanitized_against_structure_injection() {
        // v1.0.1 审计修复回归锁——用户可编辑字体名含逗号/换行会破坏
        // ASS Style 行与 force_style 串的逗号分隔结构（转换谜语失败）
        assert_eq!(sanitize_font_name("Arial,Hello"), "ArialHello");
        assert_eq!(sanitize_font_name("Font\nInjection"), "FontInjection");
        assert_eq!(sanitize_font_name("a:b;c=d"), "abcd");
        // 正常名无损——空格/连字符/汉字全保留
        assert_eq!(sanitize_font_name("PingFang SC"), "PingFang SC");
        assert_eq!(sanitize_font_name("Hiragino Sans"), "Hiragino Sans");
        // force_style 集成层——注入字体名不破坏键值结构
        let spec = AssStyleSpec { font_name: "Evil,FontSize=999".into(), ..Default::default() };
        let fs = force_style_string(&spec);
        assert!(!fs.contains("FontSize=999,FontSize"), "注入键不得存活: {fs}");
        assert!(fs.contains("FontName=EvilFontSize999"));
    }

    /// ASS 样式注入与数值越界回归锁（对齐 Android 1.3.0.2 审计修复）
    #[test]
    fn style_sanitized_against_injection_and_bounds() {
        assert_eq!(sanitize_color("&H00FFFFFF", "&H00FFFFFF"), "&H00FFFFFF");
        assert_eq!(sanitize_color(" &HFF00FF& ", "x"), "&HFF00FF&");
        assert_eq!(sanitize_color("red", "&H00000000"), "&H00000000");
        assert_eq!(
            sanitize_color("&HFFFFFF\nDialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,pwn", "&H00FFFFFF"),
            "&H00FFFFFF",
            "换行注入必须回退默认色"
        );
        let bad = AssStyleSpec {
            font_name: "Arial\nDialogue:\u{0007}".into(),
            font_size: 9999,
            primary_color: "&HFFFFFF\rStyle: Evil,1,2,3".into(),
            outline_color: "&H00000000\n[Events]".into(),
            outline_width: 1e9,
            margin_v: 999_999,
            bold: true,
        };
        let ass = generate_ass(
            &sample_events(),
            AssLayout::Flat { width: 1920, height: 1080 },
            &bad,
        );
        assert_eq!(ass.matches("Style:").count(), 1, "不得注入额外 Style 行");
        assert!(!ass.contains("Evil"), "注入颜色内容不得存活");
        assert!(!ass.contains('\u{0007}'), "控制字符必须过滤");
        assert!(ass.contains("&H00FFFFFF"), "非法主色回退默认白");
        assert!(ass.contains("&H00000000"), "非法描边色回退默认黑");
        assert!(ass.contains(",512,"), "字号上限 512");
        let zero = sanitize_style(&AssStyleSpec { font_size: 0, ..Default::default() });
        assert_eq!(zero.font_size, 1, "字号下限 1");
        assert!(ass.contains(",100.0,"), "描边上限 100.0");
        assert!(ass.contains(",4096,1\n"), "MarginV 上限 4096");
        let fs = force_style_string(&bad);
        assert!(!fs.contains('\n'), "force_style 不得被换行注入破坏");
        assert!(fs.contains("FontSize=512"));
        assert!(fs.contains("Outline=100.0"));
        assert!(fs.contains("MarginV=4096"));
        assert!(fs.contains("PrimaryColour=&H00FFFFFF"));
        let nan = AssStyleSpec { outline_width: f32::NAN, ..Default::default() };
        assert_eq!(sanitize_style(&nan).outline_width, 2.0, "非有限描边回退默认值");
    }

    #[test]
    fn ou_margins() {
        // v0.5.1 回归：OU 布局两副本——上眼抬升+水平视差
        let margins = dialogue_margins(
            AssLayout::Ou { width: 1920, height: 1080, depth_px: 8 },
            20,
        );
        assert_eq!(margins.len(), 2, "OU 必须双副本");
        let (top_ml, top_mr, top_mv) = margins[0];
        let (bot_ml, bot_mr, bot_mv) = margins[1];
        // 上眼 MarginV = 眼高+边距（抬到上半区底部）
        assert_eq!(top_mv, 540 + 20);
        assert_eq!(bot_mv, 20);
        // 水平视差：上（左）眼右移=ml 增大 mr 减小；下（右）眼相反
        assert!(top_ml > bot_ml, "上眼盒应右移: {top_ml} vs {bot_ml}");
        assert!(top_mr < bot_mr, "上眼 mr 应减小");
    }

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
        // 2 条事件 = 2 行 Dialogue（边距约束定位，无 \\pos）
        assert_eq!(ass.matches("Dialogue:").count(), 2);
        assert!(ass.contains("Default,,20,20,"));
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
        // width=800 eye_w=400 side=12：左眼盒 MarginL=12 MarginR=412，右眼盒互换
        assert!(ass.contains("Default,,12,412,"), "左眼边距: {}", ass);
        assert!(ass.contains("Default,,412,12,"), "右眼边距");
    }

    #[test]
    fn sbs_depth_shifts_positions() {
        // depth = +20（出屏）shift=+10：左眼盒右移 (22,402)，右眼盒左移 (402,22)
        let ass = generate_ass(
            &sample_events(),
            AssLayout::Sbs { width: 800, height: 240, depth_px: 20 },
            &AssStyleSpec::default(),
        );
        assert!(ass.contains("Default,,22,402,"), "左眼盒右移: {}", ass);
        assert!(ass.contains("Default,,402,22,"), "右眼盒左移");
        // depth = -20（入屏）shift=-10：(2,422)/(422,2)
        let ass2 = generate_ass(
            &sample_events(),
            AssLayout::Sbs { width: 800, height: 240, depth_px: -20 },
            &AssStyleSpec::default(),
        );
        assert!(ass2.contains("Default,,2,422,"));
        assert!(ass2.contains("Default,,422,2,"));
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
