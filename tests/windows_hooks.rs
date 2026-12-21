//! Windows 专属二进制钩子 e2e（v1.0.12 审计补测）——
//! 真实 retrovid.exe 子进程验证 main.rs 早期钩子链：
//!   --apply-update 参数错误 → exit 2 + 诊断日志落盘
//!   --apply-update 全参数   → exit 0 + 真实目录交换 + 新实例拉起
//!   --apply-update swap 失败 → exit 1 + 步骤级/终态日志双记录
//!   --gpu-probe            → exit 0|3 裁决码（panic/挂死/段错误全被识别）
//!
//! 此前这些路径只有发布 CI 的 8 秒 GUI 存活冒烟——updater 自举链
//! （无控制台唯一观测通道=日志文件）零自动化覆盖。

#![cfg(target_os = "windows")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_retrovid"))
}

/// 进程级唯一测试根——并行用例不互踩
fn uniq_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rv-win-hooks-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 瞬死宿主 pid——spawn+wait 后 pid 已退出（updater 等待立即放行）
fn dead_pid() -> u32 {
    let mut child = Command::new("cmd").args(["/c", "exit", "0"]).spawn().unwrap();
    let pid = child.id();
    let _ = child.wait();
    pid
}

/// 带超时等待子进程退出——超时 kill+panic（防测试挂死）
fn wait_status(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait().unwrap() {
            Some(s) => return s,
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("子进程 {}s 未退出——疑似挂死", timeout.as_secs());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn spawn_exe(args: &[&str], log: &Path) -> Child {
    let config = log.parent().unwrap_or_else(|| Path::new(".")).join("config");
    Command::new(exe())
        .args(args)
        .env("RETROVID_UPDATE_LOG", log)
        .env("RETROVID_CONFIG_DIR", config)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("retrovid.exe spawn 失败")
}

/// --apply-update 缺必填参数 → parse 失败 exit 2，日志记 arg error
#[test]
fn apply_update_bad_args_exit_2_and_logs() {
    let root = uniq_dir("badargs");
    let log = root.join("u.log");
    let mut child = spawn_exe(&["--apply-update"], &log);
    let status = wait_status(&mut child, Duration::from_secs(30));
    assert_eq!(status.code(), Some(2), "参数错误必须 exit 2");
    let text = std::fs::read_to_string(&log).expect("arg error 必须落日志");
    assert!(text.contains("arg error"), "日志缺 arg error: {text}");
    let _ = std::fs::remove_dir_all(&root);
}

/// --apply-update 全参数真链——死 pid+真假安装目录+payload：
/// exit 0、目录交换完成、staging/backup 清场、新 RetroVid 首帧健康并保持存活后再清备份。
#[test]
fn apply_update_full_flow_swaps_install_dir() {
    let root = uniq_dir("full");
    let parent = root.join("inst.example.com");
    let dst = parent.join("RetroVid-1.0.0-windows-x64");
    let staging = parent.join(".retrovid-update-9.9.9");
    let payload = staging.join("payload");
    // 旧版安装目录
    std::fs::create_dir_all(dst.join("bin")).unwrap();
    std::fs::write(dst.join("retrovid.exe"), b"OLD-EXE").unwrap();
    std::fs::write(dst.join("bin/ffmpeg.exe"), b"old-ff").unwrap();
    // 用实际 RetroVid 可执行文件验证首帧健康握手，不以任意进程 spawn 成功作证。
    std::fs::create_dir_all(payload.join("bin")).unwrap();
    let donor = exe();
    std::fs::copy(&donor, payload.join("retrovid.exe")).unwrap();
    std::fs::write(payload.join("bin/ffmpeg.exe"), b"new-ff").unwrap();
    std::fs::write(payload.join("bin/ffprobe.exe"), b"new-probe").unwrap();
    std::fs::write(staging.join("RetroVid-9.9.9-windows-x64.zip"), b"ZIP").unwrap();
    let log = root.join("apply.log");
    let pid = dead_pid();
    let pid_s = pid.to_string();

    let mut child = spawn_exe(&[
        "--apply-update",
        "--pid", pid_s.as_str(),
        "--dst", dst.to_str().unwrap(),
        "--payload", payload.to_str().unwrap(),
        "--staging", staging.to_str().unwrap(),
        "--log", log.to_str().unwrap(),
    ], &log);
    // 注意：上方 spawn_exe 已注入 RETROVID_UPDATE_LOG=log——args 里 --log
    // 显式传递是双保险（worker 生产路径的真实形态）
    let status = wait_status(&mut child, Duration::from_secs(60));
    let text = std::fs::read_to_string(&log).expect("updater 日志必须存在");
    let new_pid = text.lines().find_map(|line| {
        let (_, pid) = line.split_once("new instance spawned pid=")?;
        pid.trim().parse::<u32>().ok()
    }).expect("必须记录新版实例 PID");
    let pid_arg = new_pid.to_string();
    let killed = Command::new("taskkill")
        .args(["/PID", &pid_arg, "/T", "/F"])
        .output()
        .expect("taskkill 必须可用");
    assert!(killed.status.success(), "测试必须清理启动的新版实例");
    assert_eq!(status.code(), Some(0), "全链必须 exit 0");

    // 交换完成——dst 现在是新版内容
    assert_eq!(std::fs::read(dst.join("bin/ffmpeg.exe")).unwrap(), b"new-ff");
    assert_eq!(std::fs::read(dst.join("retrovid.exe")).unwrap(),
        std::fs::read(&donor).unwrap(), "dst exe 必须是新版 RetroVid");
    // 清场——staging+backup 全清
    assert!(!staging.exists(), "staging 必须被清理");
    assert!(!parent.join("RetroVid-1.0.0-windows-x64.upd-old").exists(), "backup 必须被清理");
    assert!(!parent.join("RetroVid-1.0.0-windows-x64.upd-state").exists(), "事务日志必须提交清理");
    assert!(!parent.join("RetroVid-1.0.0-windows-x64.upd-health").exists(), "健康标记必须提交清理");
    assert!(!parent.join("RetroVid-1.0.0-windows-x64.upd-stable").exists(), "稳定标记必须提交清理");
    // 日志全程可观测——start/wait/exchange/launch/done 五步齐
    for needle in ["apply-update start", "host exited", "exchanging install dir",
                   "new instance reached first UI frame", "new instance launched",
                   "apply-update done"] {
        assert!(text.contains(needle), "日志缺 '{needle}': {text}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// --apply-update swap 失败 → exit 1，步骤级失败+终态 FAILED 双记录，
/// dst/payload/staging 原样保留（失败不毁目录红线的 e2e 锁）
#[test]
fn apply_update_swap_failure_exit_1_preserves_dirs() {
    let root = uniq_dir("swapfail");
    let staging = root.join(".retrovid-update-1.0.0");
    let payload = staging.join("payload");
    std::fs::create_dir_all(payload.join("bin")).unwrap();
    std::fs::write(payload.join("retrovid.exe"), b"NEW").unwrap();
    std::fs::write(payload.join("bin/ffmpeg.exe"), b"new-ff").unwrap();
    std::fs::write(payload.join("bin/ffprobe.exe"), b"new-probe").unwrap();
    let dst = root.join("ghost-install"); // 不存在——事务加固后恢复闸门在交换前
    // 即 fail-closed（生产 dst 恒存在：宿主正从其中运行，缺席=灾难态先报错
    // 而非移动空气）；本测试锁的是不变式红线——任何失败都不得毁目录
    let log = root.join("apply.log");
    let pid = dead_pid();
    let pid_s = pid.to_string();

    let mut child = spawn_exe(&[
        "--apply-update",
        "--pid", pid_s.as_str(),
        "--dst", dst.to_str().unwrap(),
        "--payload", payload.to_str().unwrap(),
        "--staging", staging.to_str().unwrap(),
        "--log", log.to_str().unwrap(),
    ], &log);
    let status = wait_status(&mut child, Duration::from_secs(60));
    assert_eq!(status.code(), Some(1), "swap 失败必须 exit 1");

    assert!(!dst.exists(), "不得造出半成品 dst");
    assert!(payload.exists(), "payload 不得被吞");
    assert!(staging.exists(), "staging 不得被清");
    let text = std::fs::read_to_string(&log).expect("日志必须存在");
    assert!(text.contains("previous install recovery failed"),
        "步骤级失败必须落日志: {text}");
    assert!(text.contains("apply-update FAILED"),
        "终态 FAILED 必须落日志（apply_update_main 通道）: {text}");
    let _ = std::fs::remove_dir_all(&root);
}

/// --gpu-probe 裁决链——镜像 resolve_gpu_backend 的逐后端探测契约：
/// 每个候选独立子进程 + WGPU_BACKEND 限定。合法判决=任何终止码：
///   exit 0 = 后端可用；exit 3 = 优雅失败；
///   崩溃码（如 0xC0000005 段错误）= 驱动级崩溃——**设计内合法判决**，
///   崩溃进程不可捕捉，自探针架构正是靠子进程生死判路（本机 Iris Plus
///   655 残缺 Vulkan ICD 裸探即段错误，裸跑无 WGPU_BACKEND 属预期）。
/// 真实契约断言：①每个候选必须在超时内终止（挂死=探针失效，父进程
///   8s kill 守护的对应物）；②至少一路候选 exit 0（健康机器必有——
///   本机 dx12 实证可用）。裸 --gpu-probe（不限后端）同样只断言终止。
#[test]
fn gpu_probe_candidate_verdicts() {
    // 裸探针：不限后端——只验证"必终止"（判决码随机器驱动健康度浮动）
    let mut bare = Command::new(exe())
        .arg("--gpu-probe")
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().expect("retrovid.exe --gpu-probe spawn 失败");
    let bare_status = wait_status(&mut bare, Duration::from_secs(90));
    assert!(bare_status.code().is_some(), "裸探针必须给出终止码: {:?}", bare_status.code());

    // 逐候选探测（与 resolve_gpu_backend 同序）——首个 exit 0 即胜
    let mut any_ok = false;
    for backend in ["dx12", "gl", "vulkan"] {
        let mut child = Command::new(exe())
            .arg("--gpu-probe")
            .env("WGPU_BACKEND", backend)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
            .spawn().unwrap_or_else(|e| panic!("{backend} 探针 spawn 失败: {e}"));
        let status = wait_status(&mut child, Duration::from_secs(45));
        // 终止即合法——0=成功 3=失败 其他=崩溃判决；只记录不判负
        if status.code() == Some(0) {
            any_ok = true;
            break; // 与父进程同序短路
        }
    }
    assert!(any_ok, "dx12/gl/vulkan 全部探针失败——wgpu 在此机器完全不可用");
}
