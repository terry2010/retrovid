//! 代理感知裁决（URL Relay §4.5——用户点名功能：自动探测+失败回退）
//!
//! 语义校准（文档原话，勿简化掉）：「代理 403→回退直连」对中国用户 YouTube
//! 是死路——GFW 硬封锁。本模块的真实价值场景：全球用户错误代理自愈/TUN 模式/
//! 旅行换网。反 403 主武器是重解析不是切路——回退链在调用方编排。
//!
//! 裁决三级：
//! 1. 用户显式设置（auto/direct/自定义 URL）最高优先——分站独立保存
//! 2. auto 模式：系统代理探测→环境变量补充
//! 3. 默认 Bilibili=direct（空串哨兵），保持历史恒直连；用户可改为代理

use super::remote::Site;

/// 分站代理配置快照——settings 持久化的内存投影。
/// ProxyPrefs 随请求/任务传入 worker，避免线程持有 Settings 全局态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyPrefs {
    /// YouTube 代理（对应 settings.proxy_mode）
    pub youtube: String,
    /// Bilibili 代理（对应 settings.proxy_bilibili）
    pub bilibili: String,
}

impl Default for ProxyPrefs {
    fn default() -> Self {
        Self {
            youtube: "auto".into(),
            bilibili: "direct".into(),
        }
    }
}

impl ProxyPrefs {
    pub fn from_settings(s: &crate::settings::Settings) -> Self {
        Self {
            youtube: s.proxy_mode.clone(),
            bilibili: s.proxy_bilibili.clone(),
        }
    }

    /// 按站点取配置串（显示/快照/裁决的唯一分站入口）
    pub fn setting_for(&self, site: Site) -> &str {
        match site {
            Site::YouTube => &self.youtube,
            Site::Bilibili => &self.bilibili,
        }
    }
}

/// 站点级出口裁决——按站点取独立配置后裁决。
/// 返回 None=自动（未检出，交给 env 默认），Some("")=显式直连，
/// Some(url)=显式代理 URL
pub fn for_site(site: Site, prefs: &ProxyPrefs) -> Option<String> {
    resolve_setting(prefs.setting_for(site))
}

/// 单站点配置串→出口裁决——三态语义：
/// "direct"=用户显式直连；URL 串（http(s)/socks 开头）=显式代理；
/// 其他（含 auto）=自动探测（系统代理→env）
pub fn resolve_setting(setting: &str) -> Option<String> {
    match setting {
        // 空串=显式直连哨兵（与 None=自动无果 区分——yt-dlp 语义见 remote.rs）
        "direct" => return Some(String::new()),
        s if s.starts_with("http://") || s.starts_with("https://") || s.starts_with("socks") => {
            return Some(s.to_string())
        }
        _ => {}
    }
    detect_system_proxy().or_else(env_proxy)
}

/// 环境变量代理——dev/CLI 场景补充通道（GUI 启动通常无 env，排最后）
fn env_proxy() -> Option<String> {
    for k in ["https_proxy", "HTTPS_PROXY", "http_proxy", "HTTP_PROXY", "all_proxy", "ALL_PROXY"] {
        if let Ok(v) = std::env::var(k)
            && !v.is_empty()
        {
            return Some(v);
        }
    }
    None
}

/// 系统代理探测——平台分叉：
/// macOS: scutil --proxy 输出解析（HTTPEnable/HTTPProxy/HTTPPort）
/// Windows: 注册表 Internet Settings（ProxyEnable+ProxyServer）
/// Linux: 无统一 DBus 标准——放弃（env 已覆盖多数场景）
pub fn detect_system_proxy() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("scutil")
            .arg("--proxy")
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        return parse_scutil(&text);
    }
    #[cfg(target_os = "windows")]
    {
        return detect_windows_proxy();
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// scutil --proxy 输出解析——纯函数可测。形态：
///   HTTPEnable : 1
///   HTTPProxy : 127.0.0.1
///   HTTPPort : 7890
pub fn parse_scutil(text: &str) -> Option<String> {
    let mut enabled = false;
    let mut host = String::new();
    let mut port = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("HTTPEnable :") {
            enabled = v.trim() == "1";
        } else if let Some(v) = line.strip_prefix("HTTPProxy :") {
            host = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("HTTPPort :") {
            port = v.trim().to_string();
        }
    }
    if enabled && !host.is_empty() {
        let port = if port.is_empty() { "8080".into() } else { port };
        return Some(format!("http://{host}:{port}"));
    }
    // SOCKS 通道补充——clash 系常只开 SOCKS
    let mut senabled = false;
    let mut shost = String::new();
    let mut sport = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("SOCKSEnable :") {
            senabled = v.trim() == "1";
        } else if let Some(v) = line.strip_prefix("SOCKSProxy :") {
            shost = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("SOCKSPort :") {
            sport = v.trim().to_string();
        }
    }
    if senabled && !shost.is_empty() {
        let sport = if sport.is_empty() { "1080".into() } else { sport };
        return Some(format!("socks5://{shost}:{sport}"));
    }
    None
}

#[cfg(target_os = "windows")]
fn detect_windows_proxy() -> Option<String> {
    // 注册表直读——HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    // ProxyEnable=1 + ProxyServer="host:port"（或 "http=host:port;https=..." 分协议形态）
    use winreg::enums::*;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu.open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings").ok()?;
    let enable: u32 = key.get_value("ProxyEnable").unwrap_or(0);
    if enable == 0 {
        return None;
    }
    let server: String = key.get_value("ProxyServer").ok()?;
    if server.is_empty() {
        return None;
    }
    // 分协议形态取 https，退化全长
    if server.contains('=') {
        for part in server.split(';') {
            if let Some(v) = part.strip_prefix("https=") {
                return Some(format!("http://{v}"));
            }
        }
        // 无 https 段取第一段任意协议
        server.split(';').next().and_then(|p| p.split_once('=')).map(|(_, v)| format!("http://{v}"))
    } else {
        Some(format!("http://{server}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prefs(youtube: &str, bilibili: &str) -> ProxyPrefs {
        ProxyPrefs { youtube: youtube.into(), bilibili: bilibili.into() }
    }

    /// v1.2.2 战役——裁决矩阵全覆盖 + 分站独立配置
    #[test]
    fn for_site_per_site_independent() {
        let p = prefs("http://127.0.0.1:7890", "direct");
        assert_eq!(for_site(Site::YouTube, &p).as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(for_site(Site::Bilibili, &p).as_deref(), Some(""), "B 站独立保持直连");
        // 反方向——改 B 站代理不影响 YouTube
        let p = prefs("direct", "socks5://127.0.0.1:1080");
        assert_eq!(for_site(Site::YouTube, &p).as_deref(), Some(""), "YouTube 独立直连");
        assert_eq!(for_site(Site::Bilibili, &p).as_deref(), Some("socks5://127.0.0.1:1080"));
    }

    #[test]
    fn default_prefs_preserve_legacy_behavior() {
        let p = ProxyPrefs::default();
        assert_eq!(p.youtube, "auto", "YouTube 默认自动探测");
        assert_eq!(p.bilibili, "direct", "B 站默认显式直连");
        assert_eq!(for_site(Site::Bilibili, &p).as_deref(), Some(""));
    }

    #[test]
    fn resolve_setting_explicit_paths() {
        assert_eq!(resolve_setting("direct"), Some(String::new()), "显式直连哨兵");
        assert_eq!(resolve_setting("http://127.0.0.1:7890").as_deref(), Some("http://127.0.0.1:7890"), "显式代理原样");
        assert_eq!(resolve_setting("socks5://x:1").as_deref(), Some("socks5://x:1"));
        assert_eq!(resolve_setting("https://proxy:8443").as_deref(), Some("https://proxy:8443"));
        // auto/空——走系统+env 探测,结果环境相关只验不 panic
        let _ = resolve_setting("auto");
        let _ = resolve_setting("");
    }

    #[test]
    fn parse_scutil_forms() {
        let on = "HTTPEnable : 1\nHTTPProxy : 127.0.0.1\nHTTPPort : 7890\n";
        assert_eq!(parse_scutil(on).as_deref(), Some("http://127.0.0.1:7890"));
        let off = "HTTPEnable : 0\nHTTPProxy : 127.0.0.1\nHTTPPort : 7890\n";
        assert_eq!(parse_scutil(off), None, "禁用态 None");
        assert_eq!(parse_scutil("garbage"), None);
        // 缺端口回落默认 8080（解析器实证语义）；缺 host 不拼畸形
        assert_eq!(parse_scutil("HTTPEnable : 1\nHTTPProxy : x\n").as_deref(), Some("http://x:8080"));
        assert_eq!(parse_scutil("HTTPEnable : 1\nHTTPPort : 7890\n"), None);
        // SOCKS 通道——clash 系只开 SOCKS 的形态
        let socks = "SOCKSEnable : 1\nSOCKSProxy : 127.0.0.1\nSOCKSPort : 1080\n";
        assert_eq!(parse_scutil(socks).as_deref(), Some("socks5://127.0.0.1:1080"));
    }

    #[test]
    fn detect_system_proxy_no_panic() {
        let _ = detect_system_proxy(); // 平台分叉只验不死
    }

    #[test]
    fn explicit_setting_wins() {
        assert_eq!(resolve_setting("direct").as_deref(), Some(""));
        assert_eq!(resolve_setting("http://127.0.0.1:7890").as_deref(), Some("http://127.0.0.1:7890"));
        // B 站也可被用户显式配置代理
        let p = prefs("auto", "http://127.0.0.1:7890");
        assert_eq!(for_site(Site::Bilibili, &p).as_deref(), Some("http://127.0.0.1:7890"));
    }

    #[test]
    fn parse_scutil_http() {
        let text = "ExceptionsList : <array> {\n}\nHTTPEnable : 1\nHTTPPort : 7890\nHTTPProxy : 127.0.0.1\n";
        assert_eq!(parse_scutil(text).as_deref(), Some("http://127.0.0.1:7890"));
    }

    #[test]
    fn parse_scutil_disabled() {
        let text = "HTTPEnable : 0\nHTTPPort : 7890\nHTTPProxy : 127.0.0.1\n";
        assert_eq!(parse_scutil(text), None);
    }

    #[test]
    fn parse_scutil_socks_fallback() {
        let text = "HTTPEnable : 0\nSOCKSEnable : 1\nSOCKSPort : 7891\nSOCKSProxy : 127.0.0.1\n";
        assert_eq!(parse_scutil(text).as_deref(), Some("socks5://127.0.0.1:7891"));
    }
}
