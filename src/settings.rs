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
    pub ffmpeg_mode: String,       // auto | bundled | system | custom
    pub ffmpeg_custom_path: String,
    pub language: String,          // auto | en | zh | ja
    #[serde(default = "default_theme")]
    pub theme: String,             // dark | light
    /// LAN 串流端口（v0.8）——固定短端口掌机手输友好；读取/保存统一夹紧
    #[serde(default = "default_lan_port")]
    pub lan_port: u16,
    /// 用户自定义字幕样式预设（命名保存）
    #[serde(default)]
    pub custom_subtitle_styles: Vec<SubtitleStylePreset>,
    /// 更新检查装机 id——首跑随机生成 uuid 形态，无机器信息；
    /// 统计去重+验签防污染用（协议复刻插件管道）。用户可删除重置
    #[serde(default)]
    pub install_id: Option<String>,
    /// 上次自动检查更新的 UTC 日——每日至多一次（成败都计，插件管道同纪律）
    #[serde(default)]
    pub update_last_attempt_day: String,
    /// 用户选择"跳过此版本"的版本号——该版本不再弹升级窗/显示徽标
    /// （sparkle 同款语义；空串=无跳过）。新版本发布自然解锁（字符串不等）
    #[serde(default)]
    pub update_skip_version: String,
    /// YouTube 代理三态（URL Relay §4.5）——"auto"（默认自动探测）/
    /// "direct"（显式直连）/URL 串（http://host:port 显式代理）。
    /// 字段名保留历史命名；B 站独立配置在 proxy_bilibili
    #[serde(default = "default_proxy_mode")]
    pub proxy_mode: String,
    /// Bilibili 代理三态（同 YouTube 语义）——默认 "direct"（显式直连 /
    /// 空串哨兵）保持历史行为；用户在 URL 输入框旁代理面板中独立设置
    #[serde(default = "default_proxy_bilibili")]
    pub proxy_bilibili: String,
    /// 推送的在线视频——推送时已解析元数据（标题/时长/UP主），
    /// 链接是书签不是内容（合规边界内）
    #[serde(default)]
    pub online_pushes: Vec<OnlinePush>,
    /// 快捷搜索词（分站，机上点即搜——3DS 键盘痛点缓解）
    #[serde(default)]
    pub quick_terms_youtube: Vec<String>,
    #[serde(default)]
    pub quick_terms_bilibili: Vec<String>,
}

/// 推送的在线视频书签（docs/URL_RELAY.md）——推送时一次性解析元数据
/// 持久化，机上列表零等待；播放时才实时解析流直链（ip 绑定纪律）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OnlinePush {
    pub url: String,
    pub site: String,          // "youtube" | "bilibili"
    pub title: String,
    pub duration_secs: u64,
    pub uploader: String,
    /// 站内 id（相关推荐 API 用）——队列合并后持久化补齐；
    /// 旧版书签此字段缺失，serde 默认空串=相关推荐不可用的降级而非错误
    #[serde(default)]
    pub vid: String,
    /// 队列条目参数持久化（URL Relay 队列合并——书签不止链接，
    /// 用户调好的 3D/预设参数也是书签的一部分）
    #[serde(default)]
    pub preset_id: Option<String>,
    #[serde(default)]
    pub input3d: Option<crate::input3d::Input3DFormat>,
    #[serde(default)]
    pub output3d: Option<crate::input3d::Output3DFormat>,
}

fn default_proxy_mode() -> String {
    "auto".into()
}

fn default_proxy_bilibili() -> String {
    "direct".into()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_preset: "3ds-sbs".into(),
            output_dir: default_output_dir(),
            ffmpeg_mode: "auto".into(),
            ffmpeg_custom_path: String::new(),
            language: "auto".into(),
            theme: default_theme(),
            lan_port: default_lan_port(),
            custom_subtitle_styles: Vec::new(),
            install_id: None,
            update_last_attempt_day: String::new(),
            update_skip_version: String::new(),
            proxy_mode: default_proxy_mode(),
            proxy_bilibili: default_proxy_bilibili(),
            online_pushes: Vec::new(),
            quick_terms_youtube: Vec::new(),
            quick_terms_bilibili: Vec::new(),
        }
    }
}

fn default_theme() -> String {
    "dark".to_string()
}

fn default_lan_port() -> u16 {
    8741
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

    /// 破坏/手改/恶意配置的数值夹紧——非法端口回退默认 8741
    pub fn sanitize(&mut self) {
        if self.lan_port < 1024 {
            self.lan_port = default_lan_port();
        }
    }

    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    /// 从指定路径加载（路径参数化便于确定性测试，避免 env 竞争）
    pub fn load_from(path: &std::path::Path) -> Self {
        let mut loaded = match std::fs::read_to_string(path) {
            Ok(content) => toml::from_str(&content).unwrap_or_else(|e| {
                tracing::warn!("settings.toml 解析失败，用默认: {e}");
                // v0.5.0 审计修复：损坏文件备份而非静默吞掉——
                // custom_subtitle_styles 是用户数据，toml 语法错可能只是手滑，
                // .bak 给了用户恢复/修复的机会
                let bak = path.with_extension("toml.bak");
                if let Err(re) = std::fs::rename(path, &bak) {
                    tracing::warn!("损坏配置备份失败: {re}");
                } else {
                    tracing::warn!("损坏配置已备份到 {}", bak.display());
                }
                Self::default()
            }),
            Err(_) => Self::default(),
        };
        loaded.sanitize();
        loaded
    }

    pub fn save(&self) -> anyhow::Result<()> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut clean = self.clone();
        clean.sanitize();
        let content = toml::to_string_pretty(&clean)?;
        // v0.5.0 审计修复：原子写入——崩溃/断电于写中途会留下截断文件，
        // 下次启动静默丢失全部自定义样式。tmp+rename 在 POSIX 是原子操作
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, content)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// 装机 id 惰性生成——uuid v4 形态（随机源 getrandom，无机器指纹）
    pub fn ensure_install_id(&mut self) -> String {
        if let Some(id) = &self.install_id {
            return id.clone();
        }
        let mut b = [0u8; 16];
        getrandom::fill(&mut b).expect("os randomness unavailable");
        b[6] = (b[6] & 0x0f) | 0x40; // v4
        b[8] = (b[8] & 0x3f) | 0x80; // variant
        let id = format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15],
        );
        self.install_id = Some(id.clone());
        id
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
    fn install_id_lazy_uuid_v4_form() {
        // v1.2.2 战役——惰性生成+uuid v4 形态+幂等三断言
        let mut s = Settings::default();
        assert!(s.install_id.is_none());
        let id = s.ensure_install_id();
        assert_eq!(id.len(), 36, "uuid 标准长: {id}");
        assert_eq!(id.chars().filter(|c| *c == '-').count(), 4, "四段分隔");
        assert_eq!(id.as_bytes()[14], b'4', "v4 版本位");
        assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'), "variant 位: {}", &id[19..20]);
        // 幂等——再生成不变
        let id2 = s.ensure_install_id();
        assert_eq!(id, id2, "幂等固定");
        assert_eq!(s.install_id.as_deref(), Some(id.as_str()));
    }

    #[test]
    fn roundtrip_preserves_values() {
        let dir = tmpdir("rt");
        let p = dir.join("s.toml");
        let s = Settings {
            default_preset: "psp".into(),
            ffmpeg_mode: "custom".into(),
            ffmpeg_custom_path: "/opt/x/ffmpeg".into(),
            output_dir: PathBuf::from("/tmp/outx"),
            ..Default::default()
        };
        s.save_to(&p).unwrap();
        let loaded = Settings::load_from(&p);
        assert_eq!(loaded.default_preset, "psp");
        assert_eq!(loaded.ffmpeg_mode, "custom");
        assert_eq!(loaded.ffmpeg_custom_path, "/opt/x/ffmpeg");
        assert_eq!(loaded.output_dir, PathBuf::from("/tmp/outx"));
    }

    #[test]
    fn load_missing_file_returns_default() {
        let s = Settings::load_from(&PathBuf::from("/nonexistent-dir-xyz/s.toml"));
        assert_eq!(s.default_preset, "3ds-sbs");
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
    fn proxy_settings_defaults_roundtrip_and_partial() {
        let s = Settings::default();
        assert_eq!(s.proxy_mode, "auto", "YouTube 默认自动探测");
        assert_eq!(s.proxy_bilibili, "direct", "B站默认直连");
        let dir = tmpdir("proxy");
        let p = dir.join("s.toml");
        let s2 = Settings {
            proxy_mode: "http://127.0.0.1:7890".into(),
            proxy_bilibili: "socks5://127.0.0.1:1080".into(),
            ..Default::default()
        };
        s2.save_to(&p).unwrap();
        let loaded = Settings::load_from(&p);
        assert_eq!(loaded.proxy_mode, "http://127.0.0.1:7890");
        assert_eq!(loaded.proxy_bilibili, "socks5://127.0.0.1:1080");
        // 旧配置只含 proxy_mode——B站字段缺省回落直连
        std::fs::write(&p, "proxy_mode = \"direct\"\n").unwrap();
        let legacy = Settings::load_from(&p);
        assert_eq!(legacy.proxy_mode, "direct");
        assert_eq!(legacy.proxy_bilibili, "direct");
    }

    #[test]
    fn default_output_dir_reasonable() {
        let d = default_output_dir();
        assert!(d.to_string_lossy().contains("RetroVid"));
    }

    #[test]
    fn invalid_lan_port_is_clamped_on_load_and_save() {
        let dir = tmpdir("portclamp");
        let p = dir.join("s.toml");
        std::fs::write(&p, "lan_port = 80\n").unwrap();
        assert_eq!(Settings::load_from(&p).lan_port, 8741, "特权端口回退默认");
        std::fs::write(&p, "lan_port = 0\n").unwrap();
        assert_eq!(Settings::load_from(&p).lan_port, 8741, "0（OS 分配）回退默认");
        std::fs::write(&p, "lan_port = 9000\n").unwrap();
        assert_eq!(Settings::load_from(&p).lan_port, 9000, "合法端口保留");
        let bad = Settings { lan_port: 0, ..Default::default() };
        bad.save_to(&p).unwrap();
        assert_eq!(Settings::load_from(&p).lan_port, 8741, "保存路径同样夹紧");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
