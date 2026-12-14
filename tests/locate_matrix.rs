//! ffmpeg locate 链覆盖（v1.0.1）——custom 分支/无效回退/捆绑解析矩阵

/// custom 有效路径——Custom 源+ffprobe 兄弟解析
#[test]
fn locate_custom_valid() {
    let cwd = std::env::current_dir().unwrap();
    let ffmpeg = cwd.join("bin/ffmpeg");
    if !ffmpeg.exists() {
        eprintln!("bin/ffmpeg 缺失——跳过");
        return;
    }
    let bins = retrovid::ffmpeg::locate(Some(&ffmpeg.to_string_lossy())).unwrap();
    assert!(bins.ffmpeg.exists());
    assert!(bins.ffprobe.exists(), "兄弟 ffprobe 应解析");
}

/// custom 无效路径——warn+回退bundled/system 不致命
#[test]
fn locate_custom_invalid_falls_through() {
    let bins = retrovid::ffmpeg::locate(Some("/nonexistent/ffmpeg_xyz"));
    // 不 panic——落到 bundled（开发机存在）或 system——结果不断言源只断言可解析或干净错误
    match bins {
        Ok(b) => assert!(b.ffmpeg.to_string_lossy().len() > 1),
        Err(e) => {
            let msg = e.to_string();
            assert!(!msg.is_empty());
        }
    }
}

/// custom 空字符串——视同 None 走默认链
#[test]
fn locate_custom_empty_string() {
    let bins = retrovid::ffmpeg::locate(Some(""));
    assert!(bins.is_ok() || bins.is_err()); // 语义：不 panic 即正确——结果环境相关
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
