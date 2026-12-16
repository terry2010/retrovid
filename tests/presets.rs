//! 预设注册表测试——内置预设合法性/字段契约
//! （v1.0.12 重组：自 coverage_boost.rs 归位）




use retrovid::presets::PresetRegistry;

// ——— 自 coverage_boost.rs 归位 ———


// ——— preset 注册表边界 ———

#[test]
fn preset_registry_all_builtin_valid() {
    let reg = PresetRegistry::load().unwrap();
    let ids = reg.ids();
    assert!(ids.len() >= 4, "至少 4 个内置预设");
    for id in &ids {
        let p = reg.get(id).unwrap();
        assert!(!p.meta.name.is_empty());
        if p.meta.id == "3d-convert" {
            // 3d-convert：零尺寸/零 fps=跟随源（build_task/测试弹窗单点解析为 probe 尺寸）
            assert_eq!(p.video.width, 0, "3d-convert 宽度=0（跟随源）");
            assert_eq!(p.video.height, 0, "3d-convert 高度=0（跟随源）");
            assert_eq!(p.video.fps, 0, "3d-convert fps=0（跟随源）");
            assert_eq!(p.audio.codec, "copy", "3d-convert 音频直通保质量");
        } else {
            assert!(p.video.width > 0, "{id} 宽度>0");
            assert!(p.video.height > 0, "{id} 高度>0");
            assert!(p.video.fps > 0);
        }
    }
    // SBS 预设验证
    let sbs = reg.get("3ds-sbs").unwrap();
    assert!(sbs.meta.requires_sbs);
    assert!(sbs.video.filter_complex.as_deref().unwrap_or("").contains("{SPLIT_TO_EYES}"), "SBS 预设含拆分占位符");
    assert!(sbs.video.filter_complex.as_deref().unwrap_or("").contains("{SUBS}"), "SBS 预设含字幕占位符");
}

/// 陈列顺序回归锁（2026-12-17 用户裁决）——下拉展示序=builtin::ALL 顺序：
/// 通用转换器打头，每族 3D 在前 2D 在后，掌机殿后。
/// 用户自定义预设追加于内建之后不改内建相对序
#[test]
fn builtin_preset_display_order_locked() {
    let reg = PresetRegistry::load_with_user_dir(std::path::PathBuf::from("/nonexistent-dir")).unwrap();
    let ids = reg.ids();
    let expect = ["3d-convert", "3ds-sbs", "3ds-2d", "o3ds-sbs", "o3ds-2d", "psp", "psvita"];
    assert_eq!(
        &ids[..expect.len()], &expect,
        "内建预设陈列序偏离用户裁决"
    );
}
