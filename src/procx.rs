//! 进程 spawn 跨平台助手。
//!
//! **windows 黑窗根因**（v1.0.7 用户实证报告）：RetroVid.exe 虽以
//! `windows_subsystem = "windows"` 构建（自身永不分配控制台），但
//! ffmpeg.exe/ffprobe.exe 是**控制台子系统**二进制——GUI 进程 spawn
//! 控制台 exe 且不带 CREATE_NO_WINDOW 时，Windows 会为子进程分配一个
//! **可见控制台窗口**：启动时 ffmpeg 探测=闪一下黑窗；每次转码/预览/
//! LAN 串流=黑窗常驻全程。
//!
//! 正解=spawn 时置 CREATE_NO_WINDOW（0x0800_0000）：子进程仍正常拿到
//! pipe stdio，只是不再分配可见窗口。非 windows 平台此概念不存在，
//! 恒 no-op——全部 spawn 点统一无条件调用，不写平台分支。

use std::process::Command;

/// CREATE_NO_WINDOW——windows 进程创建标志：不为控制台应用分配窗口
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 链式扩展：`Command::new(x).args(..).hide_console().spawn()`
/// windows 抑制子进程控制台黑窗；其他平台 no-op。
pub trait HideConsole {
    fn hide_console(&mut self) -> &mut Self;
}

impl HideConsole for Command {
    fn hide_console(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(CREATE_NO_WINDOW);
        }
        self
    }
}

/// PATH 中查找可执行文件（纯函数——注入 PATH 字符串故测试无需改环境，
/// 并行测试安全）。unix 语义：存在且任意执行位置位。
/// 消费面：linux 生产 opener 解析 + unix 测试构建（mac CI 覆盖逻辑）——
/// mac/windows 生产构建不编译（无消费方，免死代码）
#[cfg(all(unix, any(target_os = "linux", test)))]
pub(crate) fn find_executable_in_path(name: &str, path_env: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path_env.split(':').filter(|d| !d.is_empty()).any(|dir| {
        let p = std::path::Path::new(dir).join(name);
        std::fs::metadata(&p)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    })
}

/// linux 文件管理器打开器解析——xdg-open 优先（xdg-utils 通配），
/// gio 兜底（glib 几乎桌面标配，xdg-utils 缺失的最小化系统的现实退路）。
/// OnceLock 进程级缓存：每帧查询会放大成 stat 风暴；会话中安装
/// xdg-utils 需重启生效（tooltip 已注明）——一次性解析是有意取舍
#[cfg(target_os = "linux")]
fn linux_opener() -> Option<&'static str> {
    static OPENER: std::sync::OnceLock<Option<&'static str>> = std::sync::OnceLock::new();
    *OPENER.get_or_init(|| {
        let path_env = std::env::var("PATH").unwrap_or_default();
        ["xdg-open", "gio"].into_iter().find(|n| find_executable_in_path(n, &path_env))
    })
}

/// 文件管理器打开器是否可用——UI 灰显判据（v1.0.x 审计根修：
/// linux xdg-open 缺失时按钮静默死=假动作按钮）。
/// macOS `open`/Windows `explorer` 系统恒有故恒真；linux 看 PATH 解析
pub fn file_opener_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        linux_opener().is_some()
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

/// 在系统文件管理器中打开文件夹（跨平台）——mac `open`/win `explorer`/
/// linux `xdg-open`→`gio` 优先级解析。皆为 GUI 子系统程序无控制台问题。
/// 返回 spawn 结果——调用方决定浮出/日志/忽略（2026-12-15 审计根修：
/// 旧版静默吞错，linux 无 xdg-open 时按钮假动作）
pub fn open_in_file_manager(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    Command::new("open").arg(path).hide_console().spawn()?;
    #[cfg(target_os = "windows")]
    Command::new("explorer").arg(path).hide_console().spawn()?;
    #[cfg(target_os = "linux")]
    {
        let opener = linux_opener().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "no file manager opener (xdg-open/gio) in PATH")
        })?;
        if opener == "gio" {
            // gio 语义：open 子命令接 URI/路径
            Command::new("gio").arg("open").arg(path).hide_console().spawn()?;
        } else {
            Command::new(opener).arg(path).hide_console().spawn()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 链式契约：hide_console 返回同一命令可继续 builder 链——
    /// 纯结构断言（不 spawn——跨平台无需真实可执行文件）
    #[test]
    fn chain_preserves_builder() {
        let mut cmd = Command::new("echo");
        cmd.arg("hi").hide_console().arg("there");
        assert_eq!(cmd.get_program(), "echo");
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args.len(), 2);
    }

    /// opener 扫描纯函数行为锁（2026-12-15 xdg-open 静默死根修）——
    /// 可执行在表/缺执行位/缺席/多目录优先级逐一定钉。
    /// PATH 字符串注入故不改进程环境（并行测试安全纪律）
    #[cfg(unix)]
    #[test]
    fn find_executable_scan_semantics() {
        use std::os::unix::fs::PermissionsExt;
        let uniq = std::env::temp_dir().join(format!("procx-scan-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let (d1, d2) = (uniq.join("a"), uniq.join("b"));
        std::fs::create_dir_all(&d1).unwrap();
        std::fs::create_dir_all(&d2).unwrap();
        // 可执行文件在 d2——d1 空也必须找到（多目录扫描）
        let exe = d2.join("xdg-open");
        std::fs::write(&exe, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path_env = format!("{}:{}", d1.display(), d2.display());
        assert!(find_executable_in_path("xdg-open", &path_env), "可执行在位必须找到");
        assert!(!find_executable_in_path("gio", &path_env), "缺席者不得误报");
        // 存在但无执行位——不可当 opener（最小化系统常见残文件陷阱）
        let noexec = d1.join("gio");
        std::fs::write(&noexec, b"x").unwrap();
        std::fs::set_permissions(&noexec, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!find_executable_in_path("gio", &path_env), "无执行位不得误报可用");
        // 空段/空 PATH 边界——不得 panic 不得误报
        assert!(!find_executable_in_path("xdg-open", ""));
        assert!(find_executable_in_path("xdg-open", &format!("::{path_env}")), "空段必须被跳过而非中断扫描");
        let _ = std::fs::remove_dir_all(&uniq);
    }
}
