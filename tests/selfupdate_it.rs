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
use std::path::PathBuf;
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

fn spawn_run(info: UpdateInfo, target: PathBuf, cancel: Arc<AtomicBool>) -> (mpsc::Receiver<SelfUpdateEvent>, std::thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let h = std::thread::spawn(move || retrovid::selfupdate::run(&info, Some(target), cancel, tx));
    (rx, h)
}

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

        let script = events.iter().find_map(|e| match e {
            SelfUpdateEvent::ReadyToRelaunch { script } => Some(script.clone()),
            _ => None,
        });
        let Some(script) = script else {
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
        std::fs::write(&script, retrovid::selfupdate::install_script(pid, &src_app, &dst, &mountpoint, &staging)).unwrap();
        let out = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();

        // 核心断言：目标现在是 NEW-VERSION 内容
        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("NEW-VERSION"), "替换后应是新版内容: {plist}（stderr: {}）", String::from_utf8_lossy(&out.stderr));
        // 备份已清理
        assert!(!install_dir.join("RetroVid.app.upd-backup").exists(), "成功路径 backup 应清除");
        // staging 与脚本自清
        assert!(!staging.exists(), "staging 应被脚本清除");
        assert!(!script.exists(), "脚本应自清 $0");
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
        std::fs::write(&script, retrovid::selfupdate::install_script(pid, &ghost_src, &dst, &root.join("mnt-rb"), &staging)).unwrap();
        let _ = std::process::Command::new("/bin/sh").arg(&script).output().unwrap();

        let plist = std::fs::read_to_string(dst.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("OLD-VERSION"), "ditto 失败必须回滚归位: {plist}");
    }
}
