//! 应用内自升级——发现新版→用户裁决→下载→sha256 核验→平台替换→
//! 重启 的无头核心（v1.0.4 macOS / v1.0.12 Windows 扩展）。
//!
//! 安全模型（与 updatecheck 同口径）：
//! - 资产 sha256 由验签 HTTPS 端点供给，下载字节流式核验，不符即拒装
//! - GitHub 直链下载（redirect 到 CDN 是正常路径）；URL 由服务端 url 字段
//!   `/tag/`→`/download/` 变换推导，非 https 拒用
//! - 替换语义=旧版 aside + 新版入位，失败回滚——绝不留无 app 态
//!
//! 平台实现：
//! - macOS：dmg 挂载→ditto 换 .app bundle→sh 安装脚本等 pid 死透（v1.0.4）
//! - Windows：zip 解压→payload\retrovid.exe `--apply-update` 自举替换——
//!   运行中 exe 不可覆盖/删除是 Windows 文件锁语义，解法=新二进制自身
//!   兼任 updater（等宿主 pid 死透→rename 目录交换→拉起新版→清场），
//!   交换逻辑全在 Rust 可单测，无脚本语言面（无 PS 执行策略/引号坑）
//! - linux：形态分散仍走浏览器手动下载兜底
//!
//! 重启为何用辅助进程而非进程内替换：app 退出→重启之间的竞态
//! 与"运行中安装体被改写"的窗口都由"等 pid 死透再动手"串行化消除。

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
// 仅 not(windows) run_inner 使用——windows 构建下不引用故 cfg 门掉防 dead_code
#[cfg(not(target_os = "windows"))]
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
    /// zip 解压失败（windows 专属实发——detail=zip/io 原文）
    ExtractFailed(String),
    /// zip 内缺 retrovid.exe/bin 侧车——包结构不符发布契约
    PayloadInvalid,
    /// 当前副本运行于压缩包直跑临时目录（%TEMP% 树内）——升级换掉的是
    /// 会消失的临时文件，毫无意义。UI 门禁之外的 worker 侧纵深防御
    TempArchiveRun,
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
    /// 下载+核验+替换准备+辅助进程全部就绪——主线程应立即 spawn
    /// program(args) 并关 app。macOS=sh 安装脚本；Windows=payload exe
    /// 的 --apply-update 自举模式（args 携带 pid/dst/payload/staging）。
    /// args 用 OsString——安装路径允许非 UTF-8，String 会截断
    ReadyToRelaunch { program: PathBuf, args: Vec<std::ffi::OsString> },
    Failed(SelfUpdateError),
}

/// 从资产表选 macOS dmg 条目——命名契约 `-macos` + `.dmg`（release.yml 资产命名）
pub fn select_macos_asset(assets: &[(String, String)]) -> Option<(String, String)> {
    assets.iter()
        .find(|(name, _)| name.contains("-macos") && name.ends_with(".dmg"))
        .cloned()
}

/// 从资产表选 Windows zip 条目——命名契约 `-windows-x64` + `.zip`
pub fn select_windows_asset(assets: &[(String, String)]) -> Option<(String, String)> {
    assets.iter()
        .find(|(name, _)| name.contains("-windows-x64") && name.ends_with(".zip"))
        .cloned()
}

/// 平台资产+URL 双备才能自动升级——否则 UI 只给浏览器下载兜底。
/// 纯构建能力判定（资产表+URL 形状）——运行时条件（windows zip 直跑
/// 副本）由 UI 层 update_archive_warning 叠加门禁，worker 侧另有纵深防御
pub fn auto_upgrade_possible(info: &UpdateInfo) -> bool {
    platform_upgrade_supported()
        && select_platform_asset(&info.assets).is_some()
        && info.url.as_deref().and_then(|u| download_url(u, platform_probe_name())).is_some()
}

#[cfg(target_os = "macos")]
fn platform_upgrade_supported() -> bool { true }
#[cfg(target_os = "windows")]
fn platform_upgrade_supported() -> bool { true }
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn platform_upgrade_supported() -> bool { false }

#[cfg(target_os = "macos")]
fn select_platform_asset(assets: &[(String, String)]) -> Option<(String, String)> { select_macos_asset(assets) }
#[cfg(target_os = "windows")]
fn select_platform_asset(assets: &[(String, String)]) -> Option<(String, String)> { select_windows_asset(assets) }
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn select_platform_asset(_: &[(String, String)]) -> Option<(String, String)> { None }

#[cfg(target_os = "macos")]
fn platform_probe_name() -> &'static str { "x.dmg" }
#[cfg(target_os = "windows")]
fn platform_probe_name() -> &'static str { "x.zip" }
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn platform_probe_name() -> &'static str { "x" }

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

/// worker 主流程——下载→核验→平台替换准备，全程事件上报。
/// target_override 仅测试注入（实机=None=从 current_exe 推导目标）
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
        Ok((program, args)) => {
            let _ = tx.send(SelfUpdateEvent::ReadyToRelaunch { program, args });
        }
        Err(e) => fail(e),
    }
}

/// macOS/Linux 共用路径（linux 实际不可达——auto_upgrade_possible 恒 false；
/// 保留原实现形态使 macOS 行为零回归）。返回 (安装脚本, 无参)
#[cfg(not(target_os = "windows"))]
fn run_inner(
    info: &UpdateInfo,
    target_override: Option<PathBuf>,
    cancel: &Arc<AtomicBool>,
    tx: &Sender<SelfUpdateEvent>,
) -> Result<(PathBuf, Vec<std::ffi::OsString>), SelfUpdateError> {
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
    Ok((script, Vec::new()))
}

// ———————————————————— Windows 实现 ————————————————————

/// Windows 升级目标=安装目录（retrovid.exe 的父目录——zip 绿色软件布局，
/// 目录即安装单元）。返回 (updater exe, apply-update 参数)
#[cfg(target_os = "windows")]
fn run_inner(
    info: &UpdateInfo,
    target_override: Option<PathBuf>,
    cancel: &Arc<AtomicBool>,
    tx: &Sender<SelfUpdateEvent>,
) -> Result<(PathBuf, Vec<std::ffi::OsString>), SelfUpdateError> {
    let (asset_name, expected_hash) = select_windows_asset(&info.assets).ok_or(SelfUpdateError::NoAsset)?;
    let page = info.url.as_deref().ok_or(SelfUpdateError::NoDownloadUrl)?;
    let url = download_url(page, &asset_name).ok_or(SelfUpdateError::NoDownloadUrl)?;

    // —— 升级目标：override 或 current_exe 父目录 ———
    let is_test_override = target_override.is_some();
    let target = match target_override {
        Some(t) => t,
        None => {
            let exe = std::env::current_exe().map_err(|e| SelfUpdateError::Download(e.to_string()))?;
            exe.parent().map(Path::to_path_buf).ok_or(SelfUpdateError::NotInAppBundle)?
        }
    };
    // temp 直跑副本纵深防御（UI 已用 update_archive_warning 门禁——此处是
    // worker 侧闸，防未来调用面绕过）。override 注入的测试目标豁免
    if !is_test_override && running_from_temp_archive() {
        return Err(SelfUpdateError::TempArchiveRun);
    }

    // —— 退出前预检安装目录可写：probe 文件真写真删（同 macOS 语义——
    // Program Files/只读目录在此拦截，进了替换阶段失败用户无反馈）——
    let probe = target.join(format!(".retrovid-wtest-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
        }
        Err(e) => return Err(SelfUpdateError::TargetNotWritable(format!("{}: {e}", target.display()))),
    }

    // —— staging=安装目录同级 .retrovid-update-<latest>——同卷保证
    // rename 交换无跨卷 EXDEV 面（便携软件装 D:/U 盘是现实场景）；
    // 版本号入名防并行互踩，开工全清自愈崩溃残留 ———
    let staging = staging_dir_next_to(&target, &info.latest);
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    let zip_path = staging.join(&asset_name);
    let guard = StagingGuard { dir: staging.clone(), mount: None, armed: true };

    download_streaming(&url, &zip_path, cancel, tx)?;
    let _ = tx.send(SelfUpdateEvent::Preparing);

    // —— sha256 核验：一字节不符即拒装 ——
    let actual = sha256_file(&zip_path).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    if !actual.eq_ignore_ascii_case(&expected_hash) {
        return Err(SelfUpdateError::HashMismatch);
    }

    // —— 解压+payload 契约验证（全在退出前——失败还能在 UI 报错）——
    let payload = staging.join("payload");
    extract_zip_payload(&zip_path, &payload)?;
    verify_payload(&payload)?;

    // —— 取消终审：核验/解压窗口用户关窗取消不得落空 ——
    if cancel.load(Ordering::Relaxed) {
        return Err(SelfUpdateError::Cancelled);
    }

    // —— updater=payload 内新二进制 --apply-update 自举：等宿主 pid 死透
    // →rename 交换安装目录→拉起新版→清场。参数全显式传递（updater 的
    // current_exe 在交换后路径已变，不能自推导）——
    let exe = payload.join(UPDATE_EXE_NAME);
    let pid = std::process::id();
    let args = vec![
        std::ffi::OsString::from("--apply-update"),
        std::ffi::OsString::from("--pid"), std::ffi::OsString::from(pid.to_string()),
        std::ffi::OsString::from("--dst"), target.clone().into_os_string(),
        std::ffi::OsString::from("--payload"), payload.clone().into_os_string(),
        std::ffi::OsString::from("--staging"), staging.clone().into_os_string(),
        std::ffi::OsString::from("--log"), update_log_path().into_os_string(),
    ];
    // 就绪——staging+payload 所有权移交 updater，撤防自清
    guard.disarm();
    Ok((exe, args))
}

/// zip 内 exe 文件名——发布契约（package_windows.sh 固定名）
#[cfg(target_os = "windows")]
const UPDATE_EXE_NAME: &str = "retrovid.exe";

/// staging 根=安装目录同级 `.retrovid-update-<latest>`（见 run_inner 注释
/// ——同卷 rename 交换的前提）。latest 已过 updatecheck sanitize 字符集
/// （[0-9a-zA-Z.-]）路径安全。target 无父目录的极端退化落 temp
#[cfg(target_os = "windows")]
pub fn staging_dir_next_to(target_dir: &Path, latest: &str) -> PathBuf {
    target_dir.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.join(format!(".retrovid-update-{latest}")))
        .unwrap_or_else(|| std::env::temp_dir().join(format!("retrovid-update-{latest}")))
}

/// updater 诊断日志——%LOCALAPPDATA%\RetroVid\update-install.log
/// （GUI 进程无控制台，替换阶段唯一可观测通道；app 侧 crash.log 同哲学）
#[cfg(target_os = "windows")]
pub fn update_log_path() -> PathBuf {
    update_log_path_from(
        std::env::var_os("RETROVID_UPDATE_LOG").as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
    )
}

/// 路径决策纯函数核——env 读取与判定分离（find_executable_in_path 同款
/// 注入式可测纪律：并行测试不碰进程环境）
#[cfg(target_os = "windows")]
fn update_log_path_from(env_override: Option<&std::ffi::OsStr>, localappdata: Option<&std::ffi::OsStr>) -> PathBuf {
    if let Some(dir) = env_override.filter(|s| !s.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(local) = localappdata {
        return PathBuf::from(local).join("RetroVid").join("update-install.log");
    }
    std::env::temp_dir().join("retrovid-update-install.log")
}

/// zip→目录解压——enclosed_name 消毒拒绝对路径/`..` 穿越（defense in
/// depth：资产 hash 已验真，但 zip 解析面不假设输入良构）。目录项建目录，
/// 文件项流式落盘；symlink/非常规项跳过（发布 zip 只有常规文件+目录）
#[cfg(target_os = "windows")]
fn extract_zip_payload(zip_path: &Path, dest: &Path) -> Result<(), SelfUpdateError> {
    let file = std::fs::File::open(zip_path).map_err(|e| SelfUpdateError::ExtractFailed(e.to_string()))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| SelfUpdateError::ExtractFailed(e.to_string()))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| SelfUpdateError::ExtractFailed(e.to_string()))?;
        let Some(rel) = entry.enclosed_name() else { continue }; // 穿越项跳过不拒整包
        let out = dest.join(&rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| SelfUpdateError::ExtractFailed(e.to_string()))?;
            continue;
        }
        if !entry.is_file() {
            continue; // symlink 等非常规项——发布契约外，跳过
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| SelfUpdateError::ExtractFailed(e.to_string()))?;
        }
        let mut w = std::fs::File::create(&out).map_err(|e| SelfUpdateError::ExtractFailed(e.to_string()))?;
        std::io::copy(&mut entry, &mut w).map_err(|e| SelfUpdateError::ExtractFailed(e.to_string()))?;
    }
    Ok(())
}

/// payload 契约验证——zip 解开了不代表结构对（发布管线变更/资产错配）：
/// retrovid.exe + bin/ffmpeg.exe + bin/ffprobe.exe 缺一即拒
#[cfg(target_os = "windows")]
fn verify_payload(payload: &Path) -> Result<(), SelfUpdateError> {
    let exe_ok = payload.join(UPDATE_EXE_NAME).is_file();
    let ff_ok = payload.join("bin").join("ffmpeg.exe").is_file()
        && payload.join("bin").join("ffprobe.exe").is_file();
    if exe_ok && ff_ok {
        Ok(())
    } else {
        Err(SelfUpdateError::PayloadInvalid)
    }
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

/// spawn 升级辅助进程——detached 三 null stdio。GUI app 无终端；
/// unix 走 /bin/sh 跑安装脚本（父退子存是 unix 进程语义——脚本使命
/// 就是活过宿主）；windows 直接拉起 payload exe 的 --apply-update
/// 自举模式（args=OsString——安装路径允许非 UTF-8，String 会截断）
pub fn spawn_installer(program: &Path, args: &[std::ffi::OsString]) -> std::io::Result<()> {
    use std::process::Stdio;
    #[cfg(windows)]
    {
        use crate::procx::HideConsole;
        let mut cmd = std::process::Command::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .hide_console();
        cmd.spawn().map(|_| ())
    }
    #[cfg(not(windows))]
    {
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.arg(program)
            .args(args.iter().map(|a| a.to_string_lossy().into_owned()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd.spawn().map(|_| ())
    }
}

// ———————————————————— Windows apply-update updater ————————————————————
// payload 里的新二进制以 --apply-update 自举执行替换流程：等宿主 pid
// 死透→安装目录 rename 交换→拉起新版→清场。全部逻辑在 Rust——可单测、
// 无脚本语言面；诊断走 update_log_path 文件日志（无控制台的唯一通道）

/// apply-update 参数集——worker 显式传递（updater 的 current_exe 在
/// 目录交换后路径已漂移，不能自推导目标）
#[cfg(target_os = "windows")]
#[derive(Debug)]
pub struct ApplyUpdatePlan {
    /// 宿主 RetroVid 进程 pid——等其退出后才动安装目录
    pub pid: u32,
    /// 安装目录（被替换方——retrovid.exe 的父目录）
    pub dst: PathBuf,
    /// 解压好的新版目录（zip 根=安装目录内容，含 retrovid.exe/bin/）
    pub payload: PathBuf,
    /// .retrovid-update staging 根——成功后连同 zip 一并清除
    pub staging: PathBuf,
    /// 诊断日志路径
    pub log: PathBuf,
}

/// `--apply-update` 入口（main.rs 早期钩子）——参数解析+执行。
/// 退出码仅诊断参考（无控制台）：0=成功 1=执行失败 2=参数错
#[cfg(target_os = "windows")]
pub fn apply_update_main() -> i32 {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let plan = match parse_apply_args(&args) {
        Ok(p) => p,
        Err(e) => {
            ulog(&update_log_path(), &format!("apply-update arg error: {e}"));
            return 2;
        }
    };
    match run_apply_update(&plan) {
        Ok(()) => 0,
        Err(e) => {
            ulog(&plan.log, &format!("apply-update FAILED: {e}"));
            1
        }
    }
}

/// 解析 `--apply-update --pid N --dst P --payload P --staging P [--log P]`。
/// flag 为 ASCII 字面量比较；值保留 OsString（路径可非 UTF-8）
#[cfg(target_os = "windows")]
pub fn parse_apply_args(args: &[std::ffi::OsString]) -> Result<ApplyUpdatePlan, String> {
    let mut pid = None;
    let mut dst = None;
    let mut payload = None;
    let mut staging = None;
    let mut log = None;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].to_str().ok_or_else(|| format!("non-utf8 flag at arg {i}"))?;
        if flag == "--apply-update" {
            i += 1;
            continue;
        }
        let val = args.get(i + 1).ok_or_else(|| format!("missing value for {flag}"))?;
        match flag {
            "--pid" => {
                pid = Some(val.to_str().and_then(|s| s.parse::<u32>().ok())
                    .ok_or_else(|| "--pid not a u32".to_string())?);
            }
            "--dst" => dst = Some(PathBuf::from(val)),
            "--payload" => payload = Some(PathBuf::from(val)),
            "--staging" => staging = Some(PathBuf::from(val)),
            "--log" => log = Some(PathBuf::from(val)),
            other => return Err(format!("unknown arg {other}")),
        }
        i += 2;
    }
    Ok(ApplyUpdatePlan {
        pid: pid.ok_or("--pid required")?,
        dst: dst.ok_or("--dst required")?,
        payload: payload.ok_or("--payload required")?,
        staging: staging.ok_or("--staging required")?,
        log: log.unwrap_or_else(update_log_path),
    })
}

/// updater 核心流程——等宿主退出→目录交换→拉起新版→清场。
/// 任何一步失败都不影响旧版完整性（交换前失败=未动；交换失败=已回滚），
/// 仅 staging/backup 残留垃圾（下次升级开工自清）。
/// windows-only（2026-12-16 审计修复——曾漏门控：绑定 wait_pid_exit/ulog/
/// launch_new_instance 全 win-only 依赖，mac/linux 编译断裂 13 错）。
/// 每步失败落步骤级日志——本日志是无控制台 updater 的唯一诊断通道，
/// 裸 `?` 上抛会让日志停在步骤名后无错误原文（审计补记）
#[cfg(target_os = "windows")]
pub fn run_apply_update(plan: &ApplyUpdatePlan) -> Result<(), String> {
    ulog(&plan.log, "apply-update start");
    ulog(&plan.log, &format!("waiting for host pid {} to exit", plan.pid));
    // 超时 10min 兜底——宿主卡死不阻塞升级判定太久；超时=放弃（交换未开始）
    if let Err(e) = wait_pid_exit(plan.pid, std::time::Duration::from_secs(600), &plan.log) {
        ulog(&plan.log, &format!("wait host exit failed: {e}"));
        return Err(e);
    }
    ulog(&plan.log, "host exited — exchanging install dir");
    let backup = match swap_install_dirs(&plan.dst, &plan.payload) {
        Ok(b) => b,
        Err(e) => {
            ulog(&plan.log, &format!("exchanging install dir failed: {e}"));
            return Err(e);
        }
    };
    ulog(&plan.log, &format!("swap done — launching {}", plan.dst.join(UPDATE_EXE_NAME).display()));
    // 拉起新版——失败非致命：新版已在位，用户可手动启动（日志留证）
    match launch_new_instance(&plan.dst) {
        Ok(()) => ulog(&plan.log, "new instance launched"),
        Err(e) => ulog(&plan.log, &format!("launch failed (non-fatal): {e}")),
    }
    // 清场——旧版 backup + staging（zip 残余）：重试容忍 AV/索引器瞬锁，
    // 失败仅留垃圾目录不致命
    cleanup_dir_retry(&backup, &plan.log);
    cleanup_dir_retry(&plan.staging, &plan.log);
    ulog(&plan.log, "apply-update done");
    Ok(())
}

/// 目录交换：dst→`<name>.upd-old` aside，payload→dst 入位。
/// payload 移动失败自动回滚 backup→dst——绝不留无 app 态。
/// 成功返回 backup 路径（旧版残骸，调用方负责清理）。
/// staging 与 dst 同级设计保证同卷——rename 直达无 EXDEV 面
pub fn swap_install_dirs(dst: &Path, payload: &Path) -> Result<PathBuf, String> {
    let parent = dst.parent().ok_or("dst has no parent dir")?;
    let name = dst.file_name().and_then(|n| n.to_str()).ok_or("dst dir name not utf-8")?;
    let backup = parent.join(format!("{name}.upd-old"));
    // 上次失败残留的 backup 先清——rename 到已存在目录必败
    if backup.exists() {
        let _ = std::fs::remove_dir_all(&backup);
    }
    move_dir_retry(dst, &backup).map_err(|e| format!("move install dir aside failed: {e}"))?;
    match move_dir_retry(payload, dst) {
        Ok(()) => Ok(backup),
        Err(e) => {
            match move_dir_retry(&backup, dst) {
                Ok(()) => Err(format!("payload move failed, rolled back: {e}")),
                Err(re) => Err(format!(
                    "payload move failed: {e}; rollback failed: {re}; old version preserved at {}",
                    backup.display()
                )),
            }
        }
    }
}

/// rename 带瞬锁重试——AV 扫描/索引器短暂持锁是 Windows 常态，
/// 10×300ms 覆盖绝大多数窗口；永久性错误（跨卷等）重试无意义但代价仅 3s
fn move_dir_retry(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut last = None;
    for _ in 0..10 {
        match std::fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other("rename retry exhausted")))
}

/// 拉起新版实例——detached spawn（updater 随即退出，Windows 无父死子随语义，
/// 新进程独立存活）。工作目录钉到安装目录（与手动双击等价的启动形态）
#[cfg(target_os = "windows")]
fn launch_new_instance(dst: &Path) -> std::io::Result<()> {
    use crate::procx::HideConsole;
    use std::process::Stdio;
    std::process::Command::new(dst.join(UPDATE_EXE_NAME))
        .current_dir(dst)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .hide_console()
        .spawn()
        .map(|_| ())
}

/// 等宿主进程退出——OpenProcess(SYNCHRONIZE|QUERY_LIMITED)+
/// WaitForSingleObject 分片等待。每 ~2s 复核镜像名防 pid 复用误判
/// （宿主死后 pid 被无关进程复用→等它死可能等到天荒地老）；
/// 镜像名查询失败保守继续等（安全方向）。超时返回 Err——调用方放弃，
/// 交换尚未开始旧版完好
#[cfg(target_os = "windows")]
pub fn wait_pid_exit(pid: u32, timeout: std::time::Duration, log: &Path) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return Ok(()); // 进程不存在=已退出
        }
        let deadline = std::time::Instant::now() + timeout;
        let mut last_check = std::time::Instant::now() - std::time::Duration::from_secs(10);
        loop {
            let wait = WaitForSingleObject(handle, 500);
            if wait == WAIT_OBJECT_0 {
                CloseHandle(handle);
                return Ok(());
            }
            if wait != WAIT_TIMEOUT {
                ulog(log, &format!("WaitForSingleObject abnormal result {wait:#x} — continuing"));
            }
            if last_check.elapsed() >= std::time::Duration::from_secs(2) {
                last_check = std::time::Instant::now();
                if !process_image_is_retrovid(handle) {
                    CloseHandle(handle);
                    ulog(log, &format!("pid {pid} reused by foreign process — treating host as exited"));
                    return Ok(());
                }
            }
            if std::time::Instant::now() >= deadline {
                CloseHandle(handle);
                return Err(format!("host pid {pid} still alive after {}s", timeout.as_secs()));
            }
        }
    }
}

/// 进程镜像名是否 retrovid.exe——pid 复用检测核。查询失败返回 true
/// （保守：不误判复用，继续等——错误方向是多等不是误换）
#[cfg(target_os = "windows")]
fn process_image_is_retrovid(handle: windows_sys::Win32::Foundation::HANDLE) -> bool {
    use windows_sys::Win32::System::Threading::{QueryFullProcessImageNameW, PROCESS_NAME_WIN32};
    unsafe {
        // 4096 u16 覆盖 \\?\ 前缀长路径；仍不够→API 报错→保守 true
        let mut buf = [0u16; 4096];
        let mut size = buf.len() as u32;
        if QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut size) == 0 {
            return true;
        }
        let image = String::from_utf16_lossy(&buf[..size as usize]);
        Path::new(&image)
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.eq_ignore_ascii_case(UPDATE_EXE_NAME))
            .unwrap_or(false)
    }
}

/// 目录清理重试——AV/索引器瞬锁下 20×300ms≈6s 窗口；
/// 失败仅记日志（残留=.upd-old 或 .retrovid-update 垃圾目录，下次升级自清）
#[cfg(target_os = "windows")]
fn cleanup_dir_retry(dir: &Path, log: &Path) {
    for _ in 0..20 {
        if !dir.exists() {
            return;
        }
        if std::fs::remove_dir_all(dir).is_ok() {
            ulog(log, &format!("cleaned {}", dir.display()));
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    ulog(log, &format!("cleanup incomplete (possibly locked): {}", dir.display()));
}

/// updater 诊断日志追加——父目录自建；写失败静默（诊断通道自身不可失败，
/// 同 write_crash 哲学）
#[cfg(target_os = "windows")]
fn ulog(log: &Path, msg: &str) {
    if let Some(parent) = log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
        use std::io::Write as _;
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{ts}] {msg}");
    }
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
    fn select_windows_asset_matches_naming_contract() {
        let a = vec![
            ("RetroVid-1.0.3-macos.dmg".to_string(), "m".to_string()),
            ("RetroVid-1.0.3-windows-x64.zip".to_string(), "w".to_string()),
            ("RetroVid-1.0.3-linux-x64.tar.gz".to_string(), "l".to_string()),
        ];
        assert_eq!(select_windows_asset(&a), Some(("RetroVid-1.0.3-windows-x64.zip".to_string(), "w".to_string())));
        assert_eq!(select_windows_asset(&a[..1]), None);
        assert!(select_windows_asset(&[]).is_none());
    }

    #[test]
    fn auto_upgrade_possible_gates() {
        let h = "a".repeat(64);
        let url = Some("https://github.com/x/releases/tag/v9.9.9");
        let dmg = info_with(vec![("RetroVid-9.9.9-macos.dmg", &h)], url);
        let zip = info_with(vec![("RetroVid-9.9.9-windows-x64.zip", &h)], url);
        // 平台资产匹配：dmg 仅 macOS 真、zip 仅 Windows 真、linux 恒假
        assert_eq!(auto_upgrade_possible(&dmg), cfg!(target_os = "macos"));
        assert_eq!(auto_upgrade_possible(&zip), cfg!(target_os = "windows"));
        // 缺资产/缺 url 任一即否
        assert!(!auto_upgrade_possible(&info_with(vec![], url)));
        assert!(!auto_upgrade_possible(&info_with(vec![("RetroVid-9.9.9-macos.dmg", &h)], None)));
        assert!(!auto_upgrade_possible(&info_with(vec![("RetroVid-9.9.9-windows-x64.zip", &h)], None)));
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

    // ———— swap/rollback 跨平台测试（2026-12-16 审计迁移——swap_install_dirs
    // 本体全平台编译（纯 std fs 无 win 依赖），文档声明"交换逻辑可单测"——
    // 测试却锁在 windows 门内=mac/linux CI 零覆盖。迁移兑现声明）————

    fn uniq_dir_xplat(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rv-swap-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn swap_install_dirs_swaps_and_cleans_backup() {
        let root = uniq_dir_xplat("swap");
        let parent = root.join("inst.example.com");
        let dst = parent.join("RetroVid-1.0.0-windows-x64");
        let payload = root.join("staging/payload");
        // 旧版安装目录
        std::fs::create_dir_all(dst.join("bin")).unwrap();
        std::fs::write(dst.join("retrovid.exe"), b"OLD").unwrap();
        std::fs::write(dst.join("bin/ffmpeg.exe"), b"oldff").unwrap();
        // 新版 payload
        std::fs::create_dir_all(payload.join("bin")).unwrap();
        std::fs::write(payload.join("retrovid.exe"), b"NEW").unwrap();
        std::fs::write(payload.join("bin/ffmpeg.exe"), b"newff").unwrap();

        let backup = swap_install_dirs(&dst, &payload).unwrap();
        assert_eq!(std::fs::read(dst.join("retrovid.exe")).unwrap(), b"NEW");
        assert_eq!(std::fs::read(dst.join("bin/ffmpeg.exe")).unwrap(), b"newff");
        assert!(!payload.exists(), "payload 应被整体移走");
        assert!(backup.exists(), "旧版应在 backup 位待清理");
        assert_eq!(std::fs::read(backup.join("retrovid.exe")).unwrap(), b"OLD");
        // 调用方清理路径
        std::fs::remove_dir_all(&backup).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn swap_install_dirs_rolls_back_when_payload_missing() {
        let root = uniq_dir_xplat("swaprb");
        let dst = root.join("RetroVid-old");
        let ghost_payload = root.join("nonexistent-payload");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("retrovid.exe"), b"OLD").unwrap();

        let err = swap_install_dirs(&dst, &ghost_payload).unwrap_err();
        assert!(err.contains("rolled back"), "应回滚: {err}");
        assert_eq!(std::fs::read(dst.join("retrovid.exe")).unwrap(), b"OLD",
            "回滚后旧版必须归位");
        assert!(!root.join("RetroVid-old.upd-old").exists(), "回滚后无 backup 残留");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 陈旧 .upd-old 残留（上次升级失败遗留）必须先清再换——
    /// rename 到已存在目录必败，不清=升级必死（v1.0.12 审计补测，
    /// 与上方 swap 用例同批跨平台迁移）
    #[test]
    fn swap_install_dirs_clears_stale_backup() {
        let root = uniq_dir_xplat("swap-stale");
        let dst = root.join("RetroVid-old");
        let payload = root.join("payload");
        let stale = root.join("RetroVid-old.upd-old");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("retrovid.exe"), b"OLD").unwrap();
        std::fs::create_dir_all(&payload).unwrap();
        std::fs::write(payload.join("retrovid.exe"), b"NEW").unwrap();
        // 上次失败残留的 backup
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("junk.txt"), b"STALE").unwrap();

        let backup = swap_install_dirs(&dst, &payload).unwrap();
        assert_eq!(std::fs::read(dst.join("retrovid.exe")).unwrap(), b"NEW");
        assert_eq!(backup, stale, "backup 路径必须是标准 .upd-old 名");
        assert!(!backup.join("junk.txt").exists(), "陈旧残留必须被清掉");
        assert_eq!(std::fs::read(backup.join("retrovid.exe")).unwrap(), b"OLD");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// dst 不存在——move aside 必败，错误必须明确且不产生 backup 残留
    #[test]
    fn swap_install_dirs_missing_dst_errors() {
        let root = uniq_dir_xplat("swap-missing");
        let dst = root.join("ghost-install"); // 从不创建
        let payload = root.join("payload");
        std::fs::create_dir_all(&payload).unwrap();
        let err = swap_install_dirs(&dst, &payload).unwrap_err();
        assert!(err.contains("move install dir aside failed"), "错误语义: {err}");
        assert!(payload.exists(), "失败不得吞掉 payload");
        assert!(!root.join("ghost-install.upd-old").exists(), "不得有 backup 残留");
        let _ = std::fs::remove_dir_all(&root);
    }


    // ———————————— Windows 限定：解压/updater 参数 ————————————

    #[cfg(target_os = "windows")]
    mod windows {
        use super::*;

        /// 造测试 zip——files=(归档内路径, 内容)；name 用于 zip 文件名
        fn make_zip(path: &Path, files: &[(&str, &[u8])]) {
            let f = std::fs::File::create(path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opt = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            for (name, data) in files {
                zw.start_file(*name, opt).unwrap();
                use std::io::Write as _;
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }

        fn uniq_dir(tag: &str) -> PathBuf {
            let d = std::env::temp_dir().join(format!("rv-win-selfupdate-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            d
        }

        #[test]
        fn extract_zip_payload_writes_files_and_skips_traversal() {
            let root = uniq_dir("extract");
            let zip_path = root.join("p.zip");
            make_zip(&zip_path, &[
                ("retrovid.exe", b"EXE"),
                ("bin/ffmpeg.exe", b"FF"),
                ("bin/ffprobe.exe", b"FP"),
                ("licenses/OFL.txt", b"lic"),
                ("../evil.txt", b"BAD"),       // 穿越项——必须被 enclosed_name 拒
            ]);
            let dest = root.join("payload");
            extract_zip_payload(&zip_path, &dest).unwrap();
            assert_eq!(std::fs::read(dest.join("retrovid.exe")).unwrap(), b"EXE");
            assert_eq!(std::fs::read(dest.join("bin/ffmpeg.exe")).unwrap(), b"FF");
            assert_eq!(std::fs::read(dest.join("licenses/OFL.txt")).unwrap(), b"lic");
            assert!(!root.join("evil.txt").exists(), "穿越项不得逃逸 dest");
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn extract_zip_payload_rejects_non_zip() {
            let root = uniq_dir("badzip");
            let zip_path = root.join("bad.zip");
            std::fs::write(&zip_path, b"not a zip at all").unwrap();
            let dest = root.join("payload");
            assert!(matches!(
                extract_zip_payload(&zip_path, &dest),
                Err(SelfUpdateError::ExtractFailed(_))
            ));
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn verify_payload_requires_exe_and_sidecars() {
            let root = uniq_dir("verify");
            let good = root.join("good");
            std::fs::create_dir_all(good.join("bin")).unwrap();
            std::fs::write(good.join("retrovid.exe"), b"x").unwrap();
            std::fs::write(good.join("bin/ffmpeg.exe"), b"x").unwrap();
            std::fs::write(good.join("bin/ffprobe.exe"), b"x").unwrap();
            assert!(verify_payload(&good).is_ok());
            // 缺 ffprobe 也算 invalid——发布契约三件缺一不可
            std::fs::remove_file(good.join("bin/ffprobe.exe")).unwrap();
            assert_eq!(verify_payload(&good), Err(SelfUpdateError::PayloadInvalid));
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn parse_apply_args_accepts_full_shape() {
            let args: Vec<std::ffi::OsString> = [
                "--apply-update", "--pid", "1234", "--dst", r"C:\Tools\RetroVid",
                "--payload", r"C:\Tools\.retrovid-update\payload",
                "--staging", r"C:\Tools\.retrovid-update", "--log", r"C:\Temp\u.log",
            ].iter().map(std::ffi::OsString::from).collect();
            let p = parse_apply_args(&args).unwrap();
            assert_eq!(p.pid, 1234);
            assert_eq!(p.dst, PathBuf::from(r"C:\Tools\RetroVid"));
            assert_eq!(p.payload, PathBuf::from(r"C:\Tools\.retrovid-update\payload"));
            assert_eq!(p.staging, PathBuf::from(r"C:\Tools\.retrovid-update"));
            assert_eq!(p.log, PathBuf::from(r"C:\Temp\u.log"));
        }

        #[test]
        fn parse_apply_args_rejects_missing_and_unknown() {
            let miss: Vec<std::ffi::OsString> = ["--apply-update", "--pid", "1"].iter()
                .map(std::ffi::OsString::from).collect();
            assert!(parse_apply_args(&miss).is_err(), "缺 --dst 必须拒");
            let bad_pid: Vec<std::ffi::OsString> = ["--apply-update", "--pid", "abc", "--dst", "x",
                "--payload", "y", "--staging", "z"].iter().map(std::ffi::OsString::from).collect();
            assert!(parse_apply_args(&bad_pid).is_err(), "pid 非数字必须拒");
            let unknown: Vec<std::ffi::OsString> = ["--apply-update", "--bogus", "x", "--pid", "1",
                "--dst", "d", "--payload", "p", "--staging", "s"].iter().map(std::ffi::OsString::from).collect();
            assert!(parse_apply_args(&unknown).is_err(), "未知 flag 必须拒");
        }

        #[test]
        fn staging_dir_next_to_is_sibling() {
            assert_eq!(
                staging_dir_next_to(Path::new(r"C:\Tools\RetroVid-1.0.0"), "1.0.1"),
                PathBuf::from(r"C:\Tools\.retrovid-update-1.0.1")
            );
            // 相对路径无父目录→退化 temp 绝对路径——不 panic
            assert!(staging_dir_next_to(Path::new("relative-dir"), "9.9.9").is_absolute());
        }

        #[test]
        fn wait_pid_exit_returns_for_dead_pid() {
            // 已死 pid——OpenProcess 失败或句柄已 signal，必须快速 Ok
            let mut child = std::process::Command::new("cmd")
                .args(["/c", "exit", "0"]).spawn().unwrap();
            let pid = child.id();
            let _ = child.wait(); // 立即 reap——Windows 无僵尸但纪律一致
            let root = uniq_dir("waitpid");
            let log = root.join("u.log");
            let start = std::time::Instant::now();
            wait_pid_exit(pid, std::time::Duration::from_secs(10), &log).unwrap();
            assert!(start.elapsed() < std::time::Duration::from_secs(5), "死 pid 不得久等");
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn wait_pid_exit_times_out_for_live_pid() {
            // 活 pid+短超时——必须 Err 而非挂死（防 updater 变永久僵尸）。
            // 镜像名复核要求宿主名=retrovid.exe——复制 cmd.exe 改名伪装
            // （直接 spawn cmd 会被 pid-reuse 检查当成"宿主已死"提前放行）
            let root = uniq_dir("waitpid-live");
            let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            let fake_exe = root.join("retrovid.exe");
            std::fs::copy(Path::new(&sysroot).join("System32").join("cmd.exe"), &fake_exe).unwrap();
            let mut child = std::process::Command::new(&fake_exe)
                .args(["/c", "ping", "-n", "60", "127.0.0.1"]).spawn().unwrap();
            let pid = child.id();
            let log = root.join("u.log");
            let start = std::time::Instant::now();
            let err = wait_pid_exit(pid, std::time::Duration::from_millis(800), &log).unwrap_err();
            assert!(err.contains("still alive"), "超时错误语义: {err}");
            assert!(start.elapsed() < std::time::Duration::from_secs(10));
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn run_apply_update_full_swap_with_dummy_exe() {
            // 全链 updater 核心：假宿主 pid（瞬死）+真假安装目录+payload
            // launch 步会因 dummy exe 不可执行而非致命失败——交换/清理仍应完成
            let root = uniq_dir("apply");
            let parent = root.join("inst");
            let dst = parent.join("RetroVid-9.9.9-windows-x64");
            let staging = parent.join(".retrovid-update");
            let payload = staging.join("payload");
            // 旧版
            std::fs::create_dir_all(dst.join("bin")).unwrap();
            std::fs::write(dst.join("retrovid.exe"), b"OLD-EXE").unwrap();
            std::fs::write(dst.join("bin/ffmpeg.exe"), b"old-ff").unwrap();
            // staging+payload 新版
            std::fs::create_dir_all(payload.join("bin")).unwrap();
            std::fs::write(staging.join("RetroVid-9.9.9-windows-x64.zip"), b"ZIP").unwrap();
            std::fs::write(payload.join("retrovid.exe"), b"NEW-EXE").unwrap();
            std::fs::write(payload.join("bin/ffmpeg.exe"), b"new-ff").unwrap();
            // 瞬死宿主 pid
            let mut host = std::process::Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
            let pid = host.id();
            let _ = host.wait();

            let plan = ApplyUpdatePlan {
                pid,
                dst: dst.clone(),
                payload: payload.clone(),
                staging: staging.clone(),
                log: root.join("apply.log"),
            };
            run_apply_update(&plan).unwrap();

            assert_eq!(std::fs::read(dst.join("retrovid.exe")).unwrap(), b"NEW-EXE");
            assert_eq!(std::fs::read(dst.join("bin/ffmpeg.exe")).unwrap(), b"new-ff");
            assert!(!staging.exists(), "staging 应被清理");
            assert!(!parent.join("RetroVid-9.9.9-windows-x64.upd-old").exists(), "backup 应被清理");
            let log = std::fs::read_to_string(root.join("apply.log")).unwrap();
            assert!(log.contains("apply-update done"), "日志应记录完成: {log}");
            let _ = std::fs::remove_dir_all(&root);
        }

        /// payload 契约：缺 retrovid.exe 本体也必须拒（此前只锁了缺 ffprobe）
        #[test]
        fn verify_payload_rejects_missing_exe() {
            let root = uniq_dir("verify-noexe");
            let p = root.join("payload");
            std::fs::create_dir_all(p.join("bin")).unwrap();
            std::fs::write(p.join("bin/ffmpeg.exe"), b"x").unwrap();
            std::fs::write(p.join("bin/ffprobe.exe"), b"x").unwrap();
            assert_eq!(verify_payload(&p), Err(SelfUpdateError::PayloadInvalid),
                "缺 retrovid.exe 必须拒");
            // 目录整体不存在同样拒（不 panic）
            assert_eq!(verify_payload(&root.join("ghost")), Err(SelfUpdateError::PayloadInvalid));
            let _ = std::fs::remove_dir_all(&root);
        }

        /// 解压消毒面补全——enclosed_name 的 Windows 语义逐条钉死：
        /// ①显式目录项建目录 ②绝对路径前缀剥离后仍落 dest 内（contained
        ///  非 skipped——zip 9.x 有意行为）③ADS 冒号名/DOS 设备名/反斜杠
        ///  穿越返回 None 被跳过
        #[test]
        fn extract_zip_payload_sanitizes_platform_traps() {
            let root = uniq_dir("extract-traps");
            let zip_path = root.join("p.zip");
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opt = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zw.add_directory("emptydir/", opt).unwrap();
            for (name, data) in [
                ("retrovid.exe", &b"EXE"[..]),
                ("/abs_escape.txt", b"ABS"),       // 绝对路径——前缀剥离后落 dest 内
                ("C:/win_abs.txt", b"WABS"),       // 盘符前缀同上
                ("ads:file.txt", b"ADS"),          // NTFS ADS 冒号——Windows 拒
                ("CON.txt", b"DEV"),               // DOS 设备名——Windows 拒
                ("..\\win_evil.txt", b"BAD"),      // 反斜杠穿越——Utf8WindowsPath 双分隔符解析
                ("nested/deep/file.txt", b"NEST"),
            ] {
                zw.start_file(name, opt).unwrap();
                use std::io::Write as _;
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();

            let dest = root.join("payload");
            extract_zip_payload(&zip_path, &dest).unwrap();
            // 目录项真实建目录
            assert!(dest.join("emptydir").is_dir(), "显式目录项必须建目录");
            // 绝对路径被剥离为 dest 内相对名——contained 而非逃逸也非跳过
            assert_eq!(std::fs::read(dest.join("abs_escape.txt")).unwrap(), b"ABS");
            assert_eq!(std::fs::read(dest.join("win_abs.txt")).unwrap(), b"WABS");
            assert!(!Path::new("/").join("abs_escape.txt").exists()
                && !Path::new("C:/").join("abs_escape.txt").exists(), "绝对路径不得落到 dest 外");
            // ADS/设备名/反斜杠穿越全部拒收
            assert!(!dest.join("ads:file.txt").exists() && !dest.join("ads").exists(), "ADS 名必须跳过");
            assert!(!dest.join("CON.txt").exists(), "DOS 设备名必须跳过");
            assert!(!dest.join("win_evil.txt").exists() && !root.join("win_evil.txt").exists(),
                "反斜杠穿越必须跳过");
            assert_eq!(std::fs::read(dest.join("nested/deep/file.txt")).unwrap(), b"NEST");
            let _ = std::fs::remove_dir_all(&root);
        }

        /// pid 复用防御实证——活进程但镜像名非 retrovid.exe：
        /// wait_pid_exit 必须在首个复核周期（~0.5s）判"宿主已退出"放行，
        /// 而非傻等超时。直接 spawn cmd.exe（不改名）作外来进程
        #[test]
        fn wait_pid_exit_foreign_image_returns_early() {
            let root = uniq_dir("waitpid-foreign");
            let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            let mut child = std::process::Command::new(
                Path::new(&sysroot).join("System32").join("cmd.exe"))
                .args(["/c", "ping", "-n", "60", "127.0.0.1"]).spawn().unwrap();
            let pid = child.id();
            let log = root.join("u.log");
            let start = std::time::Instant::now();
            // 30s 超时——若无镜像名复核会傻等到 Err；正确实现 ~0.5s 即 Ok
            wait_pid_exit(pid, std::time::Duration::from_secs(30), &log).unwrap();
            assert!(start.elapsed() < std::time::Duration::from_secs(10),
                "外来镜像必须早退不得久等: {:?}", start.elapsed());
            let log_text = std::fs::read_to_string(&log).unwrap_or_default();
            assert!(log_text.contains("reused by foreign process"), "日志应记复用判定: {log_text}");
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&root);
        }

        /// launch 成功路径——payload exe 是真实可执行体（whoami.exe 改名
        /// 充当）：spawn 必须 Ok 且子进程自行退出（不等待——detached 语义）
        #[test]
        fn launch_new_instance_spawns_real_exe() {
            let root = uniq_dir("launch");
            let dst = root.join("RetroVid-9.9.9-windows-x64");
            std::fs::create_dir_all(&dst).unwrap();
            let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            let donor = Path::new(&sysroot).join("System32").join("whoami.exe");
            if !donor.exists() {
                // 极端精简系统缺 whoami——退 ping.exe（无参也立即退出报用法）
                std::fs::copy(Path::new(&sysroot).join("System32").join("ping.exe"),
                    dst.join(UPDATE_EXE_NAME)).unwrap();
            } else {
                std::fs::copy(&donor, dst.join(UPDATE_EXE_NAME)).unwrap();
            }
            launch_new_instance(&dst).expect("真实 exe 必须 spawn 成功");
            let _ = std::fs::remove_dir_all(&root);
        }

        /// parse_apply_args 边角补全——非 UTF-8 flag/trailing 缺值/--log 默认
        #[test]
        fn parse_apply_args_edge_cases() {
            // 非 UTF-8 flag（孤代理 UTF-16）——必须 Err 而非 panic/误解析
            #[cfg(windows)]
            {
                use std::os::windows::ffi::OsStringExt;
                let bad_flag = std::ffi::OsString::from_wide(&[0xD800u16]);
                let args: Vec<std::ffi::OsString> = [
                    bad_flag,
                    std::ffi::OsString::from("--pid"), std::ffi::OsString::from("1"),
                    std::ffi::OsString::from("--dst"), std::ffi::OsString::from("d"),
                    std::ffi::OsString::from("--payload"), std::ffi::OsString::from("p"),
                    std::ffi::OsString::from("--staging"), std::ffi::OsString::from("s"),
                ].into_iter().collect();
                let err = parse_apply_args(&args).unwrap_err();
                assert!(err.contains("non-utf8"), "非 UTF-8 flag 错误语义: {err}");
            }
            // 尾部 flag 无值——missing value 必须 Err
            let trailing: Vec<std::ffi::OsString> = [
                "--apply-update", "--pid", "1", "--dst", "d", "--payload", "p",
                "--staging", "s", "--log",
            ].iter().map(std::ffi::OsString::from).collect();
            assert!(parse_apply_args(&trailing).is_err(), "尾部缺值必须拒");
            // --log 缺省=update_log_path()——参数契约默认通道
            let no_log: Vec<std::ffi::OsString> = [
                "--apply-update", "--pid", "7", "--dst", "d", "--payload", "p", "--staging", "s",
            ].iter().map(std::ffi::OsString::from).collect();
            let p = parse_apply_args(&no_log).unwrap();
            assert_eq!(p.log, update_log_path(), "--log 缺省必须走默认日志路径");
        }

        /// update_log_path 决策矩阵——override 优先/空 override 回落/
        /// LOCALAPPDATA 拼合/temp 兜底（纯函数注入不碰 env）
        #[test]
        fn update_log_path_decision_matrix() {
            use std::ffi::OsStr;
            let ov = OsStr::new(r"D:\logs\custom.log");
            let la = OsStr::new(r"C:\Users\x\AppData\Local");
            assert_eq!(update_log_path_from(Some(ov), Some(la)), PathBuf::from(ov),
                "显式 override 必须胜出");
            assert_eq!(update_log_path_from(Some(OsStr::new("")), Some(la)),
                PathBuf::from(la).join("RetroVid").join("update-install.log"),
                "空 override 必须回落");
            assert_eq!(update_log_path_from(None, Some(la)),
                PathBuf::from(la).join("RetroVid").join("update-install.log"));
            assert_eq!(update_log_path_from(None, None),
                std::env::temp_dir().join("retrovid-update-install.log"));
        }

        /// ulog 行为锁——父目录自建+追加写+时间戳前缀
        #[test]
        fn ulog_creates_parents_and_appends() {
            let root = uniq_dir("ulog");
            let log = root.join("deep/nested/u.log");
            ulog(&log, "first message");
            ulog(&log, "second message");
            let text = std::fs::read_to_string(&log).unwrap();
            assert!(text.contains("first message") && text.contains("second message"),
                "两条都必须落盘: {text}");
            assert_eq!(text.lines().count(), 2, "追加语义不得覆盖: {text}");
            assert!(text.lines().all(|l| l.starts_with('[')), "行必须带时间戳前缀: {text}");
            let _ = std::fs::remove_dir_all(&root);
        }

        /// cleanup_dir_retry——不存在目录立即返回（不空转 6s）；
        /// 存在目录首轮即清
        #[test]
        fn cleanup_dir_retry_semantics() {
            let root = uniq_dir("cleanup");
            let log = root.join("u.log");
            let ghost = root.join("nonexistent");
            let start = std::time::Instant::now();
            cleanup_dir_retry(&ghost, &log);
            assert!(start.elapsed() < std::time::Duration::from_secs(2),
                "不存在目录必须立即返回不得空转重试");
            let real = root.join("junk");
            std::fs::create_dir_all(&real).unwrap();
            std::fs::write(real.join("x"), b"x").unwrap();
            cleanup_dir_retry(&real, &log);
            assert!(!real.exists(), "存在目录必须被清掉");
            assert!(log.exists(), "清理动作应留日志");
            let _ = std::fs::remove_dir_all(&root);
        }

        /// spawn_installer windows 分支——真实 cmd.exe /c exit 必须 Ok，
        /// 不存在程序必须 Err（不 panic）
        #[test]
        fn spawn_installer_windows_contract() {
            let root = uniq_dir("spawn-inst");
            let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            let cmd = Path::new(&sysroot).join("System32").join("cmd.exe");
            let args = vec![
                std::ffi::OsString::from("/c"),
                std::ffi::OsString::from("exit"),
                std::ffi::OsString::from("0"),
            ];
            spawn_installer(&cmd, &args).expect("cmd.exe /c exit 必须 spawn 成功");
            let ghost = root.join("ghost.exe");
            assert!(spawn_installer(&ghost, &[]).is_err(), "不存在程序必须 Err");
            let _ = std::fs::remove_dir_all(&root);
        }

        /// run_apply_update 失败路径不毁目录——宿主 pid 瞬死但 dst 不存在：
        /// swap 必败→Err 上抛，payload/staging 原样保留，日志记 FAILED
        #[test]
        fn run_apply_update_swap_failure_preserves_everything() {
            let root = uniq_dir("apply-fail");
            let staging = root.join(".retrovid-update");
            let payload = staging.join("payload");
            std::fs::create_dir_all(&payload).unwrap();
            std::fs::write(payload.join("retrovid.exe"), b"NEW").unwrap();
            let dst = root.join("ghost-install"); // 不存在——swap 必败
            let mut host = std::process::Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
            let pid = host.id();
            let _ = host.wait();
            let log = root.join("apply.log");
            let plan = ApplyUpdatePlan {
                pid,
                dst: dst.clone(),
                payload: payload.clone(),
                staging: staging.clone(),
                log: log.clone(),
            };
            let err = run_apply_update(&plan).unwrap_err();
            assert!(err.contains("move install dir aside failed") || err.contains("payload move failed"),
                "swap 失败错误语义: {err}");
            assert!(!dst.exists(), "失败不得造出半成品 dst");
            assert!(payload.exists(), "payload 不得被吞");
            assert!(staging.exists(), "staging 不得被清（所有权未移交成功）");
            let log_text = std::fs::read_to_string(&log).unwrap();
            assert!(log_text.contains("exchanging install dir failed"),
                "步骤级失败必须落日志（无控制台唯一诊断通道）: {log_text}");
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}
