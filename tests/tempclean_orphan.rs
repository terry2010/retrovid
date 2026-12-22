//! 孤儿转码 ffmpeg 启动清扫端到端（v1.0.18 审计修复验证）——
//! 真实制造孤儿：bash 后台起 ffmpeg（命令行含 retrovid-hls 路径）后 bash
//! 立即退出→ffmpeg reparent 到 init（ppid=1）→sweep 必须终结它。
//! 阴性对照：ppid 非 1 的活子进程绝不误伤（判别式单测在 tempclean.rs）

#[cfg(unix)]
#[test]
fn sweep_kills_real_orphan_ffmpeg() {
    // 需要真 ffmpeg 二进制造可信命令行——缺失即跳过
    let Some(bins) = retrovid::ffmpeg::locate(None).ok() else {
        eprintln!("ffmpeg 缺失——跳过");
        return;
    };
    // 假缓存路径只作命令行标记——ffmpeg 输出到 null 不真写盘
    let marker_dir = std::env::temp_dir().join(format!("retrovid-hls-orphan-test-{}", std::process::id()));
    std::fs::create_dir_all(&marker_dir).unwrap();
    // bash 后台起 ffmpeg 立即退出——孤儿化。ffmpeg 跑 300s 假输入保证还活着
    // 无 -t 无限输入+-re 实时 pacing——速编码陷阱实证：静态色 300s 在 50ms
    // 内转完干净退出，"孤儿"从未存活到被观测（首轮测试前提失败实证）
    let script = format!(
        "'{}' -hide_banner -nostdin -f lavfi -re -i color=red:size=64x64 -f null {} 2>/dev/null &",
        bins.ffmpeg.display(),
        marker_dir.join("retrovid-hls-marker").display()
    );
    let status = std::process::Command::new("bash")
        .args(["-c", &script])
        .status()
        .expect("bash 起孤儿");
    assert!(status.success());
    // 等 bash 死透+ffmpeg 被 init 收养（ppid 翻转为 1 是异步但极快）
    std::thread::sleep(std::time::Duration::from_millis(500));
    // 找到这个孤儿——命令行带本次测试唯一标记目录
    let marker = marker_dir.to_string_lossy().to_string();
    let find_orphan = || -> Option<i32> {
        let out = std::process::Command::new("ps").args(["-eo", "pid,ppid,args"]).output().ok()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines() {
            let mut parts = line.split_whitespace();
            let (Some(pid_s), Some(ppid_s)) = (parts.next(), parts.next()) else { continue };
            let (Ok(pid), Ok(ppid)) = (pid_s.parse::<i32>(), ppid_s.parse::<u32>()) else { continue };
            let args: String = parts.collect::<Vec<_>>().join(" ");
            if args.contains(&marker) && ppid == 1 {
                return Some(pid);
            }
        }
        None
    };
    let Some(pid) = find_orphan() else {
        panic!("孤儿 ffmpeg 未形成（ppid=1）——测试前提失败，无法验证清扫");
    };
    // 执行清扫
    let killed = retrovid::tempclean::sweep_orphan_stream_procs();
    assert!(killed >= 1, "至少终结本测试制造的孤儿");
    // SIGTERM 善后需毫秒级——轮询死亡（kill(0) 翻转/僵尸态都算终态）
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    let mut alive = true;
    while std::time::Instant::now() < deadline {
        // 进程消失或变僵尸都算清扫成功——僵尸的收割归 launchd
        let gone = !retrovid::procx::pid_alive(pid as u32);
        if gone {
            alive = false;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    assert!(!alive, "孤儿 pid={pid} 清扫后仍存活");
    let _ = std::fs::remove_dir_all(&marker_dir);
}
