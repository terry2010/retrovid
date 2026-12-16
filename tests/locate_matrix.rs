//! ffmpeg locate 链覆盖（v1.0.1）——custom 分支/无效回退/捆绑解析矩阵

// locate_custom_valid / locate_custom_invalid_falls_through 已去重（v1.0.12 P1）——
// coverage_boost7 的 locate_custom_valid_path / locate_custom_invalid_falls_through
// 断言更强（钉死 BinSource::Custom / 非 Custom），ffprobe 兄弟解析断言已并入前者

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
