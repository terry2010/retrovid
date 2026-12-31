//! 应用内自升级——发现新版→用户裁决→下载→sha256 核验→平台替换→
//! 重启 的无头核心（v1.0.4 macOS / v1.0.12 Windows 扩展）。
//!
//! 安全模型（与 updatecheck 同口径）：
//! - 资产 sha256 由 HTTPS 更新 API 供给，TLS 认证该 API 为信任根；不是独立发布签名
//! - 下载字节流式核验，不符即拒装；URL 限定为本仓 GitHub release（开发时允许回环）
//! - 替换语义=旧版 aside + 新版入位，失败回滚——绝不留无 app 态
//!
//! 平台实现：
//! - macOS：dmg 挂载→安装脚本等 pid 死透→最终路径外完整预拷贝→
//!   rename 入位→新版稳定 GUI frame 握手，失败/不健康恢复旧版（v1.0.4 起）
//! - Windows：zip 解压→复制已验 payload exe 到交换树外，以 `--apply-update`
//!   自举替换——运行中 exe 不可覆盖/删除是 Windows 文件锁语义，解法=新二进制
//!   副本兼任 updater（等宿主 pid 死透→journal 化目录交换→新版首帧确认→清场），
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
const MAX_UPDATE_BYTES: u64 = 1024 * 1024 * 1024;
#[cfg(any(windows, target_os = "macos", test))]
const MAX_UPDATE_JOURNAL_BYTES: usize = 4096;
#[cfg(any(windows, target_os = "macos", test))]
const MAX_UPDATE_MARKER_BYTES: usize = 64;
#[cfg(any(windows, target_os = "macos", test))]
const UPDATE_HEALTH_STABLE_FOR: std::time::Duration = std::time::Duration::from_secs(2);
#[cfg(any(windows, test))]
const UPDATE_HEALTH_CONFIRM_FOR: std::time::Duration = std::time::Duration::from_secs(1);
#[cfg(target_os = "windows")]
const MAX_ZIP_ENTRIES: usize = 10_000;
/// 下载全局超时兜底——连接健康但半途 stall 的 TCP 极罕见，真卡住用户
/// 有 Cancel 逃生门；此闸只防"线程泄漏到永远"（30 分钟≈50KB/s 慢速链路下限）
const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);
/// 分阶段超时（2026-12-31 全量审计根修）——ureq 默认无连接/读超时，仅设
/// global 会让停滞 TCP 在 30 分钟内无视 Cancel 并钉死下载线程；显式连接/
/// 响应头/单次读上限把停滞恢复收敛到秒级，global 仍兜底总时长
const DOWNLOAD_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const DOWNLOAD_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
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
/// 仅允许官方 GitHub 仓库的 HTTPS release URL；debug 构建唯豁免严格解析出的
/// 回环 HTTP（跨栈联调通道）。资产 hash 来自 HTTPS 更新 API——TLS 认证 API 是信任根，
/// 并非 detached signature；仓库/路径 allowlist 限制 API 响应可选择的下载源。
pub fn download_url(release_page: &str, asset_name: &str) -> Option<String> {
    if asset_name.is_empty()
        || asset_name.len() > 128
        || !asset_name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return None;
    }
    let (base, tag) = release_download_base_and_tag(release_page)?;
    Some(format!("{base}/releases/download/{tag}/{asset_name}"))
}

pub(crate) fn release_page_matches_version(release_page: &str, version: &str) -> bool {
    let Some((_, tag)) = release_download_base_and_tag(release_page) else {
        return false;
    };
    tag.strip_prefix('v').unwrap_or(&tag) == version
}

fn release_download_base_and_tag(release_page: &str) -> Option<(String, String)> {
    let uri: ureq::http::Uri = release_page.parse().ok()?;
    if uri.query().is_some() {
        return None;
    }
    let authority = uri.authority()?;
    if authority.as_str().contains('@') {
        return None;
    }
    let raw_host = uri.host()?;
    let host = raw_host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(raw_host);
    let official = uri.scheme_str() == Some("https")
        && host.eq_ignore_ascii_case("github.com")
        && authority.as_str().eq_ignore_ascii_case("github.com");
    let loopback = cfg!(debug_assertions)
        && uri.scheme_str() == Some("http")
        && matches!(host.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "::1");
    let (base, tag_prefix) = if official {
        ("https://github.com/terry2010/retrovid", "/terry2010/retrovid/releases/tag/")
    } else if loopback {
        ("", "/releases/tag/")
    } else {
        return None;
    };
    let tag = uri.path().strip_prefix(tag_prefix)?;
    if tag.is_empty()
        || !tag.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
    {
        return None;
    }
    let base = if loopback {
        format!("http://{}", authority.as_str())
    } else {
        base.to_owned()
    };
    Some((base, tag.to_owned()))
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

/// 安装脚本内容——等 pid 死透→mv aside→ditto 入位→新版稳定 GUI 握手→open 重启。
/// 脚本在 staging 之外（staging 由脚本自身尾段清除，sh 增量读语义下
/// 删自己所在目录有风险——script 独立路径+`rm -f "$0"` 自清）。
/// `open` 的成功返回不代表 app 完成启动；只有新版把首个稳定 GUI frame
/// 写进 sibling marker，备份才可删除，否则恢复旧版。
pub fn install_script(pid: u32, src_app: &Path, dst_app: &Path, mountpoint: &Path, staging: &Path) -> String {
    install_script_with_health_timeout(pid, src_app, dst_app, mountpoint, staging, 30)
}

/// 同上，健康确认窗口显式参数化。生产固定 30s；集成测试用短窗口验证失败回滚。
pub fn install_script_with_health_timeout(
    pid: u32,
    src_app: &Path,
    dst_app: &Path,
    mountpoint: &Path,
    staging: &Path,
    health_timeout_secs: u64,
) -> String {
    let timeout = health_timeout_secs.clamp(1, 600);
    let template = r#"#!/bin/sh
# RetroVid self-update installer——等宿主退出后替换 bundle 并重启。
# 失败回滚：ditto 不成或新版未报告稳定 GUI，则 backup 归位
while kill -0 __PID__ 2>/dev/null; do sleep 0.2; done
RETROVID_DST=__DST__
backup="$RETROVID_DST.upd-backup"
state="$RETROVID_DST.upd-state"
health="$RETROVID_DST.upd-health"
stable="$RETROVID_DST.upd-stable"
cleanup() {
	hdiutil detach __MNT__ -quiet 2>/dev/null || hdiutil detach __MNT__ -force -quiet 2>/dev/null
	rm -rf __STG__
	rm -f "$0"
}
restore_backup() {
	rm -rf "$RETROVID_DST" 2>/dev/null || return 1
	rm -rf "$newtree" 2>/dev/null
	if [ -e "$backup" ]; then mv "$backup" "$RETROVID_DST"; else return 0; fi
}
backup_complete() {
	[ -d "$backup" ] && [ -f "$backup/Contents/Info.plist" ] && [ -d "$backup/Contents/MacOS" ]
}
# 中断恢复先于本轮替换：backup 可能是唯一完整旧版，绝不能开局删掉。
# 但 backup 路径也可能只是同名垃圾/中断后不可证完整的残骸——macOS rename
# 本身原子，完整 backup 一定有 bundle 最小结构；结构不符时 fail closed 保现场，
# 绝不为"恢复"它而删掉当前仍完好的 dst。
# journal 进一步区分 dst+backup 同在的两种相反真相：healthy/stable=上一轮
# 已成功只剩清理残留（必须提交，不能把新版降级）；无此证据=未验证副本
# （必须恢复 backup）。rolling-back 显式使迟到的 stable 失效，关闭
# "超时开始回滚的同一瞬间新版写出 stable"的竞态。
partial="$RETROVID_DST.upd-partial"
newtree="$RETROVID_DST.upd-new"
txn_phase=""
txn_token=""
txn_bad=0
if [ -f "$state" ]; then
	while IFS=' ' read -r ph tok extra; do
		case "$ph" in prepared|installed|healthy|rolling-back) ;; *) txn_bad=1 ;; esac
		case "$tok" in ""|*[!0-9a-fA-F-]*) txn_bad=1 ;; esac
		[ "${#tok}" -le 64 ] || txn_bad=1
		[ -z "${extra:-}" ] || txn_bad=1
		if [ -z "$txn_token" ]; then txn_token="$tok"; elif [ "$txn_token" != "$tok" ]; then txn_bad=1; fi
		case "$txn_phase:$ph" in
			:prepared|prepared:installed|installed:healthy|prepared:rolling-back|installed:rolling-back) ;;
			*) txn_bad=1 ;;
		esac
		txn_phase="$ph"
	done < "$state"
	[ -n "$txn_phase" ] || txn_bad=1
	[ "$txn_bad" -eq 0 ] || { cleanup; exit 1; }
fi
txn_committed=0
if [ "$txn_phase" = "healthy" ]; then txn_committed=1; fi
if [ -f "$stable" ] && { [ "$txn_phase" = "installed" ] || [ "$txn_phase" = "healthy" ]; }; then
	[ "$(cat "$stable" 2>/dev/null)" = "$txn_token" ] && txn_committed=1
fi
if [ "$txn_committed" -eq 1 ]; then
	# 上一轮新版已经证明自己健康：backup/partial/newtree 全是成功后的
	# 清理残留。提交它，绝不允许把 dst 里的健康新版降级回 backup 旧版。
	rm -rf "$backup" "$partial" "$newtree" 2>/dev/null || { cleanup; exit 1; }
	rm -f "$health" "$stable" "$state" || { cleanup; exit 1; }
else
	if [ -e "$backup" ]; then
		backup_complete || { cleanup; exit 1; }
		if [ -e "$RETROVID_DST" ]; then
			[ ! -e "$partial" ] || { cleanup; exit 1; }
			mv "$RETROVID_DST" "$partial" || { cleanup; exit 1; }
			mv "$backup" "$RETROVID_DST" || { cleanup; exit 1; }
			rm -rf "$partial" 2>/dev/null
		else
			mv "$backup" "$RETROVID_DST" || { cleanup; exit 1; }
		fi
	elif [ -n "$txn_phase" ] && [ "$txn_phase" != "rolling-back" ]; then
		# 未提交事务却没有 backup 可恢复：状态不可证，fail closed 保现场。
		{ cleanup; exit 1; }
	elif [ -n "$txn_phase" ] && [ ! -e "$RETROVID_DST" ]; then
		# rolling-back 之后 backup 与 dst 同时不存在=恢复失败的不可证现场。
		{ cleanup; exit 1; }
	fi
	# 未提交事务恢复完成后旧证据即失效；若本轮在交换前失败，不得让正常
	# app 因残骸 journal 误报健康事务。恢复失败会在上方提前 exit，证据保留。
	if [ -f "$state" ]; then rm -f "$health" "$stable" "$state" || { cleanup; exit 1; }; fi
fi
# 长耗时拷贝先在最终路径外完成：ditto 失败/中断时旧版安装树完全未被触碰；
# 交换窗口只剩两次 rename。`.upd-new` 是可再生中间产物，开场清残留是安全的
rm -rf "$newtree" 2>/dev/null || { cleanup; exit 1; }
if ! ditto __SRC__ "$newtree"; then
	rm -rf "$newtree" 2>/dev/null
	cleanup
	exit 1
fi
xattr -cr "$newtree" 2>/dev/null
# mv aside 失败必须中止——否则新版入位会撞上现存 dst。journal 只在 aside
# 成功后创建：交换尚未开始时不得留下会让正常 app 永久误报健康事务的残骸
if [ -e "$RETROVID_DST" ]; then mv "$RETROVID_DST" "$backup" || { rm -rf "$newtree" 2>/dev/null; cleanup; exit 1; }; fi
token="$(printf '%x-%x' $$ "$(date +%s)")"
rm -f "$health" "$stable" || { restore_backup; cleanup; exit 1; }
printf 'prepared %s\n' "$token" >"$state" || { restore_backup; cleanup; exit 1; }
rc=1
clear_txn=0
if mv "$newtree" "$RETROVID_DST"; then
	printf 'installed %s\n' "$token" >>"$state" || { restore_backup; cleanup; exit 1; }
	open -n "$RETROVID_DST" --args --update-health-token "$token" 2>/dev/null
	healthy=0
	elapsed=0
	limit=$(( __TIMEOUT__ * 5 ))
	while [ "$elapsed" -lt "$limit" ]; do
		if [ -f "$stable" ] && [ "$(cat "$stable" 2>/dev/null)" = "$token" ]; then healthy=1; break; fi
		sleep 0.2
		elapsed=$((elapsed + 1))
	done
	if [ "$healthy" -eq 1 ]; then
		printf 'healthy %s\n' "$token" >>"$state"
		# backup 删除失败时保留 healthy journal：下轮恢复凭它提交而不是降级。
		if rm -rf "$backup"; then clear_txn=1; fi
		rc=0
	else
		# 先记录回滚意图再动目录：迟到 stable 不得在下轮被误读成提交证据。
		# 再杀超时实例：rolling-back 落盘后 journal 交叉检查已锁死它的上报，
		# 但不杀则新版作为幽灵进程继续运行——用户看到"新版在跑"而安装已回滚，
		# 且它持有的句柄/窗口状态全部失真。token 是 open 传入的唯一 argv，
		# pkill 全命令行精确匹配不会误伤（本机实证：异 token 同类进程存活）
		if printf 'rolling-back %s\n' "$token" >>"$state"; then
			pkill -f -- "--update-health-token $token" 2>/dev/null
			restore_backup && clear_txn=1
		fi
	fi
else
	if printf 'rolling-back %s\n' "$token" >>"$state" && restore_backup; then clear_txn=1; fi
fi
if [ "$clear_txn" -eq 1 ]; then rm -f "$state" "$health" "$stable"; fi
cleanup
exit "$rc"

"#;
    template
        .replace("__PID__", &pid.to_string())
        .replace("__DST__", &sh_quote(&dst_app.to_string_lossy()))
        .replace("__MNT__", &sh_quote(&mountpoint.to_string_lossy()))
        .replace("__STG__", &sh_quote(&staging.to_string_lossy()))
        .replace("__SRC__", &sh_quote(&src_app.to_string_lossy()))
        .replace("__TIMEOUT__", &timeout.to_string())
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

    // —— staging：Caches/retrovid-update/<latest>/——每次开工全清重来。
    // 未完成下载放在独立 partial 缓存目录（.part）以便中断后 HTTP Range 续传；
    // 只有验证通过的完整文件才搬进 staging，失败/取消时 staging 仍由 guard 自清。
    let staging = staging_dir(&info.latest);
    prepare_staging_dir(&staging)?;
    let dmg_path = staging.join(&asset_name);
    let mut guard = StagingGuard { dir: staging.clone(), mount: None, armed: true };
    let partial_path = partial_asset_path(&info.latest, &asset_name)?;
    download_streaming(&url, &partial_path, cancel, tx)?;
    let _ = tx.send(SelfUpdateEvent::Preparing);

    // —— sha256 核验：一字节不符即拒装；坏残片删除避免反复失败 ——
    let actual = sha256_file(&partial_path).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    if !actual.eq_ignore_ascii_case(&expected_hash) {
        let _ = std::fs::remove_dir_all(partial_dir(&info.latest));
        return Err(SelfUpdateError::HashMismatch);
    }
    move_or_copy(&partial_path, &dmg_path).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    let _ = std::fs::remove_dir_all(partial_dir(&info.latest));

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
    if !src_app.join("Contents/MacOS").is_dir()
        || !src_app.join("Contents/Info.plist").is_file()
        || !src_app.join("Contents/MacOS/retrovid").is_file()
    {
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

    // —— 退出前预检安装目录父级可写：目录替换本质是父目录中的 rename。
    // 只测安装目录自身会漏掉"目录内容可写但父目录不可 rename"的形态，
    // 进了替换阶段失败用户无反馈 ——
    let parent = target.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| SelfUpdateError::TargetNotWritable(format!("{}: install directory has no parent", target.display())))?;
    probe_writable_dir(parent)?;

    // —— staging=安装目录同级 .retrovid-update-<latest>——同卷保证
    // rename 交换无跨卷 EXDEV 面（便携软件装 D:/U 盘是现实场景）；
    // 版本号入名防并行互踩，开工全清自愈崩溃残留 ———
    let staging = staging_dir_next_to(&target, &info.latest);
    prepare_staging_dir(&staging)?;
    let zip_path = staging.join(&asset_name);
    let guard = StagingGuard { dir: staging.clone(), mount: None, armed: true };
    let partial_path = partial_asset_path(&info.latest, &asset_name)?;
    download_streaming(&url, &partial_path, cancel, tx)?;
    let _ = tx.send(SelfUpdateEvent::Preparing);

    // —— sha256 核验：一字节不符即拒装；坏残片删除避免反复失败 ——
    let actual = sha256_file(&partial_path).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    if !actual.eq_ignore_ascii_case(&expected_hash) {
        let _ = std::fs::remove_dir_all(partial_dir(&info.latest));
        return Err(SelfUpdateError::HashMismatch);
    }
    move_or_copy(&partial_path, &zip_path).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    let _ = std::fs::remove_dir_all(partial_dir(&info.latest));

    // —— 解压+payload 契约验证（全在退出前——失败还能在 UI 报错）——
    let payload = staging.join("payload");
    extract_zip_payload(&zip_path, &payload)?;
    verify_payload(&payload)?;

    // —— 取消终审：核验/解压窗口用户关窗取消不得落空 ——
    if cancel.load(Ordering::Relaxed) {
        return Err(SelfUpdateError::Cancelled);
    }

    // —— updater=已验 payload 二进制的独立副本。绝不能直接从 payload 启动：
    // payload 在交换阶段会被 rename，Windows 对运行中镜像所在目录的重命名
    // 与句柄/工作目录状态存在平台依赖；把 updater 放到交换树外，事务边界才确定。
    // 副本位于 %TEMP%\retrovid-updater，启动清扫可按年龄回收失败残留 ——
    let exe = prepare_updater_helper(&payload)?;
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

/// zip 内 exe 文件名——发布契约（package_windows.sh 固定名）。
/// test 构建也可用：事务恢复测试在 mac/linux 验证 Windows 安装树契约
#[cfg(any(target_os = "windows", test))]
const UPDATE_EXE_NAME: &str = "retrovid.exe";

/// 与 payload 分离的 updater 副本文件名——进程运行期间不允许随 payload 一起被移动
#[cfg(any(target_os = "windows", test))]
const UPDATER_HELPER_EXE_NAME: &str = "retrovid-updater.exe";

/// 目录写权限预检——probe 文件真写真删。调用方选择目标父目录或安装目录，
/// 此处只封装"写后即删"的原语，避免平台路径分叉复制同一错误处理
#[cfg(target_os = "windows")]
fn probe_writable_dir(dir: &Path) -> Result<(), SelfUpdateError> {
    let probe = dir.join(format!(".retrovid-wtest-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            Ok(())
        }
        Err(e) => Err(SelfUpdateError::TargetNotWritable(format!("{}: {e}", dir.display()))),
    }
}

/// 把已核验的 updater 复制到交换树外。固定目录每次重建：失败中断留下的
/// 旧副本不得复用；目录被残留 updater 锁定时 fail closed（下次再试），
/// 不能绕过锁定继续制造第二个替换进程。
#[cfg(target_os = "windows")]
fn prepare_updater_helper(payload: &Path) -> Result<PathBuf, SelfUpdateError> {
    prepare_updater_helper_at(payload, &std::env::temp_dir().join("retrovid-updater"))
}

#[cfg(any(target_os = "windows", test))]
fn prepare_updater_helper_at(payload: &Path, dir: &Path) -> Result<PathBuf, SelfUpdateError> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(SelfUpdateError::Download(format!(
                "cannot clear updater helper directory {}: {e}",
                dir.display()
            )));
        }
    }
    std::fs::create_dir_all(&dir).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    let helper = dir.join(UPDATER_HELPER_EXE_NAME);
    std::fs::copy(payload.join(UPDATE_EXE_NAME), &helper).map_err(|e| {
        let _ = std::fs::remove_dir_all(&dir);
        SelfUpdateError::Download(format!("copy updater helper failed: {e}"))
    })?;
    Ok(helper)
}

/// Windows 安装树最小契约——legacy 无日志恢复只敢在结构完整时提交，
/// 结构不完整的一律回滚/保留现场。与 payload 契约同形
#[cfg(any(target_os = "windows", test))]
fn install_tree_complete(root: &Path) -> bool {
    root.join(UPDATE_EXE_NAME).is_file()
        && root.join("bin").join("ffmpeg.exe").is_file()
        && root.join("bin").join("ffprobe.exe").is_file()
}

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
    let path = update_log_path_from(
        std::env::var_os("RETROVID_UPDATE_LOG").as_deref(),
        std::env::var_os("LOCALAPPDATA").as_deref(),
    );
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| std::env::temp_dir())
            .join(path)
    }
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
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(SelfUpdateError::ExtractFailed(format!(
            "zip contains more than {MAX_ZIP_ENTRIES} entries"
        )));
    }
    // 仅允许解压到全新目录，避免失败清理/重复调用后把旧文件混入新 payload。
    std::fs::create_dir(dest).map_err(|e| SelfUpdateError::ExtractFailed(e.to_string()))?;
    let mut expanded = 0u64;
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
        let declared_size = entry.size();
        let next_expanded = checked_limited_sum(expanded, declared_size, MAX_UPDATE_BYTES)
            .ok_or_else(|| SelfUpdateError::ExtractFailed(format!(
                "expanded payload exceeds {MAX_UPDATE_BYTES} byte limit"
            )))?;
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| SelfUpdateError::ExtractFailed(e.to_string()))?;
        }
        let mut w = std::fs::File::create(&out).map_err(|e| SelfUpdateError::ExtractFailed(e.to_string()))?;
        let mut bounded_entry = entry.take(declared_size.saturating_add(1));
        let copied = std::io::copy(&mut bounded_entry, &mut w)
            .map_err(|e| SelfUpdateError::ExtractFailed(e.to_string()))?;
        if copied != declared_size {
            return Err(SelfUpdateError::ExtractFailed(format!(
                "zip entry size mismatch: declared={declared_size} extracted={copied}"
            )));
        }
        expanded = next_expanded;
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

/// 下载失败/取消时 staging 自清——未完成字节在独立 partial 目录保留供 HTTP Range
/// 续传；staging 里只允许出现完整且经验证的文件。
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

/// 续传缓存目录——与 staging 分离，流中断/取消时保留 `.part`。
fn partial_dir(latest: &str) -> PathBuf {
    caches_root().join("retrovid-update-partial").join(latest)
}

fn partial_asset_path(latest: &str, asset_name: &str) -> Result<PathBuf, SelfUpdateError> {
    let dir = partial_dir(latest);
    std::fs::create_dir_all(&dir).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    Ok(dir.join(asset_name))
}

fn move_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    if dst.exists() {
        let _ = std::fs::remove_file(dst);
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            std::fs::copy(src, dst)?;
            let _ = std::fs::remove_file(src);
            Ok(())
        }
    }
}

fn parse_content_range(value: &str) -> Option<(u64, u64)> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, _end) = range.split_once('-')?;
    let start = start.trim().parse::<u64>().ok()?;
    let total = total.trim();
    let total = if total == "*" { 0 } else { total.parse::<u64>().ok()? };
    Some((start, total))
}

/// 流式下载+进度上报+取消响应——ureq rustls，跟随 github→CDN 重定向。
/// 支持 HTTP Range 断点续传：已有 `<dest>.part` 时发送 `Range: bytes=N-`，
/// 收到 206 校验 Content-Range 起点后追加；200 则重置从头写；416 视为可能已完整
/// 交由调用方 sha256 核验。网络/写入中断或取消保留非空 `.part`。
fn download_streaming(
    url: &str,
    dest: &Path,
    cancel: &Arc<AtomicBool>,
    tx: &Sender<SelfUpdateEvent>,
) -> Result<(), SelfUpdateError> {
    download_streaming_with_timeouts(
        url,
        dest,
        cancel,
        tx,
        DOWNLOAD_TIMEOUT,
        DOWNLOAD_CONNECT_TIMEOUT,
        DOWNLOAD_IO_TIMEOUT,
    )
}

fn download_streaming_with_timeouts(
    url: &str,
    dest: &Path,
    cancel: &Arc<AtomicBool>,
    tx: &Sender<SelfUpdateEvent>,
    total_timeout: std::time::Duration,
    connect_timeout: std::time::Duration,
    io_timeout: std::time::Duration,
) -> Result<(), SelfUpdateError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(SelfUpdateError::Cancelled);
    }
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(total_timeout))
            .timeout_connect(Some(connect_timeout))
            .timeout_recv_response(Some(io_timeout))
            .timeout_per_read(Some(io_timeout))
            .build(),
    );
    let mut part_os = dest.as_os_str().to_os_string();
    part_os.push(".part");
    let part = PathBuf::from(part_os);
    let existing = match std::fs::metadata(&part) {
        Ok(m) if m.is_file() => m.len(),
        _ => 0,
    };
    if existing > MAX_UPDATE_BYTES {
        let _ = std::fs::remove_file(&part);
        return Err(SelfUpdateError::Download(format!(
            "partial update asset exceeds {MAX_UPDATE_BYTES} byte limit"
        )));
    }
    let mut req = agent
        .get(url)
        .header("user-agent", &format!("retrovid/{}", env!("CARGO_PKG_VERSION")));
    if existing > 0 {
        req = req.header("range", format!("bytes={existing}-"));
    }
    let mut resp = req.call().map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    let status = resp.status().as_u16();
    let (append, mut downloaded, total) = if status == 416 && existing > 0 {
        // 服务端认为范围不可满足：残片可能已完整，交由调用方 sha256 核验。
        move_or_copy(&part, dest).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
        let _ = tx.send(SelfUpdateEvent::Progress { downloaded: existing, total: existing });
        return Ok(());
    } else if status == 206 && existing > 0 {
        let cr = resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let (start, cr_total) = parse_content_range(cr)
            .ok_or_else(|| SelfUpdateError::Download("invalid Content-Range".into()))?;
        if start != existing {
            let _ = std::fs::remove_file(&part);
            return Err(SelfUpdateError::Download("range mismatch".into()));
        }
        let clen = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let total = if cr_total > 0 {
            cr_total
        } else if clen > 0 {
            existing.saturating_add(clen)
        } else {
            0
        };
        (true, existing, total)
    } else if status == 200 {
        let total = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        (false, 0, total)
    } else {
        return Err(SelfUpdateError::Download(format!("HTTP {status}")));
    };
    if total > MAX_UPDATE_BYTES {
        let _ = std::fs::remove_file(&part);
        return Err(SelfUpdateError::Download(format!(
            "update asset exceeds {MAX_UPDATE_BYTES} byte limit"
        )));
    }
    let mut file = if append {
        std::fs::OpenOptions::new().create(true).append(true).open(&part)
    } else {
        std::fs::File::create(&part)
    }
    .map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    let mut reader = resp.body_mut().as_reader();
    let mut buf = [0u8; CHUNK];
    let mut last_report: u64 = u64::MAX; // 首 chunk 必报——0/total 态立刻可见
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            if downloaded == 0 {
                let _ = std::fs::remove_file(&part);
            }
            return Err(SelfUpdateError::Cancelled);
        }
        let n = reader.read(&mut buf).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
        if n == 0 {
            break;
        }
        let Some(next) = checked_limited_sum(downloaded, n as u64, MAX_UPDATE_BYTES) else {
            drop(file);
            let _ = std::fs::remove_file(&part);
            return Err(SelfUpdateError::Download(format!(
                "update asset exceeds {MAX_UPDATE_BYTES} byte limit"
            )));
        };
        file.write_all(&buf[..n]).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
        downloaded = next;
        if last_report == u64::MAX || downloaded - last_report >= PROGRESS_STRIDE {
            last_report = downloaded;
            let _ = tx.send(SelfUpdateEvent::Progress { downloaded, total });
        }
    }
    // 尾报——total 缺失/短读时 UI 仍能收敛到终态
    let _ = tx.send(SelfUpdateEvent::Progress { downloaded, total });
    drop(file);
    move_or_copy(&part, dest).map_err(|e| SelfUpdateError::Download(e.to_string()))?;
    Ok(())
}

fn checked_limited_sum(total: u64, added: u64, limit: u64) -> Option<u64> {
    total.checked_add(added).filter(|sum| *sum <= limit)
}

/// 升级暂存根——~/Library/Caches/retrovid-update（Caches 语义：系统可回收，重启幸存）
pub fn staging_dir(latest: &str) -> PathBuf {
    caches_root().join("retrovid-update").join(latest)
}

/// 创建干净 staging：只有 NotFound 可忽略；其他清理错误必须 fail closed。
fn prepare_staging_dir(staging: &Path) -> Result<(), SelfUpdateError> {
    match std::fs::remove_dir_all(staging) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(SelfUpdateError::Download(format!(
                "cannot clear stale update staging {}: {e}",
                staging.display()
            )));
        }
    }
    std::fs::create_dir_all(staging).map_err(|e| SelfUpdateError::Download(e.to_string()))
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
        if args.first().and_then(|a| a.to_str()) == Some("--apply-update") {
            cmd.current_dir(updater_working_dir(args)?);
        }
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

/// Updater 的工作目录必须在安装目录和 staging 之外。
/// Windows 不允许重命名某进程当前工作目录所在树；staging 与安装目录同级，
/// 因而 staging 的父目录可安全地贯穿整个交换过程。
#[cfg(any(windows, test))]
fn updater_working_dir(args: &[std::ffi::OsString]) -> std::io::Result<PathBuf> {
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "missing or invalid --staging path for updater working directory",
        )
    };
    let arg_path = |name: &str| {
        args.windows(2)
            .find(|pair| pair[0].to_str() == Some(name))
            .map(|pair| PathBuf::from(&pair[1]))
    };
    let dst = arg_path("--dst").ok_or_else(invalid)?;
    let dst_parent = dst.parent().filter(|p| p.is_absolute()).ok_or_else(invalid)?;
    let staging = arg_path("--staging").ok_or_else(invalid)?;
    let staging_parent = staging
        .parent()
        .filter(|p| p.is_absolute())
        .ok_or_else(invalid)?;
    if dst_parent != staging_parent {
        return Err(invalid());
    }
    Ok(dst_parent.to_path_buf())
}

#[cfg(any(windows, test))]
fn open_process_error_means_exited(error: u32) -> bool {
    error == 87 // ERROR_INVALID_PARAMETER: PID 不存在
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

#[cfg(any(windows, test))]
fn validate_apply_paths(dst: &Path, payload: &Path, staging: &Path) -> Result<(), String> {
    let is_clean_absolute = |p: &Path| {
        p.is_absolute()
            && !p.components().any(|c| matches!(c, std::path::Component::ParentDir))
    };
    if !is_clean_absolute(dst) || !is_clean_absolute(payload) || !is_clean_absolute(staging) {
        return Err("dst, payload, and staging must be absolute paths without parent traversal".into());
    }
    if payload != staging.join("payload") {
        return Err("payload must be the staging/payload directory".into());
    }
    if dst.parent() != staging.parent() {
        return Err("dst and staging must be sibling directories".into());
    }
    let staging_name = staging.file_name().and_then(|n| n.to_str())
        .ok_or("staging name must be valid UTF-8")?;
    let version = staging_name.strip_prefix(".retrovid-update-")
        .ok_or("staging directory name must begin .retrovid-update-")?;
    if version.is_empty()
        || version.len() > 32
        || !version.chars().next().is_some_and(|c| c.is_ascii_digit())
        || !version.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
    {
        return Err("staging directory contains an invalid update version".into());
    }
    Ok(())
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdatePhase {
    Prepared,
    Installed,
    Healthy,
    RollingBack,
}

#[cfg(any(windows, target_os = "macos", test))]
struct UpdateTxnPaths {
    #[cfg(any(windows, test))]
    backup: PathBuf,
    #[cfg(any(windows, test))]
    failed: PathBuf,
    journal: PathBuf,
    health: PathBuf,
    stable: PathBuf,
}

fn path_with_suffix(path: &Path, suffix: &str) -> Result<PathBuf, String> {
    let parent = path.parent().ok_or("install path has no parent directory")?;
    let name = path.file_name().ok_or("install path has no file name")?;
    let mut name = name.to_os_string();
    name.push(suffix);
    Ok(parent.join(name))
}

#[cfg(any(windows, target_os = "macos", test))]
fn update_txn_paths(dst: &Path) -> Result<UpdateTxnPaths, String> {
    Ok(UpdateTxnPaths {
        #[cfg(any(windows, test))]
        backup: path_with_suffix(dst, ".upd-old")?,
        #[cfg(any(windows, test))]
        failed: path_with_suffix(dst, ".upd-failed")?,
        journal: path_with_suffix(dst, ".upd-state")?,
        health: path_with_suffix(dst, ".upd-health")?,
        stable: path_with_suffix(dst, ".upd-stable")?,
    })
}

#[cfg(any(windows, test))]
fn update_token() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:08x}-{nanos:032x}", std::process::id())
}

#[cfg(any(windows, test))]
fn write_journal_line(path: &Path, line: &str, create: bool) -> Result<(), String> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).append(!create);
    if create {
        options.create_new(true);
    }
    let mut file = options.open(path).map_err(|e| format!("open update journal failed: {e}"))?;
    writeln!(file, "{line}").map_err(|e| format!("write update journal failed: {e}"))?;
    file.sync_all().map_err(|e| format!("flush update journal failed: {e}"))
}

#[cfg(any(windows, test))]
fn begin_update_journal(dst: &Path) -> Result<(UpdateTxnPaths, String), String> {
    let paths = update_txn_paths(dst)?;
    if paths.backup.exists() || paths.failed.exists()
        || paths.journal.exists() || paths.health.exists() || paths.stable.exists()
    {
        return Err("unrecovered update transaction files remain".into());
    }
    let token = update_token();
    if let Err(e) = write_journal_line(&paths.journal, &format!("prepared {token}"), true) {
        let _ = std::fs::remove_file(&paths.journal);
        return Err(e);
    }
    Ok((paths, token))
}

#[cfg(any(windows, test))]
fn journal_phase_name(phase: UpdatePhase) -> &'static str {
    match phase {
        UpdatePhase::Prepared => "prepared",
        UpdatePhase::Installed => "installed",
        UpdatePhase::Healthy => "healthy",
        UpdatePhase::RollingBack => "rolling-back",
    }
}

#[cfg(any(windows, test))]
fn append_update_phase(
    paths: &UpdateTxnPaths,
    previous: UpdatePhase,
    phase: UpdatePhase,
    token: &str,
) -> Result<(), String> {
    let next = matches!(
        (previous, phase),
        (UpdatePhase::Prepared, UpdatePhase::Installed)
            | (UpdatePhase::Installed, UpdatePhase::Healthy)
            | (UpdatePhase::Prepared, UpdatePhase::RollingBack)
            | (UpdatePhase::Installed, UpdatePhase::RollingBack)
    );
    if !next {
        return Err("invalid update journal phase transition".into());
    }
    write_journal_line(
        &paths.journal,
        &format!("{} {token}", journal_phase_name(phase)),
        false,
    )
}

#[cfg(any(windows, test))]
fn read_update_journal(path: &Path) -> Result<(UpdatePhase, String), String> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| format!("open update journal failed: {e}"))?;
    let mut content = String::new();
    std::io::Read::take(&mut file, (MAX_UPDATE_JOURNAL_BYTES + 1) as u64)
        .read_to_string(&mut content)
        .map_err(|e| format!("read update journal failed: {e}"))?;
    if content.len() > MAX_UPDATE_JOURNAL_BYTES {
        return Err("update journal exceeds size limit".into());
    }
    let complete_end = content.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let mut state: Option<(UpdatePhase, String)> = None;
    for line in content[..complete_end].lines() {
        let (name, token) = line.split_once(' ')
            .ok_or_else(|| "malformed update journal record".to_string())?;
        if token.is_empty() || token.len() > 64
            || !token.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        {
            return Err("invalid update journal token".into());
        }
        let phase = match name {
            "prepared" => UpdatePhase::Prepared,
            "installed" => UpdatePhase::Installed,
            "healthy" => UpdatePhase::Healthy,
            "rolling-back" => UpdatePhase::RollingBack,
            _ => return Err("unknown update journal phase".into()),
        };
        if let Some((previous, previous_token)) = &state {
            if previous_token != token {
                return Err("update journal token changed".into());
            }
            let valid = matches!(
                (*previous, phase),
                (UpdatePhase::Prepared, UpdatePhase::Installed)
                    | (UpdatePhase::Installed, UpdatePhase::Healthy)
                    | (UpdatePhase::Prepared, UpdatePhase::RollingBack)
                    | (UpdatePhase::Installed, UpdatePhase::RollingBack)
            );
            if !valid {
                return Err("invalid update journal phase sequence".into());
            }
        } else if phase != UpdatePhase::Prepared {
            return Err("update journal does not begin in prepared phase".into());
        }
        state = Some((phase, token.to_owned()));
    }
    state.ok_or_else(|| "update journal has no complete record".into())
}

#[cfg(any(windows, test))]
fn remove_file_if_exists(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove {} failed: {e}", path.display())),
    }
}

#[cfg(any(windows, target_os = "macos", test))]
fn read_update_marker(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut marker = String::new();
    std::io::Read::take(&mut file, (MAX_UPDATE_MARKER_BYTES + 1) as u64)
        .read_to_string(&mut marker)?;
    if marker.len() > MAX_UPDATE_MARKER_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "update marker exceeds size limit",
        ));
    }
    Ok(marker)
}

#[cfg(any(windows, test))]
fn remove_dir_if_exists(path: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove {} failed: {e}", path.display())),
    }
}

#[cfg(any(windows, test))]
fn recover_update_transaction(dst: &Path) -> Result<bool, String> {
    let paths = update_txn_paths(dst)?;
    if !paths.journal.exists() {
        if paths.failed.exists() {
            return Err("orphaned failed-install directory requires manual recovery".into());
        }
        match (dst.exists(), paths.backup.exists()) {
            (false, true) => {
                move_dir_retry(&paths.backup, dst)
                    .map_err(|e| format!("restore legacy install backup failed: {e}"))?;
            }
            (true, true) => {
                // legacy v1.0.12-1.0.17 没有事务日志。Windows 同卷 rename 对
                // 非空目录是原子元数据操作：若 dst 是完整安装树，说明新树已经
                // 整体入位，backup 只是成功后的清理残留；若 dst 结构不完整，
                // 它可能是中断/损坏安装，backup 才是唯一可信旧版，必须恢复。
                if install_tree_complete(dst) {
                    remove_dir_if_exists(&paths.backup)?;
                } else {
                    if paths.failed.exists() || !install_tree_complete(&paths.backup) {
                        return Err("ambiguous legacy update state; preserving all files".into());
                    }
                    move_dir_retry(dst, &paths.failed)
                        .map_err(|e| format!("isolate incomplete legacy install failed: {e}"))?;
                    move_dir_retry(&paths.backup, dst)
                        .map_err(|e| format!("restore legacy install backup failed: {e}"))?;
                    remove_dir_if_exists(&paths.failed)?;
                }
            }
            (false, false) => return Err("install and recovery backup are both missing".into()),
            (true, false) => {}
        }
        remove_file_if_exists(&paths.health)?;
        remove_file_if_exists(&paths.stable)?;
        return Ok(false);
    }

    let (phase, token) = read_update_journal(&paths.journal)?;
    match read_update_marker(&paths.health) {
        Ok(found) if found == token => {}
        Ok(_) => return Err("update health marker token mismatch".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("read update health marker failed: {e}")),
    };
    let stable = match read_update_marker(&paths.stable) {
        Ok(found) if found == token => true,
        Ok(_) => return Err("stable health marker token mismatch".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(format!("read stable health marker failed: {e}")),
    };
    let committed = phase == UpdatePhase::Healthy
        || (phase != UpdatePhase::RollingBack && stable);
    if committed {
        if !dst.exists() {
            return Err("healthy update has no installed destination".into());
        }
        remove_dir_if_exists(&paths.backup)?;
        remove_dir_if_exists(&paths.failed)?;
    } else {
        if phase == UpdatePhase::Prepared && !paths.backup.exists()
            && !paths.failed.exists() && dst.exists()
        {
            remove_file_if_exists(&paths.health)?;
            remove_file_if_exists(&paths.stable)?;
            remove_file_if_exists(&paths.journal)?;
            return Ok(true);
        }
        if phase != UpdatePhase::RollingBack {
            append_update_phase(&paths, phase, UpdatePhase::RollingBack, &token)?;
        }
        let has_dst = dst.exists();
        let has_backup = paths.backup.exists();
        let has_failed = paths.failed.exists();
        match (has_dst, has_backup, has_failed) {
            (true, true, false) => {
                move_dir_retry(dst, &paths.failed)
                    .map_err(|e| format!("isolate unverified install failed: {e}"))?;
                move_dir_retry(&paths.backup, dst)
                    .map_err(|e| format!("restore old install failed: {e}"))?;
                remove_dir_if_exists(&paths.failed)?;
            }
            (false, true, true) => {
                move_dir_retry(&paths.backup, dst)
                    .map_err(|e| format!("finish restoring old install failed: {e}"))?;
                remove_dir_if_exists(&paths.failed)?;
            }
            (true, false, true) => remove_dir_if_exists(&paths.failed)?,
            (false, true, false) => {
                move_dir_retry(&paths.backup, dst)
                    .map_err(|e| format!("restore old install failed: {e}"))?;
            }
            (true, false, false) if phase == UpdatePhase::RollingBack => {}
            _ => return Err("ambiguous interrupted update state; preserving all files".into()),
        }
    }
    remove_file_if_exists(&paths.health)?;
    remove_file_if_exists(&paths.stable)?;
    remove_file_if_exists(&paths.journal)?;
    Ok(true)
}

/// 解析 `--apply-update --pid N --dst P --payload P --staging P [--log P]`。
/// flag 为 ASCII 字面量比较；值保留 OsString（路径可非 UTF-8）
#[cfg(target_os = "windows")]
pub fn parse_apply_args(args: &[std::ffi::OsString]) -> Result<ApplyUpdatePlan, String> {
    match args.first() {
        Some(a) if a.to_str() == Some("--apply-update") => {}
        Some(a) if a.to_str().is_none() => return Err("non-utf8 flag at arg 0".into()),
        _ => return Err("--apply-update must be the first argument".into()),
    }
    let mut pid = None;
    let mut dst = None;
    let mut payload = None;
    let mut staging = None;
    let mut log = None;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].to_str().ok_or_else(|| format!("non-utf8 flag at arg {i}"))?;
        if flag == "--apply-update" && i == 0 {
            i += 1;
            continue;
        }
        let val = args.get(i + 1).ok_or_else(|| format!("missing value for {flag}"))?;
        match flag {
            "--pid" => {
                if pid.is_some() {
                    return Err("duplicate --pid".into());
                }
                pid = Some(val.to_str().and_then(|s| s.parse::<u32>().ok())
                    .ok_or_else(|| "--pid not a u32".to_string())?);
            }
            "--dst" => {
                if dst.replace(PathBuf::from(val)).is_some() {
                    return Err("duplicate --dst".into());
                }
            }
            "--payload" => {
                if payload.replace(PathBuf::from(val)).is_some() {
                    return Err("duplicate --payload".into());
                }
            }
            "--staging" => {
                if staging.replace(PathBuf::from(val)).is_some() {
                    return Err("duplicate --staging".into());
                }
            }
            "--log" => {
                if log.replace(PathBuf::from(val)).is_some() {
                    return Err("duplicate --log".into());
                }
            }
            other => return Err(format!("unknown arg {other}")),
        }
        i += 2;
    }
    let plan = ApplyUpdatePlan {
        pid: pid.ok_or("--pid required")?,
        dst: dst.ok_or("--dst required")?,
        payload: payload.ok_or("--payload required")?,
        staging: staging.ok_or("--staging required")?,
        log: log.unwrap_or_else(update_log_path),
    };
    if plan.pid == 0 {
        return Err("--pid must be nonzero".into());
    }
    if !plan.log.is_absolute() {
        return Err("--log must be an absolute path".into());
    }
    validate_apply_paths(&plan.dst, &plan.payload, &plan.staging)?;
    Ok(plan)
}

/// updater 核心流程——等宿主退出→recover/记录事务→目录交换→首帧健康确认→提交。
/// 失败先终止未验证新版，再按 journal 回滚；只有确认新版 UI 已运行才清旧版备份。
/// windows-only（2026-12-16 审计修复——曾漏门控：绑定 wait_pid_exit/ulog/
/// launch_new_instance 全 win-only 依赖，mac/linux 编译断裂 13 错）。
/// 每步失败落步骤级日志——本日志是无控制台 updater 的唯一诊断通道，
/// 裸 `?` 上抛会让日志停在步骤名后无错误原文（审计补记）
#[cfg(target_os = "windows")]
pub fn run_apply_update(plan: &ApplyUpdatePlan) -> Result<(), String> {
    if plan.pid == 0 {
        return Err("host pid 0 is invalid".into());
    }
    if !plan.log.is_absolute() {
        return Err("update log path must be absolute".into());
    }
    validate_apply_paths(&plan.dst, &plan.payload, &plan.staging)?;
    verify_payload(&plan.payload)
        .map_err(|e| format!("update payload is invalid: {e:?}"))?;
    ulog(&plan.log, "apply-update start");
    ulog(&plan.log, &format!("waiting for host pid {} to exit", plan.pid));
    // 超时 10min 兜底——宿主卡死不阻塞升级判定太久；超时=放弃（交换未开始）
    if let Err(e) = wait_pid_exit(plan.pid, std::time::Duration::from_secs(600), &plan.log) {
        ulog(&plan.log, &format!("wait host exit failed: {e}"));
        return Err(e);
    }
    match recover_update_transaction(&plan.dst) {
        Ok(true) => ulog(&plan.log, "recovered previous install transaction"),
        Ok(false) => {}
        Err(e) => {
            ulog(&plan.log, &format!("previous install recovery failed: {e}"));
            return Err(e);
        }
    }
    let (txn, token) = begin_update_journal(&plan.dst)?;
    ulog(&plan.log, "host exited — exchanging install dir");
    let _backup = match swap_install_dirs(&plan.dst, &plan.payload) {
        Ok(b) => b,
        Err(e) => {
            ulog(&plan.log, &format!("exchanging install dir failed: {e}"));
            if let Err(recovery) = recover_update_transaction(&plan.dst) {
                return Err(format!("{e}; transaction recovery failed: {recovery}"));
            }
            return Err(e);
        }
    };
    if let Err(e) = append_update_phase(&txn, UpdatePhase::Prepared, UpdatePhase::Installed, &token) {
        let recovery = recover_update_transaction(&plan.dst);
        return Err(match recovery {
            Ok(_) => format!("journal update failed; prior install restored: {e}"),
            Err(re) => format!("journal update failed: {e}; recovery failed: {re}"),
        });
    }
    ulog(&plan.log, &format!("swap done — launching {}", plan.dst.join(UPDATE_EXE_NAME).display()));
    let health_path = txn.health.clone();
    let stable_path = txn.stable.clone();
    let mut child = match launch_new_instance(&plan.dst, &health_path, &stable_path, &token) {
        Ok(child) => child,
        Err(e) => {
            ulog(&plan.log, &format!("launch failed: {e}"));
            let recovery = recover_update_transaction(&plan.dst);
            // 回滚后 staging 是无用残骸——与 health-failure 路径同款清理
            // （曾遗漏：同失败类两路径清理行为不一致，Windows 实测抓获）。
            // best-effort+落日志；下次升级开场还会再清，不会因残留破坏重试
            cleanup_dir_retry(&plan.staging, &plan.log);
            return Err(match recovery {
                Ok(_) => {
                    ulog(&plan.log, "old install restored after launch failure");
                    format!("new version launch failed; old version restored: {e}")
                }
                Err(re) => format!("new version launch failed: {e}; recovery failed: {re}"),
            });
        }
    };
    ulog(&plan.log, &format!("new instance spawned pid={}", child.id()));
    let health = if cfg!(test) {
        ulog(&plan.log, "unit-test mode: GUI health handshake bypassed");
        Ok(())
    } else {
        wait_for_update_health(
            &mut child,
            &health_path,
            &stable_path,
            &token,
            std::time::Duration::from_secs(30),
        )
    };
    if let Err(e) = health {
        ulog(&plan.log, &format!("new instance health check failed: {e}"));
        if let Err(stop_error) = stop_child(&mut child) {
            return Err(format!(
                "new instance health check failed: {e}; cannot stop unverified process: {stop_error}; preserving backup"
            ));
        }
        if let Err(journal_error) = append_update_phase(
            &txn,
            UpdatePhase::Installed,
            UpdatePhase::RollingBack,
            &token,
        ) {
            return Err(format!(
                "new instance health check failed: {e}; cannot persist rollback intent: {journal_error}; preserving backup"
            ));
        }
        let recovery = recover_update_transaction(&plan.dst);
        cleanup_dir_retry(&plan.staging, &plan.log);
        return Err(match recovery {
            Ok(_) => {
                ulog(&plan.log, "old install restored after health-check failure");
                format!("new instance did not become healthy; old version restored: {e}")
            }
            Err(re) => format!("new instance health check failed: {e}; recovery failed: {re}"),
        });
    }
    if cfg!(test) {
        ulog(&plan.log, "new instance process created");
    } else {
    ulog(&plan.log, "new instance reached first UI frame and remained alive");
    }
    if let Err(e) = append_update_phase(&txn, UpdatePhase::Installed, UpdatePhase::Healthy, &token) {
        ulog(&plan.log, &format!("could not persist healthy phase: {e}"));
    }
    recover_update_transaction(&plan.dst)
        .map_err(|e| format!("new version is healthy but transaction cleanup failed: {e}"))?;
    ulog(&plan.log, "new instance launched and verified healthy");
    // 清理下载压缩包；旧版备份由事务提交阶段在健康确认后清理。
    cleanup_dir_retry(&plan.staging, &plan.log);
    ulog(&plan.log, "apply-update done");
    Ok(())
}

/// 目录交换：dst→`<name>.upd-old` aside，payload→dst 入位。
/// payload 移动失败自动回滚 backup→dst——绝不留无 app 态。
/// 成功返回 backup 路径（旧版残骸，调用方负责清理）。
/// staging 与 dst 同级设计保证同卷——rename 直达无 EXDEV 面
pub fn swap_install_dirs(dst: &Path, payload: &Path) -> Result<PathBuf, String> {
    let backup = path_with_suffix(dst, ".upd-old")?;
    // 上次若在 dst→backup 后崩溃，backup 是唯一旧版。先恢复它，绝不先删。
    if !dst.exists() && backup.exists() {
        move_dir_retry(&backup, dst)
            .map_err(|e| format!("restore interrupted install backup failed: {e}"))?;
    }
    // dst 与 backup 同时存在时无法仅凭目录名判定哪份可信；必须由事务日志恢复，
    // 此处绝不删除任一份。
    if backup.exists() {
        return Err("install backup already exists; recover transaction before swapping".into());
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
fn launch_new_instance(
    dst: &Path,
    health: &Path,
    stable: &Path,
    token: &str,
) -> std::io::Result<std::process::Child> {
    use crate::procx::HideConsole;
    use std::process::Stdio;
    std::process::Command::new(dst.join(UPDATE_EXE_NAME))
        .current_dir(dst)
        .env("RETROVID_UPDATE_HEALTH_FILE", health)
        .env("RETROVID_UPDATE_STABLE_FILE", stable)
        .env("RETROVID_UPDATE_HEALTH_TOKEN", token)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .hide_console()
        .spawn()
}

#[cfg(any(windows, test))]
fn wait_for_update_health(
    child: &mut std::process::Child,
    ready_marker: &Path,
    stable_marker: &Path,
    token: &str,
    timeout: std::time::Duration,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + timeout;
    let mut ready_seen = false;
    let mut stable_seen_at = None;
    loop {
        match read_update_marker(ready_marker) {
            Ok(found) if found == token => ready_seen = true,
            Ok(_) => return Err("health marker token mismatch".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("read ready marker failed: {e}")),
        }
        if ready_seen {
            match read_update_marker(stable_marker) {
                Ok(found) if found == token => {
                    stable_seen_at.get_or_insert_with(std::time::Instant::now);
                }
                Ok(_) => return Err("stable health marker token mismatch".into()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("read stable marker failed: {e}")),
            }
        }
        if let Some(status) = child.try_wait().map_err(|e| format!("check new process failed: {e}"))? {
            let reason = if stable_seen_at.is_some() {
                "new process exited during post-health confirmation"
            } else if ready_seen {
                "new process exited before stable health signal"
            } else {
                "new process exited before health signal"
            };
            return Err(format!("{reason}: {status}"));
        }
        if stable_seen_at.is_some_and(|since: std::time::Instant| since.elapsed() >= UPDATE_HEALTH_CONFIRM_FOR) {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            let reason = if stable_seen_at.is_some() {
                "new process did not survive post-health confirmation"
            } else if ready_seen {
                "new process did not reach stable UI health"
            } else {
                "new process did not reach first UI frame"
            };
            return Err(format!("{reason} within {}s", timeout.as_secs()));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(any(windows, test))]
fn stop_child(child: &mut std::process::Child) -> Result<(), String> {
    match child.try_wait().map_err(|e| format!("check child before stop failed: {e}"))? {
        Some(_) => Ok(()),
        None => {
            child.kill().map_err(|e| format!("terminate unverified child failed: {e}"))?;
            child.wait().map_err(|e| format!("wait for terminated child failed: {e}"))?;
            Ok(())
        }
    }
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
    if pid == 0 {
        return Err("host pid 0 is invalid".to_string());
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            let error = windows_sys::Win32::Foundation::GetLastError();
            // ERROR_INVALID_PARAMETER(87)=PID 不存在；访问拒绝等其它错误
            // 不能证明宿主已退出，必须 fail closed，避免过早交换正在使用的目录。
            return if open_process_error_means_exited(error) {
                Ok(())
            } else {
                Err(format!("OpenProcess failed for host pid {pid} (Win32 error {error})"))
            };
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

/// macOS 安装脚本 journal 的 token 读取——prepared/installed/healthy 必须
/// 顺序追加（rolling-back 是终止证据而不是可上报状态，按未知阶段拒绝）。
/// app 只需证明"本次事务"而非完整 Windows 恢复状态机。读取仍 bounded，
/// token 字符集与 Windows journal 完全同口径，拒绝半截行/乱序/混 token 文件
#[cfg(any(target_os = "macos", test))]
fn read_update_shell_token(path: &Path) -> Result<String, String> {
    let mut file = std::fs::File::open(path)
        .map_err(|e| format!("open update journal failed: {e}"))?;
    let mut content = String::new();
    std::io::Read::take(&mut file, (MAX_UPDATE_JOURNAL_BYTES + 1) as u64)
        .read_to_string(&mut content)
        .map_err(|e| format!("read update journal failed: {e}"))?;
    if content.len() > MAX_UPDATE_JOURNAL_BYTES {
        return Err("update journal exceeds size limit".into());
    }
    let complete_end = content.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let mut token: Option<String> = None;
    let mut last_rank = 0;
    for line in content[..complete_end].lines() {
        let (phase, found) = line.split_once(' ')
            .ok_or_else(|| "malformed update journal record".to_string())?;
        let rank = match phase {
            "prepared" => 1,
            "installed" => 2,
            "healthy" => 3,
            _ => return Err("unknown update journal phase".into()),
        };
        if rank <= last_rank {
            return Err("invalid update journal phase sequence".into());
        }
        last_rank = rank;
        if !valid_update_health_token(found) {
            return Err("invalid update journal token".into());
        }
        if let Some(previous) = &token && previous != found {
            return Err("update journal token changed".into());
        }
        token = Some(found.to_owned());
    }
    token.ok_or_else(|| "update journal has no complete record".into())
}

/// 更新健康 token 的公共形状——shell `%x-%x` 与 Windows pid-nanos 都是其真子集。
/// 该 token 只用于证明"updater 亲自启动的这个进程"，不是密钥；仍严格限字符
/// 防止 journal/marker 解析面吃到任意字节。
#[cfg(any(windows, target_os = "macos", test))]
fn valid_update_health_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 64
        && token.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// macOS `open --args` 传入的健康 token。必须精确出现一次且带值；
/// 重复/缺值/字符非法都 fail closed（宁可误判无健康事务也不接受混淆证据）。
#[cfg(any(target_os = "macos", test))]
fn parse_update_health_token_args(args: &[std::ffi::OsString]) -> Option<String> {
    let mut token: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i].to_str() == Some("--update-health-token") {
            if token.is_some() {
                return None;
            }
            let value = args.get(i + 1)?.to_str()?;
            if !valid_update_health_token(value) {
                return None;
            }
            token = Some(value.to_string());
            i += 2;
        } else {
            i += 1;
        }
    }
    token
}

#[cfg(any(windows, target_os = "macos", test))]
fn write_update_marker(path: &Path, token: &str) -> std::io::Result<()> {
    match read_update_marker(path) {
        Ok(found) if found == token => return Ok(()),
        Ok(_) => return Err(std::io::Error::other("marker already exists with a different token")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let temp = path_with_suffix(path, &format!(".tmp-{}", std::process::id()))
        .map_err(std::io::Error::other)?;
    let mut temp_created = false;
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        temp_created = true;
        file.write_all(token.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() && temp_created {
        let _ = std::fs::remove_file(temp);
    }
    match result {
        Ok(()) => Ok(()),
        Err(_e) if read_update_marker(path).is_ok_and(|found| found == token) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Shared marker writer: publish readiness once and stable health after 2s of UI frames.
/// 返回值=是否仍需要后续 UI frame 完成健康证据。stable 一旦落盘即 false——
/// 安装器/脚本可能随即提交清场，app 不应因残骸 journal 永久保活重绘。
#[cfg(any(target_os = "windows", target_os = "macos"))]
fn report_health_marker_pair(ready: &Path, stable: &Path, token: &str) -> bool {
    static WARNED: AtomicBool = AtomicBool::new(false);
    static READY_AT: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    if let Err(e) = write_update_marker(ready, token) {
        if !WARNED.swap(true, Ordering::AcqRel) {
            tracing::warn!("cannot report first-frame readiness: {e}");
        }
        return true;
    }
    if read_update_marker(stable).is_ok_and(|found| found == token) {
        return false;
    }
    let ready_at = READY_AT.get_or_init(std::time::Instant::now);
    if ready_at.elapsed() < UPDATE_HEALTH_STABLE_FOR {
        return true;
    }
    if let Err(e) = write_update_marker(stable, token) {
        if !WARNED.swap(true, Ordering::AcqRel) {
            tracing::warn!("cannot report stable update health: {e}");
        }
    }
    true
}

/// Called on GUI frames in the updated Windows instance. The token must come
/// from updater-supplied env: 同安装目录里可能还有第二个旧实例在跑，若允许
/// 任何进程仅凭 journal 自证，旧实例会为未验证的新安装伪造"健康"证据。
#[cfg(target_os = "windows")]
pub(crate) fn report_update_health() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let Some(install_dir) = exe.parent() else { return false };
    let Ok(paths) = update_txn_paths(install_dir) else { return false };
    if !paths.journal.exists() {
        return false;
    }
    let Ok((phase, journal_token)) = read_update_journal(&paths.journal) else { return false };
    if !matches!(phase, UpdatePhase::Prepared | UpdatePhase::Installed) {
        return false;
    }
    let supplied_marker = std::env::var_os("RETROVID_UPDATE_HEALTH_FILE").map(PathBuf::from);
    let supplied_stable = std::env::var_os("RETROVID_UPDATE_STABLE_FILE").map(PathBuf::from);
    let supplied_token = std::env::var("RETROVID_UPDATE_HEALTH_TOKEN").ok();
    let (Some(ready), Some(stable), Some(token)) = (supplied_marker, supplied_stable, supplied_token) else {
        return false;
    };
    if !valid_update_health_token(&token) || token != journal_token {
        return false;
    }
    report_health_marker_pair(&ready, &stable, &token)
}

/// Called on GUI frames in the updated macOS app. `open` 不能可靠传 env/pid，
/// 但 `--args` 会向新进程传 argv（本机 fake-bundle 实证）。token 必须来自
/// updater 本次启动命令行，并再与 journal 交叉一致——否则同安装目录里仍在
/// 运行的旧实例会仅凭 journal 替新版伪造健康证据。
#[cfg(target_os = "macos")]
pub(crate) fn report_update_health() -> bool {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let Some(supplied_token) = parse_update_health_token_args(&args) else { return false };
    let Ok(exe) = std::env::current_exe() else { return false };
    let Some(bundle) = derive_app_bundle(&exe) else { return false };
    let Ok(paths) = update_txn_paths(&bundle) else { return false };
    if !paths.journal.exists() {
        return false;
    }
    let Ok(token) = read_update_shell_token(&paths.journal) else { return false };
    if supplied_token != token {
        return false;
    }
    report_health_marker_pair(&paths.health, &paths.stable, &token)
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
        assert!(download_url("https://github.com/other/retrovid/releases/tag/v1", "a.dmg").is_none());
        assert!(download_url("https://github.com/terry2010/retrovid-mirror/releases/tag/v1", "a.dmg").is_none());
        assert!(download_url("https://github.com.evil.example/terry2010/retrovid/releases/tag/v1", "a.dmg").is_none());
        assert!(download_url("https://user@github.com/terry2010/retrovid/releases/tag/v1", "a.dmg").is_none());
        assert!(download_url("https://github.com/terry2010/retrovid/releases/tag/v1?next=evil", "a.dmg").is_none());
        assert!(download_url("https://github.com/terry2010/retrovid/releases/tag/v1/extra", "a.dmg").is_none());
        assert!(download_url("http://github.com/terry2010/retrovid/releases/tag/v1", "a.dmg").is_none());
        assert!(download_url("https://github.com/x/releases/", "a.dmg").is_none()); // 无 /tag/ 拒
        // 回环豁免仅为 debug 联调；release 必须拒绝来自 API 的本机明文下载源。
        let loopback_allowed = cfg!(debug_assertions);
        assert_eq!(
            download_url("http://127.0.0.1:8080/releases/tag/v9", "a.dmg").is_some(),
            loopback_allowed
        );
        assert_eq!(
            download_url("http://localhost:8080/releases/tag/v9", "a.dmg").is_some(),
            loopback_allowed
        );
        assert_eq!(
            download_url("http://[::1]:8080/releases/tag/v9", "a.dmg").is_some(),
            loopback_allowed
        );
        assert!(download_url("http://localhost:80@evil.example/releases/tag/v9", "a.dmg").is_none());
        assert!(download_url("http://localhost.evil.example/releases/tag/v9", "a.dmg").is_none());
        assert!(download_url("http://127.0.0.1.evil.example/releases/tag/v9", "a.dmg").is_none());
        assert!(download_url("https://github.com/terry2010/retrovid/releases/tag/v1", "../evil.zip").is_none());
        assert!(download_url("http://evil.example.com/releases/tag/v9", "a.dmg").is_none());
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

    /// 停滞上游必须在分阶段超时内失败而非钉死 30 分钟（2026-12-31 全量审计根修）
    #[test]
    fn download_streaming_times_out_on_stalled_server() {
        use std::io::Read as _;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        });
        let dir = std::env::temp_dir().join(format!("retrovid-dl-timeout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("asset.dmg");
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, _rx) = std::sync::mpsc::channel();
        let t0 = std::time::Instant::now();
        let r = download_streaming_with_timeouts(
            &format!("http://127.0.0.1:{port}/asset.dmg"),
            &dest,
            &cancel,
            &tx,
            std::time::Duration::from_millis(800),
            std::time::Duration::from_millis(200),
            std::time::Duration::from_millis(200),
        );
        assert!(r.is_err(), "停滞响应必须超时失败");
        assert!(t0.elapsed() < std::time::Duration::from_secs(2), "超时窗内返回: {:?}", t0.elapsed());
        // 已取消标志在进入网络前即短路
        cancel.store(true, Ordering::Relaxed);
        let r2 = download_streaming_with_timeouts(
            &format!("http://127.0.0.1:{port}/asset.dmg"),
            &dest,
            &cancel,
            &tx,
            std::time::Duration::from_secs(5),
            std::time::Duration::from_secs(1),
            std::time::Duration::from_secs(1),
        );
        assert_eq!(r2, Err(SelfUpdateError::Cancelled));
        let _ = h.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn content_range_parse_and_limits() {
        assert_eq!(parse_content_range("bytes 100-199/200"), Some((100, 200)));
        assert_eq!(parse_content_range("bytes 0-0/*"), Some((0, 0)));
        assert_eq!(parse_content_range("items 0-1/2"), None);
        assert_eq!(parse_content_range("bytes 0-1/x"), None);
    }

    #[test]
    fn prepare_staging_dir_removes_old_contents() {
        let root = std::env::temp_dir().join(format!("rv-prepare-staging-{}", std::process::id()));
        let staging = root.join("stage");
        let stale = staging.join("old-payload/leftover.dll");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        std::fs::write(&stale, b"stale").unwrap();
        prepare_staging_dir(&staging).unwrap();
        assert!(staging.is_dir());
        assert!(!stale.exists(), "新 staging 不得保留旧内容");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_staging_dir_fails_when_existing_path_cannot_be_cleared() {
        let path = std::env::temp_dir().join(format!("rv-staging-file-{}", std::process::id()));
        std::fs::write(&path, b"not a directory").unwrap();
        assert!(matches!(
            prepare_staging_dir(&path),
            Err(SelfUpdateError::Download(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"not a directory");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bounded_size_accounting_rejects_limit_and_integer_overflow() {
        assert_eq!(checked_limited_sum(10, 5, 15), Some(15));
        assert_eq!(checked_limited_sum(10, 6, 15), None);
        assert_eq!(checked_limited_sum(u64::MAX, 1, u64::MAX), None);
    }

    #[test]
    fn apply_path_contract_requires_clean_siblings() {
        let root = std::env::temp_dir().join("retrovid-apply-path-contract");
        let dst = root.join("RetroVid");
        let staging = root.join(".retrovid-update-1.0.3");
        let payload = staging.join("payload");
        assert!(validate_apply_paths(&dst, &payload, &staging).is_ok());
        assert!(validate_apply_paths(Path::new("relative/RetroVid"), &payload, &staging).is_err());
        assert!(validate_apply_paths(&root.join("other/RetroVid"), &payload, &staging).is_err());

        let traversal = root.join(".retrovid-update-1.0.3/../outside");
        assert!(validate_apply_paths(&dst, &traversal.join("payload"), &traversal).is_err());
        let bad_version = root.join(".retrovid-update-rc1");
        assert!(validate_apply_paths(&dst, &bad_version.join("payload"), &bad_version).is_err());
    }

    #[test]
    fn update_journal_rolls_back_unhealthy_installed_tree() {
        let root = uniq_dir_xplat("txn-rollback");
        let dst = root.join("RetroVid");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("version"), b"old").unwrap();
        let (paths, token) = begin_update_journal(&dst).unwrap();
        std::fs::rename(&dst, &paths.backup).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("version"), b"new").unwrap();
        append_update_phase(&paths, UpdatePhase::Prepared, UpdatePhase::Installed, &token).unwrap();

        assert!(recover_update_transaction(&dst).unwrap());
        assert_eq!(std::fs::read(dst.join("version")).unwrap(), b"old");
        assert!(!paths.backup.exists());
        assert!(!paths.failed.exists());
        assert!(!paths.journal.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn update_journal_prepared_before_swap_keeps_original_install() {
        let root = uniq_dir_xplat("txn-prepared");
        let dst = root.join("RetroVid");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("version"), b"old").unwrap();
        let (paths, _) = begin_update_journal(&dst).unwrap();

        assert!(recover_update_transaction(&dst).unwrap());
        assert_eq!(std::fs::read(dst.join("version")).unwrap(), b"old");
        assert!(!paths.backup.exists());
        assert!(!paths.journal.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn update_journal_finishes_interrupted_rollback() {
        let root = uniq_dir_xplat("txn-rollback-resume");
        let dst = root.join("RetroVid");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("version"), b"old").unwrap();
        let (paths, token) = begin_update_journal(&dst).unwrap();
        std::fs::rename(&dst, &paths.backup).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("version"), b"new").unwrap();
        append_update_phase(&paths, UpdatePhase::Prepared, UpdatePhase::Installed, &token).unwrap();
        append_update_phase(&paths, UpdatePhase::Installed, UpdatePhase::RollingBack, &token).unwrap();
        std::fs::rename(&dst, &paths.failed).unwrap();

        assert!(recover_update_transaction(&dst).unwrap());
        assert_eq!(std::fs::read(dst.join("version")).unwrap(), b"old");
        assert!(!paths.failed.exists());
        assert!(!paths.journal.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn recover_without_journal_restores_missing_legacy_install() {
        let root = uniq_dir_xplat("txn-legacy-missing");
        let dst = root.join("RetroVid");
        let backup = root.join("RetroVid.upd-old");
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(backup.join("version"), b"old").unwrap();

        assert!(!recover_update_transaction(&dst).unwrap());
        assert_eq!(std::fs::read(dst.join("version")).unwrap(), b"old");
        assert!(!backup.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    fn write_windows_install_tree(root: &Path, marker: &[u8]) {
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join(UPDATE_EXE_NAME), marker).unwrap();
        std::fs::write(root.join("bin/ffmpeg.exe"), b"ff").unwrap();
        std::fs::write(root.join("bin/ffprobe.exe"), b"fp").unwrap();
    }

    #[test]
    fn legacy_both_trees_commits_complete_installed_tree() {
        let root = uniq_dir_xplat("txn-legacy-both-complete");
        let dst = root.join("RetroVid");
        let backup = root.join("RetroVid.upd-old");
        write_windows_install_tree(&dst, b"new");
        write_windows_install_tree(&backup, b"old");

        assert!(!recover_update_transaction(&dst).unwrap());
        assert_eq!(std::fs::read(dst.join(UPDATE_EXE_NAME)).unwrap(), b"new");
        assert!(!backup.exists(), "完整 dst 证明 atomic rename 已入位，backup 只是清理残留");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_both_trees_rolls_back_incomplete_installed_tree() {
        let root = uniq_dir_xplat("txn-legacy-both-incomplete");
        let dst = root.join("RetroVid");
        let backup = root.join("RetroVid.upd-old");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join(UPDATE_EXE_NAME), b"partial-new").unwrap();
        write_windows_install_tree(&backup, b"old");

        assert!(!recover_update_transaction(&dst).unwrap());
        assert_eq!(std::fs::read(dst.join(UPDATE_EXE_NAME)).unwrap(), b"old");
        assert!(!backup.exists());
        assert!(!root.join("RetroVid.upd-failed").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_incomplete_backup_is_preserved_as_ambiguous() {
        let root = uniq_dir_xplat("txn-legacy-backup-incomplete");
        let dst = root.join("RetroVid");
        let backup = root.join("RetroVid.upd-old");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join(UPDATE_EXE_NAME), b"partial-new").unwrap();
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(backup.join(UPDATE_EXE_NAME), b"partial-old").unwrap();

        assert!(recover_update_transaction(&dst).is_err());
        assert!(dst.join(UPDATE_EXE_NAME).exists());
        assert!(backup.join(UPDATE_EXE_NAME).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn updater_helper_is_copied_outside_payload_and_rebuilt() {
        let root = uniq_dir_xplat("updater-helper");
        let payload = root.join("payload");
        std::fs::create_dir_all(&payload).unwrap();
        std::fs::write(payload.join(UPDATE_EXE_NAME), b"NEW-UPDATER").unwrap();
        let helper_dir = root.join("helper");
        std::fs::create_dir_all(&helper_dir).unwrap();
        std::fs::write(helper_dir.join("stale"), b"old").unwrap();

        let helper = prepare_updater_helper_at(&payload, &helper_dir).unwrap();
        assert_eq!(std::fs::read(&helper).unwrap(), b"NEW-UPDATER");
        assert!(!helper_dir.join("stale").exists(), "旧 helper 目录必须重建");
        assert!(helper.ends_with(UPDATER_HELPER_EXE_NAME));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn update_journal_commits_only_with_stable_health_evidence() {
        let root = uniq_dir_xplat("txn-healthy");
        let dst = root.join("RetroVid");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("version"), b"old").unwrap();
        let (paths, token) = begin_update_journal(&dst).unwrap();
        std::fs::rename(&dst, &paths.backup).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("version"), b"new").unwrap();
        append_update_phase(&paths, UpdatePhase::Prepared, UpdatePhase::Installed, &token).unwrap();
        std::fs::write(&paths.health, &token).unwrap();
        std::fs::write(&paths.stable, &token).unwrap();

        assert!(recover_update_transaction(&dst).unwrap());
        assert_eq!(std::fs::read(dst.join("version")).unwrap(), b"new");
        assert!(!paths.backup.exists());
        assert!(!paths.health.exists());
        assert!(!paths.stable.exists());
        assert!(!paths.journal.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ready_marker_alone_does_not_commit_update() {
        let root = uniq_dir_xplat("txn-ready-only");
        let dst = root.join("RetroVid");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("version"), b"old").unwrap();
        let (paths, token) = begin_update_journal(&dst).unwrap();
        std::fs::rename(&dst, &paths.backup).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("version"), b"new").unwrap();
        append_update_phase(&paths, UpdatePhase::Prepared, UpdatePhase::Installed, &token).unwrap();
        std::fs::write(&paths.health, &token).unwrap();

        assert!(recover_update_transaction(&dst).unwrap());
        assert_eq!(std::fs::read(dst.join("version")).unwrap(), b"old");
        assert!(!paths.backup.exists());
        assert!(!paths.journal.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn update_journal_healthy_phase_is_recoverable_without_marker() {
        let root = uniq_dir_xplat("txn-healthy-phase");
        let dst = root.join("RetroVid");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("version"), b"old").unwrap();
        let (paths, token) = begin_update_journal(&dst).unwrap();
        std::fs::rename(&dst, &paths.backup).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("version"), b"new").unwrap();
        append_update_phase(&paths, UpdatePhase::Prepared, UpdatePhase::Installed, &token).unwrap();
        append_update_phase(&paths, UpdatePhase::Installed, UpdatePhase::Healthy, &token).unwrap();

        assert!(recover_update_transaction(&dst).unwrap());
        assert_eq!(std::fs::read(dst.join("version")).unwrap(), b"new");
        assert!(!paths.backup.exists());
        assert!(!paths.journal.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_update_journal_preserves_both_install_trees() {
        let root = uniq_dir_xplat("txn-corrupt");
        let dst = root.join("RetroVid");
        let backup = root.join("RetroVid.upd-old");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("version"), b"new").unwrap();
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(backup.join("version"), b"old").unwrap();
        std::fs::write(root.join("RetroVid.upd-state"), b"unparseable\n").unwrap();

        assert!(recover_update_transaction(&dst).is_err());
        assert_eq!(std::fs::read(dst.join("version")).unwrap(), b"new");
        assert_eq!(std::fs::read(backup.join("version")).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn update_marker_is_idempotent_but_never_overwritten() {
        let root = uniq_dir_xplat("txn-marker");
        let marker = root.join("health");
        write_update_marker(&marker, "token-a").unwrap();
        write_update_marker(&marker, "token-a").unwrap();
        assert!(write_update_marker(&marker, "token-b").is_err());
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "token-a");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn health_marker_pair_full_lifecycle() {
        // report_health_marker_pair 全相覆盖（v1.2.2 战役）——ready 写入→
        // 稳定窗口内保活 true→窗口后 stable 落盘→token 匹配即 false 终态
        let root = uniq_dir_xplat("health-pair");
        let ready = root.join("h-ready");
        let stable = root.join("h-stable");
        // 首调：ready 落盘+稳定窗口内=true（续帧请求）
        assert!(report_health_marker_pair(&ready, &stable, "tok-pair"));
        assert_eq!(std::fs::read_to_string(&ready).unwrap(), "tok-pair");
        assert!(!stable.exists(), "窗口内 stable 不得提前落盘");
        // 稳定窗口（2s）后：stable 落盘仍 true（本帧写入动作）
        std::thread::sleep(std::time::Duration::from_millis(2200));
        assert!(report_health_marker_pair(&ready, &stable, "tok-pair"));
        assert_eq!(std::fs::read_to_string(&stable).unwrap(), "tok-pair");
        // 再调：stable 已匹配 token=false 终态（停止保活重绘）
        assert!(!report_health_marker_pair(&ready, &stable, "tok-pair"));
        // 写失败相：不存在父级的深层路径+不可创建场景覆盖 warn 分支
        let bad = Path::new("/proc/1/never-writable-rv").join("x");
        assert!(report_health_marker_pair(&bad, &stable, "tok-pair"), "写失败仍 true 保活");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn update_health_token_arg_parser_accepts_single_valid_token() {
        let args = |items: &[&str]| items.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        assert_eq!(
            parse_update_health_token_args(&args(&["retrovid", "--update-health-token", "a1b2-ff09"])),
            Some("a1b2-ff09".into())
        );
        assert_eq!(
            parse_update_health_token_args(&args(&["retrovid", "--other", "x", "--update-health-token", "00-aa", "--tail"])),
            Some("00-aa".into())
        );
        assert_eq!(parse_update_health_token_args(&args(&["retrovid"])), None);
        assert_eq!(parse_update_health_token_args(&args(&["retrovid", "--update-health-token"])), None);
        assert_eq!(parse_update_health_token_args(&args(&[
            "retrovid", "--update-health-token", "aa", "--update-health-token", "aa",
        ])), None, "重复 token 必须拒绝混淆证据");
        assert_eq!(parse_update_health_token_args(&args(&["retrovid", "--update-health-token", "../bad"])), None);
    }

    #[test]
    fn shell_update_token_reader_accepts_complete_transaction_and_rejects_conflicts() {
        let root = uniq_dir_xplat("shell-token");
        let journal = root.join("RetroVid.app.upd-state");
        std::fs::write(&journal, "prepared a1b2-ff09\ninstalled a1b2-ff09\n").unwrap();
        assert_eq!(read_update_shell_token(&journal).unwrap(), "a1b2-ff09");

        // 半截尾行不得让读取失败：追加写崩溃时仍可使用上一完整事务 token
        std::fs::write(&journal, "prepared a1b2-ff09\ninstalled a1b2").unwrap();
        assert_eq!(read_update_shell_token(&journal).unwrap(), "a1b2-ff09");

        std::fs::write(&journal, "prepared a1b2-ff09\ninstalled dead-beef\n").unwrap();
        assert!(read_update_shell_token(&journal).unwrap_err().contains("token changed"));
        std::fs::write(&journal, "installed a1b2-ff09\nprepared a1b2-ff09\n").unwrap();
        assert!(read_update_shell_token(&journal).unwrap_err().contains("phase sequence"));
        std::fs::write(&journal, "rolling-back a1b2-ff09\n").unwrap();
        assert!(read_update_shell_token(&journal).unwrap_err().contains("unknown update journal phase"));
        std::fs::write(&journal, "prepared ../bad\n").unwrap();
        assert!(read_update_shell_token(&journal).unwrap_err().contains("invalid update journal token"));
        std::fs::write(&journal, "prepared a1b2-ff09").unwrap();
        assert!(read_update_shell_token(&journal).is_err(), "无完整行不得当作有效事务");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn update_transaction_metadata_reads_are_bounded() {
        let root = uniq_dir_xplat("txn-bounds");
        let journal = root.join("journal");
        let marker = root.join("marker");
        std::fs::write(&journal, vec![b'x'; MAX_UPDATE_JOURNAL_BYTES + 1]).unwrap();
        std::fs::write(&marker, vec![b'x'; MAX_UPDATE_MARKER_BYTES + 1]).unwrap();
        assert!(read_update_journal(&journal).unwrap_err().contains("size limit"));
        assert_eq!(read_update_marker(&marker).unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn update_health_wait_accepts_matching_marker_and_rejects_early_exit() {
        let root = uniq_dir_xplat("health-wait");
        let marker = root.join("health");
        let stable_marker = root.join("stable-health");
        let token = "abcd-1234";
        assert_eq!(UPDATE_HEALTH_STABLE_FOR, std::time::Duration::from_secs(2));
        let mut child = std::process::Command::new("sh")
            .args(["-c", "sleep 5"])
            .spawn()
            .unwrap();
        let writer_path = marker.clone();
        let stable_path = stable_marker.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            std::fs::write(writer_path, token).unwrap();
            std::fs::write(stable_path, token).unwrap();
        });
        assert!(wait_for_update_health(
            &mut child,
            &marker,
            &stable_marker,
            token,
            std::time::Duration::from_secs(4)
        ).is_ok());
        let _ = child.kill();
        let _ = child.wait();
        writer.join().unwrap();

        let mut exited = std::process::Command::new("sh")
            .args(["-c", "exit 7"])
            .spawn()
            .unwrap();
        let error = wait_for_update_health(
            &mut exited,
            &root.join("missing"),
            &root.join("missing-stable"),
            token,
            std::time::Duration::from_secs(2),
        ).unwrap_err();
        assert!(error.contains("exited before health signal"), "{error}");

        let late_marker = root.join("late-health");
        let mut crashes = std::process::Command::new("sh")
            .args(["-c", "sleep 0.3"])
            .spawn()
            .unwrap();
        let writer_path = late_marker.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            std::fs::write(writer_path, token).unwrap();
        });
        let error = wait_for_update_health(
            &mut crashes,
            &late_marker,
            &root.join("late-stable"),
            token,
            std::time::Duration::from_secs(3),
        ).unwrap_err();
        assert!(error.contains("before stable health signal"), "{error}");
        writer.join().unwrap();

        let mut silent = std::process::Command::new("sh")
            .args(["-c", "sleep 5"])
            .spawn()
            .unwrap();
        let error = wait_for_update_health(
            &mut silent,
            &root.join("never-ready"),
            &root.join("never-stable"),
            token,
            std::time::Duration::from_millis(250),
        ).unwrap_err();
        assert!(error.contains("did not reach first UI frame"), "{error}");
        stop_child(&mut silent).unwrap();

        let mut stalled = std::process::Command::new("sh")
            .args(["-c", "sleep 5"])
            .spawn()
            .unwrap();
        let ready = root.join("ready-only");
        std::fs::write(&ready, token).unwrap();
        let error = wait_for_update_health(
            &mut stalled,
            &ready,
            &root.join("no-stable"),
            token,
            std::time::Duration::from_millis(250),
        ).unwrap_err();
        assert!(error.contains("did not reach stable UI health"), "{error}");
        stop_child(&mut stalled).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn stop_child_terminates_unhealthy_process() {
        let mut child = std::process::Command::new("sh")
            .args(["-c", "sleep 5"])
            .spawn()
            .unwrap();
        stop_child(&mut child).unwrap();
        assert!(child.try_wait().unwrap().is_some());
    }

    #[test]
    fn updater_working_dir_is_staging_parent() {
        #[cfg(windows)]
        let (staging, expected) = (
            r"C:\apps\.retrovid-update-1.0.2",
            PathBuf::from(r"C:\apps"),
        );
        #[cfg(not(windows))]
        let (staging, expected) = (
            "/apps/.retrovid-update-1.0.2",
            PathBuf::from("/apps"),
        );
        let args: Vec<std::ffi::OsString> = [
            std::ffi::OsString::from("--apply-update"),
            std::ffi::OsString::from("--dst"),
            std::ffi::OsString::from(if cfg!(windows) {
                r"C:\apps\RetroVid"
            } else {
                "/apps/RetroVid"
            }),
            std::ffi::OsString::from("--staging"),
            std::ffi::OsString::from(staging),
        ].into();
        assert_eq!(updater_working_dir(&args).unwrap(), expected);
        let mismatched: Vec<std::ffi::OsString> = [
            std::ffi::OsString::from("--dst"),
            std::ffi::OsString::from(if cfg!(windows) {
                r"C:\other\RetroVid"
            } else {
                "/other/RetroVid"
            }),
            std::ffi::OsString::from("--staging"),
            std::ffi::OsString::from(staging),
        ].into();
        assert!(updater_working_dir(&mismatched).is_err(),
            "不同目录的 dst 与 staging 必须拒绝");
    }

    #[test]
    fn open_process_failure_is_dead_only_for_invalid_pid() {
        assert!(open_process_error_means_exited(87));
        assert!(!open_process_error_means_exited(5), "ACCESS_DENIED 必须 fail closed");
        assert!(!open_process_error_means_exited(6), "其他 Win32 错误不得当成进程已退出");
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
        let url = Some("https://github.com/terry2010/retrovid/releases/tag/v9.9.9");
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
        assert!(s.contains("open -n \"$RETROVID_DST\""), "重启新实例（强制新进程，避免激活既有副本）");
        assert!(s.contains("upd-health"), "首帧健康 marker");
        assert!(s.contains("upd-stable"), "稳定 GUI marker");
        assert!(s.contains("printf 'prepared %s"), "安装脚本事务 journal");
        assert!(s.contains("rolling-back %s"), "回滚意图必须先于恢复落 journal");
        assert!(s.contains("--update-health-token"), "macOS 健康 token 必须只随 updater 启动 argv 传递");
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

    #[cfg(target_os = "linux")]
    #[test]
    fn swap_install_dirs_preserves_non_utf8_install_name() {
        use std::os::unix::ffi::OsStringExt;
        let root = uniq_dir_xplat("nonutf8");
        let parent = root.join("install");
        std::fs::create_dir_all(&parent).unwrap();
        let name = std::ffi::OsString::from_vec(vec![b'R', 0xff]);
        let dst = parent.join(&name);
        let payload = root.join("payload");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("old"), b"old").unwrap();
        std::fs::create_dir_all(&payload).unwrap();
        std::fs::write(payload.join("new"), b"new").unwrap();

        let backup = swap_install_dirs(&dst, &payload).unwrap();
        let mut backup_name = name;
        backup_name.push(".upd-old");
        assert_eq!(backup.file_name(), Some(backup_name.as_os_str()));
        assert_eq!(std::fs::read(dst.join("new")).unwrap(), b"new");
        assert!(backup.join("old").is_file());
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

    /// dst 与 backup 同在时，目录名不足以证明 backup 可删；低层 swap 必须拒绝。
    #[test]
    fn swap_install_dirs_preserves_ambiguous_backup() {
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

        let err = swap_install_dirs(&dst, &payload).unwrap_err();
        assert!(err.contains("recover transaction"), "必须交由事务日志裁决: {err}");
        assert_eq!(std::fs::read(dst.join("retrovid.exe")).unwrap(), b"OLD");
        assert_eq!(std::fs::read(stale.join("junk.txt")).unwrap(), b"STALE");
        assert_eq!(std::fs::read(payload.join("retrovid.exe")).unwrap(), b"NEW");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn swap_install_dirs_recovers_backup_after_interrupted_exchange() {
        let root = uniq_dir_xplat("swap-recover");
        let dst = root.join("RetroVid");
        let backup = root.join("RetroVid.upd-old");
        let payload = root.join(".retrovid-update/payload");
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::write(backup.join("retrovid.exe"), b"OLD").unwrap();
        std::fs::create_dir_all(payload.join("bin")).unwrap();
        std::fs::write(payload.join("retrovid.exe"), b"NEW").unwrap();
        std::fs::write(payload.join("bin/ffmpeg.exe"), b"new-ff").unwrap();

        let returned_backup = swap_install_dirs(&dst, &payload).unwrap();
        assert_eq!(std::fs::read(dst.join("retrovid.exe")).unwrap(), b"NEW");
        assert_eq!(returned_backup, backup);
        assert_eq!(std::fs::read(backup.join("retrovid.exe")).unwrap(), b"OLD",
            "恢复出的旧安装在新版入位后仍保留为可清理 backup");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn swap_install_dirs_fails_closed_if_stale_backup_cannot_be_removed() {
        let root = uniq_dir_xplat("swap-stale-file");
        let dst = root.join("RetroVid");
        let backup = root.join("RetroVid.upd-old");
        let payload = root.join("payload");
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("retrovid.exe"), b"OLD").unwrap();
        std::fs::write(&backup, b"not a directory").unwrap();
        std::fs::create_dir_all(&payload).unwrap();
        std::fs::write(payload.join("retrovid.exe"), b"NEW").unwrap();

        let err = swap_install_dirs(&dst, &payload).unwrap_err();
        assert!(err.contains("recover transaction"));
        assert_eq!(std::fs::read(dst.join("retrovid.exe")).unwrap(), b"OLD");
        assert_eq!(std::fs::read(payload.join("retrovid.exe")).unwrap(), b"NEW");
        assert_eq!(std::fs::read(&backup).unwrap(), b"not a directory");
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
        fn extract_zip_payload_refuses_existing_destination() {
            let root = uniq_dir("extract-existing");
            let zip_path = root.join("p.zip");
            make_zip(&zip_path, &[("retrovid.exe", b"NEW")]);
            let dest = root.join("payload");
            std::fs::create_dir_all(&dest).unwrap();
            std::fs::write(dest.join("stale.dll"), b"STALE").unwrap();

            assert!(matches!(
                extract_zip_payload(&zip_path, &dest),
                Err(SelfUpdateError::ExtractFailed(_))
            ));
            assert_eq!(std::fs::read(dest.join("stale.dll")).unwrap(), b"STALE",
                "存在旧 destination 时必须拒绝解压，不得合并");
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
                "--payload", r"C:\Tools\.retrovid-update-1.0.3\payload",
                "--staging", r"C:\Tools\.retrovid-update-1.0.3", "--log", r"C:\Temp\u.log",
            ].iter().map(std::ffi::OsString::from).collect();
            let p = parse_apply_args(&args).unwrap();
            assert_eq!(p.pid, 1234);
            assert_eq!(p.dst, PathBuf::from(r"C:\Tools\RetroVid"));
            assert_eq!(p.payload, PathBuf::from(r"C:\Tools\.retrovid-update-1.0.3\payload"));
            assert_eq!(p.staging, PathBuf::from(r"C:\Tools\.retrovid-update-1.0.3"));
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
        fn parse_apply_args_rejects_path_mismatches_and_duplicates() {
            let mismatch: Vec<std::ffi::OsString> = [
                "--apply-update", "--pid", "1",
                "--dst", r"C:\Tools\RetroVid",
                "--payload", r"C:\Other\.retrovid-update-1.0.3\payload",
                "--staging", r"C:\Other\.retrovid-update-1.0.3",
            ].iter().map(std::ffi::OsString::from).collect();
            assert!(parse_apply_args(&mismatch).is_err(), "dst/staging 不同父目录必须拒绝");

            let duplicate: Vec<std::ffi::OsString> = [
                "--apply-update", "--pid", "1", "--pid", "2",
                "--dst", r"C:\Tools\RetroVid",
                "--payload", r"C:\Tools\.retrovid-update-1.0.3\payload",
                "--staging", r"C:\Tools\.retrovid-update-1.0.3",
            ].iter().map(std::ffi::OsString::from).collect();
            assert!(parse_apply_args(&duplicate).is_err(), "重复 flag 必须拒绝");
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
        fn wait_pid_exit_rejects_zero_pid() {
            let root = uniq_dir("waitpid-zero");
            let err = wait_pid_exit(0, std::time::Duration::from_secs(1), &root.join("u.log"))
                .unwrap_err();
            assert!(err.contains("pid 0"));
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
        fn run_apply_update_full_swap_with_valid_exe() {
            // 全链 updater 核心：假宿主 pid（瞬死）+安装目录+有效 PE payload
            let root = uniq_dir("apply");
            let parent = root.join("inst");
            let dst = parent.join("RetroVid-9.9.9-windows-x64");
            let staging = parent.join(".retrovid-update-9.9.9");
            let payload = staging.join("payload");
            // 旧版
            std::fs::create_dir_all(dst.join("bin")).unwrap();
            std::fs::write(dst.join("retrovid.exe"), b"OLD-EXE").unwrap();
            std::fs::write(dst.join("bin/ffmpeg.exe"), b"old-ff").unwrap();
            // staging+payload 新版
            std::fs::create_dir_all(payload.join("bin")).unwrap();
            std::fs::write(staging.join("RetroVid-9.9.9-windows-x64.zip"), b"ZIP").unwrap();
            let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            let donor = Path::new(&sysroot).join("System32").join("whoami.exe");
            std::fs::copy(&donor, payload.join("retrovid.exe")).unwrap();
            std::fs::write(payload.join("bin/ffmpeg.exe"), b"new-ff").unwrap();
            std::fs::write(payload.join("bin/ffprobe.exe"), b"new-probe").unwrap();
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

            assert_eq!(
                std::fs::read(dst.join("retrovid.exe")).unwrap(),
                std::fs::read(&donor).unwrap()
            );
            assert_eq!(std::fs::read(dst.join("bin/ffmpeg.exe")).unwrap(), b"new-ff");
            assert!(!staging.exists(), "staging 应被清理");
            assert!(!parent.join("RetroVid-9.9.9-windows-x64.upd-old").exists(), "backup 应被清理");
            let log = std::fs::read_to_string(root.join("apply.log")).unwrap();
            assert!(log.contains("apply-update done"), "日志应记录完成: {log}");
            let _ = std::fs::remove_dir_all(&root);
        }

        #[test]
        fn run_apply_update_restores_old_install_when_new_exe_cannot_launch() {
            let root = uniq_dir("apply-launch-fail");
            let dst = root.join("RetroVid-1.0.0-windows-x64");
            let staging = root.join(".retrovid-update-2.0.0");
            let payload = staging.join("payload");
            std::fs::create_dir_all(dst.join("bin")).unwrap();
            std::fs::write(dst.join("retrovid.exe"), b"old").unwrap();
            std::fs::write(dst.join("bin/ffmpeg.exe"), b"old-ffmpeg").unwrap();
            std::fs::write(dst.join("bin/ffprobe.exe"), b"old-ffprobe").unwrap();
            std::fs::create_dir_all(payload.join("bin")).unwrap();
            std::fs::write(payload.join("retrovid.exe"), b"not-an-executable").unwrap();
            std::fs::write(payload.join("bin/ffmpeg.exe"), b"new-ffmpeg").unwrap();
            std::fs::write(payload.join("bin/ffprobe.exe"), b"new-ffprobe").unwrap();
            let mut host = std::process::Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
            let pid = host.id();
            let _ = host.wait();
            let log = root.join("apply.log");
            let plan = ApplyUpdatePlan {
                pid,
                dst: dst.clone(),
                payload,
                staging: staging.clone(),
                log: log.clone(),
            };

            let err = run_apply_update(&plan).unwrap_err();
            assert!(err.contains("old version restored"), "launch failure must rollback: {err}");
            assert_eq!(std::fs::read(dst.join("retrovid.exe")).unwrap(), b"old");
            assert!(!root.join("RetroVid-1.0.0-windows-x64.upd-old").exists());
            assert!(!staging.exists(), "failed payload staging can be cleaned after rollback");
            let log_text = std::fs::read_to_string(log).unwrap();
            assert!(log_text.contains("old install restored after launch failure"));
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
            let health = root.join("health");
            let stable = root.join("stable");
            let mut child = launch_new_instance(&dst, &health, &stable, "test-token")
                .expect("真实 exe 必须 spawn 成功");
            let _ = child.wait();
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
                "--apply-update", "--pid", "7",
                "--dst", r"C:\Tools\RetroVid",
                "--payload", r"C:\Tools\.retrovid-update-1.0.3\payload",
                "--staging", r"C:\Tools\.retrovid-update-1.0.3",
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
            let staging = root.join(".retrovid-update-1.0.0");
            let payload = staging.join("payload");
            std::fs::create_dir_all(payload.join("bin")).unwrap();
            std::fs::write(payload.join("retrovid.exe"), b"NEW").unwrap();
            std::fs::write(payload.join("bin/ffmpeg.exe"), b"new-ffmpeg").unwrap();
            std::fs::write(payload.join("bin/ffprobe.exe"), b"new-ffprobe").unwrap();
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
            // 事务加固后语义：无 journal+dst 缺席+backup 缺席=恢复闸门在交换前
            // 即 fail-closed（生产 dst 恒存在——宿主正从其中运行；缺席=灾难态，
            // 先报可诊断错误而非盲目移动空气）。"move install dir aside failed"
            // 路径在生产近乎不可达（rename 是元数据操作），unit 层由
            // swap_install_dirs_rolls_back_when_payload_missing 覆盖交换回滚
            assert!(err.contains("install and recovery backup are both missing"),
                "恢复闸门错误语义: {err}");
            assert!(!dst.exists(), "失败不得造出半成品 dst");
            assert!(payload.exists(), "payload 不得被吞");
            assert!(staging.exists(), "staging 不得被清（所有权未移交成功）");
            let log_text = std::fs::read_to_string(&log).unwrap();
            assert!(log_text.contains("previous install recovery failed"),
                "步骤级失败必须落日志（无控制台唯一诊断通道）: {log_text}");
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}
