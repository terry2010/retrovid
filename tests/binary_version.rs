//! 断裂管道回归锁（v1.0.1 真实崩溃报告根修）——用户 shell 习惯动作
//! `app --version | head` 曾在 head 提前退出后 SIGABRT 崩掉全 app：
//! println! 遇 EPIPE panic→panic 钩子 write_crash 内 eprintln! 再 panic
//! （stderr 同管断裂）→double-panic abort。容错化后必须干净退出

///  spawn --version 立刻关闭管道读端——子进程写时必遇 EPIPE。
///  断言：退出码 0（非 134/SIGABRT 非 101/panic）
#[test]
fn version_survives_broken_pipe() {
    let bin = env!("CARGO_BIN_EXE_retrovid");
    use std::process::{Command, Stdio};
    let mut child = Command::new(bin)
        .arg("--version")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn retrovid");
    // 立即丢弃读端——管道瞬间断裂，子进程任何写都遇 EPIPE
    drop(child.stdout.take());
    drop(child.stderr.take());
    let status = child.wait().expect("wait");
    assert!(status.success(),
        "断裂管道必须干净退出（原缺陷=SIGABRT）——实得 {status}");
}

/// 正常管道的输出完整性——冒烟接口契约：版本行+ffmpeg 行必达
#[test]
fn version_output_complete() {
    let bin = env!("CARGO_BIN_EXE_retrovid");
    let out = std::process::Command::new(bin)
        .arg("--version")
        .output()
        .expect("run");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("retrovid 1."), "版本行缺失: {stdout}");
    assert!(stdout.contains("ffmpeg:"), "ffmpeg 行缺失: {stdout}");
}
