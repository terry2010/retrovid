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

/// 进程存活检测（unix kill(pid,0)——不实际发信号）
#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    // kill 返回 0=存活；-1 且 errno=EPERM 也算存活（无权信号但存在）
    let r = unsafe { libc::kill(pid as i32, 0) };
    if r == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn pid_alive(_pid: u32) -> bool {
    true // 保守：非 unix 不删活物
}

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

#[cfg(test)]
mod tests {
    use super::*;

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
