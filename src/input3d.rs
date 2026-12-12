use serde::{Deserialize, Serialize};

/// 3D 输入格式（§4.4）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[derive(Default)]
pub enum Input3DFormat {
    #[default]
    Auto,
    /// 普通平面视频（非 3D——显式纠正错误检测）
    Flat2D,
    // SBS 家族
    Sbs,
    SbsReversed,
    SbsHalf,
    SbsHalfReversed,
    // OU 家族
    Ou,
    OuReversed,
    OuHalf,
    OuHalfReversed,
    // 红蓝家族
    AnaglyphRedCyan,
    AnaglyphRedBlue,
    AnaglyphRedGreen,
    // 交错家族（被动式 3D 电视录制/广播）
    InterleaveRows,
    InterleaveCols,
}


impl Input3DFormat {
    pub const ALL: &'static [Input3DFormat] = &[
        Self::Auto,
        Self::Flat2D,
        Self::Sbs,
        Self::SbsReversed,
        Self::SbsHalf,
        Self::SbsHalfReversed,
        Self::Ou,
        Self::OuReversed,
        Self::OuHalf,
        Self::OuHalfReversed,
        Self::AnaglyphRedCyan,
        Self::AnaglyphRedBlue,
        Self::AnaglyphRedGreen,
        Self::InterleaveRows,
        Self::InterleaveCols,
    ];

    /// 单眼（左眼内容）提取滤镜片段（#4 Mono2D 输出）——
    /// 从源帧裁出左眼区域并还原压扁，输出单一视频流（不带 pad 标签）
    pub fn mono_eye_filter(&self) -> String {
        match self {
            Self::Sbs | Self::Auto => "crop=iw/2:ih:0:0".into(),
            Self::SbsReversed => "crop=iw/2:ih:iw/2:0".into(),
            Self::SbsHalf => "crop=iw/2:ih:0:0,scale=iw*2:ih".into(),
            Self::SbsHalfReversed => "crop=iw/2:ih:iw/2:0,scale=iw*2:ih".into(),
            Self::Ou => "crop=iw:ih/2:0:0".into(),
            Self::OuReversed => "crop=iw:ih/2:0:ih/2".into(),
            Self::OuHalf => "crop=iw:ih/2:0:0,scale=iw:ih*2".into(),
            Self::OuHalfReversed => "crop=iw:ih/2:0:ih/2,scale=iw:ih*2".into(),
            Self::InterleaveRows => "stereo3d=irl:sbsl,crop=iw/2:ih:0:0".into(),
            Self::InterleaveCols => "stereo3d=icl:sbsl,crop=iw/2:ih:0:0".into(),
            // 红蓝/平面：无法几何分离——全帧直通
            _ => "null".into(),
        }
    }

    /// 预览拉伸因子（#1）：半宽/半高格式的存储帧是压扁的——
    /// 预览必须先拉伸恢复正常宽高比，否则字幕字形被压扁显乱
    /// 返回 (水平因子, 垂直因子)
    pub fn unsquish_factors(&self) -> (f64, f64) {
        match self {
            Self::SbsHalf | Self::SbsHalfReversed => (2.0, 1.0),
            Self::OuHalf | Self::OuHalfReversed => (1.0, 2.0),
            _ => (1.0, 1.0),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Flat2D => "2D (flat)",
            Self::Sbs => "SBS",
            Self::SbsReversed => "SBS Reversed",
            Self::SbsHalf => "HSBS",
            Self::SbsHalfReversed => "HSBS Reversed",
            Self::Ou => "OU",
            Self::OuReversed => "OU Reversed",
            Self::OuHalf => "HOU",
            Self::OuHalfReversed => "HOU Reversed",
            Self::AnaglyphRedCyan => "Red-Cyan",
            Self::AnaglyphRedBlue => "Red-Blue",
            Self::AnaglyphRedGreen => "Red-Green",
            Self::InterleaveRows => "Interlaced rows",
            Self::InterleaveCols => "Interlaced cols",
        }
    }

    pub fn is_ou_family(&self) -> bool {
        matches!(self, Self::Ou | Self::OuReversed | Self::OuHalf | Self::OuHalfReversed)
    }

    pub fn is_flat(&self) -> bool {
        matches!(self, Self::Flat2D)
    }

    pub fn is_anaglyph(&self) -> bool {
        matches!(self, Self::AnaglyphRedCyan | Self::AnaglyphRedBlue | Self::AnaglyphRedGreen)
    }

    /// 从 MKV/MP4 stereo_mode 元数据映射（ffprobe side data "stereo_mode" 字符串）
    pub fn from_stereo_mode(mode: &str) -> Option<Self> {
        match mode {
            "left_right" | "sbs" | "side_by_side" => Some(Self::Sbs),
            "right_left" => Some(Self::SbsReversed),
            "top_bottom" | "top-bottom" => Some(Self::Ou),
            "bottom_top" => Some(Self::OuReversed),
            // half 变体在元数据中通常不区分，无法细分时按全幅处理
            _ => None,
        }
    }

    /// 从文件名关键词推断（第二层兜底）
    pub fn from_filename(name: &str) -> Option<Self> {
        let n = name.to_lowercase();
        let has = |k: &str| n.contains(k);
        if has("hsbs") || has("half.sbs") || has("half-sbs") || has("h-sbs") || has("halfsbs") {
            return Some(Self::SbsHalf);
        }
        if has("hou") || has("half.ou") || has("half-ou") || has("halfou") || has("htab") {
            return Some(Self::OuHalf);
        }
        if has("sbs") || has("side.by.side") || has("side-by-side") || has("side_by_side") || has("3d.lr") {
            return Some(Self::Sbs);
        }
        if has("top.bottom") || has("top-bottom") || has(".ou.") || has("_ou_") || has("3d.ou")
            || has("overunder") || has("over-under") || has("3d.tb") || has("tab.") {
            return Some(Self::Ou);
        }
        if has("anaglyph") || has("红蓝") || has("redcyan") || has("red-cyan") || has("red_cyan") {
            return Some(Self::AnaglyphRedCyan);
        }
        if has("3d") {
            // 只有泛 3D 标记时默认 SBS（最常见的分布）
            return Some(Self::Sbs);
        }
        None
    }

    /// 生成拆分滤镜链：输出 [Leye_raw][Reye_raw] 两个 pad。
    ///
    /// 每眼链路（拆分后统一）：
    ///   [半幅还原] → AR 裁剪(≤5:3) → scale 适配 ≤400x240 → pad 400x240
    ///
    /// 注意 filtergraph 转义：表达式中的逗号在单引号内保护。
    pub fn split_filter_chain(&self) -> String {
        self.split_filter_chain_sized(400, 240)
    }

    /// 眼尺寸参数化版本（#4——输出格式决定每眼目标尺寸）
    pub fn split_filter_chain_sized(&self, eye_w: u32, eye_h: u32) -> String {
        // 每眼通用后处理：AR裁剪 → 缩放 → 补齐
        // crop: 宽度裁到 ≤ height*ar（居中）；scale 适配眼框；pad 恒为眼框
        let ar = eye_w as f64 / eye_h.max(1) as f64;
        let eye_post = format!(
            "crop=w='min(iw,ih*{ar:.4})':h=ih:x='(iw-ow)/2',\
scale={eye_w}:{eye_h}:force_original_aspect_ratio=decrease:force_divisible_by=2,\
pad={eye_w}:{eye_h}:(ow-iw)/2:(oh-ih)/2,setsar=1"
        );

        let eye = |pre: &str, label: &str| -> String {
            if pre.is_empty() {
                format!("{pre}{eye_post}[{label}]")
            } else {
                format!("{pre},{eye_post}[{label}]")
            }
        };

        match self {
            // 标准 SBS：左右半帧
            Self::Sbs | Self::Auto => format!(
                "split=2[l0][r0];\
[l0]crop=iw/2:ih:0:0,{};\
[r0]crop=iw/2:ih:iw/2:0,{}",
                eye("", "Leye_raw"),
                eye("", "Reye_raw"),
            ),
            Self::SbsReversed => format!(
                "split=2[l0][r0];\
[l0]crop=iw/2:ih:0:0,{};\
[r0]crop=iw/2:ih:iw/2:0,{}",
                eye("", "Reye_raw"), // 左半幅其实是右眼
                eye("", "Leye_raw"),
            ),
            // HSBS：每眼横向压缩 50%，先还原再进通用链
            Self::SbsHalf => format!(
                "split=2[l0][r0];\
[l0]crop=iw/2:ih:0:0,{};\
[r0]crop=iw/2:ih:iw/2:0,{}",
                eye("scale=iw*2:ih", "Leye_raw"),
                eye("scale=iw*2:ih", "Reye_raw"),
            ),
            Self::SbsHalfReversed => format!(
                "split=2[l0][r0];\
[l0]crop=iw/2:ih:0:0,{};\
[r0]crop=iw/2:ih:iw/2:0,{}",
                eye("scale=iw*2:ih", "Reye_raw"),
                eye("scale=iw*2:ih", "Leye_raw"),
            ),
            // OU：上下半帧
            Self::Ou => format!(
                "split=2[t0][b0];\
[t0]crop=iw:ih/2:0:0,{};\
[b0]crop=iw:ih/2:0:ih/2,{}",
                eye("", "Leye_raw"),
                eye("", "Reye_raw"),
            ),
            Self::OuReversed => format!(
                "split=2[t0][b0];\
[t0]crop=iw:ih/2:0:0,{};\
[b0]crop=iw:ih/2:0:ih/2,{}",
                eye("", "Reye_raw"),
                eye("", "Leye_raw"),
            ),
            Self::OuHalf => format!(
                "split=2[t0][b0];\
[t0]crop=iw:ih/2:0:0,{};\
[b0]crop=iw:ih/2:0:ih/2,{}",
                eye("scale=iw:ih*2", "Leye_raw"),
                eye("scale=iw:ih*2", "Reye_raw"),
            ),
            Self::OuHalfReversed => format!(
                "split=2[t0][b0];\
[t0]crop=iw:ih/2:0:0,{};\
[b0]crop=iw:ih/2:0:ih/2,{}",
                eye("scale=iw:ih*2", "Reye_raw"),
                eye("scale=iw:ih*2", "Leye_raw"),
            ),
            // 红蓝家族：通道分离。灰度化通过使 RGB 三通道等值实现
            // mixer 参数：rr/rg/rb = R输入对R/G/B输出的贡献
            Self::AnaglyphRedCyan => Self::anaglyph_chain("1", "0", "0", "0", "0.5", "0.5", &eye_post),
            Self::AnaglyphRedBlue => Self::anaglyph_chain("1", "0", "0", "0", "0", "1", &eye_post),
            Self::AnaglyphRedGreen => Self::anaglyph_chain("1", "0", "0", "0", "1", "0", &eye_post),
            // 交错家族：stereo3d 前置解交织转 sbsl，之后同标准 SBS 链
            Self::InterleaveRows => format!(
                "stereo3d=irl:sbsl,split=2[l0][r0];\
[l0]crop=iw/2:ih:0:0,{};\
[r0]crop=iw/2:ih:iw/2:0,{}",
                eye("", "Leye_raw"),
                eye("", "Reye_raw"),
            ),
            Self::InterleaveCols => format!(
                "stereo3d=icl:sbsl,split=2[l0][r0];\
[l0]crop=iw/2:ih:0:0,{};\
[r0]crop=iw/2:ih:iw/2:0,{}",
                eye("", "Leye_raw"),
                eye("", "Reye_raw"),
            ),
            // 平面 2D：无眼可拆——左右眼同源（语义兜底，实际转换走 mono/普通路径）
            Self::Flat2D => format!(
                "split=2[l0][r0];[l0]{};[r0]{}",
                eye("", "Leye_raw"),
                eye("", "Reye_raw"),
            ),
        }
    }

    /// 红蓝拆分：左眼=红通道，右眼=其余通道组合
    /// lr/lg/lb: 左眼取 R/G/B 输入权重；rr2/rg2/rb2: 右眼权重
    fn anaglyph_chain(
        lr: &str, lg: &str, lb: &str,
        rr: &str, rg: &str, rb: &str,
        eye_post: &str,
    ) -> String {
        // 左/右眼各自 mixer 成"全通道等值"（输出实为灰度）再 format=gray
        let eye_mixer = |wr: &str, wg: &str, wb: &str| -> String {
            format!(
                "colorchannelmixer=rr={wr}:rg={wg}:rb={wb}:gr={wr}:gg={wg}:gb={wb}:br={wr}:bg={wg}:bb={wb},format=gray"
            )
        };
        format!(
            "split=2[a0][a1];\
[a0]{},{}[Leye_raw];\
[a1]{},{}[Reye_raw]",
            eye_mixer(lr, lg, lb),
            eye_post,
            eye_mixer(rr, rg, rb),
            eye_post,
        )
    }
}

/// 内容启发识别结果（第三层）
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ContentHint {
    /// 左右半幅高度相似 → 可能 SBS 家族；外加每眼宽高比判断 half
    SbsLike { half: bool },
    OuLike { half: bool },
    NotStereo,
}

/// 左右半幅相关性 + 眼部宽高比的内容启发判定
///
/// half 判定：SBS 全幅时单眼宽高比 ≈ 内容宽高比（一般 1.3-2.4）；
/// HSBS 单眼被压缩一半，还原前看起来宽高比 ≈ 内容/2（常 < 1.1）
pub fn content_hint(frame_w: u32, frame_h: u32, half_corr: f32, vert_corr: f32) -> ContentHint {
    // 纯相关性判定——纹理弃权只在生产路径（content_hint_textured）启用，
    // 高能量假设。f32::MAX 传参绕过地板
    content_hint_textured(frame_w, frame_h, half_corr, vert_corr, f32::MAX)
}

/// v0.5.4：带纹理能量门槛的判定——低纹理画面（渐变/天空/纯色）无法可靠识别，
/// 宁可弃权（用户手动选）不可误判（批量垃圾输出）。成本不对称：
/// 漏判=手动选一下；误判=整批转换报废
pub fn content_hint_textured(frame_w: u32, frame_h: u32, half_corr: f32, vert_corr: f32, texture_energy: f32) -> ContentHint {
    // 纹理能量：平均绝对水平梯度。渐变/平坦画面趋零——相关性在这种
    // 画面上无论对齐与否都虚高，无判别力
    const TEXTURE_FLOOR: f32 = 2.0;
    if texture_energy < TEXTURE_FLOOR {
        return ContentHint::NotStereo;
    }
    // half_corr: 左右半幅相关性（0-1）；vert_corr: 上下半幅相关性
    // v0.5.4：阈值 0.75→0.85——实测真实 SBS 0.89-0.99 有余量，
    // 0.75 对黑边/对称构图 2D 内容太松
    const STEREO_THRESH: f32 = 0.85;
    if half_corr >= STEREO_THRESH && half_corr > vert_corr {
        // 左右结构。单眼显示宽高比 = (w/2)/h
        let eye_ar = (frame_w as f32 / 2.0) / frame_h as f32;
        // HSBS：眼是压缩的，"还原后"宽高比才正常；若 eye_ar < 1.1 说明眼睛瘦长 → half
        let half = eye_ar < 1.1;
        ContentHint::SbsLike { half }
    } else if vert_corr >= STEREO_THRESH && vert_corr > half_corr {
        let eye_ar = frame_w as f32 / (frame_h as f32 / 2.0);
        let half = eye_ar < 1.1;
        ContentHint::OuLike { half }
    } else {
        ContentHint::NotStereo
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_mode_mapping() {
        assert_eq!(Input3DFormat::from_stereo_mode("left_right"), Some(Input3DFormat::Sbs));
        assert_eq!(Input3DFormat::from_stereo_mode("right_left"), Some(Input3DFormat::SbsReversed));
        assert_eq!(Input3DFormat::from_stereo_mode("top_bottom"), Some(Input3DFormat::Ou));
        assert_eq!(Input3DFormat::from_stereo_mode("bottom_top"), Some(Input3DFormat::OuReversed));
        assert_eq!(Input3DFormat::from_stereo_mode("mono"), None);
        assert_eq!(Input3DFormat::from_stereo_mode(""), None);
    }

    #[test]
    fn filename_detection() {
        assert_eq!(
            Input3DFormat::from_filename("Avatar (2009) 3D HSBS 1080p BluRay H264 DolbyD 5.1 + nickarad.mp4"),
            Some(Input3DFormat::SbsHalf)
        );
        assert_eq!(Input3DFormat::from_filename("movie.half-sbs.mkv"), Some(Input3DFormat::SbsHalf));
        assert_eq!(Input3DFormat::from_filename("movie SBS 3d.mkv"), Some(Input3DFormat::Sbs));
        assert_eq!(Input3DFormat::from_filename("film.3d.ou.1080p.mkv"), Some(Input3DFormat::Ou));
        assert_eq!(Input3DFormat::from_filename("film.top-bottom.mkv"), Some(Input3DFormat::Ou));
        assert_eq!(Input3DFormat::from_filename("film anaglyph 3d.mkv"), Some(Input3DFormat::AnaglyphRedCyan));
        assert_eq!(Input3DFormat::from_filename("film 红蓝.mkv"), Some(Input3DFormat::AnaglyphRedCyan));
        assert_eq!(Input3DFormat::from_filename("random 3d movie.mkv"), Some(Input3DFormat::Sbs));
        assert_eq!(Input3DFormat::from_filename("normal_movie.mkv"), None);
        assert_eq!(Input3DFormat::from_filename("movie.hou.mkv"), Some(Input3DFormat::OuHalf));
    }

    #[test]
    fn content_hint_logic() {
        // 1920x1080 SBS 全幅：眼 960x1080 → ar 0.89 → half=true? 
        // 等等——SBS 全幅单眼是 960x1080 竖长！这里 half=false 因为眼睛本来就是竖的?
        // 实际：SBS 全幅眼内容 ar ≈ 内容 ar（两眼各宽一半但内容本身是宽幅压缩排列）
        // 用例：HSBS 1916x1078（Avatar）眼 958x1078 ar=0.89 <1.1 → half=true ✓
        assert_eq!(content_hint(1916, 1078, 0.9, 0.3), ContentHint::SbsLike { half: true });
        // 2D 电影：左右半幅相关性低
        assert_eq!(content_hint(1920, 1080, 0.3, 0.2), ContentHint::NotStereo);
        // OU 全幅 1920x1080：眼 1920x540 ar=3.56 → half=false
        assert_eq!(content_hint(1920, 1080, 0.3, 0.85), ContentHint::OuLike { half: false });
        // v0.5.4：纹理地板——低能量画面即使高相关也弃权
        assert_eq!(content_hint_textured(1920, 1080, 0.99, 0.3, 0.5), ContentHint::NotStereo);
        assert_eq!(content_hint_textured(1920, 1080, 0.99, 0.3, 5.0), ContentHint::SbsLike { half: true });
        // v0.5.4：阈值提升——0.8 相关不再足够（防黑边/对称误判）
        assert_eq!(content_hint(1920, 1080, 0.8, 0.3), ContentHint::NotStereo);
        // HOU：眼 1920x540 但纵向压缩，ar 3.56/... hmm HOU 眼宽1920半高540压缩 → 还原后 1920x1080
        // 压缩态眼 ar=3.56 不瘦长 → 此启发对 HOU 不敏感，eye_ar<1.1 永不成立 → half=false（已知局限）
    }

    #[test]
    fn split_chains_are_nonempty_and_labeled() {
        for fmt in Input3DFormat::ALL {
            let chain = fmt.split_filter_chain();
            assert!(chain.contains("[Leye_raw]"), "{fmt:?} 缺 Leye_raw");
            assert!(chain.contains("[Reye_raw]"), "{fmt:?} 缺 Reye_raw");
            assert!(chain.contains("pad=400:240"), "{fmt:?} 缺 pad 保底");
        }
    }

    #[test]
    fn labels() {
        assert_eq!(Input3DFormat::SbsHalf.label(), "HSBS");
        assert_eq!(Input3DFormat::ALL.len(), 15);
        // v0.7 用户要求：输入/输出格式数量必须相等——回归锁
        assert_eq!(Input3DFormat::ALL.len(), Output3DFormat::ALL.len(), "输入/输出 3D 格式数量必须相等");
        assert_eq!(Output3DFormat::ALL.len(), 15);
    }
}

/// 3D 输出格式（#4——用户可覆盖，Auto=按预设推导）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[derive(Default)]
pub enum Output3DFormat {
    #[default]
    Auto,
    Sbs,
    SbsReversed,
    SbsHalf,
    SbsHalfReversed,
    Ou,
    OuReversed,
    OuHalf,
    OuHalfReversed,
    Mono2D,
    AnaglyphRedCyan,
    AnaglyphGreenMagenta,
    AnaglyphAmberBlue,
    InterleaveRows,
    InterleaveCols,
}
impl Output3DFormat {
    // v0.7：与输入侧数量对齐（15=15，用户要求）——反转族服务反眼序设备/片源修正，
    // 列交错补全交错输出家族。反转=交换双眼堆叠顺序，实现零额外链路成本。
    pub const ALL: &'static [Output3DFormat] = &[
        Self::Auto,
        Self::Sbs,
        Self::SbsReversed,
        Self::SbsHalf,
        Self::SbsHalfReversed,
        Self::Ou,
        Self::OuReversed,
        Self::OuHalf,
        Self::OuHalfReversed,
        Self::Mono2D,
        Self::AnaglyphRedCyan,
        Self::AnaglyphGreenMagenta,
        Self::AnaglyphAmberBlue,
        Self::InterleaveRows,
        Self::InterleaveCols,
    ];

    pub fn label(&self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Sbs => "SBS",
            Self::SbsHalf => "HSBS",
            Self::Ou => "OU",
            Self::OuHalf => "HOU",
            Self::Mono2D => "2D (mono)",
            Self::AnaglyphRedCyan => "Red-Cyan glasses",
            Self::AnaglyphGreenMagenta => "Green-Magenta glasses",
            Self::AnaglyphAmberBlue => "Amber-Blue glasses",
            Self::InterleaveRows => "Interlaced rows",
            // v0.7 新增——复用输入侧同款 label（zh/ja i18n 键已存在）
            Self::SbsReversed => "SBS Reversed",
            Self::SbsHalfReversed => "HSBS Reversed",
            Self::OuReversed => "OU Reversed",
            Self::OuHalfReversed => "HOU Reversed",
            Self::InterleaveCols => "Interlaced cols",
        }
    }

    /// 立体排布元数据（v0.7.1）——matroska 容器转为原生 StereoMode 元素，
    /// Video player for 3DS 等播放器据此检测 3D 并切分双眼；mp4 丢弃（无害）。
    /// 眼序语义：帧内左半/右半（或上半/下半）分别属于哪只眼。
    pub fn stereo_mode_metadata(&self) -> Option<&'static str> {
        match self {
            Self::Sbs | Self::SbsHalf => Some("left_right"),
            Self::SbsReversed | Self::SbsHalfReversed => Some("right_left"),
            Self::Ou | Self::OuHalf => Some("top_bottom"),
            Self::OuReversed | Self::OuHalfReversed => Some("bottom_top"),
            _ => None,
        }
    }

    /// Auto 解析：按预设推导
    pub fn resolve(&self, preset_requires_sbs: bool) -> Self {
        match self {
            Self::Auto => if preset_requires_sbs { Self::Sbs } else { Self::Mono2D },
            other => *other,
        }
    }

    /// 堆叠滤镜片段（消费 [Leye_raw][Reye_raw]——3D 输入时）
    /// mono 不消费双眼标签，调用方需用 mono 专用路径
    pub fn stack_filter(&self) -> &'static str {
        match self {
            Self::Sbs | Self::Auto => "[Leye_raw][Reye_raw]hstack",
            Self::SbsHalf => "[Leye_raw][Reye_raw]hstack,scale=iw/2:ih:force_divisible_by=2",
            Self::Ou => "[Leye_raw][Reye_raw]vstack",
            Self::OuHalf => "[Leye_raw][Reye_raw]vstack,scale=iw:ih/2:force_divisible_by=2",
            Self::Mono2D => "[Leye_raw]null",
            // 红蓝家族：hstack 后 stereo3d 转换（Dubois 矩阵——重影最少的通用算法）
            Self::AnaglyphRedCyan => "[Leye_raw][Reye_raw]hstack,stereo3d=sbsl:arcd",
            Self::AnaglyphGreenMagenta => "[Leye_raw][Reye_raw]hstack,stereo3d=sbsl:agmd",
            Self::AnaglyphAmberBlue => "[Leye_raw][Reye_raw]hstack,stereo3d=sbsl:aybd",
            Self::InterleaveRows => "[Leye_raw][Reye_raw]hstack,stereo3d=sbsl:irl",
            // v0.7：反序输出——交换双眼堆叠位置（反眼序设备/眼镜适配）
            Self::SbsReversed => "[Reye_raw][Leye_raw]hstack",
            Self::SbsHalfReversed => "[Reye_raw][Leye_raw]hstack,scale=iw/2:ih:force_divisible_by=2",
            Self::OuReversed => "[Reye_raw][Leye_raw]vstack",
            Self::OuHalfReversed => "[Reye_raw][Leye_raw]vstack,scale=iw:ih/2:force_divisible_by=2",
            Self::InterleaveCols => "[Leye_raw][Reye_raw]hstack,stereo3d=sbsl:icl",
        }
    }

    /// 每眼目标尺寸占预设帧的比例（#4——红蓝/行交错是单帧几何，眼需要全帧尺寸；
    /// SBS/OU 家族眼占半帧宽）
    pub fn eye_is_fullframe(&self) -> bool {
        matches!(self, Self::AnaglyphRedCyan | Self::AnaglyphGreenMagenta | Self::AnaglyphAmberBlue | Self::InterleaveRows | Self::InterleaveCols)
    }

    pub fn is_mono(&self) -> bool {
        matches!(self, Self::Mono2D)
    }
}
