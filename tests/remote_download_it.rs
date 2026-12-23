//! 远程下载相 e2e（v1.2.2 战役——app.rs 1616-1684 process_task 远程链）：
//! 桩 yt-dlp（RETROVID_YTDLP_PATH 注入）→解析出指向本地 mock CDN 的
//! video_url→窗口化下载落盘→probe 补几何——全链真实worker驱动。
//! 独立测试目标=进程级 env 隔离（OnceLock 纪律在册）。

mod common;

use std::io::{Read, Write};

fn test_video() -> std::path::PathBuf {
    // 共享资产自生成——lanserver_it 同款（test_support 下沉通道在册）
    if retrovid::test_support::ensure_e2e_assets() {
        return retrovid::test_support::e2e_assets_dir().join("2d.mkv");
    }
    std::env::temp_dir().join("retrovid-e2e-assets").join("2d.mkv")
}

/// mock CDN——Range 应答服务真实测试片字节（probe 需有效视频内容）
fn mock_cdn_server(payload: std::path::PathBuf) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let data = std::fs::read(&payload).unwrap_or_default();
        for _ in 0..64 {
            let Ok((mut s, _)) = listener.accept() else { break };
            let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let n = match s.read(&mut buf) { Ok(n) => n, Err(_) => continue };
            let req = String::from_utf8_lossy(&buf[..n]);
            let (mut start, mut end) = (0usize, data.len().saturating_sub(1));
            for line in req.lines() {
                if let Some(r) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                    let mut it = r.trim_end().split('-');
                    start = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                    end = it.next().and_then(|x| x.parse().ok()).unwrap_or(end);
                }
            }
            if data.is_empty() || start >= data.len() {
                let _ = s.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n");
                continue;
            }
            let end = end.min(data.len() - 1);
            let len = end - start + 1;
            let head = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {len}\r\nContent-Range: bytes {start}-{end}/{}\r\n\r\n",
                data.len()
            );
            let _ = s.write_all(head.as_bytes());
            let _ = s.write_all(&data[start..=end]);
        }
    });
    port
}

/// 双模态桩 yt-dlp——resolve 形态输出指向 mock CDN 的合并轨格式
fn write_stub(dir: &std::path::Path, cdn_port: u16) -> std::path::PathBuf {
    let p = dir.join("yt-dlp-stub");
    let script = format!(r#"#!/bin/bash
# 全量解析形态——muxed 单格式（video+audio 同轨→audio_url None 单下载链）
echo '{{"id":"e2e","title":"远程e2e片","duration":8.0,"uploader":"u","channel":"c","formats":[{{"url":"http://127.0.0.1:{cdn_port}/v.mp4","height":240,"vcodec":"avc1.4d","acodec":"mp4a","fps":30.0,"abr":96.0,"tbr":500.0,"protocol":"https"}}]}}'
exit 0
"#);
    std::fs::write(&p, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    p
}


#[test]
fn remote_download_phase_e2e() {
    let video = test_video();
    if !video.exists() {
        eprintln!("skip: 测试资产缺失");
        return;
    }
    let ff = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin/ffmpeg");
    if !ff.exists() { return; }
    // mock CDN+桩 yt-dlp+env 注入（OnceLock——并行同进程纪律）
    let port = mock_cdn_server(video);
    let dir = std::env::temp_dir().join(format!("rv-rdl-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let stub = write_stub(&dir, port);
    static ENV_ONCE: std::sync::Once = std::sync::Once::new();
    let stub_c = stub.clone();
    ENV_ONCE.call_once(move || unsafe { std::env::set_var("RETROVID_YTDLP_PATH", &stub_c) });
    // locate 验证注入生效（env override 生产链同证）
    let located = retrovid::lanserver::remote::locate_ytdlp();
    assert_eq!(located.as_deref(), Some(stub.as_path()), "env override 注入生效");

    retrovid::test_support::isolate_config();
    let mut app = retrovid::app::AppState::new();
    app.settings.language = "en".into();
    app.settings.update_skip_version.clear();
    app.queue.jobs.clear();
    // 输出目录隔离——默认指向真实用户 ~/Videos/RetroVid 会污染（实证抓获：
    // 远程e2e.sbs.3ds_1.mkv 落用户真目录）。test_support 隔离的是配置非输出
    let out_iso = std::env::temp_dir().join(format!("rv-rdl-out-{}", std::process::id()));
    std::fs::create_dir_all(&out_iso).unwrap();
    app.settings.output_dir = out_iso;
    let entry = retrovid::lanserver::remote::RemoteEntry {
        site: retrovid::lanserver::remote::Site::Bilibili,
        vid: "avE2E".into(),
        url: "https://www.bilibili.com/video/avE2E".into(),
        title: "远程e2e".into(),
        duration_secs: 8,
        uploader: "u".into(),
    };
    app.push_online_url(entry);
    assert_eq!(app.queue.jobs.len(), 1, "远程条目入队");
    app.start_all();
    // 事件泵——下载相+转码全链推进（最多 90s——小片 ultrafast 实证余量充足）
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    let mut saw_download_log = false;
    let mut final_status = None;
    while std::time::Instant::now() < deadline {
        app.handle_events();
        let job = &app.queue.jobs[0];
        if app.logs.iter().any(|l| l.contains("downloaded") || l.contains("resolving")) {
            saw_download_log = true;
        }
        if matches!(job.status, retrovid::queue::JobStatus::Done | retrovid::queue::JobStatus::Failed) {
            final_status = Some((job.status.clone(), job.error.clone()));
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
    eprintln!("final: {final_status:?} logs-sample: {:?}", app.logs.iter().take(6).collect::<Vec<_>>());
    assert!(saw_download_log, "下载相日志链覆盖（resolve/download 事件流）");
    // 终态裁决——Done 最理想；Failed 须附诊断（CI 慢机余量）
    match final_status {
        Some((retrovid::queue::JobStatus::Done, _)) => {}
        Some((retrovid::queue::JobStatus::Failed, e)) => panic!("远程转换失败: {e:?}"),
        _ => panic!("90s 未终态: {:?}", app.queue.jobs[0].status),
    }
}
