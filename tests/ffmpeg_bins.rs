//! ffmpeg locate/bins 链测试——custom 分支/无效回退/捆绑解析矩阵、libass 检测、
//! ffprobe 兄弟配对、BinSource 语义、mp4fast 边缘（v1.0.12 重组：自 locate_matrix/
//! coverage_boost*/coverage_wave 归位）

#[macro_use]
mod common;
use common::*;

use retrovid::ffmpeg;
use retrovid::ffmpeg::{locate, FFmpegBins};
use std::path::PathBuf;

/// custom 空字符串——视同 None 走默认链（成功时必须解析到真实存在的二进制）
#[test]
fn locate_custom_empty_string() {
    if let Ok(bins) = retrovid::ffmpeg::locate(Some("")) {
        assert!(bins.ffmpeg.exists(), "空 custom 必须回落默认链且命中真实二进制");
    }
    // ffmpeg 全缺环境——语义只要求不 panic（同 locate_default_chain 容忍度）
}

/// locate(None) 默认链——开发机 bundled 命中
#[test]
fn locate_default_chain() {
    if let Ok(bins) = retrovid::ffmpeg::locate(None) {
        assert!(bins.ffmpeg.exists() || bins.source == retrovid::ffmpeg::BinSource::SystemPath);
        // libass 检测执行了（结果环境相关——检测本身不 panic 即覆盖）
        let _ = bins.has_libass;
    }
}

// ——— 自 coverage_boost.rs 归位 ———

#[test]
fn ffmpeg_bins_clone_and_debug() {
    let bins = locate(None).unwrap();
    let cloned: FFmpegBins = bins.clone();
    assert_eq!(cloned.ffmpeg, bins.ffmpeg);
    let dbg = format!("{:?}", cloned.source);
    assert!(!dbg.is_empty());
}

// ——— 自 coverage_boost2.rs 归位 ———


// ——— ffmpeg mod 路径 ———

#[test]
fn detect_libass_on_bundled() {
    let b = ffmpeg_bins();
    let detected = retrovid::ffmpeg::detect_libass(&b.ffmpeg);
    if b.ffmpeg.to_string_lossy().contains("homebrew") {
        assert!(!detected, "brew ffmpeg 无 libass");
    } else {
        assert!(detected, "捆绑 ffmpeg 必须有 libass");
    }
}

// ——— 自 coverage_boost5.rs 归位 ———


#[test]
fn ffmpeg_bins_display_sources() {
    // BinSource Display 全覆盖
    use retrovid::ffmpeg::BinSource;
    assert!(!format!("{}", BinSource::Bundled).is_empty());
    assert!(!format!("{}", BinSource::SystemPath).is_empty());
    assert!(!format!("{}", BinSource::Custom).is_empty());
    assert!(!format!("{}", BinSource::Sidecar).is_empty());
}

// ——— 自 coverage_boost7.rs 归位 ———


// ——— ffmpeg locate 分支 ———

#[test]
fn locate_custom_valid_path() {
    // bin/ffmpeg 存在即真理——自定义路径指向它必须 Custom 源+libass 检测跑通
    let bundled = PathBuf::from("bin/ffmpeg");
    if !bundled.exists() {
        return;
    }
    let abs = std::fs::canonicalize(&bundled).unwrap();
    let b = ffmpeg::locate(Some(abs.to_str().unwrap())).expect("自定义有效路径必须成功");
    assert!(matches!(b.source, ffmpeg::BinSource::Custom));
    assert!(b.ffmpeg.ends_with("ffmpeg"));
    assert!(b.ffprobe.exists(), "兄弟 ffprobe 应解析");
}



#[test]
fn locate_custom_invalid_falls_through() {
    // 无效自定义路径——警告后落回捆绑/系统，不得 Err（bin 在仓库必存在）
    let b = ffmpeg::locate(Some("/nonexistent/ffmpeg")).expect("无效自定义必须回落");
    assert!(!matches!(b.source, ffmpeg::BinSource::Custom), "无效路径不得记 Custom");
}



#[test]
fn locate_bundled_has_libass() {
    // 项目铁律：bin/ffmpeg 必须含 libass——locate 默认路径必须检出
    let b = ffmpeg::locate(None).expect("bundled 必须存在");
    assert!(b.has_libass, "bundled ffmpeg 必须 libass（martin-riedl 构建）");
}



/// ffmpeg 辅助函数纯逻辑（v1.0.1 收尾）
#[test]
fn ffmpeg_helpers_pure_logic() {
    // detect_libass 对非 ffmpeg 二进制——执行失败必须 false 不得 panic
    let sham = std::path::PathBuf::from("/bin/sh");
    if sham.exists() {
        // 注意：detect_libass 是私有——经 locate 的 custom 路径间接验证：
        // /bin/sh 无 ffprobe 兄弟——fallback 链必须仍给可用结果或受控失败
        let r = retrovid::ffmpeg::locate(Some("/bin/sh"));
        // sh 不是 ffmpeg——libass 检测必 false，但 locate 仍应成功（custom 接受可执行文件）
        if let Ok(b) = r {
            assert!(!b.has_libass, "sh 不得报 libass");
        }
    }
}

// ——— 补迁 coverage_boost5.rs ———


// ——— ffmpeg/mod.rs 分支（假可执行文件） ———

#[test]
fn locate_custom_with_fake_ffprobe_alongside() {
    // 构造假 ffmpeg/ffprobe 覆盖自定义路径+兄弟 ffprobe 分支
    // Windows 侧兄弟查找按 exe_name() 拼 "ffprobe.exe"——假文件名必须带平台后缀，
    // 否则落 PATH 找到真 ffprobe（chocolatey 抢占实证）
    let dir = std::env::temp_dir().join(format!("rv-fakeff-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let exe = |b: &str| {
        #[cfg(target_os = "windows")]
        { format!("{b}.exe") }
        #[cfg(not(target_os = "windows"))]
        { b.to_string() }
    };
    let ff = dir.join(exe("ffmpeg"));
    let fp = dir.join(exe("ffprobe"));
    std::fs::write(&ff, "#!/bin/sh\necho ffmpeg fake\n").unwrap();
    std::fs::write(&fp, "#!/bin/sh\necho ffprobe fake\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ff, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&fp, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let bins = retrovid::ffmpeg::locate(Some(ff.to_str().unwrap())).unwrap();
    assert!(matches!(bins.source, retrovid::ffmpeg::BinSource::Custom));
    assert_eq!(bins.ffprobe, fp, "兄弟 ffprobe 配对");
    // libass 检测在假二进制上 → false（覆盖解析分支；Windows 下 spawn 非 PE 直接失败同 false）
    assert!(!bins.has_libass);
}

// ——— 补迁 coverage_boost6.rs ———


// ——— ffmpeg/mod 剩余分支 ———

#[test]
fn locate_custom_without_ffprobe_pair() {
    // 自定义 ffmpeg 存在但兄弟 ffprobe 缺失——走 fallback 链
    let dir = std::env::temp_dir().join(format!("rv-lone-ff-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 拷贝真 ffmpeg 但不放 ffprobe
    let bins = retrovid::ffmpeg::locate(None).unwrap();
    let lone = dir.join("ffmpeg");
    std::fs::copy(&bins.ffmpeg, &lone).unwrap();
    let result = retrovid::ffmpeg::locate(Some(lone.to_str().unwrap()));
    assert!(result.is_ok(), "孤立自定义 ffmpeg 仍可定位（ffprobe 走 PATH fallback）");
}
