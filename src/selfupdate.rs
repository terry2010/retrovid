//! macOS 应用内自升级——发现新版→用户裁决→下载→sha256 核验→dmg 挂载→
//! 辅助脚本替换 bundle→重启 的无头核心（v1.0.4）。
//!
//! 安全模型（与 updatecheck 同口径）：
//! - 资产 sha256 由验签 HTTPS 端点供给，下载字节流式核验，不符即拒装
//! - GitHub 直链下载（redirect 到 CDN 是正常路径）；URL 由服务端 url 字段
//!   `/tag/`→`/download/` 变换推导，非 https 拒用
//! - 替换语义=mv 旧 bundle  aside + ditto 新入位，失败回滚——绝不留无 app 态
//!
//! 平台范围（用户裁决 v1.0.4）：仅 macOS。windows 无法覆盖运行中 exe
//! 需辅助进程方案，linux 形态分散——两者暂走浏览器手动下载兜底。
//!
//! 重启为何用辅助脚本而非进程内替换：app 退出→`open` 之间的竞态
//! （同 bundle id 时 macOS 可能只激活旧实例而非启动新副本）与
//! "运行中 bundle 被改写"的窗口都由脚本串行化消除——脚本等 pid 死透再动手。

use std::io::Read as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

use crate::updatecheck::UpdateInfo;

/// 分块大小与进度节流——88MB dmg 下 256KB 节流≈350 次事件，UI 无压力
const CHUNK: usize = 64 * 1024;
const PROGRESS_STRIDE: u64 = 256 * 1024;
/// 下载全局超时兜底——连接健康但半途 stall 的 TCP 极罕见，真卡住用户
/// 有 Cancel 逃生门；此闸只防"线程泄漏到永远"（30 分钟≈50KB/s 慢速链路下限）
const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);
const HDIUTIL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// 自升级错误——结构化枚举，UI 映射三语文案；detail 附技术原文不译
#[derive(Debug, Clone, PartialEq)]
pub enum SelfUpdateError {
    /// 资产表无本平台条目（不应到 worker——UI 已预先过滤，防御纵深）
    NoAsset,
    /// url 缺失或不含 /tag/ 无法推导下载地址
    NoDownloadUrl,
    /// 网络/写入失败（detail=ureq/io 原文）
    Download(String),
    /// sha256 核验不符——容忍度零：可能是 CDN 污染/劫持，绝不安装
    HashMismatch,
    /// hdiutil attach 失败
    MountFailed(String),
    /// dmg 内无 RetroVid.app
    AppMissingInImage,
    /// 当前不在 .app bundle 内运行（dev 直跑二进制）——无升级目标
    NotInAppBundle,
    /// Gatekeeper App Translocation 路径——替换随机化沙箱副本无意义
    Translocated,
    /// 目标父目录不可写（/Applications 属 admin 等）——预检在退出前拦截
    TargetNotWritable(String),
    /// 安装脚本 spawn 失败——下载已就绪但无法进入替换流程
    SpawnFailed(String),
    /// 用户取消
    Cancelled,
}

/// worker→UI 事件
#[derive(Debug, Clone, PartialEq)]
pub enum SelfUpdateEvent {
    /// total=0 表示服务端未给 content-length
    Progress { downloaded: u64, total: u64 },
    /// 下载流尽——进入核验/挂载/预检阶段（88MB sha256+hdiutil≈1-2s，UI 转圈）
    Preparing,
    /// 下载+核验+挂载+预检+脚本全部就绪——主线程应立即 spawn 安装脚本并关 app
    ReadyToRelaunch { script: PathBuf },
    Failed(SelfUpdateError),
}

/// 从资产表选 macOS dmg 条目——命名契约 `-macos` + `.dmg`（release.yml 资产命名）
pub fn select_macos_asset(assets: &[(String, String)]) -> Option<(String, String)> {
    assets.iter()
        .find(|(name, _)| name.contains("-macos") && name.ends_with(".dmg"))
        .cloned()
}

/// 平台资产+URL 双备才能自动升级——否则 UI 只给浏览器下载兜底
pub fn auto_upgrade_possible(info: &UpdateInfo) -> bool {
    cfg!(target_os = "macos")
        && select_macos_asset(&info.assets).is_some()
        && info.url.as_deref().and_then(|u| download_url(u, "x.dmg")).is_some()
}

/// release 页 URL→资产下载 URL：`…/releases/tag/vX` → `…/releases/download/vX/<name>`
/// GitHub 资产路径契约：tag 是 download 段的必经路径组件
/// （`…/releases/download/v1.0.3/RetroVid-…dmg`——丢 tag=404，单测曾误编码
/// 无 tag 形状为预期，真机 e2e 预备复盘抓获）。
/// 非 https → None——唯豁免回环 http（127.0.0.1/localhost/[::1]：传输无中间人面，
/// 且完整性真边界是验签端点供给的 sha256 而非运输层）。跨栈联调通道，与
/// RETROVID_UPDATE_ENDPOINT override 同哲学
pub fn download_url(release_page: &str, asset_name: &str) -> Option<String> {
    if !release_page.starts_with("https://") && !is_loopback_http(release_page) {
        return None;
    }
    let (base, tag) = release_page.split_once("/tag/")?;
    // tag 段止于一字（防 url 带尾链/查询串污染路径）
    let tag = tag.split(['/', '?', '#']).next()?;
    if tag.is_empty() {
        return None;
    }
    Some(format!("{base}/download/{tag}/{asset_name}"))
}

/// 回环 http 判定——host 精确匹配（前缀匹配会被 `http://localhost.evil.com`
/// 混过：host 边界必须在端口/路径分隔符处闭合）
fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    // 剥端口——IPv6 字面量 [::1]:port 的 host 在方括号内，冒号拆分只在非括号路径
    let host = match authority.strip_prefix('[') {
        Some(a) => a.split(']').next().unwrap_or(""),
        None => authority.split(':').next().unwrap_or(""),
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// 当前 exe→.app bundle 根：`X.app/Contents/MacOS/bin` 上溯三级。
/// 不在 bundle 内（dev 直跑/cargo run）→ None
pub fn derive_app_bundle(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;           // Contents/MacOS
    let contents = macos_dir.parent()?;      // Contents
    let bundle = contents.parent()?;         // X.app
    if macos_dir.file_name()? != "MacOS" || contents.file_name()? != "Contents" {
        return None;
    }
    let name = bundle.file_name()?.to_str()?;
    if !name.ends_with(".app") {
        return None;
    }
    Some(bundle.to_path_buf())
}

/// App Translocation 检测——quarantined app 未挪窝即跑会被 macOS 重定位到
/// 随机化只读路径，替换它毫无意义（用户下次还是从原处启动旧版）
pub fn is_translocated(bundle: &Path) -> bool {
    bundle.to_string_lossy().contains("AppTranslocation")
}

/// exe 是否位于 temp 目录树内——纯路径逻辑核（跨平台可测）。
/// canonicalize 双端对齐（windows 8.3 短名/符号链接归一），失败退化原值
pub fn is_within_temp(exe: &Path, temp: &Path) -> bool {
    let cexe = std::fs::canonicalize(exe);
    let ctemp = std::fs::canonicalize(temp);
    match (cexe, ctemp) {
        (Ok(e), Ok(t)) => e.starts_with(t),
        // 任一失败退化**双原值**——混用 canon/raw 在 macOS 必假阴性：
        // temp_dir 是 /var/folders 但 canonicalize 解符号链接成 /private/var，
        // 一边归一一边原值=前缀永不匹配（测试实证）
        _ => exe.starts_with(temp),
    }
}

/// 当前进程是否"压缩包直跑"（v1.0.7 windows 用户实证场景：WinRAR/7z/资源管理器
/// 从 zip 直接双击 exe——解压到 %TEMP%\Rar$EX*/7z* 等临时目录，关闭压缩软件即被
/// 清理，ffmpeg 侧车文件甚至运行中途蒸发）。此副本**升级无意义**——换掉的
/// 是会消失的临时文件。仅 windows 有实义；mac 的等价问题是 translocation
/// （另走 is_translocated 拒绝门），其他平台恒 false。
/// windows 实装：exe 位于 %TEMP% 树内即压缩包直跑
#[cfg(windows)]
pub fn running_from_temp_archive() -> bool {
    std::env::current_exe()
        .map(|exe| is_within_temp(&exe, &std::env::temp_dir()))
        .unwrap_or(false)
}

/// 非 windows 恒 false（mac 的等价问题走 is_translocated 拒绝门）
#[cfg(not(windows))]
pub fn running_from_temp_archive() -> bool {
    false
}

/// shell 单引号引用——`'` → `'\''`（路径含空格/引号是 macOS 常态）
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// sha256 流式核验的小写 hex——下载/测试共用
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    let mut f = std::fs::File::open(path)?;
    let mut buf = [0u8; CHUNK];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// 安装脚本内容——等 pid 死透→mv aside→ditto 入位→失败回滚→open 重启。
/// 脚本在 staging 之外（staging 由脚本自身尾段清除，sh 增量读语义下
/// 删自己所在目录有风险——script 独立路径+`rm -f "$0"` 自清）
pub fn install_script(pid: u32, src_app: &Path, dst_app: &Path, mountpoint: &Path, staging: &Path) -> String {
    let src = sh_quote(&src_app.to_string_lossy());
    let dst = sh_quote(&dst_app.to_string_lossy());
    let mnt = sh_quote(&mountpoint.to_string_lossy());
    let stg = sh_quote(&staging.to_string_lossy());
    format!(
        "#!/bin/sh\n\
         # RetroVid self-update installer——等宿主退出后原子换 bundle 并重启。\n\
         # 失败回滚：ditto 不成则 backup 归位，用户机器上绝不出现无 app 态\n\
         while kill -0 {pid} 2>/dev/null; do sleep 0.2; done\n\
         RETROVID_DST={dst}\n\
         backup=\"$RETROVID_DST.upd-backup\"\n\
         cleanup() {{\n\
         \thdiutil detach {mnt} -quiet 2>/dev/null || hdiutil detach {mnt} -force -quiet 2>/dev/null\n\
         \trm -rf {stg}\n\
         \trm -f \"$0\"\n\
         }}\n\
         rm -rf \"$backup\"\n\
         # mv aside 失败必须中止——否则 ditto 把内容合并进现存 dst=损坏 bundle 且无回滚触发\n\
         if [ -e \"$RETROVID_DST\" ]; then mv \"$RETROVID_DST\" \"$backup\" || {{ cleanup; exit 1; }}; fi\n\
         if ditto {src} \"$RETROVID_DST\"; then\n\
         \txattr -cr \"$RETROVID_DST\" 2>/dev/null\n\
         \trm -rf \"$backup\"\n\
         \topen \"$RETROVID_DST\"\n\
         else\n\
         \trm -rf \"$RETROVID_DST\" 2>/dev/null\n\
         \tif [ -e \"$backup\" ]; then mv \"$backup\" \"$RETROVID_DST\"; fi\n\
         fi\n\
         cleanup\n"
    )
}

/// worker 主流程——下载→核验→挂载→预检→写脚本，全程事件上报。
/// target_override 仅测试注入（实机=None=从 current_exe 推导）
pub fn run(
    info: &UpdateInfo,
    target_override: Option<PathBuf>,
    cancel: Arc<AtomicBool>,
    tx: Sender<SelfUpdateEvent>,
) {
    let fail = |e: SelfUpdateError| {
        let _ = tx.send(SelfUpdateEvent::Failed(e));
    };
    match run_inner(info, target_override, &cancel, &tx) {
        Ok(script) => {
            let _ = tx.send(SelfUpdateEvent::ReadyToRelaunch { script });
        }
        Err(e) => fail(e),
    }
}

fn run_inner(
    info: &UpdateInfo,
    target_override: Option<PathBuf>,
    cancel: &Arc<AtomicBool>,
    tx: &Sender<SelfUpdateEvent>,
) -> Result<PathBuf, SelfUpdateError> {
    let (asset_name, expected_hash) = select_macos_asset(&info.assets).ok_or(SelfUpdateError::NoAsset)?;
    let page = info.url.as_deref().ok_or(SelfUpdateError::NoDownloadUrl)?;
    let url = download_url(page, &asset_name).ok_or(SelfUpdateError::NoDownloadUrl)?;

    // —— 升级目标：override 或 current_exe 推导，两道拒绝门 ——
    let target = match target_override {
        Some(t) => t,
        None => {
            let exe = std::env::current_exe().map_err(|e| SelfUpdateError::Download(e.to_string()))?;
            derive_app_bundle(&exe).ok_or(SelfUpdateError::NotInAppBundle)?
        }
    };
    if is_translocated(&target) {
        return Err(SelfUpdateError::Translocated);
    }

    // —— staging：Caches/retrovid-update/<latest>/——每次开工全清重来，
    // 半成品无续传价值（hash 核验不过关的残bytes是垃圾不是资产）
    let staging = staging_dir(&info.latest);
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    let dmg_path = staging.join(&asset_name);
    let mut guard = StagingGuard { dir: staging.clone(), mount: None, armed: true };

    // 任何 Err 路径 guard Drop 自动清 staging——半成品 bytes 是垃圾不是资产
    download_streaming(&url, &dmg_path, cancel, tx)?;
    let _ = tx.send(SelfUpdateEvent::Preparing);

    // —— sha256 核验：一字节不符即拒装 ——
    let actual = sha256_file(&dmg_path).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    if !actual.eq_ignore_ascii_case(&expected_hash) {
        return Err(SelfUpdateError::HashMismatch);
    }

    // —— 挂载 + 内容检查 ——
    let mountpoint = staging.join("mnt");
    let (out, err, ok) = crate::ffmpeg::run_capture_timeout(
        &PathBuf::from("/usr/bin/hdiutil"),
        &["attach", "-nobrowse", "-readonly", "-mountpoint", &mountpoint.to_string_lossy(), &dmg_path.to_string_lossy()],
        HDIUTIL_TIMEOUT,
    ).map_err(|e| SelfUpdateError::MountFailed(e.to_string()))?;
    if !ok {
        return Err(SelfUpdateError::MountFailed(format!("{}{}", String::from_utf8_lossy(&out), String::from_utf8_lossy(&err)).trim().chars().take(200).collect::<String>()));
    }
    // 挂载成功即登记——Drop 链挂载感知，任何后续 Err（含内容检查）先卸再清
    guard.mount = Some(mountpoint.clone());
    let src_app = mountpoint.join("RetroVid.app");
    if !src_app.join("Contents/MacOS").is_dir() {
        return Err(SelfUpdateError::AppMissingInImage);
    }

    // —— 退出前预检可写性：父目录 probe 文件真写真删。
    // 失败此刻还能在 UI 报错；进了脚本阶段失败=用户无反馈 ——
    let parent = target.parent().unwrap_or_else(|| Path::new("/"));
    let probe = parent.join(format!(".retrovid-wtest-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
        }
        Err(e) => return Err(SelfUpdateError::TargetNotWritable(format!("{}: {e}", parent.display()))),
    }

    // —— 取消终审：下载循环外的核验/挂载窗口（1-2s）用户关窗取消不得落空。
    // 此后脚本落盘即无回头（app 侧到手即装），这是最后有效中止点 ——
    if cancel.load(Ordering::Relaxed) {
        return Err(SelfUpdateError::Cancelled);
    }

    // —— 脚本落盘（staging 之外——脚本尾段自清 staging）——
    let script = staging.with_file_name(format!("retrovid-update-install-{}.sh", std::process::id()));
    std::fs::write(&script, install_script(std::process::id(), &src_app, &target, &mountpoint, &staging))
        .map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    // 就绪——staging 保留给脚本消费，撤防自清
    guard.disarm();
    Ok(script)
}

/// 下载失败/取消时 staging 自清——半成品 dmg 无续传价值，88MB 级垃圾不能留。
/// 挂载感知：attach 后的 Err 路径必须先 detach 再删目录（否则挂载点泄漏）
struct StagingGuard {
    dir: PathBuf,
    mount: Option<PathBuf>,
    armed: bool,
}

impl StagingGuard {
    /// 成功路径撤防——staging+挂载移交安装脚本消费（脚本尾段 detach+rm）
    fn disarm(mut self) {
        self.armed = false;
        self.mount = None;
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        if self.armed {
            if let Some(mnt) = &self.mount {
                let args = ["detach".to_string(), mnt.to_string_lossy().to_string(), "-quiet".to_string()];
                let _ = crate::ffmpeg::run_capture_timeout(
                    &PathBuf::from("/usr/bin/hdiutil"),
                    &args,
                    std::time::Duration::from_secs(10),
                );
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// 流式下载+进度上报+取消响应——ureq rustls，跟随 github→CDN 重定向
fn download_streaming(
    url: &str,
    dest: &Path,
    cancel: &Arc<AtomicBool>,
    tx: &Sender<SelfUpdateEvent>,
) -> Result<(), SelfUpdateError> {
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(DOWNLOAD_TIMEOUT))
            .build(),
    );
    let mut resp = agent.get(url)
        .header("user-agent", &format!("retrovid/{}", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    if resp.status() != 200 {
        return Err(SelfUpdateError::Download(format!("HTTP {}", resp.status())));
    }
    let total = resp.headers().get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let mut file = std::fs::File::create(dest).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    let mut reader = resp.body_mut().as_reader();
    let mut buf = [0u8; CHUNK];
    let mut downloaded: u64 = 0;
    let mut last_report: u64 = u64::MAX; // 首 chunk 必报——0/total 态立刻可见
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(SelfUpdateError::Cancelled);
        }
        let n = reader.read(&mut buf).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
        downloaded += n as u64;
        if last_report == u64::MAX || downloaded - last_report >= PROGRESS_STRIDE {
            last_report = downloaded;
            let _ = tx.send(SelfUpdateEvent::Progress { downloaded, total });
        }
    }
    // 尾报——total 缺失/短读时 UI 仍能收敛到终态
    let _ = tx.send(SelfUpdateEvent::Progress { downloaded, total });
    Ok(())
}

/// 升级暂存根——~/Library/Caches/retrovid-update（Caches 语义：系统可回收，重启幸存）
pub fn staging_dir(latest: &str) -> PathBuf {
    caches_root().join("retrovid-update").join(latest)
}

fn caches_root() -> PathBuf {
    // 测试隔离通道——integration 测试不污染真实用户 Caches（配置隔离同纪律）
    if let Ok(dir) = std::env::var("RETROVID_CACHE_DIR") && !dir.is_empty() {
        return PathBuf::from(dir);
    }
    if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home).join("Library/Caches")
    } else {
        std::env::temp_dir()
    }
}

/// spawn 安装脚本——detached 三 null stdio。GUI app 无终端无 SIGHUP 面；
/// 父退子存是 unix 进程语义（脚本使命就是活过宿主）
pub fn spawn_installer(script: &Path) -> std::io::Result<()> {
    use std::process::Stdio;
    std::process::Command::new("/bin/sh")
        .arg(script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info_with(assets: Vec<(&str, &str)>, url: Option<&str>) -> UpdateInfo {
        UpdateInfo {
            latest: "9.9.9".into(),
            url: url.map(|s| s.to_string()),
            notes: None,
            assets: assets.into_iter().map(|(n, h)| (n.to_string(), h.to_string())).collect(),
            notes_i18n: Vec::new(),
        }
    }

    #[test]
    fn select_macos_asset_matches_naming_contract() {
        let a = vec![
            ("RetroVid-1.0.3-windows-x64.zip".to_string(), "w".to_string()),
            ("RetroVid-1.0.3-macos.dmg".to_string(), "m".to_string()),
            ("RetroVid-1.0.3-linux-x64.tar.gz".to_string(), "l".to_string()),
        ];
        assert_eq!(select_macos_asset(&a), Some(("RetroVid-1.0.3-macos.dmg".to_string(), "m".to_string())));
        assert_eq!(select_macos_asset(&a[..1]), None);
        assert!(select_macos_asset(&[]).is_none());
    }

    #[test]
    fn download_url_transforms_tag_to_download() {
        // GitHub 真实契约：download/<tag>/<asset>——tag 是路径必经组件
        assert_eq!(
            download_url("https://github.com/terry2010/retrovid/releases/tag/v1.0.3", "RetroVid-1.0.3-macos.dmg").as_deref(),
            Some("https://github.com/terry2010/retrovid/releases/download/v1.0.3/RetroVid-1.0.3-macos.dmg")
        );
        assert!(download_url("http://github.com/x/releases/tag/v1", "a.dmg").is_none()); // 非 https 拒
        assert!(download_url("https://github.com/x/releases/", "a.dmg").is_none());      // 无 /tag/ 拒
        // 回环豁免——跨栈联调通道
        assert!(download_url("http://127.0.0.1:8080/releases/tag/v9", "a.dmg").is_some());
        assert!(download_url("http://localhost:8080/releases/tag/v9", "a.dmg").is_some());
        assert!(download_url("http://[::1]:8080/releases/tag/v9", "a.dmg").is_some());
        assert!(download_url("http://evil.example.com/releases/tag/v9", "a.dmg").is_none());
        // host 边界闭合回归——前缀匹配时代会被这些混过
        assert!(download_url("http://localhost.evil.com/releases/tag/v9", "a.dmg").is_none());
        assert!(download_url("http://127.0.0.1.evil.com/releases/tag/v9", "a.dmg").is_none());
        assert!(download_url("http://localhostevil/releases/tag/v9", "a.dmg").is_none());
    }

    #[test]
    fn is_within_temp_logic() {
        // 纯逻辑核：exe 在 temp 树内=真；树外=假；canonicalize 归一
        let base = std::env::temp_dir().join(format!("rvtemptest{}", std::process::id()));
        let inner = base.join("Rar$EX123");
        std::fs::create_dir_all(&inner).unwrap();
        let exe_in = inner.join("retrovid.exe");
        std::fs::write(&exe_in, b"x").unwrap();
        assert!(is_within_temp(&exe_in, &base), "树内应真");
        let outside = std::env::temp_dir().join("rvtemptest-other-x");
        std::fs::write(&outside, b"x").unwrap();
        assert!(!is_within_temp(&outside, &base), "同父不同树应假");
        assert!(!is_within_temp(&base, &exe_in), "反向应假");
        // 不存在路径不 panic（canonicalize 失败退化原值比较）
        let ghost = base.join("Rar$EX999").join("gone.exe");
        assert!(is_within_temp(&ghost, &base), "幽灵路径按原值仍判树内");
        std::fs::remove_dir_all(&base).ok();
        std::fs::remove_file(&outside).ok();
    }

    #[test]
    fn auto_upgrade_possible_gates() {
        let h = "a".repeat(64);
        let full = info_with(vec![("RetroVid-9.9.9-macos.dmg", &h)], Some("https://github.com/x/releases/tag/v9.9.9"));
        assert_eq!(auto_upgrade_possible(&full), cfg!(target_os = "macos"));
        // 缺资产/缺 url/缺 hash 任一即否
        assert!(!auto_upgrade_possible(&info_with(vec![], full.url.as_deref())));
        assert!(!auto_upgrade_possible(&info_with(vec![("RetroVid-9.9.9-macos.dmg", &h)], None)));
        assert!(!auto_upgrade_possible(&info_with(vec![("RetroVid-9.9.9-windows-x64.zip", &h)], full.url.as_deref())));
    }

    #[test]
    fn derive_app_bundle_shape() {
        assert_eq!(
            derive_app_bundle(Path::new("/Applications/RetroVid.app/Contents/MacOS/retrovid")),
            Some(PathBuf::from("/Applications/RetroVid.app"))
        );
        assert!(derive_app_bundle(Path::new("/usr/local/bin/retrovid")).is_none());
        assert!(derive_app_bundle(Path::new("/Applications/RetroVid.app/Contents/Frameworks/x")).is_none());
        assert!(derive_app_bundle(Path::new("/Applications/NotApp/Contents/MacOS/x")).is_none());
    }

    #[test]
    fn translocation_detection() {
        assert!(is_translocated(Path::new("/private/var/folders/xx/d/AppTranslocation/ABC/d/RetroVid.app")));
        assert!(!is_translocated(Path::new("/Applications/RetroVid.app")));
    }

    #[test]
    fn sh_quote_escapes() {
        assert_eq!(sh_quote("/Applications/RetroVid.app"), "'/Applications/RetroVid.app'");
        assert_eq!(sh_quote("/a b/c'd"), r"'/a b/c'\''d'");
    }

    #[test]
    fn install_script_contains_paths_and_rollback() {
        let s = install_script(
            4242,
            Path::new("/tmp/stg/mnt/RetroVid.app"),
            Path::new("/Applications/RetroVid.app"),
            Path::new("/tmp/stg/mnt"),
            Path::new("/tmp/stg"),
        );
        assert!(s.contains("kill -0 4242"), "等宿主死亡循环必备");
        assert!(s.contains("'/tmp/stg/mnt/RetroVid.app'"));
        assert!(s.contains("upd-backup"), "mv-aside 备份");
        assert!(s.contains("ditto"));
        assert!(s.contains("xattr -cr"));
        assert!(s.contains("open \"$RETROVID_DST\""), "重启新实例");
        assert!(s.contains("rm -rf '/tmp/stg'"), "staging 自清");
        assert!(s.contains("rm -f \"$0\""), "脚本自清");
    }

    #[test]
    fn sha256_file_known_answer() {
        let dir = std::env::temp_dir().join(format!("retrovid-sha-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("x.bin");
        std::fs::write(&f, b"hello").unwrap();
        assert_eq!(
            sha256_file(&f).unwrap(),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
