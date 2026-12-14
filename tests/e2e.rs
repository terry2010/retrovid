//! 全自动 e2e 测试（§13.2）——lavfi 合成输入 → 真跑转换 → ffprobe/像素反验输出
//!
//! 运行：`cargo test --test e2e -- --test-threads=2`（编码密集，控制并发）

use retrovid::ffmpeg::command::{build_args, ConvertSpec};
use retrovid::ffmpeg::probe;
use retrovid::ffmpeg::{locate, FFmpegBins};
use retrovid::input3d::Input3DFormat;
use retrovid::presets::PresetRegistry;
use retrovid::subtitles::ass_generate::generate_for_job;
use retrovid::subtitles::sbs_ass::AssStyleSpec;
use retrovid::subtitles::{SubtitleMode, SubtitleOptions, SubtitleSource};
use retrovid::queue::Job;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

static BINS: OnceLock<FFmpegBins> = OnceLock::new();

fn bins() -> &'static FFmpegBins {
    BINS.get_or_init(|| locate(None).expect("ffmpeg 必须可用（bin/ 捆绑或系统）"))
}

fn assets_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("retrovid-e2e-assets");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ff(args: &[&str]) -> bool {
    let out = Command::new(&bins().ffmpeg)
        .args(args)
        .output()
        .expect("spawn ffmpeg");
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let lines: Vec<&str> = stderr.lines().collect();
        eprintln!("ffmpeg 失败 argv: {:?}", &args[..args.len().min(8)]);
        for line in lines.iter().rev().take(8).rev() {
            eprintln!("  {line}");
        }
    }
    out.status.success()
}

// ——— 资产合成 ———

fn ensure_assets() {
    // v0.5.2：顺扫死 PID 遗留输出目录（历史观察到 258MB 堆积）
    let _ = retrovid::tempclean::sweep_temp_dirs();
    let dir = assets_dir();
    // 2D 基础视频：testsrc2 + 440Hz 音轨，5s
    gen_once(&dir.join("2d.mkv"), &[
        "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=5",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=5",
        "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
    ]);
    // SBS 源：左眼 testsrc2 / 右眼 smptebars（不同图案验串眼）
    gen_once(&dir.join("sbs.mkv"), &[
        "-y", "-f", "lavfi", "-i", "testsrc2=size=960x540:rate=24:duration=4",
        "-f", "lavfi", "-i", "smptebars=size=960x540:rate=24:duration=4",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
        "-filter_complex", "[0:v][1:v]hstack[out]",
        "-map", "[out]", "-map", "2:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
    ]);
    // HSBS 源：hstack 后横向压缩一半（每眼 480x540 压缩态）
    gen_once(&dir.join("hsbs.mkv"), &[
        "-y", "-f", "lavfi", "-i", "testsrc2=size=960x540:rate=24:duration=4",
        "-f", "lavfi", "-i", "smptebars=size=960x540:rate=24:duration=4",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
        "-filter_complex", "[0:v][1:v]hstack,scale=iw/2:ih[out]",
        "-map", "[out]", "-map", "2:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
    ]);
    // OU 源：上下排列
    gen_once(&dir.join("ou.mkv"), &[
        "-y", "-f", "lavfi", "-i", "testsrc2=size=960x540:rate=24:duration=4",
        "-f", "lavfi", "-i", "smptebars=size=960x540:rate=24:duration=4",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
        "-filter_complex", "[0:v][1:v]vstack[out]",
        "-map", "[out]", "-map", "2:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
    ]);
    // 红蓝源：内容是伪红蓝风格即可——转换链对任何输入机械执行，资产只需能跑通
    gen_once(&dir.join("anaglyph.mkv"), &[
        "-y", "-f", "lavfi", "-i", "testsrc2=size=960x540:rate=24:duration=4",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
        "-filter_complex", "[0:v]hue=s=0.6[out]",
        "-map", "[out]", "-map", "1:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
    ]);
    // 多音轨：轨0轻声(0.05) 轨1重声(0.9)
    gen_once(&dir.join("multi_audio.mkv"), &[
        "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=4",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
        "-filter_complex", "[1:a]volume=0.05[quiet];[2:a]volume=0.9[loud]",
        "-map", "0:v", "-map", "[quiet]", "-map", "[loud]",
        "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
    ]);
    // 内嵌字幕轨视频
    let srt_path = dir.join("embedded.srt");
    if !srt_path.exists() {
        std::fs::write(&srt_path, "1\n00:00:00,500 --> 00:00:03,500\n内嵌字幕测试\n").unwrap();
    }
    gen_once(&dir.join("with_subs.mkv"), &[
        "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=4",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
        "-i", &srt_path.to_string_lossy(),
        "-map", "0:v", "-map", "1:a", "-map", "2:s",
        "-c:v", "libx264", "-crf", "23", "-c:a", "aac", "-c:s", "srt",
    ]);
    // 外挂字幕：UTF-8 + GBK
    let utf8 = dir.join("ext_utf8.srt");
    if !utf8.exists() {
        std::fs::write(&utf8, "1\n00:00:00,500 --> 00:00:03,500\n外挂字幕测试ABC\n").unwrap();
    }
    let gbk = dir.join("ext_gbk.srt");
    if !gbk.exists() {
        let text = "1\n00:00:00,500 --> 00:00:03,500\n中文字幕编码\n";
        let (encoded, _, _) = encoding_rs::GBK.encode(text);
        std::fs::write(&gbk, encoded).unwrap();
    }
    // 窄幅内容（4:3）验证 pad 保底
    gen_once(&dir.join("narrow43.mkv"), &[
        "-y", "-f", "lavfi", "-i", "testsrc2=size=640x480:rate=24:duration=4",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
        "-filter_complex", "[0:v]split[a][b];[a][b]hstack[out]",
        "-map", "[out]", "-map", "1:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
    ]);
}

fn gen_once(path: &Path, args: &[&str]) {
    // 已存在且非空 → 跳过（空/残缺文件是失败合成残留，重新生成）
    if path.exists() && std::fs::metadata(path).map(|m| m.len() > 0).unwrap_or(false) {
        return;
    }
    let _ = std::fs::remove_file(path);
    let full: Vec<&str> = std::iter::once("-hide_banner")
        .chain(std::iter::once("-loglevel"))
        .chain(std::iter::once("error"))
        .chain(args.iter().copied())
        .chain(std::iter::once(path.to_str().unwrap()))
        .collect();
    assert!(ff(&full), "测试资产合成失败: {}", path.display());
}

// ——— 验证辅助 ———

fn probe_out(path: &Path) -> probe::ProbeResult {
    probe::probe(&bins().ffprobe, path).expect("输出文件必须可探测")
}

fn make_spec(preset_id: &str, input: &Path, output: &Path, input3d: Input3DFormat) -> ConvertSpec {
    let reg = PresetRegistry::load_with_user_dir(PathBuf::from("/nonexistent")).unwrap();
    let preset = reg.get(preset_id).unwrap().clone();
    ConvertSpec {
        input: input.to_path_buf(),
        output: output.to_path_buf(),
        preset,
        audio_track: None,
        input3d,
        output3d: retrovid::input3d::Output3DFormat::Sbs,
        seek_secs: None,
        duration_secs: Some(2.0), // 短时长加速测试
        subtitles: SubtitleOptions::default(),
        burn_ass_file: None,
        mux_ass_file: None,
        // 真 probe 回填——zimg 缩放链走端到端覆盖（几何预计算实证正确性）
        input_width: probe::probe(&bins().ffprobe, input).map(|p| p.width).unwrap_or(0),
        input_height: probe::probe(&bins().ffprobe, input).map(|p| p.height).unwrap_or(0),
        input_rotation: probe::probe(&bins().ffprobe, input).map(|p| p.rotation).unwrap_or(0),
        input_interlaced: probe::probe(&bins().ffprobe, input).map(|p| p.interlaced).unwrap_or(false),
        final_style: AssStyleSpec::default(),
        overwrite_ok: true,
    }
}

fn run_ffmpeg(spec: &ConvertSpec) -> bool {
    let args = build_args(spec);
    let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    // v0.5.0：复制生产 cwd 语义——burn 滤镜引用裸文件名（worker.rs 注释），
    // 须以 ASS 所在目录为工作目录 spawn，否则滤镜找不到文件
    if spec.burn_ass_file.is_some()
        && let Some(dir) = spec.burn_ass_file.as_ref().unwrap().parent() {
            let out = Command::new(&bins().ffmpeg)
                .args(&arg_refs)
                .current_dir(dir)
                .output()
                .expect("spawn ffmpeg");
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                for line in stderr.lines().rev().take(6) {
                    eprintln!("  {line}");
                }
            }
            return out.status.success();
        }
    ff(&arg_refs)
}

fn out_dir(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("retrovid-e2e-out-{test}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 抽取输出文件某时刻帧为灰度 rawvideo
fn extract_frame_gray(video: &Path, seek: f64, out_w: u32, out_h: u32) -> Option<Vec<u8>> {
    let output = Command::new(&bins().ffmpeg)
        .args([
            "-hide_banner", "-loglevel", "error", "-y",
            "-ss", &format!("{seek:.2}"),
            "-i", &video.to_string_lossy(),
            "-frames:v", "1",
            "-vf", &format!("scale={out_w}:{out_h},format=gray"),
            "-f", "rawvideo", "-pix_fmt", "gray", "-",
        ])
        .output()
        .ok()?;
    if output.status.success() && output.stdout.len() >= (out_w * out_h) as usize {
        Some(output.stdout[..(out_w * out_h) as usize].to_vec())
    } else {
        None
    }
}

/// 两帧区域差异比例（差异像素占比）
fn region_diff_ratio(a: &[u8], b: &[u8]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let diff = a.iter().zip(b.iter()).filter(|(x, y)| (**x as i32 - **y as i32).abs() > 24).count();
    diff as f32 / a.len() as f32
}

/// 提取半幅像素（缩放后整帧内裁 x0..x0+w/2 区域）
fn half_region_pixels(frame: &[u8], x0: usize, w: usize, h: usize) -> Vec<u8> {
    let half = w / 2;
    let mut out = Vec::with_capacity(half * h);
    for y in 0..h {
        for x in x0..x0 + half {
            out.push(frame[y * w + x]);
        }
    }
    out
}

/// 音量测量：mean_volume dB
fn measure_volume(path: &Path) -> Option<f64> {
    let output = Command::new(&bins().ffmpeg)
        .args([
            "-hide_banner", "-i", &path.to_string_lossy(),
            "-af", "volumedetect", "-f", "null", "-",
        ])
        .output()
        .ok()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    for line in stderr.lines() {
        if let Some(pos) = line.find("mean_volume:") {
            let rest = &line[pos + 12..];
            let num_str: String = rest.trim().trim_end_matches(" dB").trim().to_string();
            return num_str.parse().ok();
        }
    }
    None
}

// ——— e2e 测试 ———

#[test]
fn e2e_2d_basic_conversion() {
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("2d").join("out.mp4");
    let spec = make_spec("3ds-2d", &dir.join("2d.mkv"), &out, Input3DFormat::Sbs);
    assert!(run_ffmpeg(&spec), "2D 转换必须成功");
    let pr = probe_out(&out);
    assert_eq!(pr.width, 800, "3ds-2d 输出宽 800");
    assert_eq!(pr.height, 240, "3ds-2d 输出高 240");
    assert_eq!(pr.video_codec, "h264");
    assert!((pr.fps - 30.0).abs() < 0.5, "fps 30: {}", pr.fps);
    assert!(!pr.audio_streams.is_empty(), "必须有音轨");
    // 时长约 2s（-t 2）
    assert!((pr.duration_secs - 2.0).abs() < 0.8, "时长≈2s: {}", pr.duration_secs);
}

#[test]
fn e2e_sbs_output_dimensions() {
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("sbs").join("out.mkv");
    let spec = make_spec("3ds-sbs", &dir.join("sbs.mkv"), &out, Input3DFormat::Sbs);
    assert!(run_ffmpeg(&spec), "SBS 转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (800, 240), "SBS 输出恒为 800x240");
}

#[test]
fn e2e_sbs_output_carries_stereo_side_data() {
    // v0.7.1 用户实证修复：Video player for 3DS 靠 AV_PKT_DATA_STEREO3D 检测 3D——
    // matroska 容器 + stereo_mode 元数据是唯一通路（mp4 往返即丢，已实证）
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("stereo_tag").join("out.mkv");
    let spec = make_spec("3ds-sbs", &dir.join("sbs.mkv"), &out, Input3DFormat::Sbs);
    assert!(run_ffmpeg(&spec), "SBS 转换必须成功");
    // 绕开内部 probe——直接问 ffprobe side data（检测语义与播放器完全一致）
    let output = std::process::Command::new(bins().ffprobe.clone())
        .args(["-v", "error", "-show_streams", "-select_streams", "v:0"])
        .arg(&out)
        .output().expect("ffprobe 运行");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("side_data_type=Stereo 3D"), "输出必须携带 Stereo 3D side data:\n{text}");
    assert!(text.contains("type=side by side"), "必须为 SBS 排布:\n{text}");
    // 容器必须为 matroska——mp4 保不住（病根实证）
    let fmt = std::process::Command::new(bins().ffprobe.clone())
        .args(["-v", "error", "-show_entries", "format=format_name", "-of", "csv=p=0"])
        .arg(&out)
        .output().expect("ffprobe 运行");
    assert!(String::from_utf8_lossy(&fmt.stdout).contains("matroska"), "3ds-sbs 输出必须为 matroska");
}

#[test]
fn e2e_mp4_drops_stereo_side_data_negative_control() {
    // 阴性对照：同样的元数据写进 mp4 必然丢失——锁定病根认知不退化
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("stereo_mp4").join("out.mp4");
    // 手工跑一条等价 mp4 命令（不经过预设——预设已是 mkv）
    let st = std::process::Command::new(bins().ffmpeg.clone())
        .args(["-y", "-i"]).arg(dir.join("sbs.mkv"))
        .args(["-t", "1", "-c:v", "libx264", "-crf", "30", "-s", "800x240",
               "-metadata:s:v:0", "stereo_mode=left_right", "-f", "mp4"])
        .arg(&out)
        .status().expect("ffmpeg 运行");
    assert!(st.success());
    let output = std::process::Command::new(bins().ffprobe.clone())
        .args(["-v", "error", "-show_streams", "-select_streams", "v:0"])
        .arg(&out)
        .output().expect("ffprobe 运行");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(!text.contains("side_data_type=Stereo 3D"), "mp4 必须丢失 side data（阴性对照）");
}

#[test]
fn e2e_hsbs_aspect_restored() {
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("hsbs").join("out.mkv");
    let spec = make_spec("3ds-sbs", &dir.join("hsbs.mkv"), &out, Input3DFormat::SbsHalf);
    assert!(run_ffmpeg(&spec), "HSBS 转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (800, 240));
    // 不竖图验证：HSBS 源每眼 480x540 压缩 → 还原 960x540 → 16:9 宽幅内容
    // 正确还原时眼睛内容几乎填满 400 宽（而非瘦高竖图）
    // 用像素验证：左眼下部区域应有 testsrc2 的特征亮度分布
    let frame = extract_frame_gray(&out, 0.5, 800, 240).expect("抽帧成功");
    // 左眼中心列（x=200）从上到下应有亮度变化（非纯色竖条）
    let col: Vec<u8> = (20..220).step_by(10).map(|y| frame[y * 800 + 200]).collect();
    let mean = col.iter().map(|&v| v as f64).sum::<f64>() / col.len() as f64;
    let var = col.iter().map(|&v| (v as f64 - mean).powi(2)).sum::<f64>() / col.len() as f64;
    assert!(var > 10.0, "画面应有内容变化（非空白/竖图）: var={var}");
    // 宽高比还原的硬断言：测量左眼区（x 0-400）非黑内容列的横向跨度。
    // 960x540 眼（AR 1.78）进 400x240 盒应几乎横向填满（≥350/400）——
    // eye_frame_dims 误用 unsquish 前半幅尺寸时 sw≈212，内容宽度只有一半
    // （该 bug 曾通过纯方差断言——方差对几何压缩不敏感，必须量物理宽度）
    let mut min_x = 400usize;
    let mut max_x = 0usize;
    for x in 0..400usize {
        let col_max = (0..240).map(|y| frame[y * 800 + x]).max().unwrap_or(0);
        if col_max > 24 {
            min_x = min_x.min(x);
            max_x = max_x.max(x);
        }
    }
    let span = max_x + 1 - min_x.min(max_x + 1);
    assert!(
        span >= 350,
        "眼内容横向跨度 {span}px 应接近满宽 400（宽高比还原失败会压到 ~212）"
    );
}

#[test]
fn e2e_eye_separation_no_cross() {
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("eyesep").join("out.mp4");
    let spec = make_spec("3ds-sbs", &dir.join("sbs.mkv"), &out, Input3DFormat::Sbs);
    assert!(run_ffmpeg(&spec));
    // 左眼区（0-400）应是 testsrc2，右眼区（400-800）应是 smptebars
    // smptebars 灰度下有竖直条纹特征：单行内明暗交替剧烈
    let frame = extract_frame_gray(&out, 0.5, 800, 240).expect("抽帧");
    // 验证两眼内容不同（拆分发生了）：对应位置镜像区域像素差异
    // testsrc2 与 smptebars 画面结构完全不同 → 左眼帧与右眼帧整体 diff 大
    let diff = region_diff_ratio(
        &half_region_pixels(&frame, 0, 800, 240),
        &half_region_pixels(&frame, 400, 800, 240),
    );
    assert!(
        diff > 0.15,
        "左右眼内容差异 {diff:.3} 应显著（两源画面不同）——证明拆分真实发生"
    );
}

#[test]
fn e2e_ou_conversion() {
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("ou").join("out.mp4");
    let spec = make_spec("3ds-sbs", &dir.join("ou.mkv"), &out, Input3DFormat::Ou);
    assert!(run_ffmpeg(&spec), "OU 转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (800, 240));
}

#[test]
fn e2e_anaglyph_produces_output() {
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("ana").join("out.mp4");
    let spec = make_spec("3ds-sbs", &dir.join("anaglyph.mkv"), &out, Input3DFormat::AnaglyphRedCyan);
    assert!(run_ffmpeg(&spec), "红蓝转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (800, 240));
}

#[test]
fn e2e_narrow_content_padded_to_800() {
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("narrow").join("out.mp4");
    // narrow43 是 4:3 双拼（1280x480），按 SBS 处理
    let spec = make_spec("3ds-sbs", &dir.join("narrow43.mkv"), &out, Input3DFormat::Sbs);
    assert!(run_ffmpeg(&spec), "窄幅转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (800, 240), "窄幅内容 pad 保底恒 800x240（topos 识别线）");
}

#[test]
fn e2e_anaglyph_output_real_conversion() {
    // 红蓝眼镜输出：真实转换必须成功且帧尺寸=预设整帧（非半宽/堆叠）
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("anaglyph").join("out.mp4");
    let mut spec = make_spec("3ds-sbs", &dir.join("hsbs.mkv"), &out, Input3DFormat::SbsHalf);
    spec.output3d = retrovid::input3d::Output3DFormat::AnaglyphRedCyan;
    assert!(run_ffmpeg(&spec), "红蓝转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (800, 240), "红蓝单帧几何=预设整帧");
}

#[test]
fn e2e_3dconvert_preserves_size_and_audio() {
    // 3d-convert 预设核心承诺：尺寸=源帧尺寸、音频直通、3D 格式正常转换
    ensure_assets();
    let dir = assets_dir();
    let input = dir.join("multi_audio.mkv");
    let src_probe = probe_out(&input);
    let out = out_dir("3dconv").join("out.mkv");
    let mut spec = make_spec("3d-convert", &input, &out, Input3DFormat::SbsHalf);
    // 模拟 build_task 的零尺寸解析（e2e 直建 spec——真实路径由 app_state 单测覆盖）
    spec.preset.video.width = src_probe.width;
    spec.preset.video.height = src_probe.height;
    spec.output3d = retrovid::input3d::Output3DFormat::AnaglyphRedCyan;
    assert!(run_ffmpeg(&spec), "3d-convert 转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (src_probe.width, src_probe.height),
        "输出帧尺寸=源帧尺寸（{}x{}）", src_probe.width, src_probe.height);
    // mkv 容器+音频流存在；copy 直通的编码一致性：源=输出 codec
    assert!(!pr.audio_streams.is_empty(), "音频直通后仍有音轨");
    if !src_probe.audio_streams.is_empty() {
        assert_eq!(pr.audio_streams[0].codec, src_probe.audio_streams[0].codec, "copy 直通编码不变");
    }
}

#[test]
fn e2e_loudnorm_boosts_quiet_audio() {
    // v0.4.3：响度归一化——轻声源成品显著增响（3DS 小扬声器场景核心体验）
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("loudnorm").join("out.mp4");
    let spec = make_spec("3ds-2d", &dir.join("multi_audio.mkv"), &out, Input3DFormat::Sbs);
    assert!(run_ffmpeg(&spec), "loudnorm 转换必须成功");
    // 对照：同源关闭 loudnorm
    let out_off = out_dir("loudnorm_off").join("out.mp4");
    let mut spec_off = make_spec("3ds-2d", &dir.join("multi_audio.mkv"), &out_off, Input3DFormat::Sbs);
    spec_off.preset.audio.loudnorm = false;
    assert!(run_ffmpeg(&spec_off));
    let v_on = measure_volume(&out).expect("测量 loudnorm 成品");
    let v_off = measure_volume(&out_off).expect("测量无归一化成品");
    assert!(v_on > v_off + 3.0, "loudnorm({v_on:.1}dB) 应显著响于无归一化({v_off:.1}dB)");
}

#[test]
fn e2e_audio_track_selection() {
    ensure_assets();
    let dir = assets_dir();
    // 选轨 0（轻声）
    let out0 = out_dir("a0").join("out.mp4");
    let mut spec = make_spec("3ds-2d", &dir.join("multi_audio.mkv"), &out0, Input3DFormat::Sbs);
    spec.audio_track = Some(0);
    spec.preset.audio.loudnorm = false; // 响度归一化会抹平轻重轨差异——本测试专注选轨保真
    assert!(run_ffmpeg(&spec));
    // 选轨 1（重声）
    let out1 = out_dir("a1").join("out.mp4");
    let mut spec = make_spec("3ds-2d", &dir.join("multi_audio.mkv"), &out1, Input3DFormat::Sbs);
    spec.audio_track = Some(1);
    spec.preset.audio.loudnorm = false;
    assert!(run_ffmpeg(&spec));

    let v0 = measure_volume(&out0).expect("测量轨0音量");
    let v1 = measure_volume(&out1).expect("测量轨1音量");
    assert!(
        v1 > v0 + 10.0,
        "轨1(重声 {v1:.1}dB) 应显著响于轨0(轻声 {v0:.1}dB)——音轨选择生效"
    );
}

#[test]
fn e2e_subtitle_burn_pixels() {
    ensure_assets();
    let dir = assets_dir();
    // 生成 burn 用 ASS
    let ass_path = out_dir("burnass").join("gen.ass");
    let job = {
        let mut j = Job::new(1, dir.join("2d.mkv"), "3ds-2d".into());
        j.input3d = Input3DFormat::Sbs;
        j
    };
    let reg = PresetRegistry::load_with_user_dir(PathBuf::from("/nonexistent")).unwrap();
    let preset = reg.get("3ds-2d").unwrap().clone();
    let count = generate_for_job(&dir.join("ext_utf8.srt"), &job, &preset, &ass_path).expect("ASS 生成成功");
    assert!(count >= 1);

    // 烧录转换
    let out = out_dir("burn").join("out.mp4");
    let mut spec = make_spec("3ds-2d", &dir.join("2d.mkv"), &out, Input3DFormat::Sbs);
    spec.subtitles.source = SubtitleSource::External(dir.join("ext_utf8.srt"));
    spec.subtitles.mode = SubtitleMode::Burn;
    spec.burn_ass_file = Some(ass_path);
    assert!(run_ffmpeg(&spec), "烧录转换必须成功");

    // 无字幕对照
    let out_clean = out_dir("burnclean").join("out.mp4");
    let spec_clean = make_spec("3ds-2d", &dir.join("2d.mkv"), &out_clean, Input3DFormat::Sbs);
    assert!(run_ffmpeg(&spec_clean));

    // 字幕活跃时刻（1s）两版本底部区域应有显著差异
    let f_burn = extract_frame_gray(&out, 1.0, 800, 240).expect("烧录帧");
    let f_clean = extract_frame_gray(&out_clean, 1.0, 800, 240).expect("对照帧");
    // 底部 60 行区域
    let region = |f: &[u8]| -> Vec<u8> {
        let mut r = Vec::new();
        for y in 180..240 {
            for x in 200..600 {
                r.push(f[y * 800 + x]);
            }
        }
        r
    };
    let diff = region_diff_ratio(&region(&f_burn), &region(&f_clean));
    assert!(diff > 0.005, "字幕区域差异 {diff:.4} 应显著——证明烧录发生");

    // burn 输出不应含字幕轨（-map -0:s 生效）
    let pr = probe_out(&out);
    assert!(pr.subtitle_streams.is_empty(), "burn 输出不得封装字幕轨");
}

#[test]
fn e2e_subtitle_sbs_dual_copy() {
    ensure_assets();
    let dir = assets_dir();
    let ass_path = out_dir("sbass").join("gen.ass");
    let job = {
        let mut j = Job::new(1, dir.join("sbs.mkv"), "3ds-sbs".into());
        j.input3d = Input3DFormat::Sbs;
        j
    };
    let reg = PresetRegistry::load_with_user_dir(PathBuf::from("/nonexistent")).unwrap();
    let preset = reg.get("3ds-sbs").unwrap().clone();
    generate_for_job(&dir.join("ext_utf8.srt"), &job, &preset, &ass_path).expect("ASS 生成");

    // 验证 ASS 结构：每事件两份
    let ass_text = std::fs::read_to_string(&ass_path).unwrap();
    let dialogues = ass_text.matches("Dialogue:").count();
    assert_eq!(dialogues, 2, "1 条字幕事件 → SBS 两份 Dialogue");
    assert!(ass_text.contains("PlayResX: 800"));

    // 烧录
    let out = out_dir("sbsburn").join("out.mp4");
    let mut spec = make_spec("3ds-sbs", &dir.join("sbs.mkv"), &out, Input3DFormat::Sbs);
    spec.subtitles.source = SubtitleSource::External(dir.join("ext_utf8.srt"));
    spec.burn_ass_file = Some(ass_path);
    assert!(run_ffmpeg(&spec), "SBS 烧录成功");

    // 左右半幅底部区域都应有字幕痕迹（与对照帧 diff）
    let out_clean = out_dir("sbsburnclean").join("out.mp4");
    let spec_clean = make_spec("3ds-sbs", &dir.join("sbs.mkv"), &out_clean, Input3DFormat::Sbs);
    assert!(run_ffmpeg(&spec_clean));
    let f_burn = extract_frame_gray(&out, 1.0, 800, 240).unwrap();
    let f_clean = extract_frame_gray(&out_clean, 1.0, 800, 240).unwrap();
    let half_region = |f: &[u8], x0: usize| -> Vec<u8> {
        let mut r = Vec::new();
        for y in 180..240 {
            for x in (x0 + 60)..(x0 + 340) {
                r.push(f[y * 800 + x]);
            }
        }
        r
    };
    let dl = region_diff_ratio(&half_region(&f_burn, 0), &half_region(&f_clean, 0));
    let dr = region_diff_ratio(&half_region(&f_burn, 400), &half_region(&f_clean, 400));
    assert!(dl > 0.002, "左眼区域字幕差异显著: {dl:.4}");
    assert!(dr > 0.002, "右眼区域字幕差异显著: {dr:.4}");
}

#[test]
fn e2e_gbk_subtitle_transcoding() {
    ensure_assets();
    let dir = assets_dir();
    let ass_path = out_dir("gbk").join("gen.ass");
    let job = {
        let mut j = Job::new(1, dir.join("2d.mkv"), "3ds-2d".into());
        j.input3d = Input3DFormat::Sbs;
        j
    };
    let reg = PresetRegistry::load_with_user_dir(PathBuf::from("/nonexistent")).unwrap();
    let preset = reg.get("3ds-2d").unwrap().clone();
    generate_for_job(&dir.join("ext_gbk.srt"), &job, &preset, &ass_path).expect("GBK ASS 生成成功");
    let text = std::fs::read_to_string(&ass_path).unwrap();
    assert!(text.contains("中文字幕编码"), "GBK 必须正确转码为 UTF-8 中文: {}", &text[..text.len().min(800)]);
}

#[test]
fn e2e_burn_in_hostile_path() {
    // v0.5.0 审计修复回归：work 目录含撇号/逗号/空格时烧录必须成功——
    // filtergraph 转义在 ffmpeg lexer 层无解，裸文件名+cwd 是唯一可靠路径
    ensure_assets();
    let nasty = std::env::temp_dir().join(format!("rv hostile 'test, dir {}", std::process::id()));
    std::fs::create_dir_all(&nasty).unwrap();
    let ass = nasty.join("burn_99.ass");
    let events = vec![retrovid::subtitles::srt::SubtitleEvent {
        start_ms: 0, end_ms: 3500, lines: vec!["恶劣路径测试".into()],
    }];
    let ass_text = retrovid::subtitles::sbs_ass::generate_ass(
        &events,
        retrovid::subtitles::sbs_ass::AssLayout::Flat { width: 480, height: 272 },
        &retrovid::subtitles::sbs_ass::AssStyleSpec::default(),
    );
    std::fs::write(&ass, ass_text).unwrap();
    let output = nasty.join("out.mp4");
    let input = assets_dir().join("hsbs.mkv");
    let mut spec = make_spec("psp", &input, &output, retrovid::input3d::Input3DFormat::Flat2D);
    spec.subtitles.mode = retrovid::subtitles::SubtitleMode::Burn;
    spec.subtitles.source = retrovid::subtitles::SubtitleSource::External(nasty.join("ext's, file.srt"));
    spec.burn_ass_file = Some(ass);
    assert!(run_ffmpeg(&spec), "恶劣路径烧录必须成功");
    assert!(output.exists(), "输出文件必须生成");
    let meta = probe_out(&output);
    assert!(meta.width > 0, "输出必须可探测且有视频流");
    let _ = std::fs::remove_dir_all(&nasty);
}

#[test]
fn e2e_mux_mode_embeds_track() {
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("mux").join("out.mp4");
    let mut spec = make_spec("psvita", &dir.join("with_subs.mkv"), &out, Input3DFormat::Sbs);
    spec.subtitles.mode = SubtitleMode::Mux;
    spec.subtitles.source = SubtitleSource::Embedded { track: 0 };
    assert!(run_ffmpeg(&spec), "mux 转换必须成功");
    let pr = probe_out(&out);
    assert_eq!(pr.subtitle_streams.len(), 1, "mux 输出应含 1 条字幕轨");
}

#[test]
fn e2e_burnandmux_combined() {
    // v0.5.1 审计补漏：BurnAndMux 组合模式端到端——烧录进画面+字幕轨同时存在
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("burnmux").join("out.mkv");
    // 烧录 ASS（带可见文本）
    let ass_path = out_dir("burnmux").join("burn_5.ass");
    let events = vec![retrovid::subtitles::srt::SubtitleEvent {
        start_ms: 0, end_ms: 3500, lines: vec!["烧录+封装双模式".into()],
    }];
    let ass_text = retrovid::subtitles::sbs_ass::generate_ass(
        &events,
        retrovid::subtitles::sbs_ass::AssLayout::Flat { width: 960, height: 544 },
        &retrovid::subtitles::sbs_ass::AssStyleSpec::default(),
    );
    std::fs::create_dir_all(ass_path.parent().unwrap()).unwrap();
    std::fs::write(&ass_path, ass_text).unwrap();
    let mut spec = make_spec("psvita", &dir.join("with_subs.mkv"), &out, Input3DFormat::Sbs);
    spec.subtitles.mode = SubtitleMode::BurnAndMux;
    spec.subtitles.source = SubtitleSource::Embedded { track: 0 };
    spec.burn_ass_file = Some(ass_path);
    assert!(run_ffmpeg(&spec), "BurnAndMux 组合转换必须成功");
    let pr = probe_out(&out);
    assert!(!pr.subtitle_streams.is_empty(), "组合模式字幕轨必须封装");
    // 烧录验证：画面里真有字幕像素（底部中心区非纯色）
    if let Some(frame) = extract_frame_gray(&out, 1.0, 960, 544) {
        let w = 960usize; let h = 544usize;
        // 底部字幕区（y 90%~98%，x 30%~70%）
        let mut lit = 0usize; let mut total = 0usize;
        for y in (h * 90 / 100)..(h * 98 / 100) {
            for x in (w * 30 / 100)..(w * 70 / 100) {
                let px = frame[y * w + x];
                if px > 100 { lit += 1; }
                total += 1;
            }
        }
        let ratio = lit as f32 / total.max(1) as f32;
        assert!(ratio > 0.005, "底部必须有烧录字幕像素（亮像素比 {ratio:.4}）");
    }
}

#[test]
fn e2e_mux_ass_file_carries_user_style() {
    // v0.4.9 #3：软字幕轨样式化——mux_ass_file 优先于原始源，成品轨带用户颜色
    ensure_assets();
    let dir = assets_dir();
    // ① 样式化 ASS 生成：用户色（亮黄 primary &H0000D7FF = RGB 255,215,0）
    let ass_path = out_dir("muxstyle").join("styled.ass");
    let reg = PresetRegistry::load_with_user_dir(PathBuf::from("/nonexistent")).unwrap();
    let preset = reg.get("psvita").unwrap().clone();
    let mut job = retrovid::queue::Job::new(1, dir.join("x.mkv"), "psvita".into());
    job.subtitles.primary_color = Some("&H0000D7FF".into());
    let n = retrovid::subtitles::ass_generate::generate_for_mux(
        &dir.join("ext_gbk.srt"), &job, &preset, &ass_path).expect("mux ASS 生成");
    assert!(n > 0);
    let ass = std::fs::read_to_string(&ass_path).unwrap();
    assert!(ass.contains("&H0000D7FF") || ass.to_uppercase().contains("00D7FF"), "ASS 必须带用户样式色: {}", &ass[..ass.len().min(600)]);
    // ② 转换接线：mux_ass_file 优先——成品字幕轨为 ass/mov_text 且内容样式保留
    let out = out_dir("muxstyled").join("out.mp4");
    let mut spec = make_spec("psvita", &dir.join("with_subs.mkv"), &out, Input3DFormat::Sbs);
    spec.subtitles.mode = SubtitleMode::Mux;
    spec.subtitles.source = SubtitleSource::Embedded { track: 0 };
    spec.mux_ass_file = Some(ass_path);
    let args = build_args(&spec);
    let joined = args.join(" ");
    assert!(joined.contains("styled.ass"), "mux_ass 必须作为输入: {joined}");
    assert!(run_ffmpeg(&spec), "样式化 mux 转换必须成功");
    let pr = probe_out(&out);
    assert_eq!(pr.subtitle_streams.len(), 1, "成品含 1 条字幕轨");
}

#[test]
fn e2e_embedded_extraction_pipeline() {
    ensure_assets();
    let dir = assets_dir();
    // 内嵌字幕轨抽取 → ffmpeg 转 srt
    let extracted = out_dir("extract").join("ex.srt");
    let ok = ff(&[
        "-y", "-i", &dir.join("with_subs.mkv").to_string_lossy(),
        "-map", "0:s:0", "-f", "srt", &extracted.to_string_lossy(),
    ]);
    assert!(ok, "内嵌字幕轨抽取必须成功");
    let content = std::fs::read_to_string(&extracted).unwrap();
    assert!(content.contains("内嵌字幕测试"), "抽取内容正确");
}

#[test]
fn e2e_seek_duration() {
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("seek").join("out.mp4");
    let mut spec = make_spec("3ds-2d", &dir.join("2d.mkv"), &out, Input3DFormat::Sbs);
    spec.seek_secs = Some(1.0);
    spec.duration_secs = Some(2.0);
    assert!(run_ffmpeg(&spec));
    let pr = probe_out(&out);
    assert!((pr.duration_secs - 2.0).abs() < 1.0, "-ss 1 -t 2 → 时长≈2s: {}", pr.duration_secs);
}

#[test]
fn e2e_psp_preset_baseline() {
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("psp").join("out.mp4");
    let spec = make_spec("psp", &dir.join("2d.mkv"), &out, Input3DFormat::Sbs);
    assert!(run_ffmpeg(&spec), "PSP 转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (480, 272));
    assert_eq!(pr.video_codec, "h264");
    assert!(pr.format_name.contains("mp4"), "MP4 容器");
}

#[test]
fn e2e_psvita_preset() {
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("vita").join("out.mp4");
    let spec = make_spec("psvita", &dir.join("2d.mkv"), &out, Input3DFormat::Sbs);
    assert!(run_ffmpeg(&spec), "Vita 转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (960, 544));
}

#[test]
fn e2e_packed_output_carries_stereo_metadata() {
    // v0.7.1 信念反转：旧测试断言"不得带 stereo 元数据"——那是错误认知的化身，
    // 正是它导致 Video player for 3DS 无法识别 3D（用户实测）。正确行为：
    // packed 输出（SBS/OU 族）必须显式注入 stereo_mode——hstack 后 side data 自然
    // 消除恰恰是要修复的问题，不是期望行为。
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("nostereo").join("out.mkv");
    let spec = make_spec("3ds-sbs", &dir.join("sbs.mkv"), &out, Input3DFormat::Sbs);
    assert!(run_ffmpeg(&spec));
    let pr = probe_out(&out);
    assert!(pr.stereo_mode.is_some(), "packed 输出必须带 stereo 元数据（3DS 播放器检测依赖）: {:?}", pr.stereo_mode);
}

/// v0.5.4 审计六轮：输入×输出格式全矩阵验证——14 输入 × 9 输出 = 126 组合，
/// 每个组合走生产 build_args 路径跑真实 ffmpeg（0.5s 极短输出验证链合法性）。
/// 捕捉目标：特定组合的 filtergraph 构建错误（维度奇偶/stereo3d 参数/链路冲突）
#[test]
fn e2e_input_output_format_matrix() {
    use retrovid::input3d::{Input3DFormat, Output3DFormat};
    ensure_assets();
    let dir = assets_dir();
    // v0.7：直接迭代 ALL 并跳过 Auto——新增格式自动纳入矩阵，不再手工同步清单
    let inputs: Vec<_> = Input3DFormat::ALL.iter().copied().filter(|f| *f != Input3DFormat::Auto).collect();
    let outputs: Vec<_> = Output3DFormat::ALL.iter().copied().filter(|f| *f != Output3DFormat::Auto).collect();
    let mut failures: Vec<String> = Vec::new();
    let mut total = 0;
    for inp in inputs.iter().copied() {
        for out in outputs.iter().copied() {
            total += 1;
            let out_path = out_dir("matrix").join(format!("m_{inp:?}_{out:?}.mkv"));
            let mut spec = make_spec("psvita", &dir.join("hsbs.mkv"), &out_path, inp);
            spec.output3d = out;
            spec.duration_secs = Some(0.5); // 极短——只验证链合法不求内容
            if !run_ffmpeg(&spec) {
                failures.push(format!("{inp:?} → {out:?}"));
            }
            let _ = std::fs::remove_file(&out_path);
        }
    }
    assert!(failures.is_empty(), "矩阵失败组合 ({}/{}): {}", failures.len(), total, failures.join(", "));
}

#[test]
fn e2e_o3ds_2d_conversion() {
    // 老 3DS 2D preset 端到端：mpeg4 编码 + 400x240 + zimg 链兼容实证
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("o3ds2d").join("out.mkv");
    let spec = make_spec("o3ds-2d", &dir.join("2d.mkv"), &out, Input3DFormat::Flat2D);
    assert!(run_ffmpeg(&spec), "o3ds-2d 转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (400, 240), "输出必须 400x240");
    // mpeg4 part2 编码实证（codec 映射 crf→q:v 正确消费）
    let codec = Command::new(&bins().ffprobe)
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name", "-of", "csv=p=0"])
        .arg(&out)
        .output()
        .expect("ffprobe");
    let codec = String::from_utf8_lossy(&codec.stdout).trim().to_string();
    assert_eq!(codec, "mpeg4", "编码器必须 mpeg4（软解经济账——H.264 老3DS放不动）");
}

#[test]
fn e2e_o3ds_sbs_conversion() {
    // 老 3DS SBS preset 端到端：立体拆分 + mpeg4 + stereo 元数据标注
    ensure_assets();
    let dir = assets_dir();
    let out = out_dir("o3dssbs").join("out.mkv");
    let spec = make_spec("o3ds-sbs", &dir.join("hsbs.mkv"), &out, Input3DFormat::SbsHalf);
    assert!(run_ffmpeg(&spec), "o3ds-sbs 转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (400, 240), "输出必须 400x240");
    // stereo_mode 元数据必须存活（播放器切眼依赖）
    assert!(
        pr.stereo_mode.is_some(),
        "mkv 必须保 stereo_mode 标注——否则播放器永远平面播放: {:?}",
        pr.stereo_mode
    );
}

/// 旋转输入端到端（v1.0.1 审计补漏）——手机片真实形态：横向编码+rotation
/// 元数据。autorotate transpose 先于一切滤镜，zimg 几何必须按旋转修正
/// 后的尺寸预算（AGENTS 铁律 9③）——竖内容进横盒必须 pillarbox 居中
/// 而非拉伸/压缩/崩溃
#[test]
fn e2e_rotated_input_pillarboxed() {
    ensure_assets();
    let dir = assets_dir();
    // 合成旋转片——display_rotation 输入侧注入+copy 带出 displaymatrix
    // （ffmpeg 9 已移除 -metadata rotate 写法，此链是版本正确的合成姿势）
    let base = dir.join("rotbase.mp4");
    if !base.exists() {
        assert!(ff(&["-y","-f","lavfi","-i","testsrc2=size=640x360:rate=24:duration=4",
                     "-c:v","libx264","-preset","ultrafast", base.to_str().unwrap()]), "rotbase 合成");
    }
    let rot = dir.join("rot90.mp4");
    if !rot.exists() {
        assert!(ff(&["-y","-display_rotation","90","-i",base.to_str().unwrap(),
                     "-c","copy", rot.to_str().unwrap()]), "rot90 注入");
    }
    // 前提断言——probe 必须捕获 rotation=90（合成链有效性自检）
    let pr_in = probe::probe(&bins().ffprobe, &rot).expect("probe rot90");
    assert_eq!(pr_in.rotation, 90, "合成资产必须带 rotation=90: got {}", pr_in.rotation);
    assert_eq!((pr_in.width, pr_in.height), (640, 360), "编码尺寸是横向原始");

    let out = out_dir("rot90").join("out.mkv");
    let spec = make_spec("3ds-2d", &rot, &out, Input3DFormat::Flat2D);
    assert!(run_ffmpeg(&spec), "旋转输入转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (800, 240), "输出必须是设备目标帧: {}x{}", pr.width, pr.height);
    // 像素验证 pillarbox：竖内容（显示 360x640, AR 0.5625）在 800x240 盒内
    // 高度撑满 → 内容宽 135px 居中 → x∈[332,467) 有画面，两翼纯黑
    let frame = extract_frame_gray(&out, 0.5, 800, 240).expect("抽帧");
    let center_max = (0..240).map(|y| frame[y * 800 + 400]).max().unwrap_or(0);
    let left_max = (0..240).map(|y| frame[y * 800 + 50]).max().unwrap_or(0);
    let right_max = (0..240).map(|y| frame[y * 800 + 750]).max().unwrap_or(0);
    assert!(center_max > 40, "中心必须有画面内容: {center_max}");
    assert!(left_max <= 24 && right_max <= 24, "两翼必须是 pillarbox 黑边: L{left_max} R{right_max}");
    // 内容横向宽度断言——135±20（几何错算会显著偏离：未旋转预算≈400+ 全宽）
    let mut min_x = 800usize; let mut max_x = 0usize;
    for x in 0..800usize {
        let col_max = (0..240).map(|y| frame[y * 800 + x]).max().unwrap_or(0);
        if col_max > 24 { min_x = min_x.min(x); max_x = max_x.max(x); }
    }
    let span = if max_x > min_x { max_x + 1 - min_x } else { 0 };
    assert!((115..=160).contains(&span), "竖内容宽度应 ~135px（旋转修正几何）: span={span}");
}

/// 原生竖屏输入（无元数据——屏幕录制/部分手机直出）端到端——
/// 维度链另一半边缘：无旋转 mediated，竖尺寸直接进入几何预算
#[test]
fn e2e_native_vertical_input_pillarboxed() {
    ensure_assets();
    let dir = assets_dir();
    let vert = dir.join("vert.mp4");
    if !vert.exists() {
        assert!(ff(&["-y","-f","lavfi","-i","testsrc2=size=360x640:rate=24:duration=4",
                     "-c:v","libx264","-preset","ultrafast", vert.to_str().unwrap()]), "vert 合成");
    }
    let out = out_dir("vert").join("out.mkv");
    let spec = make_spec("3ds-2d", &vert, &out, Input3DFormat::Flat2D);
    assert!(run_ffmpeg(&spec), "竖屏转换必须成功");
    let pr = probe_out(&out);
    assert_eq!((pr.width, pr.height), (800, 240));
    let frame = extract_frame_gray(&out, 0.5, 800, 240).expect("抽帧");
    let center_max = (0..240).map(|y| frame[y * 800 + 400]).max().unwrap_or(0);
    let left_max = (0..240).map(|y| frame[y * 800 + 50]).max().unwrap_or(0);
    assert!(center_max > 40, "中心内容: {center_max}");
    assert!(left_max <= 24, "左翼黑边: {left_max}");
}

/// v1.0.1 实证轮——新增扩展名格式的真实转换矩阵。
/// 此前只验证 demuxer/decoder 存在于 bundled ffmpeg，从未端到端转换——
/// mpeg2/theora 解码链接进 zimg 缩放链的接缝（pix_fmt 协商/奇偶尺寸/
/// fps 读取）只有真转才能暴露
#[test]
fn legacy_format_conversion_matrix() {
    ensure_assets();
    let dir = assets_dir();
    // 合成三格式——编码器存在性已验证（rv30 无编码器=rmvb 不可合成，豁免）
    let vob = dir.join("legacy.vob");
    gen_once(&vob, &["-f", "lavfi", "-i", "testsrc2=size=640x480:duration=4:rate=24",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
        "-c:v", "mpeg2video", "-c:a", "mp2", "-f", "vob"]);
    let mts = dir.join("legacy.mts");
    gen_once(&mts, &["-f", "lavfi", "-i", "testsrc2=size=640x480:duration=4:rate=24",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
        "-c:v", "h264", "-c:a", "aac", "-f", "mpegts"]);
    let ogv = dir.join("legacy.ogv");
    gen_once(&ogv, &["-f", "lavfi", "-i", "testsrc2=size=640x480:duration=4:rate=24",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
        "-c:v", "libtheora", "-c:a", "libvorbis"]);
    for (input, tag) in [(&vob, "vob"), (&mts, "mts"), (&ogv, "ogv")] {
        assert!(input.exists(), "{tag} 资产合成失败");
        // probe 必须可解析（尺寸/时长可读——转换链的前提）
        let pr = probe::probe(&bins().ffprobe, input).unwrap_or_else(|_| panic!("{tag} probe 失败"));
        assert_eq!((pr.width, pr.height), (640, 480), "{tag} probe 尺寸");
        let out = out_dir("legacyfmt").join(format!("out_{tag}.mkv"));
        let spec = make_spec("3ds-sbs", input, &out, Input3DFormat::Flat2D);
        assert!(run_ffmpeg(&spec), "{tag} 真实转换链失败");
        let opr = probe::probe(&bins().ffprobe, &out).unwrap_or_else(|_| panic!("{tag} 输出不可解析"));
        assert_eq!((opr.width, opr.height), (800, 240), "{tag} 输出几何");
    }
}

/// v1.0.1 实证轮——隔行输入的反交错链端到端：
/// 硬隔行 vob（tinterlace 合成+ilme/ildct 编码——ffprobe field_order=tt 实证）
/// 全链转换必须①probe 检出 interlaced ②args 首垫插 yadif ③转换成功
/// ④输出为渐进帧（yadif 实效——否则梳齿纹烧进成品）
#[test]
fn interlaced_input_deinterlaced_e2e() {
    ensure_assets();
    let dir = assets_dir();
    let ilace = dir.join("interlaced.vob");
    // tinterlace=merge 把渐进帧对拆成场——硬隔行标志实证写入
    gen_once(&ilace, &["-f", "lavfi", "-i", "testsrc2=size=640x480:duration=4:rate=24",
        "-vf", "tinterlace=merge", "-c:v", "mpeg2video", "-flags", "+ildct+ilme", "-f", "vob"]);
    assert!(ilace.exists());
    let pr = probe::probe(&bins().ffprobe, &ilace).expect("隔行 probe");
    assert!(pr.interlaced, "field_order=tt 必须检出 interlaced（实测 {:?}）", pr.interlaced);
    // args 级——首垫 yadif 插入形态
    let out = out_dir("deint").join("out.mkv");
    let spec = make_spec("3ds-sbs", &ilace, &out, Input3DFormat::Flat2D);
    let args = build_args(&spec);
    let joined = args.join(" ");
    assert!(joined.contains("[0:V]yadif[deint]"), "复杂链首垫必须插 yadif: {joined}");
    // 端到端真实转换
    assert!(run_ffmpeg(&spec), "隔行全链转换失败");
    let opr = probe::probe(&bins().ffprobe, &out).expect("输出 probe");
    assert!(!opr.interlaced, "输出必须为渐进（yadif 未生效则仍隔行/未知）");
    assert_eq!((opr.width, opr.height), (800, 240));
}

/// 模板路径的大写 V 回归锁——v1.0.1 实证轮抓获漏网：build_fc 合成链已大写
/// 但 3ds-sbs 预设模板（主转换路径）仍小写——封面流排除在主路径从未生效
#[test]
fn template_path_uses_capital_v() {
    let input = assets_dir().join("2d.mkv");
    if !input.exists() { ensure_assets(); }
    let out = out_dir("capv").join("out.mkv");
    let spec = make_spec("3ds-sbs", &input, &out, Input3DFormat::Flat2D);
    let args = build_args(&spec);
    let pos = args.iter().position(|a| a == "-filter_complex").expect("模板路径应有 filter_complex");
    let fc = &args[pos + 1];
    assert!(!fc.contains("[0:v]"), "模板 fc 不得含小写 v 垫（封面流陷阱）: {fc}");
    assert!(fc.contains("[0:V]"), "模板 fc 必须大写 V 起手: {fc}");
}

/// v1.0.1——3d-convert preset 端到端零覆盖补锁：源尺寸跟随+音频直通+SBS 重排。
/// 该 preset 行为独特（width/height=0 源跟随、copy 音频、requires_sbs），
/// 主流 preset 的 e2e 全不覆盖此形状
#[test]
fn convert3d_preset_passthrough_e2e() {
    ensure_assets();
    let input = assets_dir().join("hsbs.mkv");
    if !input.exists() {
        // hsbs 资产未生成则跳过（资产矩阵全覆盖时恒存在）
        eprintln!("hsbs 资产缺失跳过");
        return;
    }
    let src_probe = probe::probe(&bins().ffprobe, &input).expect("源 probe");
    let out = out_dir("conv3d").join("out.mkv");
    let mut spec = make_spec("3d-convert", &input, &out, Input3DFormat::SbsHalf);
    // 复刻生产单点解析（build_task/test_dialog 双处的零尺寸回填）——
    // width/height=0 跟随源：probe 尺寸回填进 preset，否则几何退化 1x2
    if spec.preset.video.width == 0 { spec.preset.video.width = src_probe.width.max(2); }
    if spec.preset.video.height == 0 { spec.preset.video.height = src_probe.height.max(2); }
    assert!(run_ffmpeg(&spec), "3d-convert 全链转换失败");
    let opr = probe::probe(&bins().ffprobe, &out).expect("输出 probe");
    // 源尺寸跟随——零尺寸 preset 解析为 probe 尺寸（test_dialog 注释的单点逻辑）
    assert_eq!((opr.width, opr.height), (src_probe.width, src_probe.height),
        "3d-convert 必须保源几何: out={}x{} src={}x{}", opr.width, opr.height, src_probe.width, src_probe.height);
    // 音频直通——codec 与源一致（copy 零损失）
    let src_acodec = probe::probe(&bins().ffprobe, &input).map(|p| p.audio_streams.first().map(|a| a.codec.clone()).unwrap_or_default()).unwrap_or_default();
    let out_acodec = opr.audio_streams.first().map(|a| a.codec.clone()).unwrap_or_default();
    assert_eq!(src_acodec, out_acodec, "音频必须直通同 codec: {src_acodec} vs {out_acodec}");
}
