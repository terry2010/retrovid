//! 设备嗅探与设备能力档——UA 子串匹配（4 族，无依赖）

/// 设备类别——决定索引页形态与转码档
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    /// Nintendo 3DS 全系（New 才能浏览器播放；老的输网址也无害）
    N3ds,
    /// PS Vita 浏览器（NetStream 等 homebrew 直取文件 URL，不经索引页）
    Vita,
    /// PSP Tilefinch 浏览器
    Psp,
    /// 桌面/未知——全功能页
    Pc,
}

impl DeviceKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::N3ds => "3ds",
            Self::Vita => "vita",
            Self::Psp => "psp",
            Self::Pc => "pc",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::N3ds => "3DS",
            Self::Vita => "PS Vita",
            Self::Psp => "PSP",
            Self::Pc => "PC",
        }
    }
}

/// UA 嗅探——宁缺毋滥：拿不准归 Pc（全功能页含手动入口，不会错伤）
pub fn sniff(ua: &str) -> DeviceKind {
    let ua = ua.to_ascii_lowercase();
    if ua.contains("tilefinch") {
        return DeviceKind::Psp;
    }
    if ua.contains("playstation vita") || ua.contains("psvita") {
        return DeviceKind::Vita;
    }
    if ua.contains("nintendo 3ds") {
        return DeviceKind::N3ds;
    }
    DeviceKind::Pc
}

/// 设备转码档——HLS 边转边播的编码参数
/// 约束来源见 docs/LAN_STREAMING.md §1（PSP 固件解码≤3ref/无B帧金字塔等硬约束）
pub struct DeviceProfile {
    pub max_w: u32,
    pub max_h: u32,
    pub vprofile: &'static str,
    pub level: &'static str,
    /// x264 私有参数——PSP 的 ref/bpyramid 保险在这里
    pub x264_params: &'static str,
    pub audio_bitrate: &'static str,
    /// x264 speed preset（Android 1.0.0.25 对齐：N3DS 用 veryfast+CRF19 保清晰度）
    pub preset: &'static str,
    pub crf: u8,
    /// VideoToolbox 硬编码率——vt 无 CRF 概念，按分辨率余量给足
    /// （x264 crf23 同分辨率实测码率的 2x 余量——硬编效率低但带宽换 CPU 值）
    pub vt_bitrate: &'static str,
    /// 是否用 VideoToolbox 硬编——v0.9.3 全档冻结为 false：
    /// v0.9.2 vt 上线后真机报 032-2902 动画再生失败（v0.9.1 x264 产物亲证可播），
    /// vt 输出与 x264 的 GOP 结构实测差异巨大（0.5s 强制 IDR vs 4s 精确 GOP），
    /// 真凶未钉死前确定性压倒 CPU 收益。vt 兼容性待 diag 资产化真机验证后逐档解禁。
    /// （PSP 另有硬约束：vt level 全集无 2.x，L2.1 标签只有 x264 能表达）
    pub use_vt: bool,
    /// 实证可播宏块率上限（MB/s）——v0.9.4 真机实证链的可播侧极值：
    /// 38448（854x480@24）032-2902 死亡，自家立体输出 18000（800x240@24）可播。
    /// direct/remux 门控判据——比特流原样投递无重编码兜底，超此值=解码过载风险域。
    /// 数值=该设备转换预设输出形态的宏块率（自家实证可播性的最强保证）
    pub max_mb_rate: u32,
    /// 转码输出 fps 封顶（源超此值才启用，低帧率源不上拉）——
    /// 立体输出恒满幅（宏块率预算紧，对齐 3ds-sbs.toml=24 的同几何裁决）；
    /// 平面几何自限（16:9 受高度约束=小帧）可放宽（对齐 3ds-2d.toml=30）。
    /// 0=不封顶（PC 桌面解码余量充足）
    pub fps_cap_stereo: u8,
    pub fps_cap_flat: u8,
}

pub fn profile(dev: DeviceKind) -> DeviceProfile {
    match dev {
        // PSP 固件解码器：Baseline/Main、≤3 参考帧、禁 B 帧金字塔、AAC-LC
        // baseline 在 x264 中自动无 B 帧——显式声明防默认漂移
        DeviceKind::Psp => DeviceProfile {
            max_w: 480, max_h: 272,
            vprofile: "baseline", level: "2.1",
            x264_params: "ref=3:bframes=0",
            audio_bitrate: "96k", preset: "superfast", crf: 23,
            vt_bitrate: "500k",
            use_vt: false,
            // 480x272(510MB)@30=15300——psp.toml fps=30 实证同形态
            max_mb_rate: 15300, fps_cap_stereo: 30, fps_cap_flat: 30,
        },
        // New 3DS 浏览器：H.264 标称上限 854×480@L3.2——但 v0.9.4 真机判决：
        // 854×480@24 宏块率 38880MB/s 超 L3.2 预算 21600 达 80%，032-2902 解码失败；
        // 全部可播实证（diag 400x240/demo 800x240）宏块率均合规。
        // 800x240 无损论：上屏物理 400x240，3D 半宽每眼精确匹配，
        // 2D 等比缩放同效果——超出屏素的像素本来就是浪费
        DeviceKind::N3ds => DeviceProfile {
            max_w: 800, max_h: 240,
            vprofile: "main", level: "3.2",
            x264_params: "ref=3",
            audio_bitrate: "128k", preset: "veryfast", crf: 19,
            vt_bitrate: "1200k",
            use_vt: false,
            // 800x240(750MB)@24=18000——3ds-sbs.toml fps=24 实证同形态；
            // v0.9.4 死亡点 38448，可播顶 18750（800x240@25 diag），取自家输出值
            max_mb_rate: 18000, fps_cap_stereo: 24, fps_cap_flat: 30,
        },
        // Vita 浏览器封顶 L3.1——960×544=2040MB 在 L3.1 预算内（3600）
        DeviceKind::Vita => DeviceProfile {
            max_w: 960, max_h: 544,
            vprofile: "high", level: "3.1",
            x264_params: "",
            audio_bitrate: "128k", preset: "superfast", crf: 22,
            vt_bitrate: "1500k",
            use_vt: false,
            // 960x544(2040MB)@30=61200——psvita.toml fps=30 实证同形态
            max_mb_rate: 61200, fps_cap_stereo: 30, fps_cap_flat: 30,
        },
        // 桌面/未知——通用 720p 档
        DeviceKind::Pc => DeviceProfile {
            max_w: 1280, max_h: 720,
            vprofile: "high", level: "4.0",
            x264_params: "",
            audio_bitrate: "128k", preset: "superfast", crf: 21,
            vt_bitrate: "3000k",
            use_vt: false,
            // 桌面浏览器软解余量充足——不设防
            max_mb_rate: u32::MAX, fps_cap_stereo: 0, fps_cap_flat: 0,
        },
    }
}

/// 直发兼容性判定——probe 摘要比对设备包线
/// 返回 true = 可不走转码直接渐进服务
/// 8-bit 判据——hi10p（yuv420p10le 系）codec 名同样是 h264 但消费级解码器
/// 全灭（3DS 硬解/浏览器软解无一幸免）。yuvj420p 是全范围 8-bit 变体放行；
/// 空值=probe 未报（异常文件）保守拒——转码链能正确解码重编码 8-bit 兜底
pub fn is_8bit_pixfmt(pix_fmt: &str) -> bool {
    matches!(pix_fmt, "yuv420p" | "yuvj420p")
}

/// 宏块率估算——MB 数（16px 向上取整）×fps。fps=0（probe 未报）返回 None=未知
fn mb_rate(w: u32, h: u32, fps: f64) -> Option<u32> {
    if fps <= 0.0 {
        return None;
    }
    let mbs = w.div_ceil(16) as u64 * h.div_ceil(16) as u64;
    Some((mbs as f64 * fps) as u32)
}

#[allow(clippy::too_many_arguments)] // probe 摘要逐字段传递——结构化重构动荡大于收益（ensure 同先例）
pub fn direct_play_ok(dev: DeviceKind, container: &str, vcodec: &str, w: u32, h: u32, acodec: &str, pix_fmt: &str, fps: f64) -> bool {
    let vok = vcodec == "h264" && is_8bit_pixfmt(pix_fmt);
    let aok = matches!(acodec, "aac" | "mp3" | "");
    let prof = profile(dev);
    let size_ok = w <= prof.max_w && h <= prof.max_h;
    // 宏块率门（2026-12-16 审计实证修复）——直发是比特流原样投递：
    // 60fps 小尺寸片超 v0.9.4 死亡点（38448）照样投=真机解码死亡。
    // fps 未知（0）放行——漏报优于误杀（空 acodec 同裁量）
    let rate_ok = mb_rate(w, h, fps).is_none_or(|r| r <= prof.max_mb_rate);
    match dev {
        // 浏览器系只认 mp4/mov 渐进（mkv 浏览器 <video> 放不了）
        DeviceKind::N3ds | DeviceKind::Vita | DeviceKind::Psp | DeviceKind::Pc => {
            let cok = matches!(container, c if c.contains("mp4") || c.contains("mov"));
            // PSP 额外约束 profile——probe 拿不到 profile 细节时保守转码
            vok && aok && cok && size_ok && rate_ok
        }
    }
}

/// remux 切片可行性——codec+尺寸达标即可，容器无所谓：
/// HLS 是重封装不是直发，mkv/webm 里的 h264 同样能 copy 进 TS 分片。
/// v0.9.0 架构基石——diag 实证 3DS progressive seek 结构性死亡后，
/// HLS VOD 是唯一可拖通路，而切片免重编码把就绪时间从 15-30 分钟压到 1-2 分钟
pub fn remux_ok(dev: DeviceKind, vcodec: &str, w: u32, h: u32, pix_fmt: &str, fps: f64) -> bool {
    let prof = profile(dev);
    // 位深门同 direct_play——remux 是比特流直拷，hi10p 拷过去还是 hi10p。
    // 宏块率门同理更紧要：copy 无重编码兜底，60fps 直接原样进 TS 分片
    let rate_ok = mb_rate(w, h, fps).is_none_or(|r| r <= prof.max_mb_rate);
    vcodec == "h264" && is_8bit_pixfmt(pix_fmt) && w <= prof.max_w && h <= prof.max_h && rate_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    /// fps/宏块率门控回归锁（2026-12-16 审计实证修复）——v0.9.4 真机实证：
    /// 宏块率 38448（854x480@24）032-2902 解码死亡，≤18000 全部可播。
    /// 修复前 fps 完全不进门控——60fps 小尺寸 mp4 直发/remux 到 3DS=死亡区
    /// 宏块率（800x240@60=45000 超死亡点）。直发/remux 是比特流原样投递，
    /// 设备解码吞吐是唯一现实约束
    #[test]
    fn fps_mb_rate_gates() {
        // N3DS: 800x240@24=18000 贴顶放行（自家立体预设输出形态）
        assert!(remux_ok(DeviceKind::N3ds, "h264", 800, 240, "yuv420p", 24.0));
        // 400x240@30 小帧放行（9000 远低预算）
        assert!(remux_ok(DeviceKind::N3ds, "h264", 400, 240, "yuv420p", 30.0));
        // 800x240@60=45000 超死亡点 38448——拒（落全转码 fps 封顶链）
        assert!(!remux_ok(DeviceKind::N3ds, "h264", 800, 240, "yuv420p", 60.0));
        assert!(!direct_play_ok(DeviceKind::N3ds, "mov,mp4,m4a", "h264", 800, 240, "aac", "yuv420p", 60.0));
        // 800x240@30=22500 超 18000 实证顶——保守拒
        assert!(!remux_ok(DeviceKind::N3ds, "h264", 800, 240, "yuv420p", 30.0));
        // PSP/Vita 同理——960x544@60 超 Vita 实证顶
        assert!(!remux_ok(DeviceKind::Vita, "h264", 960, 544, "yuv420p", 60.0));
        assert!(remux_ok(DeviceKind::Vita, "h264", 960, 544, "yuv420p", 30.0));
        // 未知 fps（0）=probe 未报——保守拒不合尺寸常态？否：fps 未知≠超载，
        // 尺寸内 24/25/30 是现实主体——放行（漏报优于误杀，与空 acodec 同裁量）
        assert!(remux_ok(DeviceKind::N3ds, "h264", 800, 240, "yuv420p", 0.0));
    }

    #[test]
    fn hi10p_rejected_both_gates() {
        // v1.0.1 审计实证缺口——hi10p（10-bit，动漫圈常见）codec_name 同样报
        // "h264"，但 3DS 硬解/浏览器软解全灭。位深门必须拦下直发+remux 双路
        assert!(!direct_play_ok(DeviceKind::N3ds, "mov,mp4,m4a", "h264", 800, 240, "aac", "yuv420p10le", 24.0));
        assert!(!remux_ok(DeviceKind::N3ds, "h264", 800, 240, "yuv420p10le", 24.0));
        // 8-bit 放行对照——yuv420p/yuvj420p 双格式
        assert!(direct_play_ok(DeviceKind::N3ds, "mov,mp4,m4a", "h264", 800, 240, "aac", "yuv420p", 24.0));
        assert!(remux_ok(DeviceKind::N3ds, "h264", 800, 240, "yuvj420p", 24.0));
        // 空值=probe 未报的异常文件——保守拒（转码链兜底）
        assert!(!direct_play_ok(DeviceKind::Pc, "mov,mp4,m4a", "h264", 640, 480, "aac", "", 24.0));
        assert!(!remux_ok(DeviceKind::Vita, "h264", 640, 480, "", 24.0));
        // 422/444 系同样拒——消费级解码器只保证 420 8-bit
        assert!(!remux_ok(DeviceKind::N3ds, "h264", 800, 240, "yuv422p", 24.0));
    }

    #[test]
    fn n3ds_stream_profile_matches_android_quality_fix() {
        let n = profile(DeviceKind::N3ds);
        assert_eq!(n.preset, "veryfast");
        assert_eq!(n.crf, 19);
        assert_eq!(n.max_w, 800);
        assert_eq!(n.max_h, 240);
        assert_eq!(n.fps_cap_stereo, 24);
        assert_eq!(n.fps_cap_flat, 30);
        for dev in [DeviceKind::Psp, DeviceKind::Vita, DeviceKind::Pc] {
            assert_eq!(profile(dev).preset, "superfast", "{dev:?} 保持原档");
        }
    }

    #[test]
    fn sniff_matrix() {
        assert_eq!(sniff("Mozilla/5.0 (Nintendo 3DS; U; ; en) Version/1.7552"), DeviceKind::N3ds);
        assert_eq!(sniff("Mozilla/5.0 (PlayStation Vita 3.61) AppleWebKit/537.73"), DeviceKind::Vita);
        assert_eq!(sniff("Tilefinch/0.1.10 (PSP)"), DeviceKind::Psp);
        assert_eq!(sniff("Mozilla/5.0 (Macintosh; Intel Mac OS X)"), DeviceKind::Pc);
        assert_eq!(sniff(""), DeviceKind::Pc);
    }

    #[test]
    fn direct_play_logic() {
        // mp4+h264+aac 小分辨率——全设备直发
        assert!(direct_play_ok(DeviceKind::Psp, "mov,mp4,m4a", "h264", 480, 272, "aac", "yuv420p", 30.0));
        // mkv 容器——浏览器系拒绝（走转码）
        assert!(!direct_play_ok(DeviceKind::Vita, "matroska,webm", "h264", 960, 544, "aac", "yuv420p", 30.0));
        // hevc——全部转码
        assert!(!direct_play_ok(DeviceKind::N3ds, "mov,mp4,m4a", "hevc", 854, 480, "aac", "yuv420p", 24.0));
        // 超分辨率——转码
        assert!(!direct_play_ok(DeviceKind::Psp, "mov,mp4,m4a", "h264", 1280, 720, "aac", "yuv420p", 30.0));
    }
}
