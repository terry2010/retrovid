//! worker/queue 集成测试——通过真实 Converter 走完整任务生命周期
use retrovid::ffmpeg::locate;
use retrovid::input3d::Input3DFormat;
use retrovid::presets::PresetRegistry;
use retrovid::queue::Job;
use retrovid::subtitles::ass_generate::final_style;
use retrovid::ffmpeg::command::ConvertSpec;
use retrovid::worker::{dedupe_output_path, Converter, FnSink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn bins() -> retrovid::ffmpeg::FFmpegBins {
    locate(None).expect("ffmpeg 必须可用")
}

fn workdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("retrovid-int-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_input(dir: &Path, name: &str, secs: u32) -> PathBuf {
    let out = dir.join(name);
    if out.exists() {
        return out;
    }
    let b = bins();
    let status = Command::new(&b.ffmpeg)
        .args([
            "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", &format!("testsrc2=size=640x360:rate=24:duration={secs}"),
            "-f", "lavfi", "-i", &format!("sine=frequency=440:duration={secs}"),
            "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
            &out.to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(status.success());
    out
}

fn spec_for(input: &Path, output: &Path) -> ConvertSpec {
    let reg = PresetRegistry::load_with_user_dir(PathBuf::from("/nonexistent")).unwrap();
    let preset = reg.get("3ds-2d").unwrap().clone();
    let job = Job::new(1, input.to_path_buf(), "3ds-2d".into());
    ConvertSpec {
        input: input.to_path_buf(),
        output: output.to_path_buf(),
        preset: preset.clone(),
        audio_track: None,
        input3d: Input3DFormat::Sbs,
        seek_secs: None,
        duration_secs: Some(2.0),
        subtitles: Default::default(),
        burn_ass_file: None,
        final_style: final_style(&job, &preset),
    }
}

#[test]
fn worker_full_conversion_with_progress() {
    let dir = workdir("full");
    let input = make_input(&dir, "in.mkv", 4);
    let output = dir.join("out.mkv");
    let spec = spec_for(&input, &output);
    let conv = Converter::new(bins());
    let cancel = Arc::new(AtomicBool::new(false));
    let mut progress_count = 0usize;
    let mut monotonic = true;
    let mut last = 0.0f32;
    let mut sink = FnSink {
        progress: |p, _t, _eta| {
            progress_count += 1;
            if p < last - 0.001 {
                monotonic = false;
            }
            last = p;
        },
        log: |_| {},
    };
    let result = conv.convert(&spec, &cancel, &mut sink).expect("转换成功");
    assert!(result.exists(), "输出文件存在");
    assert!(progress_count >= 1, "收到进度回调: {progress_count}");
    assert!(monotonic, "进度单调不减");
    // .part 已清理
    assert!(!dir.join("out.mkv.part").exists(), ".part 临时文件已清理");
    // 探测输出
    let pr = conv.probe(&result).unwrap();
    assert_eq!((pr.width, pr.height), (800, 240));
}

#[test]
fn worker_cancel_kills_ffmpeg_and_cleans_part() {
    let dir = workdir("cancel");
    // 长输入确保有时间取消
    let input = make_input(&dir, "long.mkv", 60);
    let output = dir.join("out.mkv");
    let mut spec = spec_for(&input, &output);
    spec.duration_secs = Some(55.0);
    let conv = Converter::new(bins());
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = cancel.clone();
    // 300ms 后取消
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        cancel2.store(true, Ordering::Relaxed);
    });
    let mut sink = FnSink { progress: |_, _, _| {}, log: |_| {} };
    let result = conv.convert(&spec, &cancel, &mut sink);
    assert!(result.is_err(), "取消应导致错误返回");
    let err = result.unwrap_err().to_string();
    assert!(err.contains("取消") || err.contains("cancel"), "错误标记取消: {err}");
    // .part 必须被清理
    assert!(!dir.join("out.mkv.part").exists(), ".part 残留被清理");
    assert!(!output.exists(), "最终输出不存在");
}

#[test]
fn dedupe_path_conflicts() {
    let dir = workdir("dedupe");
    let base = dir.join("film_3ds-sbs.mkv");
    std::fs::write(&base, "x").unwrap();
    let p1 = dedupe_output_path(&base);
    assert_ne!(p1, base, "冲突时换名");
    assert!(p1.to_string_lossy().contains("film_3ds-sbs_1"), "命名格式: {}", p1.display());
    std::fs::write(&p1, "x").unwrap();
    let p2 = dedupe_output_path(&base);
    assert!(p2.to_string_lossy().contains("_2"), "递增: {}", p2.display());
}

#[test]
fn preview_video_pipe_produces_frames() {
    let dir = workdir("preview");
    let input = make_input(&dir, "prev.mkv", 3);
    let b = bins();
    let stop = Arc::new(AtomicBool::new(false));
    let mut pipe = retrovid::preview::video::VideoPipe::spawn(&b, &input, 0.0, 320, 180, stop.clone())
        .expect("视频管道启动");
    assert!(pipe.width > 0 && pipe.height > 0, "管道尺寸有效");
    // 等最多 3s 收帧
    let mut got = 0usize;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline && got < 3 {
        if pipe.try_latest().is_some() {
            got += 1;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    stop.store(true, Ordering::Relaxed);
    assert!(got >= 1, "至少收到 1 帧: {got}");
}

#[test]
fn preview_audio_pipe_or_graceful_degrade() {
    let dir = workdir("pcmaudio");
    let input = make_input(&dir, "audio.mkv", 3);
    let b = bins();
    let stop = Arc::new(AtomicBool::new(false));
    // 无声卡环境应优雅失败（Err），有声卡则管道工作
    match retrovid::preview::audio::AudioPipe::spawn(&b, &input, 0.0, Some(0), stop.clone()) {
        Ok(pipe) => {
            // 播放 500ms 验证不 panic
            std::thread::sleep(Duration::from_millis(500));
            drop(pipe);
            println!("音频管道运行正常（有声卡）");
        }
        Err(e) => {
            println!("无声卡环境，优雅降级: {e}");
        }
    }
    stop.store(true, Ordering::Relaxed);
}
