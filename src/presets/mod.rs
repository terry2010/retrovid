use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;

/// 单个用户预设文件上限——共享 .toml 可能异常/恶意超大，加载期先验大小
pub const MAX_PRESET_FILE_BYTES: u64 = 512 * 1024;

#[derive(Debug, Clone, Deserialize)]
pub struct Preset {
    pub meta: PresetMeta,
    pub video: VideoSpec,
    pub audio: AudioSpec,
    pub container: ContainerSpec,
    pub output: OutputSpec,
    pub subtitle: Option<SubtitleSpec>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PresetMeta {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub requires_sbs: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VideoSpec {
    pub codec: String,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub crf: Option<u8>,
    #[serde(default)]
    pub bitrate: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub level: Option<String>,
    #[serde(default)]
    pub pix_fmt: Option<String>,
    #[serde(default)]
    pub fps: u32,
    #[serde(default)]
    pub width: u32,             // 输出画布宽（0=未指定，ASS PlayRes/验证用）
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub filter_complex: Option<String>,
    #[serde(default)]
    pub vf: Option<String>,
    #[serde(default)]
    pub x264_params: Option<String>,
    #[serde(default)]
    pub color_primaries: Option<String>,
    #[serde(default)]
    pub color_trc: Option<String>,
    #[serde(default)]
    pub colorspace: Option<String>,
    #[serde(default)]
    pub stereo_mode: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AudioSpec {
    pub codec: String,
    pub bitrate: String,
    pub sample_rate: u32,
    pub channels: u8,
    /// 响度归一化（EBU R128 loudnorm——便携设备小扬声器场景默认开）
    /// 同时修正 mono→stereo 的 -3dB 能量补偿衰减：aformat 先转声道，loudnorm 测最终结果
    #[serde(default = "default_loudnorm")]
    pub loudnorm: bool,
}

fn default_loudnorm() -> bool { true }

#[derive(Debug, Clone, Deserialize)]
pub struct ContainerSpec {
    pub format: String,
    #[serde(default)]
    pub movflags: Option<String>,
    pub extension: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OutputSpec {
    pub subdir: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SubtitleSpec {
    #[serde(default = "default_mode_burn")]
    pub default_mode: String,
    #[serde(default = "default_font_size")]
    pub font_size: u32,
    #[serde(default = "default_font_name")]
    pub font_name: String,
    #[serde(default = "default_primary_color")]
    pub primary_color: String,
    #[serde(default = "default_outline_color")]
    pub outline_color: String,
    #[serde(default = "default_outline_width")]
    pub outline_width: f32,
    #[serde(default = "default_margin_v")]
    pub margin_v: u32,
    #[serde(default = "default_bold")]
    pub bold: bool,
}

fn default_mode_burn() -> String { "burn".into() }
fn default_font_size() -> u32 { 32 }
fn default_font_name() -> String { "sans-serif".into() }
fn default_primary_color() -> String { "&H00FFFFFF".into() }
fn default_outline_color() -> String { "&H00000000".into() }
fn default_outline_width() -> f32 { 2.0 }
fn default_margin_v() -> u32 { 20 }
fn default_bold() -> bool { true }

impl Default for SubtitleSpec {
    fn default() -> Self {
        Self {
            default_mode: default_mode_burn(),
            font_size: default_font_size(),
            font_name: default_font_name(),
            primary_color: default_primary_color(),
            outline_color: default_outline_color(),
            outline_width: default_outline_width(),
            margin_v: default_margin_v(),
            bold: default_bold(),
        }
    }
}

impl Preset {
    pub fn parse(toml_str: &str) -> anyhow::Result<Self> {
        let p: Preset = toml::from_str(toml_str)?;
        p.validate_path_fields()?;
        Ok(p)
    }

    /// 路径成分字段验证（2026-12-20 审计根修）——用户预设是**可共享
    /// 文件**（论坛/群聊分发 .toml 丢进 config/presets 即生效），安装动作
    /// 是信任授予但字段语义必须受约束：meta.id 经 preset_name_tag 进输出
    /// 文件名、output.subdir 直接 join 进输出目录、container.extension
    /// 拼进文件名尾——三者原文进路径=malicious 预设 `..`/绝对路径/反斜杠
    /// 穿越=转码输出写出输出目录外（litter 任意可写目录）。消毒裁决在
    /// parse 期 fail-closed——病理预设整体拒载（load 链 warning 跳过），
    /// 运行时路径构造不再需要信任假设。denylist 语义保 CJK 目录名合法
    fn validate_path_fields(&self) -> anyhow::Result<()> {
        // meta.id 嵌在文件名字符串内部（不构成独立路径成分）——真实威胁
        // 只有分隔符与控制字符；denylist 不误伤空格/CJK 自定义 id（审计复核：
        // charset 白名单超出威胁需要=破坏野生态合法预设）
        let id = &self.meta.id;
        if id.is_empty() || id.len() > 64
            || id.chars().any(|c| c == '/' || c == '\\' || c.is_control())
        {
            anyhow::bail!("meta.id 必须非空 ≤64 字符且不含 / \\ 控制字符（进输出文件名）: {id:?}");
        }
        let subdir = &self.output.subdir;
        if subdir.len() > 64 {
            anyhow::bail!("output.subdir 过长（≤64）");
        }
        for c in subdir.chars() {
            if c == '\\' || c == ':' || c.is_control() {
                anyhow::bail!("output.subdir 含非法字符（反斜杠/冒号/控制字符）: {subdir:?}");
            }
        }
        if subdir.starts_with('/') {
            anyhow::bail!("output.subdir 不得为绝对路径: {subdir:?}");
        }
        for comp in subdir.split('/') {
            // 空成分=连续或首尾斜杠——trailing slash 是内置惯例（"PSP/"）放行；
            // 纯点成分（./..系）必须拒——.. 是穿越本体，. 与 ... 系是 Windows
            // 归一化怪异面，一律无合法用途
            if !comp.is_empty() && comp.chars().all(|c| c == '.') {
                anyhow::bail!("output.subdir 含纯点路径成分（穿越/归一化怪异面）: {subdir:?}");
            }
        }
        let ext = &self.container.extension;
        if ext.is_empty() || ext.len() > 8 || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
            anyhow::bail!("container.extension 必须非空 ≤8 字符且仅 [0-9a-zA-Z]（拼进文件名）: {ext:?}");
        }
        Ok(())
    }

    pub fn subtitle_spec(&self) -> SubtitleSpec {
        self.subtitle.clone().unwrap_or_default()
    }
}

/// 内置预设，编译期嵌入
pub mod builtin {
    pub const P3DS_SBS: &str = include_str!("../../presets/3ds-sbs.toml");
    pub const P3DS_2D: &str = include_str!("../../presets/3ds-2d.toml");
    pub const PSP: &str = include_str!("../../presets/psp.toml");
    pub const PSVITA: &str = include_str!("../../presets/psvita.toml");
    pub const P3DCONV: &str = include_str!("../../presets/3d-convert.toml");
    pub const O3DS_2D: &str = include_str!("../../presets/o3ds-2d.toml");
    pub const O3DS_SBS: &str = include_str!("../../presets/o3ds-sbs.toml");

    // 陈列顺序=下拉展示序（2026-12-17 用户裁决）：通用转换器打头，
    // 每族 3D 在前 2D 在后，掌机殿后
    pub const ALL: &[&str] = &[P3DCONV, P3DS_SBS, P3DS_2D, O3DS_SBS, O3DS_2D, PSP, PSVITA];
}

#[derive(Debug, Clone)]
pub struct PresetRegistry {
    presets: HashMap<String, Preset>,
    order: Vec<String>,
}

impl PresetRegistry {
    /// 加载内嵌预设 + 用户目录覆盖（用户同 ID 覆盖内置）
    pub fn load() -> anyhow::Result<Self> {
        Self::load_with_user_dir(user_preset_dir())
    }

    pub fn load_with_user_dir(user_dir: PathBuf) -> anyhow::Result<Self> {
        let mut presets = HashMap::new();
        let mut order = Vec::new();
        for raw in builtin::ALL {
            let p = Preset::parse(raw)?;
            order.push(p.meta.id.clone());
            presets.insert(p.meta.id.clone(), p);
        }
        // 用户预设：新增或覆盖
        if user_dir.is_dir() {
            let mut entries: Vec<_> = std::fs::read_dir(&user_dir)?
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "toml"))
                .collect();
            entries.sort();
            for path in entries {
                match std::fs::metadata(&path) {
                    Ok(meta) if meta.len() > MAX_PRESET_FILE_BYTES => {
                        tracing::warn!(
                            "跳过过大（{} bytes > {}）的用户预设 {:?}",
                            meta.len(), MAX_PRESET_FILE_BYTES, path
                        );
                        continue;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!("跳过无法读取元数据的用户预设 {:?}: {}", path, e);
                        continue;
                    }
                }
                match std::fs::read_to_string(&path).map_err(anyhow::Error::from)
                    .and_then(|s| Preset::parse(&s))
                {
                    Ok(p) => {
                        if !presets.contains_key(&p.meta.id) {
                            order.push(p.meta.id.clone());
                        }
                        presets.insert(p.meta.id.clone(), p);
                    }
                    Err(e) => {
                        tracing::warn!("跳过无法解析的用户预设 {:?}: {}", path, e);
                    }
                }
            }
        }
        Ok(Self { presets, order })
    }

    pub fn get(&self, id: &str) -> Option<&Preset> {
        self.presets.get(id)
    }

    pub fn all(&self) -> impl Iterator<Item = &Preset> {
        self.order.iter().filter_map(|id| self.presets.get(id))
    }

    pub fn ids(&self) -> Vec<String> {
        self.order.clone()
    }
}

/// 用户预设目录（跨平台）
pub fn user_preset_dir() -> PathBuf {
    config_dir().join("presets")
}

pub fn config_dir() -> PathBuf {
    // v0.5.0 审计：显式覆盖优先——测试隔离必须，否则 harness 测试会读写
    // 真实用户配置 ~/.config/retrovid（污染自定义样式/语言设置）
    if let Some(ov) = std::env::var_os("RETROVID_CONFIG_DIR") {
        return PathBuf::from(ov);
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("retrovid");
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            return PathBuf::from(xdg).join("retrovid");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".config").join("retrovid");
        }
    }
    PathBuf::from(".").join("retrovid-config")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 路径成分字段验证回归锁（2026-12-20 审计根修）——共享预设信任边界：
    /// 病理字段 parse 期拒载 fail-closed；合法变体（CJK/空 subdir/尾斜杠）不误伤
    #[test]
    fn validate_rejects_pathological_preset_fields() {
        let base = r#"
[meta]
id = "test-preset"
name = "T"
[video]
codec = "libx264"
[audio]
codec = "aac"
bitrate = "128k"
sample_rate = 48000
channels = 2
[container]
format = "matroska"
extension = "mkv"
[output]
subdir = "3DS/"
"#;
        // 基线合法——必须过（含尾斜杠惯例）
        assert!(Preset::parse(base).is_ok(), "基线合法预设必须过");
        let cases = [
            (r#"subdir = "3DS/""#, r#"subdir = "../evil""#, "subdir .. 穿越"),
            (r#"subdir = "3DS/""#, r#"subdir = "/tmp/evil""#, "subdir 绝对路径"),
            (r#"subdir = "3DS/""#, r#"subdir = "..\..\evil""#, "subdir 反斜杠穿越"),
            (r#"subdir = "3DS/""#, r#"subdir = "a/./b""#, "subdir 纯点成分"),
            (r#"subdir = "3DS/""#, r#"subdir = "a:b""#, "subdir 冒号（Windows 盘符/ADS 面）"),
            (r#"extension = "mkv""#, r#"extension = "mkv/../../x""#, "extension 穿越"),
            (r#"extension = "mkv""#, r#"extension = ".mkv""#, "extension 点字符"),
            (r#"id = "test-preset""#, r#"id = "evil/id""#, "meta.id 斜杠"),
            (r#"id = "test-preset""#, r#"id = "evil\id""#, "meta.id 反斜杠"),
        ];
        for (from, to, label) in cases {
            let evil = base.replace(from, to);
            assert!(Preset::parse(&evil).is_err(), "{label} 必须拒载");
        }
        // 合法变体不误伤——CJK 目录名/空 subdir/数字扩展名
        for (from, to, label) in [
            (r#"subdir = "3DS/""#, r#"subdir = "3DS用/""#, "CJK subdir"),
            (r#"subdir = "3DS/""#, r#"subdir = """#, "空 subdir=输出根"),
            (r#"extension = "mkv""#, r#"extension = "3g2""#, "数字开头扩展名"),
            (r#"id = "test-preset""#, r#"id = "my preset""#, "空格 id（denylist 不误伤）"),
            (r#"id = "test-preset""#, r#"id = "自用预设""#, "CJK id"),
        ] {
            let ok = base.replace(from, to);
            assert!(Preset::parse(&ok).is_ok(), "{label} 必须放行");
        }
    }

    #[test]
    fn parse_all_builtin_presets() {
        for raw in builtin::ALL {
            let p = Preset::parse(raw).expect("内置预设必须可解析");
            assert!(!p.meta.id.is_empty());
            assert!(!p.video.codec.is_empty());
            assert!(!p.container.extension.is_empty());
        }
    }

    #[test]
    fn registry_loads_four_builtins() {
        let reg = PresetRegistry::load_with_user_dir(PathBuf::from("/nonexistent-dir")).unwrap();
        let ids = reg.ids();
        assert_eq!(ids.len(), builtin::ALL.len());
        assert!(reg.get("3ds-sbs").is_some());
        assert!(reg.get("3ds-2d").is_some());
        assert!(reg.get("psp").is_some());
        assert!(reg.get("psvita").is_some());
    }

    #[test]
    fn user_preset_overrides_builtin() {
        let dir = std::env::temp_dir().join(format!("retrovid-test-presets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let custom = r##"
[meta]
id = "psp"
name = "PSP Custom"
[video]
codec = "libx264"
crf = 18
[audio]
codec = "aac"
bitrate = "96k"
sample_rate = 48000
channels = 2
[container]
format = "mp4"
extension = "mp4"
[output]
subdir = "PSP/"
"##;
        std::fs::write(dir.join("psp.toml"), custom).unwrap();
        let reg = PresetRegistry::load_with_user_dir(dir.clone()).unwrap();
        let psp = reg.get("psp").unwrap();
        assert_eq!(psp.meta.name, "PSP Custom");
        assert_eq!(psp.video.crf, Some(18));
        assert_eq!(reg.ids().len(), builtin::ALL.len()); // 覆盖不新增
        // 未知用户预设追加到末尾
        let extra = custom.replace("id = \"psp\"", "id = \"mydevice\"");
        std::fs::write(dir.join("mydevice.toml"), extra).unwrap();
        let reg2 = PresetRegistry::load_with_user_dir(dir.clone()).unwrap();
        assert_eq!(reg2.ids().len(), builtin::ALL.len() + 1); // mydevice 净新增
        assert!(reg2.get("mydevice").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_user_preset_skipped() {
        let dir = std::env::temp_dir().join(format!("retrovid-test-bad-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("broken.toml"), "not valid toml [[[").unwrap();
        let reg = PresetRegistry::load_with_user_dir(dir.clone()).unwrap();
        assert_eq!(reg.ids().len(), builtin::ALL.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subtitle_spec_defaults() {
        let spec = SubtitleSpec::default();
        assert_eq!(spec.font_size, 32);
        assert!(spec.bold);
    }

    #[test]
    fn oversized_user_preset_skipped() {
        let dir = std::env::temp_dir().join(format!(
            "retrovid-test-preset-big-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut toml = r#"
[meta]
id = "huge"
name = "Huge"
[video]
codec = "libx264"
[audio]
codec = "aac"
bitrate = "128k"
sample_rate = 48000
channels = 2
[container]
format = "matroska"
extension = "mkv"
[output]
subdir = "3DS/"
"#.to_string();
        toml.push_str("# ");
        toml.push_str(&"x".repeat(MAX_PRESET_FILE_BYTES as usize + 16));
        std::fs::write(dir.join("huge.toml"), toml).unwrap();
        let reg = PresetRegistry::load_with_user_dir(dir.clone()).unwrap();
        assert_eq!(reg.ids().len(), builtin::ALL.len(), "超大预设必须跳过");
        assert!(reg.get("huge").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
