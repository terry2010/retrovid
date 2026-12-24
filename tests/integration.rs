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
        input_headers: None,
        audio_input: None,
        output: output.to_path_buf(),
        preset: preset.clone(),
        audio_track: None,
        input3d: Input3DFormat::Sbs,
        output3d: retrovid::input3d::Output3DFormat::Sbs,
        seek_secs: None,
        duration_secs: Some(2.0),
        subtitles: Default::default(),
        burn_ass_file: None,
        mux_ass_file: None,
        input_width: 0,
        input_height: 0,
        input_rotation: 0,
        input_interlaced: false,
        final_style: final_style(&job, &preset),
        overwrite_ok: true,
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

/// 挂死转换的取消端到端证明（2026-12-20 审计根修回归锁）——
/// `.part` 预置为无读者 FIFO：ffmpeg 永久阻塞在输出打开，零进度输出=
/// read 循环永不返回的形态。修复前 cancel 永不被观察（本测试会挂死）；
/// 看门狗修复后必须在数秒内返回 ConversionCancelled
#[cfg(unix)]
#[test]
fn worker_cancel_hung_conversion_without_any_output() {
    let dir = workdir("cancel-hung");
    let input = make_input(&dir, "in.mkv", 4);
    let output = dir.join("out.mkv");
    let fifo = dir.join("out.mkv.part");
    let st = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(st.success(), "mkfifo 必须成功");
    let spec = spec_for(&input, &output);
    let conv = Converter::new(bins());
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel2 = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1200));
        cancel2.store(true, Ordering::Relaxed);
    });
    let mut sink = FnSink { progress: |_, _, _| {}, log: |_| {} };
    let start = std::time::Instant::now();
    let result = conv.convert(&spec, &cancel, &mut sink);
    let elapsed = start.elapsed();
    assert!(result.is_err(), "挂死+取消必须返回错误而非成功");
    // 下界防空转：ffmpeg 若对 fifo 快速报错（而非真挂死）会在 1.2s 取消
    // 计时器触发前返回——elapsed<1.1s 即证明测试根本没制造挂死，必须红
    assert!(
        elapsed >= Duration::from_millis(1100),
        "转换在取消计时器触发前返回={elapsed:?}——fifo 未造成真实挂死，测试空转"
    );
    assert!(
        elapsed < Duration::from_secs(8),
        "零输出挂死场景取消必须快速生效（看门狗通道）: {elapsed:?}——超时即 read 阻塞洞回归"
    );
    // 清理 fifo 残骸（convert 取消路径已删则幂等）
    let _ = std::fs::remove_file(&fifo);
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
    let mut pipe = retrovid::preview::video::VideoPipe::spawn(&b, &input, 0.0, 320, 180, stop.clone(), None, None)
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
    // 最小断言（v1.0.12 P2）：前置契约——输入素材必须真实存在，否则双分支均空转
    assert!(input.exists(), "音频管道测试输入缺失: {}", input.display());
    // 无声卡环境应优雅失败（Err），有声卡则管道工作
    match retrovid::preview::audio::AudioPipe::spawn(&b, &input, 0.0, Some(0), stop.clone(), None) {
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

/// 回归：非零 seek 时 ASS 事件必须前移（测试转换无硬字幕 bug 的根因修复）
#[test]
fn ass_generation_shifts_events_by_seek() {
    use retrovid::subtitles::{ass_generate, SubtitleMode, SubtitleSource};
    let dir = std::env::temp_dir().join("rv_seek_shift_test");
    std::fs::create_dir_all(&dir).unwrap();
    let srt = dir.join("in.srt");
    std::fs::write(&srt, "1\n00:00:01,000 --> 00:00:03,500\nHello Seek\n\n").unwrap();

    let mut job = retrovid::queue::Job::new(1, std::path::PathBuf::from("/tmp/in.mkv"), "3ds-sbs".into());
    job.subtitles.source = SubtitleSource::External(srt.clone());
    job.subtitles.mode = SubtitleMode::Burn;
    job.seek_secs = Some(2.0);

    let preset = retrovid::presets::PresetRegistry::load_with_user_dir(std::path::PathBuf::from("/nonexistent"))
        .unwrap().get("3ds-sbs").unwrap().clone();
    let ass = dir.join("out.ass");
    ass_generate::generate_for_job(&srt, &job, &preset, &ass).unwrap();
    let content = std::fs::read_to_string(&ass).unwrap();
    let dialogue = content.lines().find(|l| l.starts_with("Dialogue:")).expect("no dialogue");

    // 事件 1.0-3.5s 前移 2s → 0.0-1.5s（起点钳制到 0）
    assert!(dialogue.contains("0:00:00.00"), "shifted start should clamp to 0: {dialogue}");
    assert!(dialogue.contains("0:00:01.50"), "shifted end should be 1.5s: {dialogue}");

    // 对照：无 seek 保持原始时间
    job.seek_secs = None;
    let ass0 = dir.join("out0.ass");
    ass_generate::generate_for_job(&srt, &job, &preset, &ass0).unwrap();
    let content0 = std::fs::read_to_string(&ass0).unwrap();
    let dialogue0 = content0.lines().find(|l| l.starts_with("Dialogue:")).unwrap();
    assert!(dialogue0.contains("0:00:01.00"), "unshifted start: {dialogue0}");
}
