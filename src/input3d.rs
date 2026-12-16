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


/// 通用 decrease-fit 输出维度（无前置 crop 场景——simple vf 路径）：
/// 输入宽高比 ≥ 盒子 → 宽撑满高按比例；否则高撑满宽按比例。双维取偶
pub(crate) fn decrease_fit_dims(in_w: u32, in_h: u32, box_w: u32, box_h: u32) -> (u32, u32) {
    if in_w == 0 || in_h == 0 || box_w == 0 || box_h == 0 {
        return (0, 0);
    }
    let in_ar = in_w as f64 / in_h as f64;
    let box_ar = box_w as f64 / box_h as f64;
    let (mut w, mut h) = if in_ar >= box_ar {
        (box_w, (box_w as f64 / in_ar).round() as u32)
    } else {
        ((box_h as f64 * in_ar).round() as u32, box_h)
    };
    w = (w - w % 2).max(2);
    h = (h - h % 2).max(2);
    (w.min(box_w), h.min(box_h))
}

/// zimg 几何整数预算：AR-conform crop 尺寸 + decrease-fit 缩放宽度。
/// 返回 (crop_w, crop_h, scale_w)，全部保证偶数——zimg 对**输入和输出**
/// 维度都要求被 420 色度抽样因子整除（code 1027 image dimensions must be
/// divisible by subsampling factor——矩阵测试实证：运行时 crop 表达式
/// min(iw,ih*ar) 舍入出奇数宽度即全链崩溃）。整数预算消灭运行时舍入轮盘。
/// 返回 None = 输入尺寸未知/过小/盒高奇数 → 调用方回退 legacy swscale 链
pub(crate) fn zimg_eye_geometry(in_w: u32, in_h: u32, out_w: u32, out_h: u32) -> Option<(u32, u32, u32)> {
    if in_w < 4 || in_h < 4 || out_w < 2 || out_h < 2 || !out_h.is_multiple_of(2) {
        return None;
    }
    let crop_h = in_h - in_h % 2;
    let box_ar = out_w as f64 / out_h as f64;
    // AR conform：宽度裁到盒宽高比以内（取整后再取偶——宁窄勿奇）
    let ar_cap = (crop_h as f64 * box_ar).floor() as u32;
    let mut crop_w = in_w.min(ar_cap).max(2);
    crop_w -= crop_w % 2;
    if crop_w < 2 {
        return None;
    }
    // decrease fit 数学不变式：crop 后宽高比 ≤ 盒宽高比 → 高度恒撑满 out_h，
    // 宽度 = out_h × 实际裁剪宽高比（用整数裁剪结果反算，零舍入漂移）
    let mut sw = (out_h as f64 * crop_w as f64 / crop_h as f64).round() as u32;
    sw = sw.min(out_w);
    sw -= sw % 2;
    if sw < 2 {
        return None;
    }
    Some((crop_w, crop_h, sw))
}

/// zimg 高画质后处理链（topos 配方移植）：AR-conform crop → 16bit 升采 →
/// zimg spline36 重采样 → 误差扩散抖动降回 8bit → pad 补齐。
/// min/m=bt709 是硬性存在理由而非画质调优：输出色彩标注（-colorspace bt709）
/// 会向后传播到滤镜协商，unknown 输入矩阵让 zimg 拒绝服务
/// （code 3074 no path between colorspaces——全周期测试实证）
/// crop 维度字面量化（输入尺寸已知是 zimg 路径前提）——表达式舍入奇偶
/// 轮盘是 code 1027 的根源。几何输出与 legacy swscale 链一致——只替换
/// 重采样内核与中间精度。None = 回退 legacy
pub(crate) fn zimg_post_chain(in_w: u32, in_h: u32, out_w: u32, out_h: u32) -> Option<String> {
    let (cw, ch, sw) = zimg_eye_geometry(in_w, in_h, out_w, out_h)?;
    Some(format!(
        "crop=w={cw}:h={ch}:x='(iw-ow)/2':y='(ih-oh)/2',format=yuv420p16le,zscale=w={sw}:h={out_h}:filter=spline36:dither=error_diffusion:min=bt709:m=bt709,format=yuv420p,pad={out_w}:{out_h}:(ow-iw)/2:(oh-ih)/2,setsar=1"
    ))
}

/// legacy swscale 后处理链（输入尺寸未知时的回退——行为与 zimg 链几何一致）
pub(crate) fn legacy_post_chain(out_w: u32, out_h: u32) -> String {
    let ar = out_w as f64 / out_h.max(1) as f64;
    format!(
        "crop=w='min(iw,ih*{ar:.4})':h=ih:x='(iw-ow)/2',scale={out_w}:{out_h}:force_original_aspect_ratio=decrease:force_divisible_by=2,pad={out_w}:{out_h}:(ow-iw)/2:(oh-ih)/2,setsar=1"
    )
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

    /// 眼输入帧尺寸（**zimg 后处理链入口处**的实际像素维度——unsquish/解交织
    /// 之后，不是原始拆分尺寸）——按家族几何：
    /// 半幅家族经 scale 还原后是**全帧**尺寸（宽或高乘回 2 倍）；
    /// 交错家族 stereo3d 转换实测：irl→sbsl 输出 2W×H/2、icl→sbsl 输出 W×H，
    /// 链内补 unsquish 后同为全帧。入参为旋转修正后的整帧尺寸
    /// （autorotate transpose 先于一切用户滤镜）
    pub fn eye_frame_dims(&self, frame_w: u32, frame_h: u32) -> (u32, u32) {
        match self {
            Self::Sbs | Self::SbsReversed => (frame_w / 2, frame_h),
            Self::Ou | Self::OuReversed => (frame_w, frame_h / 2),
            // half 家族 unsquish 还原、红蓝/交错/平面全帧
            _ => (frame_w, frame_h),
        }
    }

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
            // 交错 mono 提取同立体链——解交织后眼睛是压扁的必须 unsquish
            Self::InterleaveRows => "stereo3d=irl:sbsl,crop=iw/2:ih:0:0,scale=iw:ih*2".into(),
            Self::InterleaveCols => "stereo3d=icl:sbsl,crop=iw/2:ih:0:0,scale=iw*2:ih".into(),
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

    /// 打包立体家族（SBS/OU 全变体）——串流转码把 Ou 重排为 SBS 后输出
    /// 恒为 side-by-side，frame-packing SEI 恒为 3（v1.0.2：Ou 不再是 4）
    pub fn is_packed_stereo(&self) -> bool {
        matches!(self,
            Self::Sbs | Self::SbsReversed | Self::SbsHalf | Self::SbsHalfReversed |
            Self::Ou | Self::OuReversed | Self::OuHalf | Self::OuHalfReversed)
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
        // 词边界匹配（2026-12-16 五轮审计实证修复）——裸 substring 把主流
        // 2D 内容误判 3D："hou"命中 House.of.Cards（主流剧集）/"3d"命中
        // 3days 类片名——文件名检测**短路**内容分析（第二优先级），误判
        // =几何全错的垃圾输出。规则：token 字母数字端要求邻接非字母数字
        // （或端点）；token 自带分隔符端（如".ou."）该侧免约束——分隔符
        // 自身即边界。CJK 非 ascii-alphanumeric 自然免约束（中文无空格
        // 分词——substring 语义对 CJK 正确）。召回代价=拼接式命名
        // （movieSBS）失检——分隔符命名是发布命名绝对主流，且用户可覆盖
        let has_token = |n: &str, tok: &str| {
            n.match_indices(tok).any(|(i, _)| {
                let left_ok = i == 0
                    || !tok.chars().next().unwrap().is_ascii_alphanumeric()
                    || !n[..i].chars().next_back().unwrap().is_ascii_alphanumeric();
                let after = &n[i + tok.len()..];
                let right_ok = after.is_empty()
                    || !tok.chars().next_back().unwrap().is_ascii_alphanumeric()
                    || !after.chars().next().unwrap().is_ascii_alphanumeric();
                left_ok && right_ok
            })
        };
        let has = |k: &str| has_token(&n, k);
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
        self.split_filter_chain_sized(400, 240, None)
    }

    /// 眼尺寸参数化版本（#4——输出格式决定每眼目标尺寸）
    /// eye_in_dims：眼输入帧实际像素尺寸（zimg 链预计算用）——None 回退 legacy swscale
    pub fn split_filter_chain_sized(&self, eye_w: u32, eye_h: u32, eye_in_dims: Option<(u32, u32)>) -> String {
        // 每眼通用后处理：AR裁剪 → zimg/缩放 → 补齐
        // crop: 宽度裁到 ≤ height*ar（居中）；缩放适配眼框；pad 恒为眼框
        let eye_post = match eye_in_dims {
            Some((iw, ih)) => zimg_post_chain(iw, ih, eye_w, eye_h)
                .unwrap_or_else(|| legacy_post_chain(eye_w, eye_h)),
            _ => legacy_post_chain(eye_w, eye_h),
        };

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
            // 交错家族实测几何（ffmpeg stereo3d 实证）：irl→sbsl 输出 2W×H/2
            // （眼纵向压扁）、icl→sbsl 输出 W×H（眼横向压扁）——crop 取眼后必须
            // unsquish 还原，否则输出画面变形（zimg 整数预算把正确性变成了硬约束）
            Self::InterleaveRows => format!(
                "stereo3d=irl:sbsl,split=2[l0][r0];\
[l0]crop=iw/2:ih:0:0,{};\
[r0]crop=iw/2:ih:iw/2:0,{}",
                eye("scale=iw:ih*2", "Leye_raw"),
                eye("scale=iw:ih*2", "Reye_raw"),
            ),
            Self::InterleaveCols => format!(
                "stereo3d=icl:sbsl,split=2[l0][r0];\
[l0]crop=iw/2:ih:0:0,{};\
[r0]crop=iw/2:ih:iw/2:0,{}",
                eye("scale=iw*2:ih", "Leye_raw"),
                eye("scale=iw*2:ih", "Reye_raw"),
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
    // —— zimg 几何整数预算单测（crop/缩放宽度全偶数硬约束）——
    #[test]
    fn zimg_eye_geometry_cases() {
        // 16:9 输入 → 800x240 盒子：AR 不越界不裁（crop=全帧），
        // sw=240×1920/1080≈426.67→取偶 426（topos 场景实证值）
        assert_eq!(zimg_eye_geometry(1920, 1080, 800, 240), Some((1920, 1080, 426)));
        // 4:3 输入 → 400x240 盒子：240×640/480=320
        assert_eq!(zimg_eye_geometry(640, 480, 400, 240), Some((640, 480, 320)));
        // 宽银幕 2.39 → 400x240 盒子：输入更宽——crop 裁到盒宽高比 858×1.6667=1430
        assert_eq!(zimg_eye_geometry(2048, 858, 400, 240), Some((1430, 858, 400)));
        // 矩阵测试实证现场：960x540 全帧眼 → 960x544 红蓝全帧盒——
        // ar_cap=floor(540×1.7647)=952 偶，sw=544×952/540≈959→偶 958（pad 补 2px）
        assert_eq!(zimg_eye_geometry(960, 540, 960, 544), Some((952, 540, 958)));
        // 奇数维度输入：crop 取偶防护（code 1027 防御）
        let (cw, ch, sw) = zimg_eye_geometry(853, 481, 800, 240).unwrap();
        assert_eq!(cw % 2, 0, "crop宽必须偶");
        assert_eq!(ch % 2, 0, "crop高必须偶");
        assert_eq!(sw % 2, 0, "缩放宽必须偶");
        assert!(cw <= 853 && ch <= 481);
        // 精确同宽高比输入：宽度=盒子宽
        assert_eq!(zimg_eye_geometry(800, 240, 800, 240), Some((800, 240, 800)));
        // 未知/过小输入、奇数盒高 → None（回退 legacy 信号）
        assert_eq!(zimg_eye_geometry(0, 0, 800, 240), None);
        assert_eq!(zimg_eye_geometry(1920, 1080, 400, 239), None);
        assert_eq!(zimg_eye_geometry(2, 2, 800, 240), None);
    }

    #[test]
    fn eye_frame_dims_family_geometry() {
        // 非半幅家族：SBS 半宽、OU 半高
        assert_eq!(Input3DFormat::Sbs.eye_frame_dims(1920, 1080), (960, 1080));
        assert_eq!(Input3DFormat::Ou.eye_frame_dims(1920, 1080), (1920, 540));
        // half 家族 unsquish 还原后为**全帧**（zimg 链入口实际尺寸）
        assert_eq!(Input3DFormat::SbsHalf.eye_frame_dims(1920, 1080), (1920, 1080));
        assert_eq!(Input3DFormat::SbsHalfReversed.eye_frame_dims(1920, 1080), (1920, 1080));
        assert_eq!(Input3DFormat::OuHalf.eye_frame_dims(1920, 1080), (1920, 1080));
        // 红蓝/交错（解交织+unsquish 后）全帧
        assert_eq!(Input3DFormat::AnaglyphRedCyan.eye_frame_dims(1920, 1080), (1920, 1080));
        assert_eq!(Input3DFormat::InterleaveRows.eye_frame_dims(1920, 1080), (1920, 1080));
    }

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

    /// 词边界误判回归锁（2026-12-16 五轮审计实证修复）——裸 substring 匹配
    /// 把主流 2D 内容误判为 3D：文件名关键词**短路**内容分析（检测优先级
    /// 第二级），误判=几何完全错误的垃圾输出。房屋/3天类真实片名实证
    #[test]
    fn filename_word_boundary_no_false_positive() {
        // House of Cards——主流剧集 hou  substring 误判 OuHalf 实证
        assert_eq!(Input3DFormat::from_filename("House.of.Cards.S01E01.1080p.mkv"), None);
        assert_eq!(Input3DFormat::from_filename("house_party.mkv"), None);
        // 3days-to-kill——真实 2014 片名 3d  substring 误判 SBS 实证
        assert_eq!(Input3DFormat::from_filename("3.Days.to.Kill.2014.1080p.mkv"), None);
        assert_eq!(Input3DFormat::from_filename("3days countdown.mkv"), None);
        // 边界正确的真 3D 名不误伤——召回保全对照
        assert_eq!(Input3DFormat::from_filename("Movie.3D.1080p.BluRay.mkv"), Some(Input3DFormat::Sbs));
        assert_eq!(Input3DFormat::from_filename("Movie_HOU_3D.mkv"), Some(Input3DFormat::OuHalf));
        assert_eq!(Input3DFormat::from_filename("random 3d movie.mkv"), Some(Input3DFormat::Sbs));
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

    /// 输出格式→串流转码布局等价物（Input3DFormat）。
    /// Ou 变体全保留——串流 vf 按变体分派 stereo3d 重排（abl/abr/ab2l/ab2r）；
    /// SBS 族塌缩为 Sbs——串流对 half/RL 一视同仁整帧拉伸（v0.9.14 纪律）；
    /// 其余（mono/红蓝/交错/auto）→ Flat2D——转码链按平面装盒处理（现状语义）
    pub fn as_input3d(&self) -> Input3DFormat {
        use Input3DFormat as I;
        match self {
            Self::Sbs | Self::SbsReversed | Self::SbsHalf | Self::SbsHalfReversed => I::Sbs,
            Self::Ou => I::Ou,
            Self::OuReversed => I::OuReversed,
            Self::OuHalf => I::OuHalf,
            Self::OuHalfReversed => I::OuHalfReversed,
            _ => I::Flat2D,
        }
    }
}
