pub mod srt;
pub mod ass;
pub mod sbs_ass;
pub mod ass_generate;

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 单个字幕文件读取上限——恶意/异常超大字幕文件不得把内存打爆
pub const MAX_SUBTITLE_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// 有界读取字幕类文件：先查元数据大小，再以 take(max+1) 兜住文件增长竞态。
pub fn read_file_limited(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a regular file"));
    }
    if meta.len() > max_bytes {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "file exceeds size limit"));
    }
    let mut f = std::fs::File::open(path)?;
    let mut buf = Vec::with_capacity(meta.len() as usize);
    f.by_ref().take(max_bytes.saturating_add(1)).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "file exceeds size limit"));
    }
    Ok(buf)
}

/// 字幕源
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[derive(Default)]
pub enum SubtitleSource {
    #[default]
    None,
    /// 内嵌字幕轨（0 = 第一条字幕轨）
    Embedded { track: u32 },
    /// 外挂字幕文件 .srt/.ass/.ssa
    External(PathBuf),
}


/// 字幕输出模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[derive(Default)]
pub enum SubtitleMode {
    /// 烧录进画面
    #[default]
    Burn,
    /// 只封装字幕轨
    Mux,
    /// 烧录 + 保留字幕轨
    BurnAndMux,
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
    // v0.5.1 审计修复：UTF-16 必须最先处理——LE/BE 编码的 ASCII/CJK 字节对
    // 大量落在 0x00-0x7F，是**合法 UTF-8**（NUL 穿插静默乱码，无 BOM 时
    // chardetng 也不可靠）。BOM 先行，无 BOM 用 NUL 分布启发
    if bytes.len() >= 2 {
        // BOM 检测（确定性）
        if bytes.starts_with(&[0xFF, 0xFE]) {
            return utf16_decode(&bytes[2..], true);
        }
        if bytes.starts_with(&[0xFE, 0xFF]) {
            return utf16_decode(&bytes[2..], false);
        }
        // 无 BOM 启发：前 200 字节的 NUL 分布——LE 的 ASCII 字符 NUL 在奇数位，
        // BE 在偶数位。>15% NUL 即判定（正常文本编码 NUL 率≈0）
        let sample = &bytes[..bytes.len().min(200)];
        if sample.len() >= 8 {
            let odd_nuls = sample.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
            let even_nuls = sample.iter().step_by(2).filter(|&&b| b == 0).count();
            let pairs = sample.len() / 2;
            if odd_nuls * 5 > pairs && odd_nuls > even_nuls * 4 {
                return utf16_decode(bytes, true); // LE：NUL 在奇数位
            }
            if even_nuls * 5 > pairs && even_nuls > odd_nuls * 4 {
                return utf16_decode(bytes, false); // BE：NUL 在偶数位
            }
        }
    }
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

/// UTF-16 解码（little_endian=true 为 LE）。尾部奇数字节容错截断
fn utf16_decode(bytes: &[u8], little_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| if little_endian { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) })
        .collect();
    String::from_utf16_lossy(&units)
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

    #[test]
    fn utf16le_bom_decoded() {
        // v0.5.1 审计回归：Windows 记事本"Unicode"保存的字幕
        let mut bytes = vec![0xFF, 0xFE];
        for u in "你好 abc".encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_to_utf8(&bytes), "你好 abc");
    }

    #[test]
    fn utf16le_no_bom_heuristic() {
        // 无 BOM 的 UTF-16LE——纯 ASCII 内容是合法 UTF-8（NUL 穿插），
        // 必须靠 NUL 分布启发识别，否则静默乱码
        let mut bytes = Vec::new();
        for u in "hello world test".encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_to_utf8(&bytes), "hello world test");
    }

    #[test]
    fn utf16be_no_bom_heuristic() {
        let mut bytes = Vec::new();
        for u in "hello world test".encode_utf16() {
            bytes.extend_from_slice(&u.to_be_bytes());
        }
        assert_eq!(decode_to_utf8(&bytes), "hello world test");
    }

    #[test]
    fn normal_utf8_not_misdetected() {
        // 正常 UTF-8 不含 NUL——不得误判 UTF-16
        let s = "1\n00:00:01,000 --> 00:00:03,000\n你好世界测试字幕\n";
        assert_eq!(decode_to_utf8(s.as_bytes()), s);
    }

    #[test]
    fn bounded_file_read_enforces_limit() {
        let dir = std::env::temp_dir().join(format!("rv-sub-read-limit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("in.srt");
        std::fs::write(&p, b"12345678").unwrap();
        assert_eq!(read_file_limited(&p, 8).unwrap(), b"12345678");
        std::fs::write(&p, b"123456789").unwrap();
        let err = read_file_limited(&p, 8).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "超限必须拒绝");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
