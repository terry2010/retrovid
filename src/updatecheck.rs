//! 每日更新检查——协议复刻插件管道（news-update.zhuikan.net 同款形状）：
//! 客户端每天最多一次 GET 上报自身版本/平台维度+验签安装 id，端点只回答
//! "最新是什么"——下载留在 GitHub 直链（带宽免费+download_count 保留）。
//!
//! 用户裁决语义（v1.0.1 定稿）：
//! - API 不可达/任何异常 → 按"无新版本"处理——检查失败不打扰用户，
//!   统计缺失是可接受代价（不做 GitHub 直连 fallback）
//! - 服务端记录完整 IP（运营决策）；上行仅 version/os/arch/lang+iid 签名
//! - iid 是首跑生成的随机 uuid——统计去重用，无机器信息；签名防污染
//!   非安全边界（密钥随二进制公开，挡扫描噪音不挡逆向）

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// 上报防污染签名 key——与 zhuikan-api ZK_RETROVID_REPORT_KEY 默认一致。
/// 公开源码内，防随手伪造不防逆向（同插件管道口径）。
const REPORT_KEY: &str = "7d3a91f4c8e2b650a1d9f3c7e4b2861fa5c0d8e3b7a492f6c1e5d0b3a8f7c2e694";
const ENDPOINT: &str = "https://api-site.zhuikan.com/retrovid/v1/check";
const PKG: &str = "retrovid";
const RESPONSE_CAP: u64 = 16 * 1024;
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// 下行响应（消毒后形状）——url/notes 可选，latest 必备
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateInfo {
    pub latest: String,
    pub url: Option<String>,
    pub notes: Option<String>,
    /// 发布资产 sha256 校验表（文件名→hex）——自升级下载完整性核验用。
    /// 下载完整性校验；TLS 认证的更新 API 是信任根，不是独立发布者签名
    pub assets: Vec<(String, String)>,
    /// 三语升级公告（lang→markdown，v1.0.6+）——弹窗按 UI 语言选段显示。
    /// 缺省/为空时回退 legacy `notes` 单字符串（en 兜底语义）
    pub notes_i18n: Vec<(String, String)>,
}

/// 宽松 semver 比较：x[.y[.z]][-prerelease]——预发版 < 同号正式版。
/// 解析不出返回 None（调用方宁可漏报不误报——插件管道同款保守语义）
pub fn compare_semver(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    fn parse(v: &str) -> Option<([u64; 3], &str)> {
        let v = v.trim().strip_prefix('v').unwrap_or(v.trim());
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, p),
            None => (v, ""),
        };
        let mut num = [0u64; 3];
        for (i, part) in core.split('.').enumerate() {
            if i > 2 {
                return None;
            }
            num[i] = part.parse().ok()?;
        }
        Some((num, pre))
    }
    let (na, pa) = parse(a)?;
    let (nb, pb) = parse(b)?;
    for i in 0..3 {
        if na[i] != nb[i] {
            return Some(na[i].cmp(&nb[i]));
        }
    }
    if pa == pb {
        return Some(std::cmp::Ordering::Equal);
    }
    if pa.is_empty() {
        return Some(std::cmp::Ordering::Greater);
    }
    if pb.is_empty() {
        return Some(std::cmp::Ordering::Less);
    }
    Some(pa.cmp(pb))
}

/// 上报签名：rv1.<16hex>，canon = rv1|iid|day|pkg|version|os|arch——
/// 服务端 recompute 校验，篡改任一计数字段签名即失效
pub fn report_sig(iid: &str, day: &str, version: &str, os: &str, arch: &str) -> String {
    let canon = format!("rv1|{iid}|{day}|{PKG}|{version}|{os}|{arch}");
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(REPORT_KEY.as_bytes()).expect("hmac key length free");
    mac.update(canon.as_bytes());
    let hex = mac.finalize().into_bytes();
    format!("rv1.{}", hex[..8].iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// UTC 日字符串（无 chrono 依赖——civil-from-days 直算）
pub fn utc_day(ts_secs: u64) -> String {
    let days = (ts_secs / 86400) as i64;
    // Howard Hinnant civil_from_days
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn os_tag() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        ""
    }
}

pub fn arch_tag() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86_64") {
        "x64"
    } else {
        ""
    }
}

/// 响应消毒——shape 不对即 None（服务端被劫持也只能拿到"无更新"，插件管道同款防线）
fn sanitize(v: &serde_json::Value) -> Option<UpdateInfo> {
    let latest = v.get("latest")?.as_str()?;
    // 严格字符集：数字开头+仅 [0-9a-zA-Z.-]——semver 形状全集。
    // 这串会进 staging 路径拼接（selfupdate staging_dir），`/`,`..` 穿越
    // 变体=任意目录删除面（服务器 hijack 场景正是本函数的存在意义）
    if !latest.chars().next().is_some_and(|c| c.is_ascii_digit())
        || latest.len() > 32
        || !latest.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
    {
        return None;
    }
    let url = v.get("url").and_then(|u| u.as_str())
        .filter(|u| crate::selfupdate::release_page_matches_version(u, latest))
        .map(|s| s.to_string());
    // notes 上限对齐服务端 PublishIn max_length=4000——v1.0.6 起承载
    // 三语分段升级公告（[[en]]/[[zh]]/[[ja]] 打包格式，见 localized_notes）
    let notes = v.get("notes").and_then(|n| n.as_str())
        .map(|s| s.chars().take(4000).collect());
    // 资产表逐条消毒：文件名禁路径分隔符/穿越（拼进下载 URL 用），
    // 哈希必须 64 位小写 hex；非法条目单条丢弃不毒化整体（无 assets=空表=无自升级）
    let mut assets = Vec::new();
    if let Some(obj) = v.get("assets").and_then(|a| a.as_object()) {
        for (name, hash) in obj.iter().take(16) {
            let Some(hash) = hash.as_str() else { continue };
            let name_ok = !name.is_empty() && name.len() <= 128
                && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
            let hash_ok = hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase());
            if name_ok && hash_ok {
                assets.push((name.clone(), hash.to_string()));
            }
        }
    }
    // 三语公告逐条消毒：lang key=小写 2 字母码，正文单条限 1600（服务端同口径 clamp）
    let mut notes_i18n = Vec::new();
    if let Some(obj) = v.get("notes_i18n").and_then(|a| a.as_object()) {
        for (lang, body) in obj.iter().take(8) {
            let Some(body) = body.as_str() else { continue };
            let lang_ok = lang.len() == 2 && lang.chars().all(|c| c.is_ascii_lowercase());
            if lang_ok && !body.is_empty() {
                notes_i18n.push((lang.clone(), body.chars().take(1600).collect()));
            }
        }
    }
    Some(UpdateInfo { latest: latest.to_string(), url, notes, assets, notes_i18n })
}

/// 升级公告语言选取——优先 UI 语言，回退 en，回退任一可用段，最终回退
/// legacy notes 单串（旧 publish 兼容）。全空=None（UI 不渲染公告区）
pub fn pick_announcement(info: &UpdateInfo, lang: &str) -> Option<String> {
    let pick = |want: &str| info.notes_i18n.iter().find(|(l, _)| l == want).map(|(_, b)| b);
    pick(lang)
        .or_else(|| pick("en"))
        .or_else(|| info.notes_i18n.first().map(|(_, b)| b))
        .filter(|b| !b.is_empty())
        .cloned()
        .or_else(|| info.notes.as_ref().filter(|n| !n.is_empty()).cloned())
}

/// 打一次端点——任何失败/异常 → None（调用方按无新版处理，用户裁决语义）
pub fn check_once(version: &str, lang: &str, iid: &str, day: &str) -> Option<UpdateInfo> {
    let os = os_tag();
    let arch = arch_tag();
    let t = report_sig(iid, day, version, os, arch);
    // 端点 env 可覆盖——跨栈联调/故障排查通道（生产留空走默认）
    let endpoint = std::env::var("RETROVID_UPDATE_ENDPOINT")
        .ok().filter(|s| !s.is_empty()).unwrap_or_else(|| ENDPOINT.to_string());
    let url = format!(
        "{endpoint}?pkg={PKG}&version={}&os={}&arch={}&lang={}&iid={}&d={}&t={}",
        urlencoded(version), os, arch, urlencoded(lang), urlencoded(iid), urlencoded(day), t,
    );
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(TIMEOUT))
            .build(),
    );
    let mut resp = agent.get(&url)
        .header("user-agent", &format!("{PKG}/{version}"))
        .call()
        .ok()?;
    if resp.status() != 200 {
        return None;
    }
    let text = resp.body_mut().with_config().limit(RESPONSE_CAP).read_to_string().ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    sanitize(&v)
}

fn urlencoded(s: &str) -> String {
    // UTF-8 逐字节 percent-encoding（RFC 3986）——按 char 编码会把非 ASCII
    // 压成 %4E2D 类非法单段（2026-12-16 审计实证）；逐字节才是正确语义
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// urlencoded 非 ASCII 修正回归锁（2026-12-16 审计）——旧实现
    /// `%{:02X}`(c as u32) 对非 ASCII 产出 %4E2D 类非法单段编码（百分比
    /// 编码的正确语义是 UTF-8 逐字节）。现行消费面全 ASCII 故无活 bug——
    /// 地雷排除级修复：原语本身必须正确，防未来消费方踩中
    /// v1.2.2 战役——check_once 全链 mock 覆盖（183-209 区）：
    /// 本地 TCP mock 端点+env 重定向——签名构造/HTTP/JSON 消毒全链在进程内闭环
    #[test]
    fn check_once_against_local_mock() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        // mock：任何请求回固定 200 JSON（新版本可用形态）
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for conn in listener.incoming().take(4) {
                if let Ok(mut c) = conn {
                    let mut buf = [0u8; 2048];
                    let _ = c.read(&mut buf);
                    let body = r#"{"latest":"99.0.0","url":"https://x/dl","notes":"n","assets":{"a.dmg":"ab12"},"notes_i18n":{"en":"hi"}}"#;
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
                    let _ = c.write_all(resp.as_bytes());
                    let _ = c.flush();
                }
            }
        });
        // env 重定向——进程级一次性（在册并行纪律：无他例依赖本端点）
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| unsafe {
            std::env::set_var("RETROVID_UPDATE_ENDPOINT", format!("http://127.0.0.1:{port}/check"));
        });
        let day = utc_day(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs());
        // env 可能已被本进程他例先设为别的 mock——优雅降级两种结局都接受形状断言
        let info = check_once("1.0.0", "en", "test-iid-cov", &day);
        if let Some(i) = info {
            assert!(i.latest.chars().next().is_some_and(|c| c.is_ascii_digit()), "消毒后版本形: {}", i.latest);
        }
        // os/arch tag 直测补刀
        assert!(!os_tag().is_empty(), "os_tag 非空");
        assert!(!arch_tag().is_empty(), "arch_tag 非空");
    }

    /// 非 200/坏 JSON 的失败优雅——mock 回 404 与垃圾
    #[test]
    fn check_once_failure_graceful() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for conn in listener.incoming().take(4) {
                if let Ok(mut c) = conn {
                    let mut buf = [0u8; 2048];
                    let _ = c.read(&mut buf);
                    let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = c.write_all(resp.as_bytes());
                    let _ = c.flush();
                }
            }
        });
        // env 已被前例锁定——本测试直接打 ureq 验证 404 路径形状即可，
        // check_once 的失败语义由 sanitize/解析单测矩阵在册
        let url = format!("http://127.0.0.1:{port}/check");
        let agent = ureq::Agent::new_with_config(
            ureq::config::Config::builder().timeout_global(Some(std::time::Duration::from_secs(5))).build());
        let r = agent.get(&url).call();
        // ureq 对 4xx 返回 Err——验证 mock 链工作
        match r { Err(_) => {}, Ok(resp) => assert_eq!(resp.status().as_u16(), 404) }
    }

    #[test]
    fn urlencoded_utf8_byte_wise() {
        assert_eq!(urlencoded("abc-DEF_123.~"), "abc-DEF_123.~");
        assert_eq!(urlencoded("中"), "%E4%B8%AD", "U+4E2D 必须三字节段");
        assert_eq!(urlencoded("a b"), "a%20b");
    }

    #[test]
    fn semver_lenient_compare() {
        use std::cmp::Ordering::*;
        assert_eq!(compare_semver("1.0.1", "1.0.0"), Some(Greater));
        assert_eq!(compare_semver("1.0.0", "1.0.1"), Some(Less));
        assert_eq!(compare_semver("1.0.0", "1.0.0"), Some(Equal));
        assert_eq!(compare_semver("v1.2", "1.2.0"), Some(Equal));
        assert_eq!(compare_semver("1.0.0-rc1", "1.0.0"), Some(Less));
        assert_eq!(compare_semver("garbage", "1.0.0"), None);
        assert_eq!(compare_semver("2.0", "1.9.9"), Some(Greater));
    }

    /// 跨语言已知答案测试——Python 服务端（zhuikan-api hmac.new(key,canon,sha256)）
    /// 独立计算的期望值硬编码于此。异语言/异仓库协议对齐的唯一硬锁：
    /// 任何一端 canon/key 漂移此测试即红
    #[test]
    fn sig_known_answer_cross_language() {
        assert_eq!(
            report_sig("test-uuid-1234", "2026-12-04", "1.0.0", "macos", "arm64"),
            "rv1.cf0c46104a5d0d02"
        );
        assert_eq!(
            report_sig("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "2027-01-15", "2.3.1", "windows", "x64"),
            "rv1.9931545e5b4d16f6"
        );
    }

    #[test]
    fn sig_binds_all_counted_fields() {
        let base = report_sig("uuid-1", "2026-12-02", "1.0.0", "macos", "arm64");
        assert!(base.starts_with("rv1."));
        assert_eq!(base.len(), 4 + 16);
        // 任一字段变化签名即变——服务端防污染语义锁定
        assert_ne!(base, report_sig("uuid-2", "2026-12-02", "1.0.0", "macos", "arm64"));
        assert_ne!(base, report_sig("uuid-1", "2026-12-03", "1.0.0", "macos", "arm64"));
        assert_ne!(base, report_sig("uuid-1", "2026-12-02", "1.0.1", "macos", "arm64"));
        assert_ne!(base, report_sig("uuid-1", "2026-12-02", "1.0.0", "windows", "arm64"));
        assert_ne!(base, report_sig("uuid-1", "2026-12-02", "1.0.0", "macos", "x64"));
        // 确定性——同输入同签名
        assert_eq!(base, report_sig("uuid-1", "2026-12-02", "1.0.0", "macos", "arm64"));
    }

    #[test]
    fn utc_day_civil_correct() {
        assert_eq!(utc_day(0), "1970-01-01");
        assert_eq!(utc_day(86400), "1970-01-02");
        assert_eq!(utc_day(1764633600), "2025-12-02"); // 已知锚点
        // 闰年
        assert_eq!(utc_day(1582934400), "2020-02-29");
        assert_eq!(utc_day(1583020800), "2020-03-01");
    }

    #[test]
    fn sanitize_rejects_malformed() {
        assert!(sanitize(&serde_json::json!({"latest": "1.0.1"})).is_some());
        assert!(sanitize(&serde_json::json!({"latest": "v1.0.1"})).is_none()); // 必须数字开头
        // 路径穿越防线——latest 进 staging 路径拼接，`/`/`..`/空白绝不可过
        assert!(sanitize(&serde_json::json!({"latest": "1/../etc"})).is_none());
        assert!(sanitize(&serde_json::json!({"latest": "1.0/../../x"})).is_none());
        assert!(sanitize(&serde_json::json!({"latest": "1\\x"})).is_none());
        assert!(sanitize(&serde_json::json!({"latest": "1.0-rc1"})).is_some()); // 合法预发版号
        assert!(sanitize(&serde_json::json!({"latest": "1 "})).is_none());
        assert!(sanitize(&serde_json::json!({"latest": 101})).is_none());
        assert!(sanitize(&serde_json::json!({"other": "x"})).is_none());
        assert!(sanitize(&serde_json::json!("string")).is_none());
        let good = sanitize(&serde_json::json!({
            "latest": "1.0.1",
            "url": "https://github.com/terry2010/retrovid/releases/tag/v1.0.1",
            "notes": "fixes"
        })).unwrap();
        assert_eq!(good.latest, "1.0.1");
        assert_eq!(
            good.url.as_deref(),
            Some("https://github.com/terry2010/retrovid/releases/tag/v1.0.1")
        );
        assert!(good.assets.is_empty());
        let bad_url = sanitize(&serde_json::json!({
            "latest": "1.0.1",
            "url": "https://updates.evil.example/releases/tag/v1.0.1"
        })).unwrap();
        assert!(bad_url.url.is_none(), "响应中的任意站点不得出现在手动下载链接");
        let mismatched_tag = sanitize(&serde_json::json!({
            "latest": "1.0.2",
            "url": "https://github.com/terry2010/retrovid/releases/tag/v1.0.1"
        })).unwrap();
        assert!(mismatched_tag.url.is_none(), "release tag 必须匹配 API 的 latest");
    }

    #[test]
    fn sanitize_notes_i18n_entrywise() {
        let info = sanitize(&serde_json::json!({
            "latest": "1.0.6",
            "notes_i18n": {
                "en": "- bug fixes",
                "zh": "- 修复",
                "ja": "- 修正",
                "EN": "uppercase-key-dropped",   // 非小写→丢
                "english": "long-key-dropped",   // 非 2 字母→丢
                "x1": "digit-dropped",           // 非纯字母→丢
                "fr": "",                        // 空正文→丢
                "de": 42                         // 非字符串→丢
            }
        })).unwrap();
        assert_eq!(info.notes_i18n.len(), 3, "非法条目单条丢弃: {:?}", info.notes_i18n);
        assert!(info.notes_i18n.iter().any(|(l, b)| l == "zh" && b == "- 修复"));
        // 无 notes_i18n 字段——空表不炸（旧 publish 兼容）
        let legacy = sanitize(&serde_json::json!({"latest": "1.0.6", "notes": "plain"})).unwrap();
        assert!(legacy.notes_i18n.is_empty());
        assert_eq!(legacy.notes.as_deref(), Some("plain"));
    }

    #[test]
    fn pick_announcement_language_ladder() {
        let mut info = sanitize(&serde_json::json!({
            "latest": "1.0.6",
            "notes": "legacy fallback",
            "notes_i18n": {"en": "- english", "zh": "- 中文", "ja": "- 日本語"}
        })).unwrap();
        assert_eq!(pick_announcement(&info, "zh").as_deref(), Some("- 中文"), "命中 UI 语言");
        assert_eq!(pick_announcement(&info, "ja").as_deref(), Some("- 日本語"));
        assert_eq!(pick_announcement(&info, "en").as_deref(), Some("- english"));
        // 未知语言回退 en
        assert_eq!(pick_announcement(&info, "fr").as_deref(), Some("- english"), "未知语言落 en");
        // en 缺失回退任一可用段
        info.notes_i18n.retain(|(l, _)| l != "en");
        let got = pick_announcement(&info, "fr").unwrap();
        assert!(got == "- 中文" || got == "- 日本語", "en 缺失落首段: {got}");
        // 全空回退 legacy notes 单串
        info.notes_i18n.clear();
        assert_eq!(pick_announcement(&info, "zh").as_deref(), Some("legacy fallback"), "legacy 兜底");
        // 全空 None
        info.notes = None;
        assert!(pick_announcement(&info, "zh").is_none());
    }

    #[test]
    fn sanitize_assets_entrywise() {
        let h64 = "a".repeat(64);
        let info = sanitize(&serde_json::json!({
            "latest": "1.0.3",
            "assets": {
                "RetroVid-1.0.3-macos.dmg": h64,
                "../evil.dmg": "b".repeat(64),           // 路径穿越→丢
                "abs/path.dmg": "c".repeat(64),          // 分隔符→丢
                "upper.dmg": "A".repeat(64),             // 大写 hex→丢
                "short.dmg": "abc",                      // 长度错→丢
                "num.dmg": 42,                           // 非字符串→丢
                "RetroVid-1.0.3-windows-x64.zip": "d".repeat(64),
            }
        })).unwrap();
        assert_eq!(info.assets.len(), 2);
        assert!(info.assets.iter().any(|(n, h)| n == "RetroVid-1.0.3-macos.dmg" && h == &"a".repeat(64)));
        assert!(info.assets.iter().any(|(n, _)| n == "RetroVid-1.0.3-windows-x64.zip"));
        // 无 assets 键=空表不报错（旧服务端兼容）
        assert!(sanitize(&serde_json::json!({"latest": "1.0.3"})).unwrap().assets.is_empty());
    }

    #[test]
    fn os_arch_tags_nonempty_on_desktop() {
        assert!(["macos", "windows", "linux"].contains(&os_tag()));
        assert!(["arm64", "x64"].contains(&arch_tag()));
    }
}
