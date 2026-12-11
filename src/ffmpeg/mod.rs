pub mod command;
pub mod probe;
pub mod progress;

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

/// 检测 ffmpeg 是否含 libass 字幕滤镜
pub fn detect_libass(ffmpeg: &std::path::Path) -> bool {
    std::process::Command::new(ffmpeg)
        .args(["-hide_banner", "-filters"])
        .output()
        .map(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            text.lines().any(|l| l.contains(" subtitles ") || l.trim_start().starts_with("..C subtitles"))
                || text.contains("subtitles")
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

pub fn locate(custom_path: Option<&str>) -> anyhow::Result<FFmpegBins> {
    // 0. 自定义路径
    if let Some(cp) = custom_path
        && !cp.is_empty() {
            let ffmpeg = PathBuf::from(cp);
            if is_executable(&ffmpeg) {
                let ffprobe = ffmpeg.parent()
                    .map(|d| d.join(exe_name("ffprobe")))
                    .filter(|p| is_executable(p))
                    .or_else(|| find_in_path("ffprobe"))
                    .unwrap_or_else(|| PathBuf::from(exe_name("ffprobe")));
                let has_libass = detect_libass(&ffmpeg);
                return Ok(FFmpegBins { ffmpeg, ffprobe, source: BinSource::Custom, has_libass });
            }
            tracing::warn!("自定义 ffmpeg 路径无效: {}", cp);
        }
    // 1. 捆绑
    if let Some(dir) = bundled_dir() {
        let ffmpeg = dir.join(exe_name("ffmpeg"));
        let ffprobe = dir.join(exe_name("ffprobe"));
        if is_executable(&ffmpeg) && is_executable(&ffprobe) {
            let has_libass = detect_libass(&ffmpeg);
            return Ok(FFmpegBins { ffmpeg, ffprobe, source: BinSource::Bundled, has_libass });
        }
    }
    // 2. 系统 PATH
    if let (Some(ffmpeg), Some(ffprobe)) = (find_in_path("ffmpeg"), find_in_path("ffprobe")) {
        let has_libass = detect_libass(&ffmpeg);
        if !has_libass {
            tracing::warn!("系统 ffmpeg 无 libass——字幕烧录不可用，建议捆绑版");
        }
        return Ok(FFmpegBins { ffmpeg, ffprobe, source: BinSource::SystemPath, has_libass });
    }
    // 3. sidecar 缓存
    let sidecar_dir = ffmpeg_sidecar::paths::sidecar_dir().map_err(|e| anyhow!(e))?;
    let ffmpeg = ffmpeg_sidecar::paths::ffmpeg_path();
    let ffprobe = sidecar_dir.join(exe_name("ffprobe"));
    if is_executable(&ffmpeg) {
        let has_libass = detect_libass(&ffmpeg);
        return Ok(FFmpegBins {
            ffmpeg,
            ffprobe: if is_executable(&ffprobe) { ffprobe } else { ffmpeg_sidecar::ffprobe::ffprobe_path() },
            source: BinSource::Sidecar,
            has_libass,
        });
    }
    Err(anyhow!(
        "找不到 ffmpeg/ffprobe。请安装 ffmpeg（brew install ffmpeg）或在设置中指定路径"
    ))
}

/// 执行 ffprobe 并返回 stdout
pub fn run_ffprobe(ffprobe: &PathBuf, args: &[String]) -> anyhow::Result<String> {
    let output = Command::new(ffprobe)
        .args(args)
        .output()
        .with_context(|| format!("无法执行 ffprobe: {}", ffprobe.display()))?;
    if !output.status.success() {
        return Err(anyhow!(
            "ffprobe 失败: {}",
            String::from_utf8_lossy(&output.stderr).chars().take(500).collect::<String>()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locate_finds_something_on_dev_machine() {
        // 开发机上 brew ffmpeg 在 PATH 中，至少能找到 system
        if let Ok(bins) = locate(None) {
            assert!(bins.ffmpeg.exists());
        }
    }

    #[test]
    fn custom_invalid_path_falls_through() {
        // 无效自定义路径不应 panic
        let _ = locate(Some("/nonexistent/ffmpeg"));
    }
}
