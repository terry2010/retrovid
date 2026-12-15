//! v1.0.1 审计修复链的集成级补测——单元已测两端，本文件测**接缝**：
//! probe(真实 ffprobe 输出) → device 门的 hi10p 全链路，
//! 以及 demo/资产输出路径决策分支

use retrovid::ffmpeg::locate;
use retrovid::lanserver::device::{self, DeviceKind};
use std::path::PathBuf;
use std::process::Command;

fn unique_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("cb8-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// hi10p 全链实证——真实合成 10-bit 片 → 真实 ffprobe 解析 → 双门必须拒。
/// 单测覆盖门逻辑+json fixture，本测试锁最危险接缝：**真实 ffprobe 对
/// 10-bit 内容的 pix_fmt/profile 输出字段确实被 probe 正确捕获**——
/// fixture 是人造 json，字段名/位置的版本漂移只有真 probe 能抓
#[test]
fn hi10p_real_probe_to_gate_chain() {
    let Ok(bins) = locate(None) else { eprintln!("skip: no ffmpeg"); return };
    let dir = unique_dir("hi10");
    let src = dir.join("hi10.mkv");
    let st = Command::new(&bins.ffmpeg)
        .args([
            "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=size=640x240:rate=24:duration=2",
            "-c:v", "libx264", "-pix_fmt", "yuv420p10le",
        ])
        .arg(&src)
        .output()
        .unwrap();
    if !st.status.success() {
        eprintln!("skip: x264 10-bit 不可用（静态构建变体）");
        return;
    }
    let pr = retrovid::ffmpeg::probe::probe(&bins.ffprobe, &src).expect("probe");
    // 接缝断言 1——codec 名无破绽（这正是漏洞根源）
    assert_eq!(pr.video_codec, "h264");
    // 接缝断言 2——位深/profile 真实捕获
    assert_eq!(pr.video_pix_fmt, "yuv420p10le", "真实 ffprobe 的 10-bit pix_fmt 必须捕获");
    assert!(pr.video_profile.contains("10"), "High 10 profile 必须捕获: {}", pr.video_profile);
    // 接缝断言 3——双门拒（尺寸/容器全合规也要拒——位深独立判据）
    assert!(!device::remux_ok(DeviceKind::N3ds, &pr.video_codec, pr.width, pr.height, &pr.video_pix_fmt, pr.fps));
    assert!(!device::direct_play_ok(DeviceKind::Pc, "mov,mp4,m4a", &pr.video_codec, pr.width, pr.height, "aac", &pr.video_pix_fmt, pr.fps));
    // 对照——8-bit 正常片同链放行
    let src8 = dir.join("normal.mkv");
    let st8 = Command::new(&bins.ffmpeg)
        .args([
            "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=size=640x240:rate=24:duration=2",
            "-c:v", "libx264", "-pix_fmt", "yuv420p",
        ])
        .arg(&src8)
        .output()
        .unwrap();
    assert!(st8.status.success());
    let pr8 = retrovid::ffmpeg::probe::probe(&bins.ffprobe, &src8).expect("probe 8bit");
    assert_eq!(pr8.video_pix_fmt, "yuv420p");
    assert!(device::remux_ok(DeviceKind::N3ds, &pr8.video_codec, pr8.width, pr8.height, &pr8.video_pix_fmt, pr8.fps), "8-bit 对照必须放行");
}

/// demo/资产输出路径决策分支——v1.0.1 修复（demo 覆盖写）的行为锁：
/// demo 重复试转**必须命中同一路径**（覆盖语义），完整转换在占用下必须 dedupe
#[test]
fn resolve_output_path_demo_overwrites_assets_dedupe() {
    use retrovid::app::resolve_output_path;
    use retrovid::presets::PresetRegistry;
    use retrovid::queue::{Job, JobStatus};
    let dir = unique_dir("outpath");
    let registry = PresetRegistry::load().expect("presets");
    let preset = registry.get("3ds-sbs").or_else(|| registry.get("3ds-2d")).expect("preset 存在").clone();
    let input = dir.join("Movie.mkv");
    std::fs::write(&input, b"x").unwrap();
    let mkjob = |demo: Option<u64>| {
        let mut j = Job::new(1, input.clone(), "3ds-sbs".into());
        j.demo_secs = demo;
        j.status = JobStatus::Queued;
        j
    };
    // demo 分支——路径无占用时与 dedupe 结果一致（裸路径）
    let job_demo = mkjob(Some(10));
    let p1 = resolve_output_path(&job_demo, &preset, &dir);
    // 占位后 demo 必须**仍命中同一路径**（覆盖写语义——不增殖）
    std::fs::create_dir_all(p1.parent().unwrap()).unwrap();
    std::fs::write(&p1, b"old demo").unwrap();
    let p2 = resolve_output_path(&job_demo, &preset, &dir);
    assert_eq!(p1, p2, "demo 重复试转必须同路径覆盖——不增殖编号副本");
    // 完整转换对照——同条件下必须 dedupe 出让
    let job_real = mkjob(None);
    let r1 = resolve_output_path(&job_real, &preset, &dir);
    std::fs::create_dir_all(r1.parent().unwrap()).unwrap();
    std::fs::write(&r1, b"existing asset").unwrap();
    let r2 = resolve_output_path(&job_real, &preset, &dir);
    assert_ne!(r1, r2, "完整转换在占用下必须 dedupe——用户资产不可覆盖");
    assert!(r2.to_string_lossy().contains("_1"), "dedupe 编号后缀: {}", r2.display());
}
