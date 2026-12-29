//! 自升级集成测试（v1.0.4）——回环 HTTP mock × 真实 dmg × 真实脚本执行。
//! 不依赖外部服务：TcpListener 迷你服务器+hdiutil 现场造镜像，
//! 全链验证 下载→sha256 核验→挂载→预检→脚本生成 与 脚本替换语义本身。
//! dmg 相关用例 macOS 限定（hdiutil 平台独占）；纯 HTTP 用例跨平台。
//!
//! 测试隔离两纪律：①并行测试同进程 env var 只设一次——OnceLock 共享根+
//! 每用例唯一 latest 版本号隔离 staging；②target_override 注入假 bundle
//! （测试二进制不在 .app 内，derive 门会快败——那不是缺陷是设计）

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;

use retrovid::selfupdate::{SelfUpdateEvent, SelfUpdateError};
use retrovid::updatecheck::UpdateInfo;

/// 一次性迷你 HTTP 服务器——服务固定 bytes，返回端口。线程自生自灭
/// （测试进程终结即收），单响应语义够本套件用（ureq 单发无 keepalive 复用）
fn serve_payload(payload: Vec<u8>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let payload = payload.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf); // 吞请求头（不解析——路径无关）
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&payload);
                let _ = stream.flush();
            });
        }
    });
    port
}

/// 可续传迷你 HTTP 服务器：第一次回 200 但只写 cut 字节即断开（模拟中断），
/// 后续按请求 Range 回 206 剩余字节。记录每次请求的 Range 头供断言。
fn serve_resumable(payload: Vec<u8>, cut: usize) -> (u16, Arc<std::sync::Mutex<Vec<Option<String>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let ranges = Arc::new(std::sync::Mutex::new(Vec::<Option<String>>::new()));
    let ranges2 = ranges.clone();
    std::thread::spawn(move || {
        let first = Arc::new(AtomicBool::new(true));
        while let Ok((mut stream, _)) = listener.accept() {
            let payload = payload.clone();
            let ranges = ranges2.clone();
            let first = first.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                let range = req
                    .lines()
                    .find_map(|l| l.strip_prefix("range:").map(|v| v.trim().to_string()));
                ranges.lock().unwrap().push(range.clone());
                if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    let head = format!(
                        "HTTP/1.1 200 OK
content-length: {}
connection: close

",
                        payload.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&payload[..cut.min(payload.len())]);
                    let _ = stream.flush();
                    // drop closes connection early -> client sees interrupted body
                    return;
                }
                if let Some(start) = range
                    .as_deref()
                    .and_then(|r| r.strip_prefix("bytes="))
                    .and_then(|r| r.strip_suffix('-'))
                    .and_then(|r| r.parse::<usize>().ok())
                {
                    let body = &payload[start.min(payload.len())..];
                    let head = format!(
                        "HTTP/1.1 206 Partial Content
content-length: {}
content-range: bytes {}-{}/{}
connection: close

",
                        body.len(),
                        start,
                        payload.len().saturating_sub(1),
                        payload.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body);
                    let _ = stream.flush();
                } else {
                    let _ = stream.write_all(b"HTTP/1.1 400 Bad Request
content-length: 0
connection: close

");
                }
            });
        }
    });
    (port, ranges)
}

fn info_for(port: u16, latest: &str, asset: &str, hash: &str) -> UpdateInfo {
    UpdateInfo {
        latest: latest.into(),
        url: Some(format!("http://127.0.0.1:{port}/releases/tag/v{latest}")),
        notes: None,
        assets: vec![(asset.to_string(), hash.to_string())],
        notes_i18n: Vec::new(),
    }
}

fn drain_events(rx: &mpsc::Receiver<SelfUpdateEvent>, timeout: std::time::Duration) -> Vec<SelfUpdateEvent> {
    let deadline = std::time::Instant::now() + timeout;
    let mut out = Vec::new();
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(e) => {
                let terminal = matches!(e, SelfUpdateEvent::ReadyToRelaunch { .. } | SelfUpdateEvent::Failed(_));
                out.push(e);
                if terminal {
                    return out;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if std::time::Instant::now() >= deadline {
                    return out;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return out,
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 进程级共享测试根（OnceLock 单次初始化——并行用例 env 竞争规避）
fn test_root() -> &'static PathBuf {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("retrovid-selfupdate-it-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("caches")).unwrap();
        unsafe {
            std::env::set_var("RETROVID_CACHE_DIR", root.join("caches"));
        }
        root
    })
}

/// 安装目标假 bundle——override 语义下只要求父目录可写
fn fake_target(tag: &str) -> PathBuf {
    let dir = test_root().join(format!("install-{tag}"));
    let app = dir.join("RetroVid.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    app
}

/// 模拟新版 app 的健康上报：安装脚本的 token 先写 `.upd-state`，测试 watcher
/// 等 `installed` 出现后写 `.upd-stable`。这让脚本语义测试无需启动真实 GUI，
/// 同时仍强制验证"备份只能在稳定信号后删除"的因果顺序
fn forge_stable_health(dst: &Path) -> std::thread::JoinHandle<Result<(), String>> {
    let state = PathBuf::from(format!("{}.upd-state", dst.to_string_lossy()));
    let stable = PathBuf::from(format!("{}.upd-stable", dst.to_string_lossy()));
    std::thread::spawn(move || {
        for _ in 0..200 {
            if let Ok(content) = std::fs::read_to_string(&state) {
                if content.lines().count() >= 2 {
                    let Some(last) = content.lines().last() else { continue };
                    let Some((_, token)) = last.split_once(' ') else { continue };
                    std::fs::write(&stable, token).map_err(|e| format!("write forged stable marker: {e}"))?;
                    return Ok(());
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Err(format!("timed out waiting for installed journal at {}", state.display()))
    })
}

fn spawn_run(info: UpdateInfo, target: PathBuf, cancel: Arc<AtomicBool>) -> (mpsc::Receiver<SelfUpdateEvent>, std::thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let h = std::thread::spawn(move || retrovid::selfupdate::run(&info, Some(target), cancel, tx));
    (rx, h)
}

// 通用下载链测试（v1.0.12 起非 windows 限定）：资产名是 macos.dmg——
// windows run_inner 走 select_windows_asset 会 NoAsset 早退，语义不再成立；
// windows 侧等价覆盖在下方 mod windows（zip 资产+真实 zip 夹具）
#[cfg(not(target_os = "windows"))]
#[test]
fn download_happy_path_progress_then_mount_failure() {
    // 垃圾 bytes 正确 hash——下载+核验走通后死于挂载（非真 dmg），
    // 证明 网络→进度→sha256 链全通（hash 不符会更早死）
    let payload = vec![7u8; 300_000]; // 300KB——跨 PROGRESS_STRIDE 至少一次进度
    let hash = sha256_hex(&payload);
    let port = serve_payload(payload);
    let _ = test_root();
    let ver = "9.9.9-happy";
    let info = info_for(port, ver, "RetroVid-9.9.9-macos.dmg", &hash);
    let (rx, h) = spawn_run(info, fake_target("happy"), Arc::new(AtomicBool::new(false)));
    let events = drain_events(&rx, std::time::Duration::from_secs(60));
    h.join().unwrap();

    assert!(events.iter().any(|e| matches!(e, SelfUpdateEvent::Progress { downloaded, .. } if *downloaded > 0)),
            "应有进度事件: {events:?}");
    let terminal = events.last().unwrap();
    match terminal {
        SelfUpdateEvent::Failed(SelfUpdateError::HashMismatch) => panic!("正确 bytes 不应 hash mismatch"),
        SelfUpdateEvent::Failed(_) => {} // 预期：挂载/格式类失败
        SelfUpdateEvent::ReadyToRelaunch { .. } => panic!("垃圾 dmg 不应就绪"),
        other => panic!("终态事件缺失: {other:?}"),
    }
    let first_progress = events.iter().position(|e| matches!(e, SelfUpdateEvent::Progress { .. })).unwrap();
    assert!(first_progress < events.len() - 1, "进度须在终态之前");
}

#[cfg(not(target_os = "windows"))]
#[test]
fn hash_mismatch_rejects_and_cleans_staging() {
    let payload = vec![1u8; 100_000];
    let port = serve_payload(payload);
    let _ = test_root();
    let ver = "9.9.9-hashbad";
    let info = info_for(port, ver, "RetroVid-9.9.9-macos.dmg", &"0".repeat(64));
    let (rx, h) = spawn_run(info, fake_target("hashbad"), Arc::new(AtomicBool::new(false)));
    let events = drain_events(&rx, std::time::Duration::from_secs(60));
    h.join().unwrap();

    assert!(matches!(events.last(), Some(SelfUpdateEvent::Failed(SelfUpdateError::HashMismatch))),
            "hash 不符必须拒装: {:?}", events.last());
    // staging 自清——半成品 bytes 不得残留（88MB 级垃圾红线）
    let staging = retrovid::selfupdate::staging_dir(ver);
    assert!(!staging.exists(), "拒装后 staging 应自清: {}", staging.display());
}

#[cfg(not(target_os = "windows"))]
#[test]
fn interrupted_download_resumes_with_range() {
    let payload = vec![7u8; 400_000];
    let hash = sha256_hex(&payload);
    let cut = 150_000usize;
    let (port, ranges) = serve_resumable(payload, cut);
    let _ = test_root();
    let ver = "9.9.9-resume";
    let info = info_for(port, ver, "RetroVid-9.9.9-macos.dmg", &hash);
    let partial_file = test_root()
        .join("caches/retrovid-update-partial")
        .join(ver)
        .join("RetroVid-9.9.9-macos.dmg.part");

    let (rx, h) = spawn_run(info.clone(), fake_target("resume1"), Arc::new(AtomicBool::new(false)));
    let events = drain_events(&rx, std::time::Duration::from_secs(60));
    h.join().unwrap();
    assert!(matches!(events.last(), Some(SelfUpdateEvent::Failed(SelfUpdateError::Download(_)))),
        "first attempt should fail mid-download: {:?}", events.last());
    let have = std::fs::metadata(&partial_file).expect("partial .part must be kept").len();
    assert!(have > 0 && have <= cut as u64, "partial size={have}");
    assert!(!retrovid::selfupdate::staging_dir(ver).exists(), "staging must be cleaned on failure");

    let (rx2, h2) = spawn_run(info, fake_target("resume2"), Arc::new(AtomicBool::new(false)));
    let events2 = drain_events(&rx2, std::time::Duration::from_secs(60));
    h2.join().unwrap();
    assert!(matches!(events2.last(), Some(SelfUpdateEvent::Failed(SelfUpdateError::MountFailed(_)))),
        "second attempt should finish download+hash then fail only at mount: {:?}", events2.last());
    let reqs = ranges.lock().unwrap().clone();
    assert!(reqs.len() >= 2, "expected two requests: {reqs:?}");
    assert_eq!(reqs[0], None, "first attempt has no Range header");
    assert_eq!(reqs[1].as_deref(), Some(format!("bytes={have}-").as_str()), "second attempt must resume from partial length");
    assert!(events2.iter().any(|e| matches!(e, SelfUpdateEvent::Progress { downloaded, .. } if *downloaded > cut as u64)),
        "resumed progress must pass original cut: {events2:?}");
    let _ = std::fs::remove_dir_all(test_root().join("caches/retrovid-update-partial").join(ver));
}

#[cfg(not(target_os = "windows"))]
#[test]
fn cancel_pre_set_aborts_before_first_byte() {
    let payload = vec![2u8; 500_000];
    let hash = sha256_hex(&payload);
    let port = serve_payload(payload);
    let _ = test_root();
    let info = info_for(port, "9.9.9-cancel", "RetroVid-9.9.9-macos.dmg", &hash);
    let (rx, h) = spawn_run(info, fake_target("cancel"), Arc::new(AtomicBool::new(true)));
    let events = drain_events(&rx, std::time::Duration::from_secs(60));
    h.join().unwrap();
    assert!(matches!(events.last(), Some(SelfUpdateEvent::Failed(SelfUpdateError::Cancelled))),
            "预置取消必须中止: {:?}", events.last());
}

#[cfg(not(target_os = "windows"))]
#[test]
fn http_error_status_fails_download() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            });
        }
    });
    let _ = test_root();
    let info = info_for(port, "9.9.9-http404", "RetroVid-9.9.9-macos.dmg", &"a".repeat(64));
    let (rx, h) = spawn_run(info, fake_target("http404"), Arc::new(AtomicBool::new(false)));
    let events = drain_events(&rx, std::time::Duration::from_secs(60));
    h.join().unwrap();
    assert!(matches!(events.last(), Some(SelfUpdateEvent::Failed(SelfUpdateError::Download(_)))),
            "404 必须 Download 失败: {:?}", events.last());
}

#[cfg(not(target_os = "windows"))]
#[test]
fn no_https_remote_url_rejected() {
    // 非回环 http 拒用——传输降级防线（loopback 豁免唯一）
    let _ = test_root();
    let mut info = info_for(1, "9.9.9-nontls", "RetroVid-9.9.9-macos.dmg", &"a".repeat(64));
    info.url = Some("http://evil.example.com/releases/tag/v9.9.9".into());
    let (rx, h) = spawn_run(info, fake_target("nontls"), Arc::new(AtomicBool::new(false)));
    let events = drain_events(&rx, std::time::Duration::from_secs(10));
    h.join().unwrap();
    assert!(matches!(events.last(), Some(SelfUpdateEvent::Failed(SelfUpdateError::NoDownloadUrl))),
            "非回环 http 必须拒绝: {:?}", events.last());
}

// ———————————— macOS 限定：真 dmg 全链 + 脚本实执行 ————————————

#[cfg(target_os = "macos")]
mod macos {
    use super::*;
    use std::path::Path;

    /// 造最小合法 RetroVid.app 目录（Contents/MacOS + 假二进制）
    fn craft_fake_app(dir: &Path, marker: &str) -> PathBuf {
        let app = dir.join("RetroVid.app");
        let macos = app.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::write(macos.join("retrovid"), format!("#!/bin/sh\necho {marker}\n")).unwrap();
        std::fs::write(app.join("Contents/Info.plist"), format!("<!-- {marker} -->")).unwrap();
        app
    }

    /// 可被 `open` 真实启动的假 bundle——合法 plist+可执行位 shell 脚本，
    /// 启动后把自身 pid 与 argv 写进 witness 文件再沉睡（永不报健康）。
    /// 本机实证：`open -n <app> --args` 会原样向脚本型可执行传 argv
    fn craft_launchable_app(dir: &Path, marker: &str, witness: &Path) -> PathBuf {
        let app = dir.join("RetroVid.app");
        let macos = app.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).unwrap();
        std::fs::write(
            app.join("Contents/Info.plist"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n<key>CFBundleExecutable</key><string>retrovid</string>\n<key>CFBundleIdentifier</key><string>test.retrovid.{marker}</string>\n<key>CFBundlePackageType</key><string>APPL</string>\n</dict></plist>\n<!-- {marker} -->"
            ),
        )
        .unwrap();
        let bin = macos.join("retrovid");
        std::fs::write(
            &bin,
            format!("#!/bin/sh\necho \"pid:$$ argv:$*\" > {}\nsleep 30\n", retrovid::selfupdate::sh_quote(&witness.to_string_lossy())),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        app
    }

    /// hdiutil 现场打包 dmg——srcfolder 直接给 RetroVid.app 目录
    /// （镜像根即 app 本体，与发布 dmg 布局一致）
    fn make_dmg(app: &Path, dmg: &Path) {
        let out = std::process::Command::new("/usr/bin/hdiutil")
            .args(["create", "-volname", "RetroVid", "-srcfolder"])
            .arg(app)
            .arg("-ov")
            .arg(dmg)
            .output()
            .unwrap();
        assert!(out.status.success(), "hdiutil create 失败: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn full_chain_real_dmg_ready_to_relaunch() {
        let root = test_root().clone();
        // 造"新版"app→dmg→服务；造"旧版"安装目标
        let newsrc = root.join("newsrc");
        std::fs::create_dir_all(&newsrc).unwrap();
        let newapp = craft_fake_app(&newsrc, "NEW-VERSION");
        let dmg = root.join("test.dmg");
        make_dmg(&newapp, &dmg);
        let payload = std::fs::read(&dmg).unwrap();
        let hash = sha256_hex(&payload);
        let port = serve_payload(payload);

        let install_dir = root.join("install-full");
        std::fs::create_dir_all(&install_dir).unwrap();
        let target = craft_fake_app(&install_dir, "OLD-VERSION");

        let info = info_for(port, "9.9.9-full", "RetroVid-9.9.9-macos.dmg", &hash);
        let (rx, h) = spawn_run(info, target.clone(), Arc::new(AtomicBool::new(false)));
        let events = drain_events(&rx, std::time::Duration::from_secs(60));
        h.join().unwrap();

        let relaunch = events.iter().find_map(|e| match e {
            SelfUpdateEvent::ReadyToRelaunch { program, .. } => Some(program.clone()),
            _ => None,
        });
        let Some(script) = relaunch else {
            panic!("全链应达 ReadyToRelaunch，实得: {:?}", events.last());
        };
        assert!(script.exists(), "安装脚本应落盘");
        let content = std::fs::read_to_string(&script).unwrap();
        assert!(content.contains(&target.to_string_lossy().to_string()), "脚本应含目标路径");
        assert!(content.contains("RetroVid.app"), "脚本应引用镜像内 app");
        let prep = events.iter().position(|e| matches!(e, SelfUpdateEvent::Preparing));
        assert!(prep.is_some(), "Preparing 事件应在下载后发出");

        // 自清——成功路径 guard 撤防把挂载/staging 所有权移交安装脚本，
        // 本测试不执行脚本就必须代行清理（首轮泄漏实证：挂载污染 hdiutil info）
        let staging = retrovid::selfupdate::staging_dir("9.9.9-full");
        let _ = std::process::Command::new("/usr/bin/hdiutil")
            .args(["detach", &staging.join("mnt").to_string_lossy(), "-quiet"])
            .output();
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_file(&script);
    }

    #[test]
    fn mount_cleanup_when_image_lacks_app() {
        // dmg 里无 RetroVid.app→AppMissingInImage 早退——Drop 链必须先 detach
        // 再清 staging（否则挂载点泄漏）。实证对象=挂载感知清理链本身
        let root = test_root().clone();
        let payload_dir = root.join("wrongcontent");
        std::fs::create_dir_all(&payload_dir).unwrap();
        std::fs::write(payload_dir.join("readme.txt"), b"not an app").unwrap();
        let dmg = root.join("wrong.dmg");
        // 直接打包目录——镜像根没有 RetroVid.app
        let out = std::process::Command::new("/usr/bin/hdiutil")
            .args(["create", "-volname", "Wrong", "-srcfolder"])
            .arg(&payload_dir)
            .arg("-ov")
            .arg(&dmg)
            .output()
            .unwrap();
        assert!(out.status.success());
        let payload = std::fs::read(&dmg).unwrap();
        let hash = sha256_hex(&payload);
        let port = serve_payload(payload);

        let install_dir = root.join("install-missapp");
        std::fs::create_dir_all(&install_dir).unwrap();
        let target = craft_fake_app(&install_dir, "OLD-VERSION");
        let ver = "9.9.9-missapp";
        let info = info_for(port, ver, "RetroVid-9.9.9-macos.dmg", &hash);
        let (rx, h) = spawn_run(info, target, Arc::new(AtomicBool::new(false)));
        let events = drain_events(&rx, std::time::Duration::from_secs(60));
        h.join().unwrap();

        assert!(matches!(events.last(), Some(SelfUpdateEvent::Failed(SelfUpdateError::AppMissingInImage))),
                "无 app 镜像必须拒绝: {:?}", events.last());
        // staging 全清（含挂载点目录）——detach 后 remove 才干净
        let staging = retrovid::selfupdate::staging_dir(ver);
        assert!(!staging.exists(), "staging 应自清: {}", staging.display());
        // 挂载不泄漏——hdiutil info 无 mnt 踪迹
        let info_out = std::process::Command::new("/usr/bin/hdiutil").arg("info").output().unwrap();
        let info_str = String::from_utf8_lossy(&info_out.stdout);
        // 范围收窄——只断本测试版本的挂载；他例在途/成功路径待脚本清理的
        // 合法挂载不是本例信号（首轮"retrovid-update"泛匹配被 full_chain 污染实证）
        assert!(!info_str.contains(ver), "本测试挂载点不应残留: {info_str}");
        // 旧版原封未动
        let plist = std::fs::read_to_string(root.join("install-missapp/RetroVid.app/Contents/Info.plist")).unwrap();
        assert!(plist.contains("OLD-VERSION"));
    }

    #[test]
    fn install_script_swaps_bundle_and_cleans_up() {
        // 脚本语义无网络直测——pid 用瞬死子进程，src/dst 都是真目录
        let root = test_root().clone();
        let srcdir = root.join("srcimg");
        std::fs::create_dir_all(&srcdir).unwrap();
        let src_app = craft_fake_app(&srcdir, "NEW-VERSION");
        let install_dir = root.join("install-script");
        std::fs::create_dir_all(&install_dir).unwrap();
        let dst = craft_fake_app(&install_dir, "OLD-VERSION");
        let mountpoint = root.join("mnt-nonexist"); // detach 失败静默——脚本不因此中断
        let staging = root.join("stg-script");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("leftover"), b"x").unwrap();

        // 僵尸 pid 陷阱规避：子进程死不 wait=僵尸，kill -0 对僵尸仍成功=
        // 脚本等待循环永不退出（首轮测试真实挂死实证）。后台线程立即 reap
        let mut sleeper = std::process::Command::new("/bin/sh").arg("-c").arg("sleep 0.3").spawn().unwrap();
        let pid = sleeper.id();
        std::thread::spawn(move || {
            let _ = sleeper.wait();
        });

        let script = root.join("install-run.sh");
        std::fs::write(&script, retrovid::selfupdate::install_script_with_health_timeout(
            pid, &src_app, &dst, &mountpoint, &staging, 1,
        )).unwrap();
        let health_forger = forge_stable_health(&dst);
        let out = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();
        health_forger.join().unwrap().unwrap();

        // 核心断言：目标现在是 NEW-VERSION 内容
        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("NEW-VERSION"), "替换后应是新版内容: {plist}（stderr: {}）", String::from_utf8_lossy(&out.stderr));
        // 备份已清理
        assert!(!install_dir.join("RetroVid.app.upd-backup").exists(), "成功路径 backup 应清除");
        assert!(!install_dir.join("RetroVid.app.upd-state").exists(), "成功路径 journal 应清除");
        assert!(!install_dir.join("RetroVid.app.upd-health").exists(), "成功路径 health marker 应清除");
        assert!(!install_dir.join("RetroVid.app.upd-stable").exists(), "成功路径 stable marker 应清除");
        assert!(!install_dir.join("RetroVid.app.upd-new").exists(), "成功路径中间树应清除");
        assert!(out.status.success(), "健康握手成功路径脚本应 exit 0: {}", String::from_utf8_lossy(&out.stderr));
        // staging 与脚本自清
        assert!(!staging.exists(), "staging 应被脚本清除");
        assert!(!script.exists(), "脚本应自清 $0");
    }

    fn run_install_script_for_state(tag: &str, setup: impl Fn(&Path, &Path)) {
        // 中断态重跑语义直测：src 新版始终存在；setup 构造 dst/backup/partial 组合。
        // 无论上一轮在 mv/ditto 何处中断，脚本都必须先恢复唯一完整旧版，
        // 再重新完成本轮替换——backup 绝不能在开局被误删
        let root = test_root().clone();
        let srcdir = root.join(format!("srcimg-{tag}"));
        std::fs::create_dir_all(&srcdir).unwrap();
        let src_app = craft_fake_app(&srcdir, "NEW-VERSION");
        let install_dir = root.join(format!("install-rerun-{tag}"));
        std::fs::create_dir_all(&install_dir).unwrap();
        let dst = install_dir.join("RetroVid.app");
        setup(&install_dir, &dst);
        let mountpoint = root.join(format!("mnt-rerun-{tag}"));
        let staging = root.join(format!("stg-rerun-{tag}"));
        std::fs::create_dir_all(&staging).unwrap();

        let mut sleeper = std::process::Command::new("/bin/sh").arg("-c").arg("true").spawn().unwrap();
        let pid = sleeper.id();
        std::thread::spawn(move || {
            let _ = sleeper.wait();
        });
        std::thread::sleep(std::time::Duration::from_millis(200));

        let script = root.join(format!("install-rerun-{tag}.sh"));
        std::fs::write(&script, retrovid::selfupdate::install_script_with_health_timeout(
            pid, &src_app, &dst, &mountpoint, &staging, 1,
        )).unwrap();
        let health_forger = forge_stable_health(&dst);
        let out = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();
        health_forger.join().unwrap().unwrap();
        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist"))
            .unwrap_or_else(|e| panic!("替换后必须存在 plist: {e}; stderr={}", String::from_utf8_lossy(&out.stderr)));
        assert!(plist.contains("NEW-VERSION"), "中断恢复后必须完成本轮新版安装: {plist}");
        assert!(!install_dir.join("RetroVid.app.upd-backup").exists(), "成功后 backup 应清除");
    }

    #[test]
    fn install_script_rerun_recovers_missing_dst_interruption() {
        run_install_script_for_state("missingdst", |install_dir, _dst| {
            // 上轮死于 mv aside 之后：dst 缺失，backup 是唯一完整旧版
            let backup = install_dir.join("RetroVid.app.upd-backup");
            std::fs::create_dir_all(backup.join("Contents/MacOS")).unwrap();
            std::fs::write(backup.join("Contents/Info.plist"), "<!-- OLD-VERSION -->").unwrap();
        });
    }

    #[test]
    fn install_script_rerun_discards_partial_dst_and_recovers_backup() {
        run_install_script_for_state("bothdst", |install_dir, dst| {
            // 上轮死于 ditto 中途：dst 是残缺新 bundle，backup 是唯一完整旧版
            std::fs::create_dir_all(dst.join("Contents/MacOS")).unwrap();
            std::fs::write(dst.join("Contents/Info.plist"), "<!-- PARTIAL-NEW -->").unwrap();
            let backup = install_dir.join("RetroVid.app.upd-backup");
            std::fs::create_dir_all(backup.join("Contents/MacOS")).unwrap();
            std::fs::write(backup.join("Contents/Info.plist"), "<!-- OLD-VERSION -->").unwrap();
        });
    }

    fn run_interrupted_script_with_missing_src(tag: &str, setup: impl Fn(&Path, &Path)) {
        // 关键负面回归锁：中断残留下**本轮源也缺失**时，backup 是唯一完整旧版。
        // 旧实现开局 rm backup——ditto 失败后机器进入无 app/残缺 app 态。
        let root = test_root().clone();
        let install_dir = root.join(format!("install-interrupted-fail-{tag}"));
        std::fs::create_dir_all(&install_dir).unwrap();
        let dst = install_dir.join("RetroVid.app");
        setup(&install_dir, &dst);
        let ghost_src = root.join(format!("ghost-src-{tag}/RetroVid.app"));
        let staging = root.join(format!("stg-interrupted-fail-{tag}"));
        std::fs::create_dir_all(&staging).unwrap();

        let mut sleeper = std::process::Command::new("/bin/sh").arg("-c").arg("true").spawn().unwrap();
        let pid = sleeper.id();
        std::thread::spawn(move || {
            let _ = sleeper.wait();
        });
        std::thread::sleep(std::time::Duration::from_millis(200));

        let script = root.join(format!("install-interrupted-fail-{tag}.sh"));
        std::fs::write(&script, retrovid::selfupdate::install_script_with_health_timeout(
            pid, &ghost_src, &dst, &root.join(format!("mnt-if-{tag}")), &staging, 1,
        )).unwrap();
        let _ = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();
        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist"))
            .expect("唯一完整旧版必须恢复归位");
        assert!(plist.contains("OLD-VERSION"), "恢复后必须是完整旧版: {plist}");
    }

    #[test]
    fn interrupted_missing_dst_preserves_backup_when_redo_copy_fails() {
        run_interrupted_script_with_missing_src("missingdst", |install_dir, _dst| {
            let backup = install_dir.join("RetroVid.app.upd-backup");
            std::fs::create_dir_all(backup.join("Contents/MacOS")).unwrap();
            std::fs::write(backup.join("Contents/Info.plist"), "<!-- OLD-VERSION -->").unwrap();
        });
    }

    #[test]
    fn interrupted_partial_dst_preserves_backup_when_redo_copy_fails() {
        run_interrupted_script_with_missing_src("partialdst", |install_dir, dst| {
            std::fs::create_dir_all(dst.join("Contents/MacOS")).unwrap();
            std::fs::write(dst.join("Contents/Info.plist"), "<!-- PARTIAL-NEW -->").unwrap();
            let backup = install_dir.join("RetroVid.app.upd-backup");
            std::fs::create_dir_all(backup.join("Contents/MacOS")).unwrap();
            std::fs::write(backup.join("Contents/Info.plist"), "<!-- OLD-VERSION -->").unwrap();
        });
    }

    #[test]
    fn install_script_commits_healthy_leftover_instead_of_downgrading() {
        // 成功路径若死于 backup 清理前后：dst 已是健康新版，backup 只是待清理旧版。
        // journal 的 healthy 证据必须让恢复走"提交"，否则会把新版误判成 partial 并降级。
        let root = test_root().clone();
        let install_dir = root.join("install-healthy-leftover");
        std::fs::create_dir_all(&install_dir).unwrap();
        let dst = craft_fake_app(&install_dir, "INSTALLED-NEWER");
        let backup = install_dir.join("RetroVid.app.upd-backup");
        std::fs::create_dir_all(backup.join("Contents/MacOS")).unwrap();
        std::fs::write(backup.join("Contents/Info.plist"), "<!-- OLD-VERSION -->").unwrap();
        std::fs::write(install_dir.join("RetroVid.app.upd-state"), "prepared abc-123\ninstalled abc-123\nhealthy abc-123\n").unwrap();
        std::fs::write(install_dir.join("RetroVid.app.upd-stable"), "abc-123").unwrap();
        // 本轮源缺失：ditto 必败，从而能观察恢复阶段到底保留了 dst 新版还是 backup 旧版。
        let ghost_src = root.join("ghost-src-healthy-leftover/RetroVid.app");
        let staging = root.join("stg-healthy-leftover");
        std::fs::create_dir_all(&staging).unwrap();

        let mut sleeper = std::process::Command::new("/bin/sh").arg("-c").arg("true").spawn().unwrap();
        let pid = sleeper.id();
        std::thread::spawn(move || {
            let _ = sleeper.wait();
        });
        std::thread::sleep(std::time::Duration::from_millis(200));

        let script = root.join("install-healthy-leftover.sh");
        std::fs::write(&script, retrovid::selfupdate::install_script_with_health_timeout(
            pid, &ghost_src, &dst, &root.join("mnt-healthy-leftover"), &staging, 1,
        )).unwrap();
        let out = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();
        assert!(!out.status.success(), "本轮复制源缺失仍应失败");
        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("INSTALLED-NEWER"), "healthy leftover 不得被降级回旧版: {plist}");
        assert!(!backup.exists(), "healthy leftover 的 backup 应作为成功残留清理");
        assert!(!install_dir.join("RetroVid.app.upd-state").exists(), "提交后 journal 应清理");
    }

    #[test]
    fn install_script_commits_stable_installed_leftover_before_healthy_append() {
        // stable 已落盘但脚本死于 healthy append 前：新版已经持续 GUI 稳定，
        // 与 Windows 事务同口径应视为已提交，不能因 backup 残留而降级。
        let root = test_root().clone();
        let install_dir = root.join("install-stable-leftover");
        std::fs::create_dir_all(&install_dir).unwrap();
        let dst = craft_fake_app(&install_dir, "INSTALLED-NEWER");
        let backup = install_dir.join("RetroVid.app.upd-backup");
        std::fs::create_dir_all(backup.join("Contents/MacOS")).unwrap();
        std::fs::write(backup.join("Contents/Info.plist"), "<!-- OLD-VERSION -->").unwrap();
        std::fs::write(install_dir.join("RetroVid.app.upd-state"), "prepared abc-123\ninstalled abc-123\n").unwrap();
        std::fs::write(install_dir.join("RetroVid.app.upd-stable"), "abc-123").unwrap();
        let ghost_src = root.join("ghost-src-stable-leftover/RetroVid.app");
        let staging = root.join("stg-stable-leftover");
        std::fs::create_dir_all(&staging).unwrap();

        let mut sleeper = std::process::Command::new("/bin/sh").arg("-c").arg("true").spawn().unwrap();
        let pid = sleeper.id();
        std::thread::spawn(move || {
            let _ = sleeper.wait();
        });
        std::thread::sleep(std::time::Duration::from_millis(200));

        let script = root.join("install-stable-leftover.sh");
        std::fs::write(&script, retrovid::selfupdate::install_script_with_health_timeout(
            pid, &ghost_src, &dst, &root.join("mnt-stable-leftover"), &staging, 1,
        )).unwrap();
        let out = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();
        assert!(!out.status.success(), "本轮复制源缺失仍应失败");
        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("INSTALLED-NEWER"), "stable leftover 不得被降级回旧版: {plist}");
        assert!(!backup.exists(), "stable leftover 的 backup 应作为成功残留清理");
    }

    #[test]
    fn install_script_rolling_back_invalidates_late_stable_marker() {
        // 超时回滚与新版迟到写出 stable 的竞态：rolling-back 一旦入 journal，
        // stable 不再构成提交证据；恢复必须继续完成回滚而不是误提交残缺 dst。
        let root = test_root().clone();
        let install_dir = root.join("install-rollingback-leftover");
        std::fs::create_dir_all(&install_dir).unwrap();
        let dst = craft_fake_app(&install_dir, "PARTIAL-NEW");
        let backup = install_dir.join("RetroVid.app.upd-backup");
        std::fs::create_dir_all(backup.join("Contents/MacOS")).unwrap();
        std::fs::write(backup.join("Contents/Info.plist"), "<!-- OLD-VERSION -->").unwrap();
        std::fs::write(install_dir.join("RetroVid.app.upd-state"), "prepared abc-123\ninstalled abc-123\nrolling-back abc-123\n").unwrap();
        std::fs::write(install_dir.join("RetroVid.app.upd-stable"), "abc-123").unwrap();
        let ghost_src = root.join("ghost-src-rollingback-leftover/RetroVid.app");
        let staging = root.join("stg-rollingback-leftover");
        std::fs::create_dir_all(&staging).unwrap();

        let mut sleeper = std::process::Command::new("/bin/sh").arg("-c").arg("true").spawn().unwrap();
        let pid = sleeper.id();
        std::thread::spawn(move || {
            let _ = sleeper.wait();
        });
        std::thread::sleep(std::time::Duration::from_millis(200));

        let script = root.join("install-rollingback-leftover.sh");
        std::fs::write(&script, retrovid::selfupdate::install_script_with_health_timeout(
            pid, &ghost_src, &dst, &root.join("mnt-rollingback-leftover"), &staging, 1,
        )).unwrap();
        let out = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();
        assert!(!out.status.success(), "本轮复制源缺失仍应失败");
        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("OLD-VERSION"), "rolling-back 后迟到 stable 不得阻回滚: {plist}");
        assert!(!backup.exists(), "回滚完成后 backup 不应残留");
        assert!(!install_dir.join("RetroVid.app.upd-state").exists(), "回滚恢复完成后 journal 应清理");
    }

    #[test]
    fn install_script_invalid_backup_never_destroys_valid_existing_install() {
        // `.upd-backup` 路径被普通文件/残缺目录占用时，它不是可证完整的旧 bundle。
        // 恢复逻辑必须 fail closed 保现场——绝不允许为恢复垃圾 backup 删除当前完好 dst
        let root = test_root().clone();
        let srcdir = root.join("srcimg-invalidbackup");
        std::fs::create_dir_all(&srcdir).unwrap();
        let src_app = craft_fake_app(&srcdir, "NEW-VERSION");
        let install_dir = root.join("install-invalidbackup");
        std::fs::create_dir_all(&install_dir).unwrap();
        let dst = craft_fake_app(&install_dir, "OLD-VERSION");
        let backup = install_dir.join("RetroVid.app.upd-backup");
        std::fs::write(&backup, b"not-a-bundle").unwrap();
        let staging = root.join("stg-invalidbackup");
        std::fs::create_dir_all(&staging).unwrap();

        let mut sleeper = std::process::Command::new("/bin/sh").arg("-c").arg("true").spawn().unwrap();
        let pid = sleeper.id();
        std::thread::spawn(move || {
            let _ = sleeper.wait();
        });
        std::thread::sleep(std::time::Duration::from_millis(200));

        let script = root.join("install-invalidbackup.sh");
        std::fs::write(&script, retrovid::selfupdate::install_script_with_health_timeout(
            pid, &src_app, &dst, &root.join("mnt-invalidbackup"), &staging, 1,
        )).unwrap();
        let out = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();
        assert!(!out.status.success(), "残缺 backup 必须 fail closed");
        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("OLD-VERSION"), "完好 dst 绝不得被垃圾 backup 顶替: {plist}");
        assert_eq!(std::fs::read(&backup).unwrap(), b"not-a-bundle", "残缺现场必须保留供人工恢复");
        assert!(!install_dir.join("RetroVid.app.upd-partial").exists(), "不得隔离/删除完好 dst");
    }

    #[test]
    fn install_script_failure_before_swap_leaves_no_health_journal() {
        // journal 只能在旧版成功 aside 后创建。若 mv aside 本身就失败，
        // 留下 `.upd-state` 会让正常使用的 app 误判仍有健康事务并不停保活重绘
        let root = test_root().clone();
        let srcdir = root.join("srcimg-preswapfail");
        std::fs::create_dir_all(&srcdir).unwrap();
        let src_app = craft_fake_app(&srcdir, "NEW-VERSION");
        let install_dir = root.join("install-preswapfail");
        std::fs::create_dir_all(&install_dir).unwrap();
        let dst = craft_fake_app(&install_dir, "OLD-VERSION");
        // 安装父目录只读——mv aside 必败，交换尚未开始。不能用预置 backup
        // 制造失败：恢复语义会把它当作上一轮中断残骸（这正是设计行为）
        let staging = root.join("stg-preswapfail");
        std::fs::create_dir_all(&staging).unwrap();

        let mut sleeper = std::process::Command::new("/bin/sh").arg("-c").arg("true").spawn().unwrap();
        let pid = sleeper.id();
        std::thread::spawn(move || {
            let _ = sleeper.wait();
        });
        std::thread::sleep(std::time::Duration::from_millis(200));

        let script = root.join("install-preswapfail.sh");
        std::fs::write(&script, retrovid::selfupdate::install_script_with_health_timeout(
            pid, &src_app, &dst, &root.join("mnt-preswapfail"), &staging, 1,
        )).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        let mut readonly = std::fs::metadata(&install_dir).unwrap().permissions();
        readonly.set_mode(0o555);
        std::fs::set_permissions(&install_dir, readonly).unwrap();
        let out = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();
        let mut writable = std::fs::metadata(&install_dir).unwrap().permissions();
        writable.set_mode(0o755);
        std::fs::set_permissions(&install_dir, writable).unwrap();
        assert!(!out.status.success(), "mv aside 失败必须 exit 非零");
        assert!(!install_dir.join("RetroVid.app.upd-state").exists(), "交换未开始不得留下 journal");
        assert!(!install_dir.join("RetroVid.app.upd-health").exists());
        assert!(!install_dir.join("RetroVid.app.upd-stable").exists());
        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("OLD-VERSION"), "交换失败不得动旧版: {plist}");
    }

    #[test]
    fn install_script_rolls_back_when_new_instance_never_reports_health() {
        // ditto 成功不等于新版可运行：无 stable marker 时必须恢复旧版。
        // 这是 macOS 对"open 返回成功但 GUI 初始化即崩"的 fail-closed 边界
        let root = test_root().clone();
        let srcdir = root.join("srcimg-unhealthy");
        std::fs::create_dir_all(&srcdir).unwrap();
        let src_app = craft_fake_app(&srcdir, "NEW-VERSION");
        let install_dir = root.join("install-unhealthy");
        std::fs::create_dir_all(&install_dir).unwrap();
        let dst = craft_fake_app(&install_dir, "OLD-VERSION");
        let staging = root.join("stg-unhealthy");
        std::fs::create_dir_all(&staging).unwrap();

        let mut sleeper = std::process::Command::new("/bin/sh").arg("-c").arg("true").spawn().unwrap();
        let pid = sleeper.id();
        std::thread::spawn(move || {
            let _ = sleeper.wait();
        });
        std::thread::sleep(std::time::Duration::from_millis(200));

        let script = root.join("install-unhealthy.sh");
        std::fs::write(&script, retrovid::selfupdate::install_script_with_health_timeout(
            pid, &src_app, &dst, &root.join("mnt-unhealthy"), &staging, 1,
        )).unwrap();
        let out = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();

        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist"))
            .expect("健康超时后旧版必须归位");
        assert!(plist.contains("OLD-VERSION"), "无健康信号必须回滚旧版: {plist}");
        assert!(!out.status.success(), "健康超时路径脚本应 exit 非零");
        assert!(!install_dir.join("RetroVid.app.upd-backup").exists(), "backup 应已恢复为 dst 而非残留");
        assert!(!install_dir.join("RetroVid.app.upd-state").exists(), "失败路径 journal 应清除");
        assert!(!install_dir.join("RetroVid.app.upd-new").exists(), "健康失败回滚后中间树应清除");
    }

    #[test]
    fn install_script_rollback_kills_launched_instance_after_health_timeout() {
        // 健康超时回滚必须杀死 open 启动的新实例——否则新版作为幽灵进程
        // 继续运行（安装却已回滚），用户状态彻底失真。token 唯一 argv 精确
        // 匹配击杀，本测试用 launchable 假 bundle 实证全链
        let root = test_root().clone();
        let witness = root.join("zombie-witness.txt");
        let _ = std::fs::remove_file(&witness);
        let srcdir = root.join("srcimg-zombie");
        std::fs::create_dir_all(&srcdir).unwrap();
        let src_app = craft_launchable_app(&srcdir, "zombiekiller", &witness);
        let install_dir = root.join("install-zombie");
        std::fs::create_dir_all(&install_dir).unwrap();
        let dst = craft_fake_app(&install_dir, "OLD-VERSION");
        let staging = root.join("stg-zombie");
        std::fs::create_dir_all(&staging).unwrap();

        let mut sleeper = std::process::Command::new("/bin/sh").arg("-c").arg("true").spawn().unwrap();
        let pid = sleeper.id();
        std::thread::spawn(move || {
            let _ = sleeper.wait();
        });
        std::thread::sleep(std::time::Duration::from_millis(200));

        let script = root.join("install-zombie.sh");
        std::fs::write(&script, retrovid::selfupdate::install_script_with_health_timeout(
            pid, &src_app, &dst, &root.join("mnt-zombie"), &staging, 5,
        )).unwrap();
        let out = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();

        // 非空检查——open 真启动且 argv 带 token，否则测试空转无意义
        let witness_text = std::fs::read_to_string(&witness)
            .expect("open 必须真实启动新实例并传 argv（否则本测试空转）");
        assert!(witness_text.contains("--update-health-token"), "argv 必须携带健康 token: {witness_text}");
        let zombie_pid: u32 = witness_text
            .split_whitespace()
            .find_map(|w| w.strip_prefix("pid:"))
            .and_then(|w| w.parse().ok())
            .expect("witness 必须含 pid");
        // 核心断言：脚本回滚完成后幽灵进程已被 token 精确击杀
        let alive = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("kill -0 {zombie_pid} 2>/dev/null"))
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if alive {
            // 断言失败也要先清尸，不污染后续运行
            let _ = std::process::Command::new("/bin/sh").arg("-c").arg(format!("kill {zombie_pid}")).status();
            panic!("健康超时回滚后新实例必须被杀死（pid {zombie_pid} 仍存活）");
        }
        // 回滚本身语义不破——旧版归位+脚本非零退出
        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist")).expect("回滚后旧版必须归位");
        assert!(plist.contains("OLD-VERSION"), "回滚后必须是旧版: {plist}");
        assert!(!out.status.success(), "健康超时路径脚本应 exit 非零");
    }

    #[test]
    fn install_script_rollback_when_ditto_fails() {
        // ditto 失败（src 不存在）→ 旧版必须归位——绝不留无 app 态
        let root = test_root().clone();
        let install_dir = root.join("install-rollback");
        std::fs::create_dir_all(&install_dir).unwrap();
        let dst = craft_fake_app(&install_dir, "OLD-VERSION");
        let ghost_src = root.join("nonexistent-mnt/RetroVid.app");
        let staging = root.join("stg-rollback");
        std::fs::create_dir_all(&staging).unwrap();

        // 同款僵尸规避——立即 reap 线程+死透宽限
        let mut sleeper = std::process::Command::new("/bin/sh").arg("-c").arg("true").spawn().unwrap();
        let pid = sleeper.id();
        std::thread::spawn(move || {
            let _ = sleeper.wait();
        });
        std::thread::sleep(std::time::Duration::from_millis(200)); // 确保已死且已 reap

        let script = root.join("install-rollback.sh");
        std::fs::write(&script, retrovid::selfupdate::install_script_with_health_timeout(
            pid, &ghost_src, &dst, &root.join("mnt-rb"), &staging, 1,
        )).unwrap();
        let _ = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();

        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("OLD-VERSION"), "ditto 失败必须回滚归位: {plist}");
        assert!(!install_dir.join("RetroVid.app.upd-new").exists(), "ditto 失败不得留下中间树");
        assert!(!install_dir.join("RetroVid.app.upd-state").exists(), "ditto 失败发生在交换前，不得留下 journal");
    }
}

// ———————————— Windows 限定：zip 资产全链 + updater 参数契约 ————————————
// v1.0.12 自升级 Windows 扩展：下载→sha256→zip 解压→payload 验证→
// ReadyToRelaunch 携带 payload exe + --apply-update 参数（updater 本体
// 语义由 src/selfupdate.rs 单测覆盖——swap/wait/launch 全真目录实跑）

#[cfg(target_os = "windows")]
mod windows {
    use super::*;
    use std::path::{Path, PathBuf};

    /// 造发布形态 zip 字节——retrovid.exe+bin/ffmpeg.exe+bin/ffprobe.exe
    /// 平铺根布局（与 package_windows.sh 产物一致）。include_ffprobe=false
    /// 时故意缺 ffprobe 制造 PayloadInvalid 场景
    fn make_release_zip(include_ffprobe: bool) -> Vec<u8> {
        let cursor = std::io::Cursor::new(Vec::new());
        let mut zw = zip::ZipWriter::new(cursor);
        let opt = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        use std::io::Write as _;
        for (name, data) in [
            ("retrovid.exe", &b"FAKE-EXE"[..]),
            ("bin/ffmpeg.exe", &b"FAKE-FF"[..]),
            ("bin/ffprobe.exe", &b"FAKE-FP"[..]),
            ("licenses/OFL.txt", &b"lic"[..]),
            ("licenses/ffmpeg-gplv3.txt", &b"gpl"[..]),
        ] {
            if name == "bin/ffprobe.exe" && !include_ffprobe {
                continue;
            }
            zw.start_file(name, opt).unwrap();
            zw.write_all(data).unwrap();
        }
        let cursor = zw.finish().unwrap();
        cursor.into_inner()
    }

    /// windows staging 位置——fake_target 的父目录（test_root）下的
    /// .retrovid-update-<ver>（staging_dir_next_to 契约）
    fn staging_of(target: &Path, ver: &str) -> PathBuf {
        target.parent().unwrap().join(format!(".retrovid-update-{ver}"))
    }

    /// ReadyToRelaunch 事件解包——(program, args-as-stringvec)
    fn take_relaunch(events: &[SelfUpdateEvent]) -> Option<(PathBuf, Vec<String>)> {
        events.iter().find_map(|e| match e {
            SelfUpdateEvent::ReadyToRelaunch { program, args } => {
                Some((program.clone(), args.iter().map(|a| a.to_string_lossy().into_owned()).collect()))
            }
            _ => None,
        })
    }

    #[test]
    fn full_chain_zip_ready_to_relaunch() {
        let payload = make_release_zip(true);
        let hash = sha256_hex(&payload);
        let port = serve_payload(payload);
        let _ = test_root();
        let ver = "9.9.9-winfull";
        let asset = "RetroVid-9.9.9-windows-x64.zip";
        let info = info_for(port, ver, asset, &hash);
        let target = fake_target("winfull");
        let (rx, h) = spawn_run(info, target.clone(), Arc::new(AtomicBool::new(false)));
        let events = drain_events(&rx, std::time::Duration::from_secs(60));
        h.join().unwrap();

        // 进度事件必须在场（下载链活着）
        assert!(events.iter().any(|e| matches!(e, SelfUpdateEvent::Progress { downloaded, .. } if *downloaded > 0)),
                "应有进度事件: {events:?}");
        let Some((program, args)) = take_relaunch(&events) else {
            panic!("全链应达 ReadyToRelaunch，实得: {:?}", events.last());
        };
        // program=已验 payload 的独立 updater 副本——绝不位于将被 rename 的 payload 树内
        assert!(program.ends_with("retrovid-updater.exe"), "updater 应是独立副本: {}", program.display());
        assert!(program.exists(), "updater 副本应已落盘: {}", program.display());
        // args 契约：--apply-update + --pid/--dst/--payload/--staging/--log 成对
        assert!(args.contains(&"--apply-update".to_string()), "缺 --apply-update: {args:?}");
        for flag in ["--pid", "--dst", "--payload", "--staging", "--log"] {
            assert!(args.iter().any(|a| a == flag), "缺 flag {flag}: {args:?}");
        }
        let val_of = |flag: &str| -> String {
            let i = args.iter().position(|a| a == flag).unwrap();
            args[i + 1].clone()
        };
        assert_eq!(PathBuf::from(val_of("--dst")), target, "--dst 必须是安装目录");
        let payload_dir = PathBuf::from(val_of("--payload"));
        assert!(payload_dir.join("retrovid.exe").exists(), "payload 应已解压验证");
        assert!(payload_dir.join("bin").join("ffmpeg.exe").exists());
        assert!(!program.starts_with(&payload_dir), "updater 不得从将被移动的 payload 内运行");
        assert_eq!(PathBuf::from(val_of("--staging")), staging_of(&target, ver), "--staging 必须是同级目录");
        // Preparing 事件序：下载后发出
        assert!(events.iter().any(|e| matches!(e, SelfUpdateEvent::Preparing)), "缺 Preparing");

        // 测试不执行 updater——staging 所有权已移交，代行清理（同 macOS 纪律）；
        // %TEMP% helper 副本生产路径由启动清扫回收，此处直接清掉避免串例污染
        let _ = std::fs::remove_dir_all(staging_of(&target, ver));
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("retrovid-updater"));
    }

    #[test]
    fn hash_mismatch_rejects_and_cleans_staging() {
        let payload = make_release_zip(true);
        let port = serve_payload(payload);
        let _ = test_root();
        let ver = "9.9.9-winhash";
        let info = info_for(port, ver, "RetroVid-9.9.9-windows-x64.zip", &"0".repeat(64));
        let target = fake_target("winhash");
        let staging = staging_of(&target, ver);
        let (rx, h) = spawn_run(info, target, Arc::new(AtomicBool::new(false)));
        let events = drain_events(&rx, std::time::Duration::from_secs(60));
        h.join().unwrap();

        assert!(matches!(events.last(), Some(SelfUpdateEvent::Failed(SelfUpdateError::HashMismatch))),
                "hash 不符必须拒装: {:?}", events.last());
        assert!(!staging.exists(), "拒装后 staging 应自清: {}", staging.display());
    }

    #[test]
    fn payload_invalid_rejects_when_sidecar_missing() {
        // zip 缺 ffprobe——解压成功但契约验证必须拒（PayloadInvalid）
        let payload = make_release_zip(false);
        let hash = sha256_hex(&payload);
        let port = serve_payload(payload);
        let _ = test_root();
        let ver = "9.9.9-wininvalid";
        let info = info_for(port, ver, "RetroVid-9.9.9-windows-x64.zip", &hash);
        let target = fake_target("wininvalid");
        let staging = staging_of(&target, ver);
        let (rx, h) = spawn_run(info, target, Arc::new(AtomicBool::new(false)));
        let events = drain_events(&rx, std::time::Duration::from_secs(60));
        h.join().unwrap();

        assert!(matches!(events.last(), Some(SelfUpdateEvent::Failed(SelfUpdateError::PayloadInvalid))),
                "缺侧车必须 PayloadInvalid: {:?}", events.last());
        assert!(!staging.exists(), "拒装后 staging 应自清");
    }

    #[test]
    fn corrupt_zip_rejected_as_extract_failed() {
        // hash 正确但内容非 zip——核验过关后死于解压（ExtractFailed）
        let payload = vec![9u8; 50_000];
        let hash = sha256_hex(&payload);
        let port = serve_payload(payload);
        let _ = test_root();
        let ver = "9.9.9-wincorrupt";
        let info = info_for(port, ver, "RetroVid-9.9.9-windows-x64.zip", &hash);
        let target = fake_target("wincorrupt");
        let staging = staging_of(&target, ver);
        let (rx, h) = spawn_run(info, target, Arc::new(AtomicBool::new(false)));
        let events = drain_events(&rx, std::time::Duration::from_secs(60));
        h.join().unwrap();

        assert!(matches!(events.last(), Some(SelfUpdateEvent::Failed(SelfUpdateError::ExtractFailed(_)))),
                "非 zip 必须 ExtractFailed: {:?}", events.last());
        assert!(!staging.exists(), "拒装后 staging 应自清");
    }

    #[test]
    fn cancel_pre_set_aborts_before_first_byte() {
        let payload = make_release_zip(true);
        let hash = sha256_hex(&payload);
        let port = serve_payload(payload);
        let _ = test_root();
        let info = info_for(port, "9.9.9-wincancel", "RetroVid-9.9.9-windows-x64.zip", &hash);
        let (rx, h) = spawn_run(info, fake_target("wincancel"), Arc::new(AtomicBool::new(true)));
        let events = drain_events(&rx, std::time::Duration::from_secs(60));
        h.join().unwrap();
        assert!(matches!(events.last(), Some(SelfUpdateEvent::Failed(SelfUpdateError::Cancelled))),
                "预置取消必须中止: {:?}", events.last());
    }

    #[test]
    fn no_https_remote_url_rejected() {
        let _ = test_root();
        let mut info = info_for(1, "9.9.9-winntls", "RetroVid-9.9.9-windows-x64.zip", &"a".repeat(64));
        info.url = Some("http://evil.example.com/releases/tag/v9.9.9".into());
        let (rx, h) = spawn_run(info, fake_target("winntls"), Arc::new(AtomicBool::new(false)));
        let events = drain_events(&rx, std::time::Duration::from_secs(10));
        h.join().unwrap();
        assert!(matches!(events.last(), Some(SelfUpdateEvent::Failed(SelfUpdateError::NoDownloadUrl))),
                "非回环 http 必须拒绝: {:?}", events.last());
    }
}
