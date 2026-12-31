//! 临时目录启动清扫（v0.5.2 审计三轮修复）
//!
//! 历史泄漏：测试弹窗转换输出/字幕临时文件按 PID 隔离存放，应用退出后
//! 目录永久残留——实机观察到 931MB/2138 个目录堆积。
//!
//! 策略：启动时扫描 TMPDIR 下 retrovid_test*/retrovid-subs*——
//! ① PID 后缀且进程已死 → 删
//! ② 无 PID 后缀的遗产目录 → 超过 2 小时则删
//! ③ PID 存活（并发实例）→ 不动

use std::path::Path;
use std::time::{SystemTime, Duration};

// 进程存活判定统一走 procx（v1.0.12 审计根修）：此前非 unix 恒 true stub
// 让 PID 后缀目录在 Windows 永不清扫——v0.5.2 泄漏修复在 Windows 完全失效。
// procx 实现 unix=kill(0)+EPERM / windows=OpenProcess+WaitForSingleObject，
// 语义与原 unix 版一致且 EPERM 保守判活
use crate::procx::pid_alive;

/// 清扫一条目的，返回是否删除
fn sweep_entry(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    // 解析 PID 后缀：retrovid_test_12345 / retrovid-subs_12345
    // 分隔符兼容：retrovid_test_123 / retrovid-int-preview-456 两种风格
    let pid: Option<u32> = name.rsplit(['_', '-']).next().and_then(|s| s.parse().ok());
    let victim = match pid {
        Some(p) => {
            if p == std::process::id() {
                false // 自己——绝不动
            } else {
                !pid_alive(p)
            }
        }
        None => {
            // 无 PID 遗产：按年龄判断（2 小时门槛）
            path.metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .map(|age| age > Duration::from_secs(2 * 3600))
                .unwrap_or(false)
        }
    };
    if victim {
        std::fs::remove_dir_all(path).is_ok()
    } else {
        false
    }
}

/// 防预创建占位的安全临时工作目录（2026-12-20 审计根修 CWE-377）——
/// linux `/tmp` 全用户共享：可预测的 `retrovid-subs_<pid>` 可被本地攻击者
/// **抢先创建**（目录归攻击者所有）——受害者 create_dir_all 对存在目录
/// 静默成功，随后写入 burn/mux ASS 时攻击者可在自家目录里 symlink 换位
/// =任意用户文件被 ASS 内容覆盖。macOS per-user TMPDIR 与 Windows per-user
/// %TEMP% 天然免疫——这是 linux 共享 /tmp 独有面。
/// 解法=**所有权验证**而非改名：我有目录即无预创建（他人无法转让所有权），
/// 0755 默认 perm 他人本就不能写入——探测失败退化进程级随机盐目录
/// （盐在内存生成从不落盘可预测渠道，攻击者无法预创建），OnceLock 保证
/// 进程内所有调用点解析一致
pub fn secure_temp_subdir(prefix: &str) -> std::path::PathBuf {
    let base = std::env::temp_dir().join(format!("{prefix}_{}", std::process::id()));
    if std::fs::create_dir_all(&base).is_ok() && dir_owned_by_self(&base) {
        return base;
    }
    static SALT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    let salt = SALT.get_or_init(|| {
        let mut b = [0u8; 8];
        if getrandom::fill(&mut b).is_ok() {
            u64::from_le_bytes(b)
        } else {
            // 熵源失败的诚实退化——纳秒时间混合 pid，仍优于纯 pid 可预测
            let n = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() ^ (d.subsec_nanos() as u64) << 32)
                .unwrap_or(0);
            n ^ (std::process::id() as u64)
        }
    });
    let dir = std::env::temp_dir().join(format!("{prefix}_{:016x}_{}", salt, std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// 目录必须是**真实目录**（symlink_metadata 不跟随符号链接）且属主是本用户。
/// 2026-12-31 审计根修：旧实现用 metadata（跟随 symlink）——本地攻击者可把
/// 可预测的 `<prefix>_<pid>` 预创建为指向受害者自有目录的 symlink，uid 校验
/// 看到的是目标目录属主=自己而放行，攻击者得以指定受害者任意自有目录充当
/// 工作目录（随后写入/清理固定名临时文件）。lstat 语义直接拒绝符号链接。
#[cfg(unix)]
pub(crate) fn dir_owned_by_self(p: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(p)
        .map(|m| m.file_type().is_dir() && m.uid() == unsafe { libc::geteuid() })
        .unwrap_or(false)
}

/// Windows per-user %TEMP% 无共享 /tmp 面——仅拒绝符号链接/非目录占位
#[cfg(not(unix))]
pub(crate) fn dir_owned_by_self(p: &Path) -> bool {
    std::fs::symlink_metadata(p)
        .map(|m| m.file_type().is_dir())
        .unwrap_or(false)
}

/// 启动清扫——返回清除的目录数（容错：任何单点失败不影响整体）
pub fn sweep_temp_dirs() -> usize {
    let tmp = std::env::temp_dir();
    let mut swept = 0;
    let Ok(entries) = std::fs::read_dir(&tmp) else { return 0 };
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(s) = name.to_str() else { continue };
        if !s.starts_with("retrovid") {
            continue;
        }
        // 例外：e2e 共享资产目录——跨运行复用省重建，非垃圾
        if s == "retrovid-e2e-assets" {
            continue;
        }
        if sweep_entry(&e.path()) {
            swept += 1;
        }
    }
    swept
}

/// 孤儿转码 ffmpeg 判定（纯函数便于单测）——判别式：
/// ppid==1（被 init/launchd 收养=属主已死）+ 命令行同时含 ffmpeg 与
/// retrovid-hls 缓存路径。存活实例的子进程 ppid=实例 pid 绝不误伤；
/// 多实例互不误伤（各实例 ffmpeg 的 ppid 都是各自活 pid）
#[cfg(unix)]
fn is_orphan_stream_ffmpeg(ppid: u32, args: &str) -> bool {
    ppid == 1 && args.contains("ffmpeg") && args.contains("retrovid-hls")
}

/// 启动清扫孤儿转码 ffmpeg（unix）——app 被 SIGKILL/崩溃时 Drop 清理链不跑，
/// 转码 ffmpeg 孤儿化 reparent 到 init 继续空转烧 CPU（v1.0.18 审计实证观察：
/// pkill 实例后孤儿 ffmpeg 继续转码 2 小时片源）。正常退出路径
/// LanServer::drop→kill_all 无此问题——此清扫只为非常退出兜底。
/// SIGTERM 而非 SIGKILL——让 ffmpeg 收尾当前分片+写 index 尾，保住续转资产
#[cfg(unix)]
pub fn sweep_orphan_stream_procs() -> usize {
    let Ok(out) = std::process::Command::new("ps")
        .args(["-eo", "pid,ppid,args"])
        .output()
    else {
        return 0;
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut killed = 0;
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let (Some(pid_s), Some(ppid_s)) = (parts.next(), parts.next()) else { continue };
        // 表头行/非数字行自然跳过（parse 失败）
        let (Ok(pid), Ok(ppid)) = (pid_s.parse::<i32>(), ppid_s.parse::<u32>()) else { continue };
        let args = parts.collect::<Vec<_>>().join(" ");
        if is_orphan_stream_ffmpeg(ppid, &args) {
            unsafe { libc::kill(pid, libc::SIGTERM) };
            killed += 1;
        }
    }
    killed
}

/// 非 unix 平台无 init 收养语义——占位零操作
#[cfg(not(unix))]
pub fn sweep_orphan_stream_procs() -> usize {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn orphan_ffmpeg_discriminator() {
        // 孤儿+ffmpeg+hls 路径 → 命中
        assert!(is_orphan_stream_ffmpeg(1, "/app/bin/ffmpeg -f hls -hls_segment_filename /u/Caches/retrovid-hls/x/seg%05d.ts"));
        // ppid 非 1（活实例的子进程）→ 绝不误伤
        assert!(!is_orphan_stream_ffmpeg(4321, "/app/bin/ffmpeg retrovid-hls"));
        // 孤儿但非 retrovid 转码（用户自己的 ffmpeg）→ 不动
        assert!(!is_orphan_stream_ffmpeg(1, "/usr/bin/ffmpeg -i x.mp4 out.mp4"));
        // 孤儿+hls 路径但非 ffmpeg（cat 看文件之类）→ 不动
        assert!(!is_orphan_stream_ffmpeg(1, "cat /u/Caches/retrovid-hls/x/index.m3u8"));
    }

    /// CWE-377 安全临时目录回归锁（2026-12-20 审计根修）——快路径形状
    /// 后向兼容+调用点一致性+占位退化分支实证（普通文件占位触发 fallback）
    #[test]
    fn secure_temp_subdir_fast_path_and_fallback() {
        // 快路径——clean 环境解析为 legacy 形状（tempclean pid 协议兼容）
        let d1 = secure_temp_subdir("retrovid_sectest");
        let expect_base = std::env::temp_dir().join(format!("retrovid_sectest_{}", std::process::id()));
        assert_eq!(d1, expect_base, "clean 环境必须走 legacy 快路径");
        assert!(d1.is_dir(), "目录必须已创建");
        // 一致性——重复调用同路径（跨调用点一致性是功能正确性前提）
        assert_eq!(secure_temp_subdir("retrovid_sectest"), d1);
        // fallback 实证——普通文件占位 base 路径：create_dir_all 失败即退化
        let occupied = std::env::temp_dir().join(format!("retrovid_sectest_occ_{}", std::process::id()));
        std::fs::write(&occupied, b"x").unwrap();
        let d2 = secure_temp_subdir("retrovid_sectest_occ");
        assert_ne!(d2, occupied, "被占位必须退化非 base 路径");
        // fallback 形状——hex 盐中段+pid 末段（tempclean rsplit pid 协议兼容）
        let name = d2.file_name().unwrap().to_string_lossy();
        let tail = name.rsplit(['_', '-']).next().unwrap();
        assert_eq!(tail, std::process::id().to_string(), "pid 必须在末段保清扫协议: {name}");
        // fallback 一致性——OnceLock 盐进程内稳定
        assert_eq!(secure_temp_subdir("retrovid_sectest_occ"), d2, "fallback 必须跨调用一致");
        // 清理
        let _ = std::fs::remove_file(&occupied);
        let _ = std::fs::remove_dir_all(&d1);
        let _ = std::fs::remove_dir_all(&d2);
    }

    /// symlink 占位必须拒绝（2026-12-31 审计根修）——可预测路径被预创建为
    /// 指向受害者自有目录的 symlink 时，metadata 跟随语义会让 uid 校验误放行；
    /// symlink_metadata 应判非真实目录→退化随机盐目录
    #[cfg(unix)]
    #[test]
    fn secure_temp_subdir_rejects_symlink_placeholder() {
        let prefix = "retrovid_symlink_test";
        let base = std::env::temp_dir().join(format!("{prefix}_{}", std::process::id()));
        let _ = std::fs::remove_file(&base);
        let target = std::env::temp_dir().join(format!("retrovid_symlink_target_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&target);
        std::fs::create_dir_all(&target).unwrap();
        std::os::unix::fs::symlink(&target, &base).unwrap();
        assert!(!dir_owned_by_self(&base), "symlink 不可当自有真实目录");
        let got = secure_temp_subdir(prefix);
        assert_ne!(got, base, "被 symlink 占位必须退化非 base 路径");
        assert!(!got.starts_with(&target), "绝不返回 symlink 目标目录: {}", got.display());
        let _ = std::fs::remove_file(&base);
        let _ = std::fs::remove_dir_all(&target);
        let _ = std::fs::remove_dir_all(&got);
    }

    #[test]
    fn sweep_removes_dead_pid_dir() {
        // v0.5.3 flake 修复：直接测 sweep_entry 单元而非全局 sweep
        // v0.9.21 flake 根治：victim 放在**隔离子目录**内——全局 sweep 只浅扫
        // temp 根目录一层，子目录里的 retrovid 前缀目录永远不被并发测试进程
        // 的启动清扫看到（CI macOS runner 实证竞态：创建后断言前被别的进程扫走）
        // 死 pid 必须在最末段（rsplit 解析位置）——99999999 超 macOS pid 上限（99998）必死
        let isolated = std::env::temp_dir().join(format!("sweep-unit-{}", std::process::id()));
        let dir = isolated.join("retrovid_test_x_99999999");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("junk.bin"), b"x").unwrap();
        assert!(dir.exists());
        assert!(sweep_entry(&dir), "死 PID 目录必须被 sweep_entry 判定删除");
        assert!(!dir.exists());
    }

    #[test]
    fn sweep_spares_own_pid() {
        let dir = std::env::temp_dir().join(format!("retrovid_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        sweep_temp_dirs();
        assert!(dir.exists(), "自身 PID 目录绝不可删");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
