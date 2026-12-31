pub mod command;
pub mod probe;
pub mod progress;

use crate::procx::HideConsole;
use anyhow::{anyhow, Context};
use std::path::{Path, PathBuf};
use std::process::Command;

/// ffmpeg/ffprobe 二进制定位：捆绑 → PATH → ffmpeg-sidecar 缓存
#[derive(Debug, Clone)]
pub struct FFmpegBins {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub source: BinSource,
    /// 是否含 libass（subtitles/ass 滤镜）——无 libass 的构建烧录不可用（如 brew 版）
    pub has_libass: bool,
}

/// 检测 ffmpeg 是否含 libass 字幕滤镜。必经 run_capture_timeout——
/// 用户自定义路径可指向任意二进制，挂死的假 ffmpeg 不得钉死 locate 链
pub fn detect_libass(ffmpeg: &std::path::Path) -> bool {
    run_capture_timeout(
        &ffmpeg.to_path_buf(),
        &["-hide_banner", "-filters"],
        std::time::Duration::from_secs(15),
    )
    .map(|(out, _err, success)| {
        success && {
            let text = String::from_utf8_lossy(&out);
            text.lines().any(|l| l.contains(" subtitles ") || l.trim_start().starts_with("..C subtitles"))
                || text.contains("subtitles")
        }
    })
    .unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinSource {
    Bundled,
    SystemPath,
    Sidecar,
    Custom,
}

impl std::fmt::Display for BinSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bundled => write!(f, "bundled"),
            Self::SystemPath => write!(f, "system PATH"),
            Self::Sidecar => write!(f, "sidecar cache"),
            Self::Custom => write!(f, "custom"),
        }
    }
}

#[cfg(unix)]
fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.is_file()
        && std::fs::metadata(p)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable(p: &Path) -> bool {
    p.is_file()
}

fn exe_name(base: &str) -> String {
    #[cfg(target_os = "windows")]
    { format!("{base}.exe") }
    #[cfg(not(target_os = "windows"))]
    { base.to_string() }
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let target = exe_name(name);
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(&target);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// 捆绑目录：exe 向上逐级找 bin/ffmpeg——覆盖 target/debug、deps、examples、.app 布局
fn bundled_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let mut dir = exe.parent().map(|p| p.to_path_buf());
    for _ in 0..6 {
        let d = dir.clone()?;
        // 普通/开发布局: bin/ffmpeg（要求二进制存在，避免空目录误判）
        let direct = d.join("bin");
        if direct.join(exe_name("ffmpeg")).exists() {
            return Some(direct);
        }
        // macOS .app: Contents/Resources/bin
        let res = d.join("Resources").join("bin");
        if res.join(exe_name("ffmpeg")).exists() {
            return Some(res);
        }
        dir = d.parent().map(|p| p.to_path_buf());
    }
    // 最后尝试 CWD/bin（开发期 cargo test 兜底）
    if let Ok(cwd) = std::env::current_dir() {
        let c = cwd.join("bin");
        if c.join(exe_name("ffmpeg")).exists() {
            return Some(c);
        }
    }
    None
}

fn locate_custom(cp: &str) -> Option<FFmpegBins> {
    if cp.is_empty() {
        return None;
    }
    let ffmpeg = PathBuf::from(cp);
    if !is_executable(&ffmpeg) {
        tracing::warn!("自定义 ffmpeg 路径无效: {}", cp);
        return None;
    }
    let ffprobe = ffmpeg.parent()
        .map(|d| d.join(exe_name("ffprobe")))
        .filter(|p| is_executable(p))
        .or_else(|| find_in_path("ffprobe"))
        .unwrap_or_else(|| PathBuf::from(exe_name("ffprobe")));
    let has_libass = detect_libass(&ffmpeg);
    Some(FFmpegBins { ffmpeg, ffprobe, source: BinSource::Custom, has_libass })
}

fn locate_bundled() -> Option<FFmpegBins> {
    let dir = bundled_dir()?;
    let ffmpeg = dir.join(exe_name("ffmpeg"));
    let ffprobe = dir.join(exe_name("ffprobe"));
    if is_executable(&ffmpeg) && is_executable(&ffprobe) {
        let has_libass = detect_libass(&ffmpeg);
        return Some(FFmpegBins { ffmpeg, ffprobe, source: BinSource::Bundled, has_libass });
    }
    None
}

fn locate_system() -> Option<FFmpegBins> {
    if let (Some(ffmpeg), Some(ffprobe)) = (find_in_path("ffmpeg"), find_in_path("ffprobe")) {
        let has_libass = detect_libass(&ffmpeg);
        if !has_libass {
            tracing::warn!("系统 ffmpeg 无 libass——字幕烧录不可用，建议捆绑版");
        }
        return Some(FFmpegBins { ffmpeg, ffprobe, source: BinSource::SystemPath, has_libass });
    }
    None
}

fn locate_sidecar() -> Option<FFmpegBins> {
    let sidecar_dir = ffmpeg_sidecar::paths::sidecar_dir().ok()?;
    let ffmpeg = ffmpeg_sidecar::paths::ffmpeg_path();
    let ffprobe = sidecar_dir.join(exe_name("ffprobe"));
    if is_executable(&ffmpeg) {
        let has_libass = detect_libass(&ffmpeg);
        return Some(FFmpegBins {
            ffmpeg,
            ffprobe: if is_executable(&ffprobe) { ffprobe } else { ffmpeg_sidecar::ffprobe::ffprobe_path() },
            source: BinSource::Sidecar,
            has_libass,
        });
    }
    None
}

/// auto 级联解析（custom→bundled→system→sidecar）——兼容包装
pub fn locate(custom_path: Option<&str>) -> anyhow::Result<FFmpegBins> {
    locate_with_mode("auto", custom_path)
}

/// 模式感知解析（2026-12-15 审计根修——设置 UI 提供四模式选择但下游
/// 只消费 custom，bundled/system 完全不被尊重=静默级联到用户未选的源，
/// 违背选择即欺诈；显式选 bundled 却静默落到无 libass 的 system ffmpeg
/// 正是 F1 红线的隐蔽入口）。
/// auto=原级联；bundled/system/custom=严格单源，解析失败即 Err 浮出水面
/// （UI 走 bins_error 通道展示），不再静默回退到用户未选择的源
pub fn locate_with_mode(mode: &str, custom_path: Option<&str>) -> anyhow::Result<FFmpegBins> {
    match mode {
        "bundled" => locate_bundled().ok_or_else(|| anyhow!(
            "已选择 bundled 模式但未找到捆绑 ffmpeg/ffprobe——安装包可能损坏，请重新安装或改用 auto 模式"
        )),
        "system" => locate_system().ok_or_else(|| anyhow!(
            "已选择 system 模式但 PATH 中找不到 ffmpeg/ffprobe——请安装 ffmpeg 或改用 auto 模式"
        )),
        "custom" => {
            let cp = custom_path.unwrap_or("");
            if cp.is_empty() {
                return Err(anyhow!("已选择 custom 模式但未填写 ffmpeg 路径"));
            }
            locate_custom(cp).ok_or_else(|| anyhow!(
                "自定义 ffmpeg 路径无效或不可执行: {cp}——请修正路径或改用 auto 模式"
            ))
        }
        // auto（及未知值——宽松退化）——原级联
        _ => {
            if let Some(cp) = custom_path
                && let Some(b) = locate_custom(cp) {
                    return Ok(b);
                }
            if let Some(b) = locate_bundled() {
                return Ok(b);
            }
            if let Some(b) = locate_system() {
                return Ok(b);
            }
            if let Some(b) = locate_sidecar() {
                return Ok(b);
            }
            Err(anyhow!(
                "找不到 ffmpeg/ffprobe。请安装 ffmpeg（brew install ffmpeg）或在设置中指定路径"
            ))
        }
    }
}

/// 执行 ffprobe 并返回 stdout
pub fn run_ffprobe(ffprobe: &PathBuf, args: &[String]) -> anyhow::Result<String> {
    run_ffprobe_timeout(ffprobe, args, std::time::Duration::from_secs(15))
}

/// 带超时的 ffprobe 执行（v1.0.1 审计根修）——`.output()` 无限阻塞的
/// 病理输入（畸形文件挂死 demuxer）会永久钉死串行 probe 线程：后续所有
/// 文件的位深门/3D 识别/内嵌字幕枚举静默全灭。15s 上限远超正常 probe
/// （本地大文件也在秒级），超时 kill 降级为该文件 probe 失败——单文件
/// 坏死不传染队列
pub fn run_ffprobe_timeout(ffprobe: &PathBuf, args: &[String], timeout: std::time::Duration) -> anyhow::Result<String> {
    run_capture_timeout(ffprobe, args, timeout)
        .and_then(|(out, err, success)| {
            if success {
                Ok(String::from_utf8_lossy(&out).to_string())
            } else {
                Err(anyhow!("ffprobe 失败: {}", String::from_utf8_lossy(&err).chars().take(500).collect::<String>()))
            }
        })
}

/// 通用子进程捕获执行器（超时+pipe 排空+kill）——stdout/stderr 全捕获返回。
/// 一切"短任务型"ffmpeg/ffprobe 调用（probe/抽帧/字幕抽取）必经此径：
/// 无限阻塞的病理输入不得钉死任何线程（v1.0.1 审计根修链）。
/// 注意：kill 语义对单进程目标精确（ffmpeg/ffprobe 均不 fork 孙进程——
/// 目标死亡内核即收 fd，pipe 关闭 reader 退出）。若目标自身 fork 孙进程，
/// 孙进程继承 pipe 写端可拖延 reader join——本执行器不为该场景设计
/// macOS/Linux 静态 ffmpeg 的 openssl 默认证书搜索路径不存在时,
/// TLS verify failed 会把 CDN 取流误诊为反爬 403(relay链三小时误诊实证)。
/// SSL_CERT_FILE 是 openssl 标准 env 覆盖位,逐候选路径探测首个存在者。
/// 仅远程输入需要(本地文件无TLS),不覆盖用户已有 env(自定义CA尊重)。
/// 单一权威——relay转码与detect3d取帧两条链共用
pub fn ssl_cert_file_env() -> Option<(&'static str, std::ffi::OsString)> {
    if std::env::var_os("SSL_CERT_FILE").is_some() {
        return None;
    }
    for cand in [
        "/etc/ssl/cert.pem",                    // macOS 系统束
        "/etc/ssl/certs/ca-certificates.crt",   // Debian/Ubuntu
        "/etc/pki/tls/certs/ca-bundle.crt",     // RHEL/Fedora
    ] {
        if std::path::Path::new(cand).exists() {
            return Some(("SSL_CERT_FILE", std::ffi::OsString::from(cand)));
        }
    }
    None
}

pub fn run_capture_timeout<S: AsRef<std::ffi::OsStr>>(bin: &PathBuf, args: &[S], timeout: std::time::Duration) -> anyhow::Result<(Vec<u8>, Vec<u8>, bool)> {
    run_capture_timeout_env(bin, args, timeout, &[])
}

/// 捕获输出上限（2026-12-31 全量审计根修）——与 remote.rs yt-dlp 执行器同纪律：
/// 病理媒体（海量流/元数据）或异常 ffprobe 输出不得把 drain 线程内存打爆。
/// 超限后丢弃剩余字节持续排空（防子进程写阻塞假超时），返回后整单判失败
const MAX_CAPTURE_STDOUT_BYTES: usize = 16 * 1024 * 1024;
const MAX_CAPTURE_STDERR_BYTES: usize = 1024 * 1024;

/// env注入变体——远程TLS证书束等子进程环境修正的唯一通道
pub fn run_capture_timeout_env<S: AsRef<std::ffi::OsStr>>(bin: &PathBuf, args: &[S], timeout: std::time::Duration, envs: &[(&str, &std::ffi::OsStr)]) -> anyhow::Result<(Vec<u8>, Vec<u8>, bool)> {
    use std::io::Read;
    use std::process::Stdio;
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .hide_console();
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn()
        .with_context(|| format!("无法执行: {}", bin.display()))?;
    // pipe 排空线程——不排则缓冲满即子进程阻塞，轮询永不见退出=假超时。
    // 有界存储但持续排空：超限后丢弃剩余字节（子进程不会因 pipe 满阻塞），
    // 返回 truncated 标记由调用方拒收截断输出
    fn drain(pipe: impl Read + Send + 'static, cap: usize) -> std::thread::JoinHandle<(Vec<u8>, bool)> {
        std::thread::spawn(move || {
            let mut p = pipe;
            let mut buf = Vec::new();
            let mut truncated = false;
            let mut chunk = [0u8; 8192];
            loop {
                match p.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let room = cap.saturating_sub(buf.len());
                        if room > 0 {
                            let take = room.min(n);
                            buf.extend_from_slice(&chunk[..take]);
                            if take < n {
                                truncated = true;
                            }
                        } else {
                            truncated = true;
                        }
                    }
                }
            }
            (buf, truncated)
        })
    }
    let out_pipe = child.stdout.take().unwrap();
    let err_pipe = child.stderr.take().unwrap();
    let out_thread = drain(out_pipe, MAX_CAPTURE_STDOUT_BYTES);
    let err_thread = drain(err_pipe, MAX_CAPTURE_STDERR_BYTES);
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(_) => break None,
        }
    };
    let (out_bytes, out_trunc) = out_thread.join().unwrap_or_default();
    let (err_bytes, err_trunc) = err_thread.join().unwrap_or_default();
    let Some(status) = status else {
        return Err(anyhow!("进程超时（{}s）——输入可能畸形或介质无响应", timeout.as_secs()));
    };
    if out_trunc || err_trunc {
        return Err(anyhow!("子进程输出超过上限（stdout {} 字节 / stderr {} 字节）", MAX_CAPTURE_STDOUT_BYTES, MAX_CAPTURE_STDERR_BYTES));
    }
    Ok((out_bytes, err_bytes, status.success()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v1.2.2 战役——locate_custom 边界矩阵+sidecar 探测不死
    #[test]
    fn locate_custom_boundary_matrix() {
        assert!(locate_custom("").is_none(), "空路径 None");
        assert!(locate_custom("/nonexistent/never-ffmpeg").is_none(), "不存在路径 None");
        assert!(locate_custom("/tmp").is_none(), "目录无 ffmpeg None");
    }

    #[test]
    fn locate_sidecar_no_panic() {
        // sidecar 目录通常不存在于 dev——None 合法；存在则结构完整
        if let Some(b) = locate_sidecar() {
            assert!(b.ffmpeg.exists() || b.ffmpeg.is_absolute());
        }
    }

    #[test]
    fn locate_bundled_finds_dev_bins() {
        // 开发仓 bin/ 兜底链——CWD 分支覆盖（测试 cwd=仓根）
        let b = locate_bundled().expect("开发环境 bundled 必中");
        assert!(b.ffmpeg.exists());
    }

    /// probe 超时回归锁（v1.0.1 审计根修）——沉睡的假 ffprobe 必须在
    /// 超时窗内被 kill 报错而非永久阻塞。病理输入挂死 demuxer 的模拟
    #[test]
    fn ffprobe_timeout_kills_hung_process() {
        // /bin/sleep 直驱——无 shell 无孙进程（ffmpeg/ffprobe 的真实形态：
        // 单进程目标，kill 即全死）。shell 脚本会 fork 孙进程继承 pipe——
        // 那是执行器注释明示不为设计的情形，不是本测试的考察点
        let fake = PathBuf::from("/bin/sleep");
        if !fake.exists() {
            return; // 极端环境无 sleep——跳过
        }
        let dir = std::env::temp_dir().join(format!("ffprobe-hang-{}", std::process::id()));
        let t0 = std::time::Instant::now();
        let r = run_ffprobe_timeout(&fake, &["30".into()], std::time::Duration::from_millis(400));
        let el = t0.elapsed();
        assert!(r.is_err(), "沉睡进程必须报错");
        assert!(r.unwrap_err().to_string().contains("超时"), "错误必须标记超时");
        assert!(el < std::time::Duration::from_secs(3), "kill 必须敏捷非 30s 沉睡: {el:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 捕获输出有界（2026-12-31 全量审计根修）——病理巨量 stdout 必须拒绝
    /// 而非整包进内存；小输出正常放行
    #[cfg(unix)]
    #[test]
    fn run_capture_timeout_rejects_oversized_output() {
        let sh = PathBuf::from("/bin/sh");
        let arg = "head -c 17000000 /dev/zero".to_string();
        let r = run_capture_timeout(&sh, &["-c".to_string(), arg], std::time::Duration::from_secs(5));
        assert!(r.is_err(), "超限输出必须拒绝");
        assert!(r.unwrap_err().to_string().contains("上限"), "错误须标记上限");
        let ok = run_capture_timeout(&sh, &["-c".to_string(), "printf hi".to_string()], std::time::Duration::from_secs(5))
            .expect("小输出不得误杀");
        assert_eq!(ok.0, b"hi");
        assert!(ok.2);
    }

    /// 正常路径不回归——真 ffprobe -version 快速通过
    #[test]
    fn ffprobe_timeout_fast_path_unaffected() {
        if let Ok(bins) = locate(None) {
            let r = run_ffprobe_timeout(&bins.ffprobe, &["-version".into()], std::time::Duration::from_secs(5));
            assert!(r.is_ok(), "正常 probe 不得误杀: {:?}", r.err());
        }
    }

    #[test]
    fn locate_finds_something_on_dev_machine() {
        // 开发机上 brew ffmpeg 在 PATH 中，至少能找到 system
        if let Ok(bins) = locate(None) {
            assert!(bins.ffmpeg.exists());
        }
    }

    #[test]
    fn custom_invalid_path_falls_through() {
        // 无效自定义路径不应 panic（auto 级联语义——落 bundled/system）。
        // 最小断言（v1.0.12 P2）：Ok 时必须非 Custom 源且 ffmpeg 真实存在
        if let Ok(b) = locate(Some("/nonexistent/ffmpeg")) {
            assert!(b.ffmpeg.exists(), "回退结果必须指向真实 ffmpeg");
            assert!(
                !matches!(b.source, crate::ffmpeg::BinSource::Custom),
                "无效自定义路径不得记 Custom 源"
            );
        }
    }

    /// 模式严格性回归锁（2026-12-15 审计根修）——设置 UI 四模式曾被下游
    /// 静默忽略只级联。custom/bundled/system 必须严格单源不回落
    #[test]
    fn mode_strictness_no_silent_fallback() {
        // custom 无效路径——严格模式必须 Err（auto 则级联不保证 Err）
        let r = crate::ffmpeg::locate_with_mode("custom", Some("/nonexistent/ffmpeg"));
        assert!(r.is_err(), "custom 严格模式无效路径必须报错不得静默回落");
        // custom 空路径——必须 Err 提示填写
        let r2 = crate::ffmpeg::locate_with_mode("custom", None);
        assert!(r2.is_err(), "custom 模式空路径必须报错");
        // bundled 模式——开发机 bin/ 在位则 Ok 且源正确
        if let Ok(b) = crate::ffmpeg::locate_with_mode("bundled", None) {
            assert_eq!(b.source, BinSource::Bundled, "bundled 模式结果源必须是 Bundled");
        }
        // system 模式——若解析成功源必须是 SystemPath（语义核心：不得静默换源）
        if let Ok(b) = crate::ffmpeg::locate_with_mode("system", None) {
            assert_eq!(b.source, BinSource::SystemPath, "system 模式结果源必须是 SystemPath");
        }
        // auto 兼容包装不变——行为等价原级联
        let _ = crate::ffmpeg::locate_with_mode("auto", None);
    }
}
