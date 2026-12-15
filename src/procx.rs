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

/// 在系统文件管理器中打开文件夹（跨平台）——mac `open`/win `explorer`/linux `xdg-open`。
/// 皆为 GUI 子系统程序无控制台问题。失败静默（打开文件夹是便利不是功能命脉）
pub fn open_in_file_manager(path: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(path).hide_console().spawn();
    #[cfg(target_os = "windows")]
    let _ = Command::new("explorer").arg(path).hide_console().spawn();
    #[cfg(target_os = "linux")]
    let _ = Command::new("xdg-open").arg(path).hide_console().spawn();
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
}
