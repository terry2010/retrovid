pub mod srt;
pub mod ass;
pub mod sbs_ass;
pub mod ass_generate;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 字幕源
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SubtitleSource {
    None,
    /// 内嵌字幕轨（0 = 第一条字幕轨）
    Embedded { track: u32 },
    /// 外挂字幕文件 .srt/.ass/.ssa
    External(PathBuf),
}

impl Default for SubtitleSource {
    fn default() -> Self {
        Self::None
    }
}

/// 字幕输出模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubtitleMode {
    /// 烧录进画面
    Burn,
    /// 只封装字幕轨
    Mux,
    /// 烧录 + 保留字幕轨
    BurnAndMux,
}

impl Default for SubtitleMode {
    fn default() -> Self {
        Self::Burn
    }
}

impl SubtitleMode {
    pub const ALL: &'static [SubtitleMode] = &[Self::Burn, Self::Mux, Self::BurnAndMux];

    pub fn label(&self) -> &'static str {
        match self {
            Self::Burn => "Burn hard subs",
            Self::Mux => "Mux soft subs",
            Self::BurnAndMux => "Burn+Mux",
        }
    }

    pub fn from_spec(s: &str) -> Self {
        match s {
            "mux" => Self::Mux,
            "both" | "burnandmux" | "burn_and_mux" => Self::BurnAndMux,
            _ => Self::Burn,
        }
    }

    pub fn needs_burn(&self) -> bool {
        matches!(self, Self::Burn | Self::BurnAndMux)
    }

    pub fn needs_mux(&self) -> bool {
        matches!(self, Self::Mux | Self::BurnAndMux)
    }
}

/// Job 级字幕选项（覆盖预设默认样式）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SubtitleOptions {
    pub source: SubtitleSource,
    pub mode: SubtitleMode,
    pub font_size: Option<u32>,
    pub font_name: Option<String>,
    pub primary_color: Option<String>,
    pub outline_color: Option<String>,
    pub outline_width: Option<f32>,
    pub margin_v: Option<u32>,
    pub bold: Option<bool>,
    /// 3D 字幕深度偏移（仅 SBS 输出）：正=出屏 负=入屏，单位输出像素
    pub depth_px: Option<i32>,
}

impl SubtitleOptions {
    pub fn has_subtitles(&self) -> bool {
        !matches!(self.source, SubtitleSource::None)
    }
}

/// 字符集检测 + 转 UTF-8（GBK/BIG5 等）
pub fn decode_to_utf8(bytes: &[u8]) -> String {
    // UTF-8 直通（含 BOM）
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.trim_start_matches('\u{feff}').to_string();
    }
    // 检测非 UTF-8 编码
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
    detector.feed(bytes, true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Deny);
    let (decoded, _, _) = encoding.decode(bytes);
    decoded.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_roundtrip() {
        assert_eq!(SubtitleMode::from_spec("burn"), SubtitleMode::Burn);
        assert_eq!(SubtitleMode::from_spec("mux"), SubtitleMode::Mux);
        assert_eq!(SubtitleMode::from_spec("both"), SubtitleMode::BurnAndMux);
        assert!(SubtitleMode::Burn.needs_burn());
        assert!(!SubtitleMode::Burn.needs_mux());
        assert!(SubtitleMode::Mux.needs_mux());
        assert!(!SubtitleMode::Mux.needs_burn());
        assert!(SubtitleMode::BurnAndMux.needs_burn());
        assert!(SubtitleMode::BurnAndMux.needs_mux());
    }

    #[test]
    fn utf8_passthrough() {
        let s = "hello 中文";
        assert_eq!(decode_to_utf8(s.as_bytes()), s);
    }

    #[test]
    fn gbk_decode() {
        // 用 encoding_rs 反向编码一段中文为 GBK
        let original = "你好，世界";
        let (gbk_bytes, _, _) = encoding_rs::GBK.encode(original);
        let decoded = decode_to_utf8(&gbk_bytes);
        assert_eq!(decoded, original);
    }

    #[test]
    fn utf8_bom_stripped() {
        let bytes = b"\xef\xbb\xbfhello";
        assert_eq!(decode_to_utf8(bytes), "hello");
    }
}
