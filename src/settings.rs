use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::presets::config_dir;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubtitleStylePreset {
    pub name: String,
    pub primary_color: String,   // ASS &HAABBGGRR
    pub outline_color: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)] // 缺字段用 Default 填充——用户删行/版本升级加字段不丢配置
pub struct Settings {
    pub default_preset: String,
    pub output_dir: PathBuf,
    pub auto_start: bool,
    pub ffmpeg_mode: String,       // auto | bundled | system | custom
    pub ffmpeg_custom_path: String,
    pub language: String,          // auto | en | zh | ja
    #[serde(default = "default_theme")]
    pub theme: String,             // dark | light
    /// 用户自定义字幕样式预设（命名保存）
    #[serde(default)]
    pub custom_subtitle_styles: Vec<SubtitleStylePreset>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_preset: "3ds-sbs".into(),
            output_dir: default_output_dir(),
            auto_start: false,
            ffmpeg_mode: "auto".into(),
            ffmpeg_custom_path: String::new(),
            language: "auto".into(),
            theme: default_theme(),
            custom_subtitle_styles: Vec::new(),
        }
    }
}

fn default_theme() -> String {
    "dark".to_string()
}

pub fn default_output_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        PathBuf::from(home).join("Videos").join("RetroVid")
    } else {
        PathBuf::from(".").join("RetroVid-output")
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        config_dir().join("settings.toml")
    }

    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    /// 从指定路径加载（路径参数化便于确定性测试，避免 env 竞争）
    pub fn load_from(path: &std::path::Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(content) => toml::from_str(&content).unwrap_or_else(|e| {
                tracing::warn!("settings.toml 解析失败，用默认: {e}");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let content = toml::to_string_pretty(self)?;
        std::fs::write(path, content)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rv-settings-test-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn roundtrip_preserves_values() {
        let dir = tmpdir("rt");
        let p = dir.join("s.toml");
        let mut s = Settings::default();
        s.default_preset = "psp".into();
        s.auto_start = true;
        s.ffmpeg_mode = "custom".into();
        s.ffmpeg_custom_path = "/opt/x/ffmpeg".into();
        s.output_dir = PathBuf::from("/tmp/outx");
        s.save_to(&p).unwrap();
        let loaded = Settings::load_from(&p);
        assert_eq!(loaded.default_preset, "psp");
        assert!(loaded.auto_start);
        assert_eq!(loaded.ffmpeg_mode, "custom");
        assert_eq!(loaded.ffmpeg_custom_path, "/opt/x/ffmpeg");
        assert_eq!(loaded.output_dir, PathBuf::from("/tmp/outx"));
    }

    #[test]
    fn load_missing_file_returns_default() {
        let s = Settings::load_from(&PathBuf::from("/nonexistent-dir-xyz/s.toml"));
        assert_eq!(s.default_preset, "3ds-sbs");
        assert!(!s.auto_start);
    }

    #[test]
    fn corrupt_toml_falls_back_to_default() {
        let dir = tmpdir("corrupt");
        let p = dir.join("s.toml");
        std::fs::write(&p, "{{{{not valid toml!!!!").unwrap();
        let s = Settings::load_from(&p);
        assert_eq!(s.default_preset, "3ds-sbs");
    }

    #[test]
    fn partial_toml_uses_serde_defaults() {
        let dir = tmpdir("partial");
        let p = dir.join("s.toml");
        std::fs::write(&p, "default_preset = \"psvita\"\n").unwrap();
        let s = Settings::load_from(&p);
        assert_eq!(s.default_preset, "psvita");
        // 缺字段由 serde(default) 填充
        assert_eq!(s.ffmpeg_mode, "auto");
        assert!(!s.auto_start);
    }

    #[test]
    fn save_creates_parent_dirs() {
        let dir = tmpdir("nested");
        let p = dir.join("a/b/c/s.toml");
        let s = Settings::default();
        s.save_to(&p).unwrap();
        assert!(p.exists());
    }

    #[test]
    fn default_output_dir_reasonable() {
        let d = default_output_dir();
        assert!(d.to_string_lossy().contains("RetroVid"));
    }
}
