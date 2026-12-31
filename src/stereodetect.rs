//! 立体格式内容级检测——像素分析判定 SBS/OU × 全幅/半幅。
//!
//! Attribution: DisplayXR StereoDetect (Apache-2.0) 算法移植,
//! 源: github.com/DisplayXR/displayxr-demo-mediaplayer @ 1df3c9f5
//! （SBS 线:letterbox裁剪/弃权门/SobelX/网格NCC偏移搜索/三重门/seam/投票器）
//! OU 线为净新设计（DisplayXR 检测器不产 OU 判决）——TB 切分水平偏移搜索
//! 思想参考 vrQualityTags（AGPL——仅思想,无代码复制）:
//! "parallax is horizontal in both layouts"。
//!
//! 设计文档: docs/STEREO_DETECT.md（校准常数语义/成本不对称裁决/排除项全录）
//! 裁决方向: 立体必须自证,存疑即平——误平片为立体=画面全毁(严重),
//! 误立体为平片=用户手点下拉(轻微)。未决态一律不写 detected3d。

use crate::input3d::Input3DFormat;

/// 检测参数——初值=DisplayXR 7680×2160 语料 7140 次实测校准先验。
/// ★降采样比依赖警告(§6.4):他们的网格自全分辨率帧 40:1 box-average,
/// 我们管道固定 320×180 输入(1.7:1)——min_sigma 等绝对阈值在我们管线上
/// 分布系统性偏移,校准门(§7.2)复核前这些只是先验不是资产
#[derive(Clone, Debug)]
pub struct DetectParams {
    pub grid_width: i32,          // 96 cells/半幅
    pub peak_min: f32,            // 0.55——实测最高平片峰0.233的两倍加裕量
    pub margin_min: f32,          // 0.10——峰必须锐利(重复纹理防御)
    pub max_disparity_frac: f32,  // 0.06——视差合理上限(半宽占比)
    pub search_frac: f32,         // 0.12——搜索窗半宽占比
    pub min_sigma: f32,           // 8.0——半幅标准差弃权地板(0-255域)
    pub min_grad_ratio: f32,      // 0.01——水平梯度/sigma比率弃权地板
    pub bar_level: i32,           // 16——黑边样本亮度上限
    pub bar_frac: f32,            // 0.02——行/列判定黑边的非黑样本占比上限
    pub max_crop_frac: f32,       // 0.40——单轴裁剪超限则整体回退(非钳制!)
    pub mono_peak_max: f32,       // 0.30——mono门:低于此峰才可能判平
    pub seam_veto_ratio: f32,     // 3.5——seam高于此比率否决mono判决
    // OU 专用——全世界无实证先验,从零校准(§9 风险登记高级)
    pub ou_peak_min: f32,         // 初值借用SBS线
    pub ou_mono_peak_max: f32,
    pub ou_seam_veto_ratio: f32,  // 水平缝统计与垂直缝分布未知差异
    /// alpha-matte 守卫:下半近黑(≤16)或近白(≥240)像素占比超此值否决TB
    /// （VR passthrough 剪影蒙版陷阱——vrQualityTags 实证;阈值无校准,从严）
    pub matte_guard_frac: f32,    // 0.50 初值
}

impl Default for DetectParams {
    fn default() -> Self {
        Self {
            grid_width: 96,
            peak_min: 0.55,
            margin_min: 0.10,
            max_disparity_frac: 0.06,
            search_frac: 0.12,
            min_sigma: 8.0,
            min_grad_ratio: 0.01,
            bar_level: 16,
            bar_frac: 0.02,
            max_crop_frac: 0.40,
            mono_peak_max: 0.30,
            seam_veto_ratio: 3.5,
            ou_peak_min: 0.55,
            ou_mono_peak_max: 0.30,
            ou_seam_veto_ratio: 3.5,
            matte_guard_frac: 0.50,
        }
    }
}

/// 单轴(LR或TB)判决
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisVerdict {
    Stereo,
    Mono,
    /// 存疑——不证立体也不证平(高峰平margin重复纹理等)
    Undecided,
    /// 弃权——退化输入(无内容/水平均匀),投票不算票
    Abstain,
}

/// 单轴分析产物——诊断数据全保留(校准门打印需要)
#[derive(Clone, Debug)]
pub struct AxisAnalysis {
    pub verdict: AxisVerdict,
    pub peak: f32,
    pub baseline: f32,
    pub margin: f32,
    pub best_d: i32,
    pub seam: f32,
    pub sigma_min: f32,
    pub grad_min: f32,
    pub confidence: f32,
    /// 活跃区宽比(半/全判别输入)——LR轴=2×半幅宽/高,TB轴=宽/(2×半幅高)归一为帧宽比
    pub active_aspect: f32,
    pub reason: &'static str,
}

impl AxisAnalysis {
    fn abstain(reason: &'static str) -> Self {
        Self {
            verdict: AxisVerdict::Abstain, peak: 0.0, baseline: 0.0, margin: 0.0,
            best_d: 0, seam: 0.0, sigma_min: 0.0, grad_min: 0.0, confidence: 0.0,
            active_aspect: 0.0, reason,
        }
    }
}

/// 帧级判决(含半/全)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameVerdict {
    SbsFull,
    SbsHalf,
    OuFull,
    OuHalf,
    Mono,
    Undecided,
    Abstain,
}

#[derive(Clone, Debug)]
pub struct FrameAnalysis {
    pub lr: AxisAnalysis,
    pub tb: AxisAnalysis,
    pub verdict: FrameVerdict,
    pub confidence: f32,
}

// ---------------------------------------------------------------------------
// 内部:几何与网格
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Rect {
    x0: i32, y0: i32, x1: i32, y1: i32,
}
impl Rect {
    fn w(&self) -> i32 { self.x1 - self.x0 }
    fn h(&self) -> i32 { self.y1 - self.y0 }
}

struct Grid {
    v: Vec<f32>,
    w: i32,
    h: i32,
}
impl Grid {
    fn at(&self, x: i32, y: i32) -> f32 { self.v[(y * self.w + x) as usize] }
}

/// letterbox/pillarbox 黑边扫描——逐半幅独立跑然后交集是核心机制:
/// pillarbox SBS 黑边在帧边缘★和中缝两侧★,整帧单扫会剥外对留内对,
/// 内对正坐在相关计算中心。行/列判定用占比非均值——黑边里的字幕/台标
/// 不击败它,真正暗场也不误伤。maxCropFrac 语义=超限整体回退非钳制
/// （夜景/黑底产品照防崩溃成细条后弃权）
fn scan_bars(at: &dyn Fn(i32, i32) -> f32, r0: Rect, p: &DetectParams) -> Rect {
    let sx = (r0.w() / 512).max(1);
    let sy = (r0.h() / 512).max(1);
    let row_is_bar = |y: i32| {
        let mut lit = 0i32;
        let mut total = 0i32;
        let mut x = r0.x0;
        while x < r0.x1 {
            total += 1;
            if at(x, y) > p.bar_level as f32 { lit += 1; }
            x += sx;
        }
        total > 0 && (lit as f32) < p.bar_frac * (total as f32)
    };
    let col_is_bar = |x: i32| {
        let mut lit = 0i32;
        let mut total = 0i32;
        let mut y = r0.y0;
        while y < r0.y1 {
            total += 1;
            if at(x, y) > p.bar_level as f32 { lit += 1; }
            y += sy;
        }
        total > 0 && (lit as f32) < p.bar_frac * (total as f32)
    };
    let mut r = r0;
    while r.y0 < r.y1 && row_is_bar(r.y0) { r.y0 += 1; }
    while r.y1 > r.y0 && row_is_bar(r.y1 - 1) { r.y1 -= 1; }
    while r.x0 < r.x1 && col_is_bar(r.x0) { r.x0 += 1; }
    while r.x1 > r.x0 && col_is_bar(r.x1 - 1) { r.x1 -= 1; }
    // 超限整体回退(非钳制)
    if r.h() < ((1.0 - p.max_crop_frac) * r0.h() as f32) as i32 { r.y0 = r0.y0; r.y1 = r0.y1; }
    if r.w() < ((1.0 - p.max_crop_frac) * r0.w() as f32) as i32 { r.x0 = r0.x0; r.x1 = r0.x1; }
    r
}

/// 上下黑边实际检测（v1.0.15 PC 串流比例修复）：独立于立体检测的
/// 40% 上限与 2% 亮像素阈值——允许 50% 总黑边和黑边内小台标/水印。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LetterboxBars {
    pub top_frac: f64,
    pub bottom_frac: f64,
}

pub fn detect_letterbox_bars(gray: &[u8], w: usize, h: usize) -> Option<LetterboxBars> {
    if w < 16 || h < 8 || w.checked_mul(h) != Some(gray.len()) {
        return None;
    }
    let step_x = (w / 640).max(1);
    let row_is_bar = |y: usize| -> bool {
        let mut lit = 0usize;
        let mut total = 0usize;
        let mut x = 0usize;
        while x < w {
            total += 1;
            if gray[y * w + x] > 16 {
                lit += 1;
            }
            x += step_x;
        }
        total > 0 && (lit as f64) < 0.25 * total as f64
    };
    let mut top = 0usize;
    while top < h && row_is_bar(top) {
        top += 1;
    }
    let mut bottom = 0usize;
    while bottom < h - top && row_is_bar(h - 1 - bottom) {
        bottom += 1;
    }
    let total = (top + bottom) as f64 / h as f64;
    if !(0.05..=0.60).contains(&total) {
        return None;
    }
    Some(LetterboxBars {
        top_frac: top as f64 / h as f64,
        bottom_frac: bottom as f64 / h as f64,
    })
}

/// 多帧采样票决——至少两帧（单帧采样时一帧）黑边比例一致 ±3% 才采信。
pub fn combine_letterbox_bars(samples: &[Option<LetterboxBars>]) -> Option<LetterboxBars> {
    let valid: Vec<LetterboxBars> = samples.iter().flatten().copied().collect();
    if valid.is_empty() {
        return None;
    }
    let min_agree = if samples.len() <= 1 { 1 } else { 2 };
    let mut best: Vec<LetterboxBars> = Vec::new();
    for c in &valid {
        let group: Vec<LetterboxBars> = valid
            .iter()
            .copied()
            .filter(|b| {
                (b.top_frac - c.top_frac).abs() <= 0.03
                    && (b.bottom_frac - c.bottom_frac).abs() <= 0.03
            })
            .collect();
        if group.len() > best.len() {
            best = group;
        }
    }
    if best.len() < min_agree {
        return None;
    }
    let mut tops: Vec<f64> = best.iter().map(|b| b.top_frac).collect();
    let mut bottoms: Vec<f64> = best.iter().map(|b| b.bottom_frac).collect();
    tops.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    bottoms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(LetterboxBars {
        top_frac: tops[best.len() / 2],
        bottom_frac: bottoms[best.len() / 2],
    })
}

/// box-average 降采样网格——两半采样恒等,混叠相干
fn build_grid(at: &dyn Fn(i32, i32) -> f32, r: Rect, gw: i32, gh: i32) -> Grid {
    let mut g = Grid { v: vec![0.0; (gw * gh) as usize], w: gw, h: gh };
    for cy in 0..gh {
        let y0 = r.y0 + (cy as i64 * r.h() as i64 / gh as i64) as i32;
        let y1 = (r.y0 + ((cy + 1) as i64 * r.h() as i64 / gh as i64) as i32).max(y0 + 1);
        for cx in 0..gw {
            let x0 = r.x0 + (cx as i64 * r.w() as i64 / gw as i64) as i32;
            let x1 = (r.x0 + ((cx + 1) as i64 * r.w() as i64 / gw as i64) as i32).max(x0 + 1);
            let mut acc = 0f64;
            for y in y0..y1 {
                for x in x0..x1 {
                    acc += at(x, y) as f64;
                }
            }
            g.v[(cy * gw + cx) as usize] = (acc / ((x1 - x0) as f64 * (y1 - y0) as f64)) as f32;
        }
    }
    g
}

/// SobelX 高通——照度不变性来源。在降采样网格上跑(~5k运算),
/// box-average 已滤掉 cell rate 以上噪声,不会放大 sensor 噪声。
/// 剥掉平滑低频分量——它曾虚增所有相关值(vignetting/天空渐变/灯光斜坡
/// 在两个不相关半幅间也能相关,抬高 mono 地板吃掉立体区分度)
fn prefilter_sobel_x(input: &Grid) -> Grid {
    if input.w < 3 || input.h < 3 {
        return Grid { v: input.v.clone(), w: input.w, h: input.h };
    }
    let mut out = Grid { v: vec![0.0; input.v.len()], w: input.w, h: input.h };
    let at = |x: i32, y: i32| {
        let x = x.clamp(0, input.w - 1);
        let y = y.clamp(0, input.h - 1);
        input.at(x, y)
    };
    for y in 0..input.h {
        for x in 0..input.w {
            out.v[(y * input.w + x) as usize] = (at(x + 1, y - 1) + 2.0 * at(x + 1, y) + at(x + 1, y + 1))
                - (at(x - 1, y - 1) + 2.0 * at(x - 1, y) + at(x - 1, y + 1));
        }
    }
    out
}

fn grid_stats(g: &Grid) -> (f32, f32, f32) {
    let n = g.v.len();
    if n == 0 {
        return (0.0, 0.0, 0.0);
    }
    let mut sum = 0f64;
    let mut sum_sq = 0f64;
    for &f in &g.v {
        sum += f as f64;
        sum_sq += (f as f64) * (f as f64);
    }
    let mean = (sum / n as f64) as f32;
    let var = (sum_sq / n as f64 - (mean as f64) * (mean as f64)).max(0.0);
    let sigma = var.sqrt() as f32;
    let mut grad_acc = 0f64;
    let mut grad_n = 0i32;
    for y in 0..g.h {
        for x in 0..g.w - 1 {
            grad_acc += (g.at(x + 1, y) - g.at(x, y)).abs() as f64;
            grad_n += 1;
        }
    }
    let grad = if grad_n > 0 { (grad_acc / grad_n as f64) as f32 } else { 0.0 };
    (mean, sigma, grad)
}

/// 零均值归一化互相关——均值在重叠区重算,位移本身不能偏置分数
fn ncc(l: &Grid, r: &Grid, d: i32) -> f32 {
    let x0 = 0.max(-d);
    let x1 = l.w.min(l.w - d);
    if x1 - x0 < 2 {
        return 0.0;
    }
    let mut sl = 0f64;
    let mut sr = 0f64;
    let mut sll = 0f64;
    let mut srr = 0f64;
    let mut slr = 0f64;
    let mut n = 0i64;
    for y in 0..l.h {
        for x in x0..x1 {
            let lv = l.at(x, y) as f64;
            let rv = r.at(x + d, y) as f64;
            sl += lv;
            sr += rv;
            sll += lv * lv;
            srr += rv * rv;
            slr += lv * rv;
            n += 1;
        }
    }
    if n == 0 {
        return 0.0;
    }
    let nf = n as f64;
    let cov = slr - sl * sr / nf;
    let vl = sll - sl * sl / nf;
    let vr = srr - sr * sr / nf;
    let den = (vl * vr).sqrt();
    if den < 1e-6 {
        return 0.0;
    }
    (cov / den) as f32
}

/// 垂直中缝 discontinuity(SBS用)——在全分辨率原帧上测非网格。
/// ONE-WAY EVIDENCE:高seam证立体,低seam什么都不证(平滑内容上seam
/// 本来就可以低)——只接mono否决权。景深大的立体对相关低但seam高,
/// 两信号反相关恰在最需要的地方互补,这是检测鲁棒性的结构来源
fn seam_score_vertical(at: &dyn Fn(i32, i32) -> f32, w: i32, mid: i32, rows: Rect) -> f32 {
    let k = 48.min(mid - 2).min(w - mid - 2);
    if k < 8 || rows.h() < 8 {
        return 0.0;
    }
    let ystep = (rows.h() / 256).max(1);
    let mut d: Vec<f32> = Vec::new();
    let mut seam_idx: i32 = -1;
    for x in (mid - k)..(mid + k) {
        if x < 0 || x + 1 >= w {
            continue;
        }
        let mut acc = 0f64;
        let mut n = 0i32;
        let mut y = rows.y0;
        while y < rows.y1 {
            acc += (at(x + 1, y) - at(x, y)).abs() as f64;
            n += 1;
            y += ystep;
        }
        if n == 0 {
            continue;
        }
        if x == mid - 1 {
            seam_idx = d.len() as i32; // 缝在 mid-1 与 mid 之间
        }
        d.push((acc / n as f64) as f32);
    }
    median_ratio(&d, seam_idx)
}

/// 水平中缝(OU用)——垂直缝的镜像:行间差替代列间差。
/// ★无校准数据(§9高级风险)——视频内容水平/垂直纹理统计天然不对称
/// (天空渐变/地平线皆水平走向),阈值迁移性是校准门首批待测项
fn seam_score_horizontal(at: &dyn Fn(i32, i32) -> f32, h: i32, mid: i32, cols: Rect) -> f32 {
    let k = 48.min(mid - 2).min(h - mid - 2);
    if k < 8 || cols.w() < 8 {
        return 0.0;
    }
    let xstep = (cols.w() / 256).max(1);
    let mut d: Vec<f32> = Vec::new();
    let mut seam_idx: i32 = -1;
    for y in (mid - k)..(mid + k) {
        if y < 0 || y + 1 >= h {
            continue;
        }
        let mut acc = 0f64;
        let mut n = 0i32;
        let mut x = cols.x0;
        while x < cols.x1 {
            acc += (at(x, y + 1) - at(x, y)).abs() as f64;
            n += 1;
            x += xstep;
        }
        if n == 0 {
            continue;
        }
        if y == mid - 1 {
            seam_idx = d.len() as i32;
        }
        d.push((acc / n as f64) as f32);
    }
    median_ratio(&d, seam_idx)
}

/// seam/邻域中位数比率——地板防护:邻域太平或缝太弱返回0(比值无意义不强报)
fn median_ratio(d: &[f32], seam_idx: i32) -> f32 {
    if seam_idx < 0 || d.len() < 8 {
        return 0.0;
    }
    let seam = d[seam_idx as usize];
    let mut rest: Vec<f32> = d.iter().copied().enumerate()
        .filter(|(i, _)| *i as i32 != seam_idx)
        .map(|(_, v)| v)
        .collect();
    if rest.is_empty() {
        return 0.0;
    }
    rest.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let med = rest[rest.len() / 2];
    if med < 0.5 || seam < 2.0 {
        return 0.0;
    }
    seam / med
}

// ---------------------------------------------------------------------------
// 轴分析——LR(SBS)与TB(OU)共享同一骨架,差异在切分方向/缝方向/常数
// ---------------------------------------------------------------------------

/// 通用轴分析。split_vertical=true: 左右切(SBS),缝垂直;
/// false: 上下切(OU),缝水平。偏移搜索恒水平(视差物理恒水平,
/// 与封装方向无关——vrQualityTags 文档实证洞察)
#[allow(clippy::too_many_arguments)]
fn analyze_axis(
    at: &dyn Fn(i32, i32) -> f32,
    w: i32,
    h: i32,
    split_vertical: bool,
    peak_min: f32,
    mono_peak_max: f32,
    seam_veto_ratio: f32,
    p: &DetectParams,
) -> AxisAnalysis {
    if w < 32 || h < 16 {
        return AxisAnalysis::abstain("too small");
    }
    let (mid, fw, fh) = if split_vertical { (w / 2, w / 2, h) } else { (h / 2, w, h / 2) };
    // 半幅采样器——split_vertical: 右半偏移x+mid;否则下半偏移y+mid
    let at_a = |x: i32, y: i32| at(x, y);
    let at_b = |x: i32, y: i32| if split_vertical { at(x + mid, y) } else { at(x, y + mid) };
    let full = Rect { x0: 0, y0: 0, x1: fw, y1: fh };
    let ra = scan_bars(&at_a, full, p);
    let rb = scan_bars(&at_b, full, p);
    let mut act = Rect {
        x0: ra.x0.max(rb.x0),
        y0: ra.y0.max(rb.y0),
        x1: ra.x1.min(rb.x1),
        y1: ra.y1.min(rb.y1),
    };
    if act.w() < 16 || act.h() < 8 {
        act = full; // 退化交集:放弃裁剪
    }
    // 活跃区帧宽比(半/全判别输入):
    //   LR轴——帧有效宽=2×半幅宽,帧有效高=半幅高 → 2W/H
    //   TB轴——帧有效宽=半幅宽,帧有效高=2×半幅高 → W/2H
    let active_aspect = if split_vertical {
        (2 * act.w()) as f32 / act.h() as f32
    } else {
        act.w() as f32 / (2 * act.h()) as f32
    };

    let gw = p.grid_width.min(act.w());
    if gw < 8 {
        return AxisAnalysis::abstain("active area too narrow");
    }
    let mut gh = (gw as f64 * act.h() as f64 / act.w() as f64).round() as i32;
    gh = gh.clamp(16, 256).min(act.h());
    if gh < 4 {
        return AxisAnalysis::abstain("active area too short");
    }

    let raw_a = build_grid(&at_a, act, gw, gh);
    let raw_b = build_grid(&at_b, act, gw, gh);
    // 弃权门读RAW网格——门问的是内容有没有可匹配之物,是图像问题不是滤波信号问题
    let (_, sigma_a, grad_a) = grid_stats(&raw_a);
    let (_, sigma_b, grad_b) = grid_stats(&raw_b);
    let sigma_min = sigma_a.min(sigma_b);
    let grad_min = grad_a.min(grad_b);
    if sigma_min < p.min_sigma {
        return AxisAnalysis::abstain("low variance");
    }
    if grad_min < p.min_grad_ratio * sigma_min {
        // 水平偏移相关在无水平纹理时无意义——相对sigma判定非绝对
        return AxisAnalysis::abstain("no horizontal texture");
    }
    // 刻意不做亮度门:相关零均值逐重叠区,亮度偏移不能偏置;
    // 平片两半亮度常不同,亮度门会把合法mono判决变弃权

    let seam = if split_vertical {
        seam_score_vertical(at, w, mid, act)
    } else {
        seam_score_horizontal(at, h, mid, act)
    };

    let ga = prefilter_sobel_x(&raw_a);
    let gb = prefilter_sobel_x(&raw_b);

    let search = ((p.search_frac * gw as f32).round() as i32).max(1);
    let mut peak = -2.0f32;
    let mut best_d = 0i32;
    for d in -search..=search {
        let v = ncc(&ga, &gb, d);
        if v > peak {
            peak = v;
            best_d = d;
        }
    }

    // 远偏移基线:20%~48%半宽密集采样取次大值——次大非最大:
    // 单发伪峰不能否决真立体;周期性内容每周期一峰跑不掉。
    // 防御砖墙/栏杆/百叶窗/双拼贴画——稀疏探针法实测被160px周期纹理骗出0.81margin
    let mut far: Vec<f32> = Vec::new();
    let lo = ((0.20 * gw as f32).round() as i32).max(2);
    let hi = ((0.48 * gw as f32).round() as i32).max(lo + 1);
    let mut d = lo;
    while d <= hi && d < gw - 1 {
        far.push(ncc(&ga, &gb, d));
        far.push(ncc(&ga, &gb, -d));
        d += 1;
    }
    let baseline = if far.len() >= 2 {
        far.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
        far[1]
    } else if far.len() == 1 {
        far[0]
    } else {
        0.0
    };

    let margin = peak - baseline;
    let max_d = ((p.max_disparity_frac * gw as f32).round() as i32).max(1);
    let strong = peak >= peak_min;
    let sharp = margin >= p.margin_min;
    let close = best_d.abs() <= max_d;

    let mut res = AxisAnalysis::abstain("");
    res.peak = peak;
    res.baseline = baseline;
    res.margin = margin;
    res.best_d = best_d;
    res.seam = seam;
    res.sigma_min = sigma_min;
    res.grad_min = grad_min;
    res.active_aspect = active_aspect;

    if strong && sharp && close {
        res.verdict = AxisVerdict::Stereo;
        res.confidence = clamp01(
            0.5 * (peak - peak_min) / (1.0 - peak_min).max(0.01) + 0.5 * (margin / 0.25).min(1.0),
        );
        res.reason = "stereo";
    } else if peak < mono_peak_max && seam < seam_veto_ratio {
        // 毫不含糊的平:任何合理偏移都配不上且中缝无断点。
        // 刻意不收"高峰平margin"(重复纹理)——那是存疑不是平
        res.verdict = AxisVerdict::Mono;
        res.confidence = clamp01(1.0 - peak / mono_peak_max.max(0.01));
        res.reason = "unrelated halves, no mid-frame seam";
    } else {
        res.verdict = AxisVerdict::Undecided;
        res.reason = if !close {
            "peak at implausible disparity"
        } else if peak < mono_peak_max {
            "weak match but a mid-frame seam"
        } else {
            "inconclusive"
        };
    }
    res
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------
// 恒定黑条遮蔽——跨轴 artifact 拆除(pillarbox/letterbox fixture⑧实证):
// 全高恒定黑列在TB分析中制造垂直边缘对齐伪峰(伪峰恒在零偏移);
// 全宽恒定黑行对LR同理。恒定黑条是零信息内容——剔除不可能破坏真相关,
// 对真OU/SBS是no-op(堆叠/并列结构在分缝断裂恒性)——安全由构造保证
// ---------------------------------------------------------------------------

/// 探测恒定近黑列/行——采样行/列步进控成本,≥98%样本近黑即黑条。
/// 返回true=该列/行是黑条。占比超20%禁用遮蔽(整帧黑暗的退化态交给弃权门)
fn constant_black_mask(at: &dyn Fn(i32, i32) -> f32, len: i32, span: i32, vertical: bool, level: f32) -> (Vec<bool>, bool) {
    let mut mask = vec![false; len as usize];
    let step = (span / 256).max(1);
    let mut hits = 0i32;
    for i in 0..len {
        let mut dark = 0i32;
        let mut total = 0i32;
        let mut j = 0;
        while j < span {
            let v = if vertical { at(i, j) } else { at(j, i) };
            if v <= level { dark += 1; }
            total += 1;
            j += step;
        }
        if total > 0 && dark as f32 >= 0.98 * total as f32 {
            mask[i as usize] = true;
            hits += 1;
        }
    }
    let active = hits > 0 && hits as f32 <= 0.20 * len as f32;
    (mask, active)
}

/// 列/行重映射采样闭包构造——跳过黑条索引,幸存索引压紧重排。
/// 返回(None)=无需遮蔽,调用方用原始坐标
fn remap_index(mask: &[bool]) -> Option<Vec<i32>> {
    if !mask.iter().any(|m| *m) {
        return None;
    }
    let mut map = Vec::with_capacity(mask.len());
    for (i, m) in mask.iter().enumerate() {
        if !m {
            map.push(i as i32);
        }
    }
    Some(map)
}

// ---------------------------------------------------------------------------
// alpha-matte 守卫(OU专用)——VR passthrough 下半黑白剪影蒙版陷阱
// ---------------------------------------------------------------------------

/// 下半帧近黑(≤16)/近白(≥240)像素占比对——(黑占比, 白占比)。
/// ★v1.2审计精化: matte签名是双峰(黑剪影+白镂空两极并存),
/// 单极纯黑(letterbox底边/暗场)不满足双峰不得veto——
/// 原单分数合并计数会让黑边+暗场内容误杀真OU
fn matte_black_white(at: &dyn Fn(i32, i32) -> f32, w: i32, h: i32) -> (f32, f32) {
    let mid = h / 2;
    let step_x = (w / 64).max(1);
    let step_y = ((h - mid) / 32).max(1);
    let mut black = 0i32;
    let mut white = 0i32;
    let mut total = 0i32;
    let mut y = mid;
    while y < h {
        let mut x = 0;
        while x < w {
            let v = at(x, y);
            if v <= 16.0 { black += 1; }
            if v >= 240.0 { white += 1; }
            total += 1;
            x += step_x;
        }
        y += step_y;
    }
    if total == 0 {
        return (0.0, 0.0);
    }
    (black as f32 / total as f32, white as f32 / total as f32)
}

// ---------------------------------------------------------------------------
// 半/全判别
// ---------------------------------------------------------------------------

/// 合理单眼宽比候选集(含两个电影宽银幕比)——log距离最近者胜
const MONO_ASPECTS: [f32; 10] = [1.0, 1.25, 1.3333, 1.5, 1.6, 1.7778, 1.85, 2.0, 2.3333, 2.39];

fn aspect_cost(x: f32) -> f32 {
    MONO_ASPECTS.iter().map(|m| (x.ln() - m.ln()).abs()).fold(1e30f32, f32::min)
}

/// SBS 全/半判别(DisplayXR 移植,三层结构)——仅在帧已知为SBS后跑。
/// 全幅:帧宽比≈2×眼宽比;半幅:帧宽比≈眼宽比(挤压还原后)
fn choose_sbs_full_or_half(active_aspect: f32) -> (FrameVerdict, bool) {
    if active_aspect >= 3.0 {
        return (FrameVerdict::SbsFull, false); // 硬先验:3:1不可能是半幅
    }
    if active_aspect <= 1.4 {
        return (FrameVerdict::SbsHalf, false); // 硬先验:4:3不可能是全幅
    }
    let cost_full = aspect_cost(active_aspect * 0.5);
    let cost_half = aspect_cost(active_aspect);
    if (cost_full - cost_half).abs() < 0.03 {
        return (FrameVerdict::SbsFull, true); // 模糊带:1:1眼全幅比2:1眼半幅更常见
    }
    if cost_full <= cost_half {
        (FrameVerdict::SbsFull, false)
    } else {
        (FrameVerdict::SbsHalf, false)
    }
}

/// OU 全/半判别(净新设计——与SBS几何关系镜像,§6.1):
/// 全幅OU帧宽比≈眼宽比÷2(两眼原生堆高);半幅OU帧宽比≈眼宽比(纵向压扁还原后)
/// 硬先验比SBS弱——OU语料稀少的不确定性,校准期可修订
fn choose_ou_full_or_half(active_aspect: f32) -> (FrameVerdict, bool) {
    if active_aspect >= 2.2 {
        return (FrameVerdict::OuHalf, false); // 全幅OU帧2.2:1意味眼4.4:1不存在
    }
    if active_aspect <= 0.9 {
        return (FrameVerdict::OuFull, false); // 半幅OU帧0.9意味竖屏眼不存在于野生分发
    }
    let cost_full = aspect_cost(active_aspect * 2.0);
    let cost_half = aspect_cost(active_aspect);
    if (cost_full - cost_half).abs() < 0.03 {
        return (FrameVerdict::OuHalf, true); // 模糊带:半幅OU是分发主流形态
    }
    if cost_full <= cost_half {
        (FrameVerdict::OuFull, false)
    } else {
        (FrameVerdict::OuHalf, false)
    }
}

// ---------------------------------------------------------------------------
// 帧级入口
// ---------------------------------------------------------------------------

/// 分析单帧灰度图(任意尺寸——生产管线固定320×180)。
/// LR/TB双轴独立分析后合并:立体优先(任一轴Stereo即定轴),
/// 双轴同Stereo=冲突存疑(立体必须自证原则的延伸);
/// 均无Stereo时任一轴Mono即Mono,否则Undecided
pub fn analyze_frame(gray: &[u8], w: usize, h: usize) -> FrameAnalysis {
    analyze_frame_with(gray, w, h, &DetectParams::default())
}

pub fn analyze_frame_with(gray: &[u8], w: usize, h: usize, p: &DetectParams) -> FrameAnalysis {
    // 输入契约防御（2026-12-31 全量审计根修）——越界/错尺寸灰度缓冲会让
    // 下方索引 panic/OOM；外部调用与调试探针共享公共 API，一律 abstain 拒绝
    if w == 0
        || h == 0
        || w > i32::MAX as usize
        || h > i32::MAX as usize
        || w.checked_mul(h) != Some(gray.len())
    {
        return FrameAnalysis {
            lr: AxisAnalysis::abstain("invalid frame buffer"),
            tb: AxisAnalysis::abstain("invalid frame buffer"),
            verdict: FrameVerdict::Abstain,
            confidence: 0.0,
        };
    }
    let w = w as i32;
    let h = h as i32;
    let at = |x: i32, y: i32| {
        if x < 0 || y < 0 || x >= w || y >= h {
            return 0.0;
        }
        gray[(y * w + x) as usize] as f32
    };

    // 跨轴 artifact 遮蔽(安全由构造保证——只除零信息内容):
    //   LR分析前遮蔽恒定黑行(letterbox行在OU眼内全宽恒定→LR伪峰防御)
    //   TB分析前遮蔽恒定黑列(pillarbox列在SBS眼内全高恒定→TB伪峰防御,fixture⑧)
    let (row_mask, row_active) = constant_black_mask(&at, h, w, false, p.bar_level as f32);
    let (col_mask, col_active) = constant_black_mask(&at, w, h, true, p.bar_level as f32);

    let row_map = if row_active { remap_index(&row_mask) } else { None };
    let col_map = if col_active { remap_index(&col_mask) } else { None };

    let lr_analysis = if let Some(map) = &row_map {
        let h2 = map.len() as i32;
        let at2 = |x: i32, y: i32| {
            if x < 0 || y < 0 || x >= w || y >= h2 { return 0.0; }
            at(x, map[y as usize])
        };
        analyze_axis(&at2, w, h2, true, p.peak_min, p.mono_peak_max, p.seam_veto_ratio, p)
    } else {
        analyze_axis(&at, w, h, true, p.peak_min, p.mono_peak_max, p.seam_veto_ratio, p)
    };
    let lr = lr_analysis;

    let mut tb = if let Some(map) = &col_map {
        let w2 = map.len() as i32;
        let at2 = |x: i32, y: i32| {
            if x < 0 || y < 0 || x >= w2 || y >= h { return 0.0; }
            at(map[x as usize], y)
        };
        analyze_axis(&at2, w2, h, false, p.ou_peak_min, p.ou_mono_peak_max, p.ou_seam_veto_ratio, p)
    } else {
        analyze_axis(&at, w, h, false, p.ou_peak_min, p.ou_mono_peak_max, p.ou_seam_veto_ratio, p)
    };

    // alpha-matte 守卫:TB判Stereo时复核下半双峰分布——
    // 两极合计过半★且★两极各自显著(剪影蒙版签名);
    // 单极纯黑(letterbox/暗场)不误杀——v1.2审计精化
    if tb.verdict == AxisVerdict::Stereo {
        let (black, white) = matte_black_white(&at, w, h);
        if black + white > p.matte_guard_frac && black > 0.15 && white > 0.05 {
            tb.verdict = AxisVerdict::Undecided;
            tb.reason = "alpha matte bimodal lower half";
        }
    }

    let (verdict, confidence) = combine_axes(&lr, &tb);
    FrameAnalysis { lr, tb, verdict, confidence }
}

fn combine_axes(lr: &AxisAnalysis, tb: &AxisAnalysis) -> (FrameVerdict, f32) {
    let lr_s = lr.verdict == AxisVerdict::Stereo;
    let tb_s = tb.verdict == AxisVerdict::Stereo;
    match (lr_s, tb_s) {
        (true, false) => {
            let (v, _ambiguous) = choose_sbs_full_or_half(lr.active_aspect);
            (v, lr.confidence)
        }
        (false, true) => {
            let (v, _ambiguous) = choose_ou_full_or_half(tb.active_aspect);
            (v, tb.confidence)
        }
        (true, true) => (FrameVerdict::Undecided, 0.0), // 轴冲突——存疑不写
        (false, false) => {
            let mono = lr.verdict == AxisVerdict::Mono || tb.verdict == AxisVerdict::Mono;
            if mono {
                let conf = if lr.verdict == AxisVerdict::Mono { lr.confidence } else { tb.confidence };
                (FrameVerdict::Mono, conf)
            } else if lr.verdict == AxisVerdict::Abstain && tb.verdict == AxisVerdict::Abstain {
                (FrameVerdict::Abstain, 0.0)
            } else {
                (FrameVerdict::Undecided, 0.0)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 投票器——五路多数决,弃权不算票,平局比置信度,早停支持
// ---------------------------------------------------------------------------

/// ★家族级三桶(v1.2审计根修)——五桶逐帧票决半/全变体是结构病:
/// 压缩噪声致active_aspect在硬先验边界抖动时,真全幅片Full/Half分票,
/// 计数错变体可胜(vote_full_half_from_best_frame_not_ballot实证),
/// 且kinds≥2永久封杀unanimous早停(成本病)。立体性(难问题)与
/// 半全性(纯几何测量)是两种证据——家族票决立体性,半全用
/// 胜族全部帧的active_aspect中位数一次性测量(抖动鲁棒,证据全用)
const FAMILY_KINDS: usize = 3; // Mono/Sbs/Ou

fn family_index(v: FrameVerdict) -> Option<usize> {
    match v {
        FrameVerdict::Mono => Some(0),
        FrameVerdict::SbsFull | FrameVerdict::SbsHalf => Some(1),
        FrameVerdict::OuFull | FrameVerdict::OuHalf => Some(2),
        _ => None, // Undecided/Abstain 不算票
    }
}

#[derive(Default)]
pub struct StereoVote {
    counts: [u32; FAMILY_KINDS],
    confs: [f32; FAMILY_KINDS],
    samples: u32,
    /// 逐族active_aspect收集(半/全中位数仲裁输入)——上限6帧内存可忽略
    aspects: [Vec<f32>; FAMILY_KINDS],
}

impl StereoVote {
    pub const VOTE_MIN: u32 = 3; // 至少3有效样本才信投票+全票同向早停下限

    /// 弃权/存疑不算票——fade-from-black片头不绑架整部片。
    /// 帧级半/全判决只用于族归属;真正半/全仲裁在result()用中位aspect
    pub fn add(&mut self, f: FrameAnalysis) {
        let Some(i) = family_index(f.verdict) else { return };
        self.counts[i] += 1;
        self.confs[i] += f.confidence;
        self.samples += 1;
        // 帧自族的活跃区宽比——SBS帧取lr轴,OU帧取tb轴(Mono无几何意义不收)
        let aspect = match i {
            1 => f.lr.active_aspect,
            2 => f.tb.active_aspect,
            _ => 0.0,
        };
        if aspect > 0.1 {
            self.aspects[i].push(aspect);
        }
    }

    pub fn samples(&self) -> u32 {
        self.samples
    }

    pub fn sufficient(&self) -> bool {
        self.samples >= Self::VOTE_MIN
    }

    /// 全票同向(零样本=false)——早停判据:典型片3帧全同收工,
    /// probe串行队列成本控制的承重墙(§2.3成本警戒)
    pub fn unanimous(&self) -> bool {
        let kinds = self.counts.iter().filter(|c| **c > 0).count();
        kinds == 1 && self.samples > 0
    }

    /// 族级多数决;平局先比置信度均值,再平=None(存疑不写——原则贯穿到底)。
    /// 半/全仲裁:胜族aspect中位数过一次判别——不再逐帧票决
    /// （中位数对压缩噪声边界抖动鲁棒;证据全部帧非单帧）
    pub fn result(&self) -> Option<Input3DFormat> {
        if !self.sufficient() {
            return None;
        }
        let mut win = 0usize;
        for i in 1..FAMILY_KINDS {
            if self.counts[i] > self.counts[win]
                || (self.counts[i] == self.counts[win]
                    && self.counts[i] > 0
                    && self.confs[i] / self.counts[i] as f32 > self.confs[win] / self.counts[win] as f32)
            {
                win = i;
            }
        }
        // 严格平局兜底:胜者票=另一族票且置信度也持平→存疑
        let tied = (0..FAMILY_KINDS).filter(|&i| i != win && self.counts[i] == self.counts[win] && self.counts[i] > 0
            && (self.confs[i] / self.counts[i] as f32 - self.confs[win] / self.counts[win] as f32).abs() < 1e-6).count();
        if tied > 0 || self.counts[win] == 0 {
            return None;
        }
        // Mono胜者=None(与未检测同义,下游按平片)
        // 具体最终格式由 detected_format() 给出（Mono 多数 → Flat2D）。
        if win == 0 {
            return None;
        }
        // 半/全中位数仲裁——无aspect样本(理论上不该发生)存疑退场
        let asp = &self.aspects[win];
        if asp.is_empty() {
            return None;
        }
        let mut sorted = asp.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median = sorted[sorted.len() / 2];
        let (v, _) = if win == 1 {
            choose_sbs_full_or_half(median)
        } else {
            choose_ou_full_or_half(median)
        };
        match v {
            FrameVerdict::SbsFull => Some(Input3DFormat::Sbs),
            FrameVerdict::SbsHalf => Some(Input3DFormat::SbsHalf),
            FrameVerdict::OuFull => Some(Input3DFormat::Ou),
            FrameVerdict::OuHalf => Some(Input3DFormat::OuHalf),
            _ => None,
        }
    }

    /// Enough frames voted and MONO is the strict winner (negative stereo evidence).
    pub fn mono(&self) -> bool {
        if !self.sufficient() {
            return false;
        }
        self.counts[0] >= Self::VOTE_MIN
            && self.counts[0] > self.counts[1]
            && self.counts[0] > self.counts[2]
    }

    /// Concrete input format for UI state: stereo format when proven, Flat2D when
    /// enough frames voted Mono, None when inconclusive/insufficient.
    pub fn detected_format(&self) -> Option<Input3DFormat> {
        self.result().or_else(|| if self.mono() { Some(Input3DFormat::Flat2D) } else { None })
    }
}

// ---------------------------------------------------------------------------
// 合成 fixtures 测试（§7.1——DisplayXR stereo_detect_test.cpp 同款方法论:
// 零外部依赖纯函数,全在cargo test套件内)
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 320;
    const H: usize = 180;

    /// 确定性伪随机（splitmix 风格——测试可复现）
    fn prng(seed: &mut u64) -> u64 {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *seed >> 33
    }

    /// 中频纹理基底——随机+两次 box blur（纯白石噪声经 box-average 后
    /// 能量全灭不是好 fixture；真实内容是中频结构+细噪声混合）
    fn textured_base(w: usize, h: usize, seed: u64) -> Vec<u8> {
        let mut s = seed;
        let mut img: Vec<f32> = (0..w * h).map(|_| (prng(&mut s) % 256) as f32).collect();
        for _ in 0..2 {
            let mut out = vec![0f32; w * h];
            for y in 0..h {
                for x in 0..w {
                    let mut acc = 0f32;
                    let mut n = 0;
                    for dy in -1i32..=1 {
                        for dx in -1i32..=1 {
                            let xx = x as i32 + dx;
                            let yy = y as i32 + dy;
                            if xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h {
                                acc += img[yy as usize * w + xx as usize];
                                n += 1;
                            }
                        }
                    }
                    out[y * w + x] = acc / n as f32;
                }
            }
            img = out;
        }
        // 加回细噪声(压缩artifact/胶片颗粒形态)
        img.iter().map(|v| (v + (prng(&mut s) % 24) as f32 - 12.0).clamp(0.0, 255.0) as u8).collect()
    }

    /// 连续平片——整帧一张完整纹理(两半是不同内容区域)
    fn mono_frame() -> Vec<u8> {
        textured_base(W, H, 42)
    }

    /// SBS 帧：左=基底,右=基底水平移位 dpx（模拟视差）。可选中缝/边缘黑边
    fn sbs_frame(d: usize, inner_bars: usize) -> Vec<u8> {
        let base = textured_base(W / 2, H, 7);
        let mut frame = vec![0u8; W * H];
        let mid = W / 2;
        for y in 0..H {
            for x in 0..mid {
                // 左眼原样
                frame[y * W + x] = base[y * (W / 2) + x];
                // 右眼移位 d（移位后出界填边缘）
                let sx = x + d;
                let v = if sx < mid { base[y * (W / 2) + sx] } else { base[y * (W / 2) + mid - 1] };
                frame[y * W + mid + x] = v;
            }
        }
        // 中缝两侧黑边（pillarbox 形态——逐半幅裁剪交集机制的专项)
        for y in 0..H {
            for i in 0..inner_bars {
                frame[y * W + mid - 1 - i] = 0;
                frame[y * W + mid + i] = 0;
            }
        }
        frame
    }

    /// OU 帧：上=基底,下=基底水平移位 dpx（视差恒水平!）
    fn ou_frame(d: usize) -> Vec<u8> {
        let base = textured_base(W, H / 2, 9);
        let mut frame = vec![0u8; W * H];
        let mid = H / 2;
        for y in 0..mid {
            for x in 0..W {
                frame[y * W + x] = base[y * W + x];
                let sx = x + d;
                let v = if sx < W { base[y * W + sx] } else { base[y * W + W - 1] };
                frame[(y + mid) * W + x] = v;
            }
        }
        frame
    }

    fn is_stereo_positive(v: FrameVerdict) -> bool {
        matches!(v, FrameVerdict::SbsFull | FrameVerdict::SbsHalf | FrameVerdict::OuFull | FrameVerdict::OuHalf)
    }

    // ① 移位复制对→SBS必须阳性
    /// 非法缓冲/尺寸必须 abstain 而非越界 panic（2026-12-31 审计根修）
    #[test]
    fn invalid_frame_buffer_abstains() {
        let a = analyze_frame(&[], 0, 0);
        assert_eq!(a.verdict, FrameVerdict::Abstain);
        let b = analyze_frame(&vec![0u8; 10], 320, 180);
        assert_eq!(b.verdict, FrameVerdict::Abstain, "长度不匹配必须 abstain");
        let c = analyze_frame(&vec![0u8; 16], u32::MAX as usize, 2);
        assert_eq!(c.verdict, FrameVerdict::Abstain, "巨大尺寸不得索引/分配");
        assert!(detect_letterbox_bars(&vec![0u8; 16], usize::MAX, 2).is_none());
    }

    #[test]
    fn shifted_pair_detects_sbs() {
        let f = sbs_frame(4, 0);
        let a = analyze_frame(&f, W, H);
        assert!(matches!(a.verdict, FrameVerdict::SbsFull | FrameVerdict::SbsHalf),
            "移位复制对必须判SBS,实际 {:?} lr={:?}/{} tb={:?}/{}",
            a.verdict, a.lr.verdict, a.lr.reason, a.tb.verdict, a.tb.reason);
        assert!(a.lr.peak >= 0.55, "peak应过门: {}", a.lr.peak);
        assert!(a.lr.margin >= 0.10, "margin应过门: {}", a.lr.margin);
    }

    // ② 平片→不得判立体
    #[test]
    fn mono_frame_not_stereo() {
        let f = mono_frame();
        let a = analyze_frame(&f, W, H);
        assert!(!is_stereo_positive(a.verdict),
            "平片不得判立体,实际 {:?} lr_peak={:.3} margin={:.3}", a.verdict, a.lr.peak, a.lr.margin);
    }

    // ③ 上下移位对→OU阳性（水平位移搜索验证）
    #[test]
    fn shifted_vertical_pair_detects_ou() {
        let f = ou_frame(4);
        let a = analyze_frame(&f, W, H);
        assert!(matches!(a.verdict, FrameVerdict::OuFull | FrameVerdict::OuHalf),
            "上下移位对必须判OU,实际 {:?} tb={:?}/{} peak={:.3}",
            a.verdict, a.tb.verdict, a.tb.reason, a.tb.peak);
    }

    // ④ 重复纹理→margin门拒绝（砖墙周期条纹,整帧连续平片但周期对齐）
    #[test]
    fn repetitive_texture_rejected() {
        let mut frame = vec![0u8; W * H];
        for y in 0..H {
            for x in 0..W {
                // 周期8px竖条纹+行内变化——多偏移高相关的陷阱内容
                frame[y * W + x] = if (x / 8) % 2 == 0 { 200 } else { 60 } + ((y * 7) % 30) as u8;
            }
        }
        let a = analyze_frame(&frame, W, H);
        assert!(!is_stereo_positive(a.verdict),
            "重复纹理不得判立体(margin门),实际 {:?} peak={:.3} baseline={:.3} margin={:.3}",
            a.verdict, a.lr.peak, a.lr.baseline, a.lr.margin);
    }

    // ⑤ 居中镜面对称→不得误判（镜像不产生位移峰）
    #[test]
    fn mirror_symmetric_not_stereo() {
        let base = textured_base(W / 2, H, 11);
        let mut frame = vec![0u8; W * H];
        let mid = W / 2;
        for y in 0..H {
            for x in 0..mid {
                frame[y * W + x] = base[y * (W / 2) + x];
                frame[y * W + mid + x] = base[y * (W / 2) + (mid - 1 - x)]; // 镜像
            }
        }
        let a = analyze_frame(&frame, W, H);
        assert!(!is_stereo_positive(a.verdict),
            "镜面对称不得判立体,实际 {:?} bestD={} peak={:.3}", a.verdict, a.lr.best_d, a.lr.peak);
    }

    // ⑥ 黑场/低纹理→弃权
    #[test]
    fn black_frame_abstains() {
        let frame = vec![0u8; W * H];
        let a = analyze_frame(&frame, W, H);
        assert_eq!(a.verdict, FrameVerdict::Abstain, "黑场必须弃权");
        let flat = vec![128u8; W * H];
        let a2 = analyze_frame(&flat, W, H);
        assert_eq!(a2.verdict, FrameVerdict::Abstain, "纯色帧必须弃权");
    }

    // ⑦ 大视差→close门拒绝（超6%半宽的移位是伪对应）
    #[test]
    fn large_disparity_rejected_by_close_gate() {
        // 15px移位≈9cells>maxD(6),在搜索窗(±12)内——专测close门非搜索窗
        let f = sbs_frame(15, 0);
        let a = analyze_frame(&f, W, H);
        assert!(!is_stereo_positive(a.verdict),
            "超close门视差不得判立体,实际 {:?} bestD={} reason={}", a.verdict, a.lr.best_d, a.lr.reason);
    }

    // ⑧ 中缝黑边 pillarbox→逐半幅裁剪交集后仍应检出
    #[test]
    fn pillarboxed_sbs_still_detected() {
        let f = sbs_frame(4, 3); // 中缝两侧各3px黑边
        let a = analyze_frame(&f, W, H);
        assert!(matches!(a.verdict, FrameVerdict::SbsFull | FrameVerdict::SbsHalf),
            "中缝黑边SBS必须仍检出(逐半幅裁剪交集),实际 {:?} lr={:?}/{}",
            a.verdict, a.lr.verdict, a.lr.reason);
    }

    // ⑨ alpha-matte→TB否决（下半黑白双峰剪影）
    #[test]
    fn alpha_matte_vetoes_ou() {
        // 上=纹理,下=同纹理移位后阈值化为纯黑白(高相关陷阱+双峰分布)
        let base = textured_base(W, H / 2, 13);
        let mut frame = vec![0u8; W * H];
        let mid = H / 2;
        for y in 0..mid {
            for x in 0..W {
                let v = base[y * W + x];
                frame[y * W + x] = v;
                let sx = x + 3;
                let sv = if sx < W { base[y * W + sx] } else { base[y * W + W - 1] };
                frame[(y + mid) * W + x] = if sv > 128 { 255 } else { 0 };
            }
        }
        let a = analyze_frame(&frame, W, H);
        assert!(!matches!(a.verdict, FrameVerdict::OuFull | FrameVerdict::OuHalf),
            "alpha-matte不得判OU,实际 {:?} tb={:?}/{}", a.verdict, a.tb.verdict, a.tb.reason);
    }

    // 投票器行为
    #[test]
    fn vote_majority_and_abstain_rules() {
        let mut v = StereoVote::default();
        // 弃权不算票
        v.add(FrameAnalysis {
            lr: AxisAnalysis::abstain("x"), tb: AxisAnalysis::abstain("x"),
            verdict: FrameVerdict::Abstain, confidence: 0.0,
        });
        assert_eq!(v.samples(), 0, "弃权不算票");
        assert!(!v.sufficient());
        // 3票多数
        for _ in 0..3 {
            let mut f = FrameAnalysis {
                lr: AxisAnalysis::abstain("x"), tb: AxisAnalysis::abstain("x"),
                verdict: FrameVerdict::SbsHalf, confidence: 0.8,
            };
            f.lr.active_aspect = 1.78; // 半幅形状——中位仲裁输入
            v.add(f);
        }
        assert!(v.sufficient());
        assert!(v.unanimous());
        assert_eq!(v.result(), Some(Input3DFormat::SbsHalf));
        // Mono多数→None(不写detected3d)
        let mut v2 = StereoVote::default();
        for _ in 0..3 {
            v2.add(FrameAnalysis {
                lr: AxisAnalysis::abstain("x"), tb: AxisAnalysis::abstain("x"),
                verdict: FrameVerdict::Mono, confidence: 0.9,
            });
        }
        assert_eq!(v2.result(), None, "Mono胜者=None(下游按平片)");
        assert_eq!(v2.detected_format(), Some(Input3DFormat::Flat2D), "Mono 多数应最终落定为 Flat2D");
    }

    /// ★审计实证测试——投票分片bug: 真全幅SBS片压缩噪声致active_aspect
    /// 在3.0硬先验边界抖动,帧级判决Full/Half翻转。五桶分票→
    /// 家族共识6/6是SBS却tie/噪声→None或错变体。正确设计:
    /// 家族级投票(SBS/OU/Mono三桶)+半全判决从最佳帧一次定夺
    #[test]
    fn vote_survives_full_half_jitter() {
        let mk = |verdict: FrameVerdict, confidence: f32| {
            let mut f = FrameAnalysis {
                lr: AxisAnalysis::abstain("x"), tb: AxisAnalysis::abstain("x"),
                verdict, confidence,
            };
            // 全幅族帧aspect~3.5,半幅~1.78——抖动源边界噪声±0.1
            f.lr.active_aspect = match verdict {
                FrameVerdict::SbsFull => 3.5,
                FrameVerdict::SbsHalf => 2.9, // 边界抖动误判的测量值
                _ => 0.0,
            };
            f
        };
        let mut v = StereoVote::default();
        // 6帧家族共识SBS,半全抖动2vs2vs——外加1帧Mono(片头平镜)
        v.add(mk(FrameVerdict::SbsFull, 0.7));
        v.add(mk(FrameVerdict::SbsHalf, 0.5));
        v.add(mk(FrameVerdict::SbsFull, 0.8));
        v.add(mk(FrameVerdict::SbsHalf, 0.6));
        v.add(mk(FrameVerdict::Mono, 0.9));
        let r = v.result();
        assert!(matches!(r, Some(Input3DFormat::Sbs) | Some(Input3DFormat::SbsHalf)),
            "家族共识4vs1必须胜——半全抖动不得击败立体检测本身: {r:?}");
    }

    /// ★审计实证测试——半/全由胜族全部帧的active_aspect中位数一次仲裁。
    /// 逐帧变体判决只定族归属(两变体同族→抖动天然免疫);
    /// 中位数容忍少数帧边界误测(3正确+2抖动→中位3.5正确全幅)
    #[test]
    fn vote_full_half_by_median_aspect() {
        let mk = |verdict: FrameVerdict, aspect: f32, confidence: f32| {
            let mut f = FrameAnalysis {
                lr: AxisAnalysis::abstain("x"), tb: AxisAnalysis::abstain("x"),
                verdict, confidence,
            };
            f.lr.active_aspect = aspect;
            f
        };
        let mut v = StereoVote::default();
        // 真全幅片:3帧正确测量3.5(2帧越界3.0硬先验判Full,1帧落cost带判Half
        // ——注意2.9/2=1.45近1.5 costFull胜所以帧级也可能判Full,此处不重要),
        // 2帧压缩噪声误测2.9——家族5/5共识,中位数3.5→Sbs
        v.add(mk(FrameVerdict::SbsFull, 3.5, 0.8));
        v.add(mk(FrameVerdict::SbsFull, 3.5, 0.7));
        v.add(mk(FrameVerdict::SbsHalf, 3.5, 0.75)); // 变体误判但aspect正确——族归属不受影响
        v.add(mk(FrameVerdict::SbsHalf, 2.9, 0.5));  // 误测+误判
        v.add(mk(FrameVerdict::SbsHalf, 2.9, 0.55));
        let r = v.result();
        assert_eq!(r, Some(Input3DFormat::Sbs),
            "中位数仲裁必须扛住2/5帧误测: {r:?}");
    }

    // 半/全判别三层结构
    #[test]
    fn full_half_discrimination() {
        // SBS硬先验
        assert_eq!(choose_sbs_full_or_half(3.556).0, FrameVerdict::SbsFull, "Gee片AR——硬先验一击命中");
        assert_eq!(choose_sbs_full_or_half(1.33).0, FrameVerdict::SbsHalf);
        // 1080p半幅SBS形状(1.78)→costHalf≈0
        assert_eq!(choose_sbs_full_or_half(1.7778).0, FrameVerdict::SbsHalf);
        // 全幅16:9眼形状(3.56)已硬先验;4:3眼全幅(2.67)→costFull=cost(1.33)≈0
        assert_eq!(choose_sbs_full_or_half(2.6667).0, FrameVerdict::SbsFull);
        // OU镜像数学:1080p半幅OU形状(1.78)→costHalf=cost(1.78)≈0
        assert_eq!(choose_ou_full_or_half(1.7778).0, FrameVerdict::OuHalf);
        // 全幅OU 16:9眼(0.889)→硬先验
        assert_eq!(choose_ou_full_or_half(0.889).0, FrameVerdict::OuFull);
    }

}
