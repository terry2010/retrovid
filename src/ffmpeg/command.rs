use crate::input3d::Input3DFormat;
use crate::presets::Preset;
use crate::subtitles::sbs_ass::{escape_filter_path, AssStyleSpec};
use crate::subtitles::{SubtitleOptions, SubtitleSource};
use std::path::PathBuf;

/// 一次转换的完整参数（与 UI/Job 解耦，纯数据）
#[derive(Debug, Clone)]
pub struct ConvertSpec {
    pub input: PathBuf,
    pub output: PathBuf,
    pub preset: Preset,
    /// 音轨选择：None=首轨
    pub audio_track: Option<u32>,
    /// 已解析的 3D 输入格式（Auto 必须在此之前解析为具体格式）
    pub input3d: Input3DFormat,
    /// 已解析的 3D 输出格式（#4——调用方 resolve 为非 Auto）
    pub output3d: crate::input3d::Output3DFormat,
    /// 输入寻址起点（测试区间）
    pub seek_secs: Option<f64>,
    /// 只转前 N 秒（demo/测试）
    pub duration_secs: Option<f64>,
    pub subtitles: SubtitleOptions,
    /// burn 模式：已生成的布局感知 ASS 文件路径
    pub burn_ass_file: Option<PathBuf>,
    /// mux 模式：已生成的样式化 ASS 软轨（优先于原始字幕源——带用户样式）
    pub mux_ass_file: Option<PathBuf>,
    /// 最终样式（预设+Job合并）——force_style 注入用
    pub final_style: AssStyleSpec,
}

/// 构建完整 ffmpeg 参数向量（不含 ffmpeg 可执行名本身）
pub fn build_args(spec: &ConvertSpec) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-y".into(),
        "-nostats".into(),
        "-progress".into(), "pipe:1".into(),
    ];

    // -ss 必须在 -i 前（输入寻址，快速）
    if let Some(ss) = spec.seek_secs
        && ss > 0.0 {
            args.push("-ss".into());
            args.push(format!("{:.3}", ss));
        }
    args.push("-i".into());
    args.push(spec.input.to_string_lossy().to_string());

    // 字幕第二输入必须紧跟主输入——ffmpeg 选项位置敏感：-map 等输出选项
    // 出现在输入文件之前即报错（外挂 mux 历史 bug——e2e 只测内嵌从未暴露）
    let mux_needs_second_input = spec.mux_ass_file.is_some()
        || (spec.subtitles.mode.needs_mux() && matches!(spec.subtitles.source, SubtitleSource::External(_)));
    if mux_needs_second_input {
        let sub_path = if let Some(ass) = &spec.mux_ass_file {
            ass.clone()
        } else if let SubtitleSource::External(p) = &spec.subtitles.source {
            p.clone()
        } else {
            unreachable!()
        };
        args.push("-i".into());
        args.push(sub_path.to_string_lossy().to_string());
    }

    // -t 输出时长限制
    if let Some(t) = spec.duration_secs {
        args.push("-t".into());
        args.push(format!("{:.3}", t));
    }

    let v = &spec.preset.video;
    let burn_active = spec.subtitles.mode.needs_burn()
        && spec.subtitles.has_subtitles()
        && spec.burn_ass_file.is_some();

    // —— 视频映射（#4：输入格式×输出格式矩阵）——
    let subs_suffix = if burn_active {
        // 样式已烘焙进生成的 ASS，无需 force_style（规避 filtergraph 转义地狱）
        // v0.5.0 审计修复：filtergraph 引号内撇号必然终结引号（ffmpeg  lexer 层
        // 无解——实证 V1~V10 矩阵全灭），含撇号/逗号的路径永远无法可靠转义。
        // 解法：只传裸文件名（burn_<u64>.ass 字符集 [a-z0-9_.] 天然安全），
        // spawn 时 current_dir 设为 ASS 所在目录——路径根本不进入 filtergraph
        let ass = spec.burn_ass_file.as_ref().unwrap();
        let bare = ass.file_name().map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| escape_filter_path(&ass.to_string_lossy()));
        format!(",subtitles='{}'", escape_filter_path(&bare))
    } else {
        String::new()
    };
    let fw = v.width.max(2);
    let fh = v.height.max(2);
    let out3d = spec.output3d;
    let in_flat = spec.input3d.is_flat();

    // 统一链构建：返回 filter_complex 串（含 [v] 输出标签）
    let build_fc = |spec: &ConvertSpec| -> String {
        // 每眼/单帧后处理：AR 裁剪 → 缩放适配 → pad 补齐
        let post = |w: u32, h: u32| -> String {
            let ar = w as f64 / h.max(1) as f64;
            format!(
                "crop=w='min(iw,ih*{ar:.4})':h=ih:x='(iw-ow)/2',\
scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2,\
pad={w}:{h}:(ow-iw)/2:(oh-ih)/2,setsar=1"
            )
        };
        if in_flat {
            // 平面输入：任何输出都按普通 2D 处理（无眼可拆）——整帧缩放 pad
            return format!("[0:v]{}{}[v]", post(fw, fh), subs_suffix);
        }
        if out3d.is_mono() {
            // Mono2D：左眼提取 → 整帧缩放
            return format!("[0:v]{},{}{}[v]", spec.input3d.mono_eye_filter(), post(fw, fh), subs_suffix);
        }
        // 立体输出：双眼拆分（眼尺寸参数化）→ 堆叠
        // 红蓝/行交错是单帧几何——眼需要全帧尺寸；SBS/OU 家族眼占半宽
        let (ew, eh) = if out3d.eye_is_fullframe() { (fw, fh) } else { (fw / 2, fh) };
        let split = spec.input3d.split_filter_chain_sized(ew, eh);
        format!("[0:v]{};{},format=yuv420p,setsar=1{}[v]", split, out3d.stack_filter(), subs_suffix)
    };

    let use_complex = v.filter_complex.is_some() || !in_flat;
    if use_complex {
        let fc = if let Some(fc_template) = &v.filter_complex {
            if in_flat || out3d.is_mono() {
                // 模板预设遇平面/mono：绕开模板走统一链（模板只服务立体输出）
                build_fc(spec)
            } else {
                // 高级链（3DS SBS）：展开占位符——{STACK}（v0.4.3+）或字面 hstack 兼容
                let (tew, teh) = if out3d.eye_is_fullframe() { (fw, fh) } else { (fw / 2, fh) };
                let split = spec.input3d.split_filter_chain_sized(tew, teh);
                let mut fc = fc_template
                    .replace("{SPLIT_TO_EYES}", &split)
                    .replace("{SUBS}", &subs_suffix);
                if fc.contains("{STACK}") {
                    fc = fc.replace("{STACK}", out3d.stack_filter());
                } else {
                    // 旧模板兼容：字面 hstack 替换为输出格式堆叠
                    fc = fc.replace("[Leye_raw][Reye_raw]hstack", out3d.stack_filter());
                }
                fc
            }
        } else {
            // 无模板预设遇 3D 输入：合成链（mono 提取或立体——PSP 救星）
            build_fc(spec)
        };
        args.push("-filter_complex".into());
        args.push(fc);
        args.push("-map".into());
        args.push("[v]".into());
    } else {
        // 简单链：-map 0:v:0 + -vf（平面输入进 2D 预设——现状路径）
        args.push("-map".into());
        args.push("0:v:0".into());
        let mut vf = v.vf.clone().unwrap_or_default();
        if burn_active {
            let ass = spec.burn_ass_file.as_ref().unwrap();
            let bare = ass.file_name().map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| escape_filter_path(&ass.to_string_lossy()));
            let sub_filter = format!("subtitles='{}'", escape_filter_path(&bare));
            vf = if vf.is_empty() { sub_filter } else { format!("{vf},{sub_filter}") };
        }
        if !vf.is_empty() {
            args.push("-vf".into());
            args.push(vf);
        }
    }

    // —— 音频映射（一旦用了 -map 就必须显式配对所有流）——
    args.push("-map".into());
    match spec.audio_track {
        Some(n) => args.push(format!("0:a:{n}")),
        None => args.push("0:a?".into()),
    }

    // —— 字幕映射 ——
    let mux_embedded_track = if spec.subtitles.mode.needs_mux() {
        match &spec.subtitles.source {
            SubtitleSource::Embedded { track } => Some(*track),
            SubtitleSource::External(_) => None, // 外挂 mux 走第二输入（见下）
            SubtitleSource::None => None,
        }
    } else {
        None
    };
    let mux_external = spec.subtitles.mode.needs_mux()
        && matches!(spec.subtitles.source, SubtitleSource::External(_));

    if spec.mux_ass_file.is_some() || mux_external {
        // 第二输入已在主输入后随位（见上——ffmpeg 位置敏感）；此处仅映射
        args.push("-map".into());
        args.push("1:s:0".into());
    } else if let Some(track) = mux_embedded_track {
        args.push("-map".into());
        args.push(format!("0:s:{track}"));
    } else {
        // burn 或无字幕：显式排除字幕轨，防自动封装双字幕
        args.push("-map".into());
        args.push("-0:s".into());
    }

    // —— 视频编码参数 ——
    args.push("-c:v".into());
    args.push(v.codec.clone());
    if let Some(p) = &v.preset {
        // mpeg4/mpeg2video 无 -preset 概念
        if v.codec.contains("264") || v.codec.contains("265") || v.codec == "libx264" {
            args.push("-preset".into());
            args.push(p.clone());
        }
    }
    // 质量参数按编码器映射：libx264→-crf；mpeg4/mpeg2video→-q:v
    if let Some(crf) = v.crf {
        if v.codec == "libx264" || v.codec == "libx265" {
            args.push("-crf".into());
            args.push(crf.to_string());
        } else {
            args.push("-q:v".into());
            args.push(crf.to_string());
        }
    } else if let Some(br) = &v.bitrate {
        args.push("-b:v".into());
        args.push(br.clone());
    }
    if let Some(profile) = &v.profile
        && (v.codec == "libx264" || v.codec == "libx265") {
            args.push("-profile:v".into());
            args.push(profile.clone());
        }
    if let Some(level) = &v.level
        && (v.codec == "libx264" || v.codec == "libx265") {
            args.push("-level".into());
            args.push(level.clone());
        }
    if let Some(pix) = &v.pix_fmt {
        args.push("-pix_fmt".into());
        args.push(pix.clone());
    }
    if v.fps > 0 {
        args.push("-r".into());
        args.push(v.fps.to_string());
    }
    if let Some(cp) = &v.color_primaries {
        args.push("-color_primaries".into());
        args.push(cp.clone());
    }
    if let Some(ct) = &v.color_trc {
        args.push("-color_trc".into());
        args.push(ct.clone());
    }
    if let Some(cs) = &v.colorspace {
        args.push("-colorspace".into());
        args.push(cs.clone());
    }
    if let Some(xp) = &v.x264_params
        && v.codec == "libx264" {
            args.push("-x264-params".into());
            args.push(xp.clone());
        }

    // —— 音频编码参数 ——
    let a = &spec.preset.audio;
    // 响度归一化（v0.4.3+）：aformat 先落地声道/采样率（修正 mono→stereo 的 -3dB
    // 能量补偿衰减——转换在 loudnorm 之前完成，归一化测量的是最终格式），
    // loudnorm 目标 -14 LUFS（流媒体响度标准——3DS/PSP 小扬声器环境嘈杂需要响度余量），
    // TP -1.5 真峰值保护防削波
    if a.codec == "copy" {
        // 音频直通（3d-convert 保质量）——滤镜/码率/采样率全部不适用且会与 copy 冲突
        args.push("-c:a".into());
        args.push("copy".into());
    } else {
        if a.loudnorm {
            let layout = match a.channels {
                1 => "mono",
                2 => "stereo",
                6 => "5.1",
                8 => "7.1",
                _ => "stereo",
            };
            args.push("-af".into());
            args.push(format!(
                "aformat=channel_layouts={}:sample_rates={},loudnorm=I=-14:TP=-1.5:LRA=11",
                layout, a.sample_rate
            ));
        }
        args.push("-c:a".into());
        args.push(a.codec.clone());
        args.push("-b:a".into());
        args.push(a.bitrate.clone());
        args.push("-ar".into());
        args.push(a.sample_rate.to_string());
        args.push("-ac".into());
        args.push(a.channels.to_string());
    }

    // —— 字幕轨编码（mux 模式）——
    if mux_embedded_track.is_some() || mux_external {
        // v0.4.9 修正：编解码跟随**实际输入**——mux_ass_file 存在时输入恒为
        // 生成的 ASS（无论原始源是 srt 还是内嵌）。旧逻辑按源扩展名选 srt 会把
        // 样式化 ASS 转码回 srt——用户样式静默剥光，特性白做
        let input_is_ass = spec.mux_ass_file.is_some();
        let sub_codec = match spec.preset.container.format.as_str() {
            "mp4" => "mov_text", // 容器天花板：mov_text 无样式承载力（已知限制）
            "matroska" | "mkv" => {
                if input_is_ass {
                    "ass"
                } else {
                    match &spec.subtitles.source {
                        // 无生成 ASS 的兜底路径（生成失败回退原始源）：保留原格式
                        SubtitleSource::External(p) => {
                            match p.extension().and_then(|e| e.to_str()).map(|s| s.to_lowercase()).as_deref() {
                                Some("ass") | Some("ssa") => "ass",
                                _ => "srt",
                            }
                        }
                        SubtitleSource::Embedded { .. } => "ass",
                        SubtitleSource::None => "srt",
                    }
                }
            }
            _ => "srt",
        };
        args.push("-c:s".into());
        args.push(sub_codec.into());
    }

    // —— 容器/输出 ——
    if let Some(mf) = &spec.preset.container.movflags {
        args.push("-movflags".into());
        args.push(mf.clone());
    }
    // —— 立体排布元数据注入（v0.7.1）——
    // 输出经 hstack/vstack 合成后不携带 stereo3d side data——而 Video player for 3DS
    // 等播放器恰恰靠它识别 3D 并切分双眼（缺之则永远按 2D 平面播放，用户实测）。
    // matroska muxer 会把 stereo_mode 元数据转成原生 StereoMode 元素完成往返；
    // mp4 容器无此元素 silently 丢弃——注入无害（实证：ffmpeg 不报错）。
    if let Some(sm) = spec.output3d.stereo_mode_metadata() {
        args.push("-metadata:s:v:0".into());
        args.push(format!("stereo_mode={sm}"));
    }
    args.push("-f".into());
    args.push(spec.preset.container.format.clone());
    args.push(spec.output.to_string_lossy().to_string());
    args
}

/// 估算输出大小（粗略：码率经验值 × 时长 + 音频）
pub fn estimate_output_size(preset: &Preset, duration_secs: f64) -> u64 {
    // crf → 经验码率（Mbps）：3DS 高细节 crf16≈2.5M，crf20≈1.2M，crf4(mpeg4)≈4M
    let video_mbps = if let Some(br) = &preset.video.bitrate {
        parse_bitrate_kbps(br) as f64 / 1000.0
    } else {
        match preset.video.crf.unwrap_or(20) {
            0..=8 => 4.0,
            9..=16 => 2.5,
            17..=20 => 1.2,
            21..=24 => 0.7,
            _ => 0.4,
        }
    };
    let audio_mbps = parse_bitrate_kbps(&preset.audio.bitrate) as f64 / 1000.0;
    ((video_mbps + audio_mbps) * duration_secs / 8.0 * 1e6) as u64
}

fn parse_bitrate_kbps(br: &str) -> u64 {
    let s = br.trim().to_lowercase();
    if let Some(num) = s.strip_suffix('k') {
        num.parse().unwrap_or(128)
    } else if let Some(num) = s.strip_suffix('m') {
        num.parse::<u64>().unwrap_or(1) * 1000
    } else {
        s.parse().unwrap_or(128)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input3d::Output3DFormat;
    use crate::subtitles::SubtitleMode;
    use crate::presets::PresetRegistry;

    fn spec_for(preset_id: &str) -> ConvertSpec {
        let reg = PresetRegistry::load_with_user_dir(PathBuf::from("/nonexistent")).unwrap();
        let preset = reg.get(preset_id).unwrap().clone();
        ConvertSpec {
            input: PathBuf::from("/in/movie.mkv"),
            output: PathBuf::from("/out/movie.mkv"),
            preset,
            audio_track: None,
            input3d: Input3DFormat::Flat2D,
            output3d: Output3DFormat::Mono2D,
            seek_secs: None,
            duration_secs: None,
            subtitles: SubtitleOptions::default(),
            burn_ass_file: None,
        mux_ass_file: None,
            final_style: AssStyleSpec::default(),
        }
    }

    #[test]
    fn basic_2d_command_structure() {
        let spec = spec_for("3ds-2d");
        let args = build_args(&spec);
        let joined = args.join(" ");
        // -map 成对出现
        assert!(joined.contains("-map 0:v:0"), "视频必须显式映射: {joined}");
        assert!(joined.contains("-map 0:a?"), "音频默认首轨可缺省");
        // 无字幕 → -map -0:s 排除
        assert!(joined.contains("-map -0:s"), "必须排除字幕轨防双字幕");
        // 编码参数
        assert!(joined.contains("-c:v libx264"));
        assert!(joined.contains("-crf 20"));
        assert!(joined.contains("-profile:v high"));
        assert!(joined.contains("-level 3.1"));
        assert!(joined.contains("-pix_fmt yuv420p"));
        assert!(joined.contains("-r 30"));
        assert!(joined.contains("-c:a aac"));
        assert!(joined.contains("-b:a 128k"));
        // vf 含 scale+pad
        assert!(joined.contains("scale=800:240"));
        assert!(joined.contains("pad=800:240"));
        // -ss/-t 不存在
        assert!(!joined.contains(" -ss "));
        assert!(!joined.contains(" -t "));
    }

    #[test]
    fn sbs_filter_complex_expansion() {
        let mut spec = spec_for("3ds-sbs");
        spec.input3d = Input3DFormat::SbsHalf;
        spec.output3d = Output3DFormat::Sbs;
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("-filter_complex"), "SBS 用 filter_complex");
        assert!(joined.contains("-map [v]"), "映射滤镜输出");
        // HSBS 拆分链含还原
        assert!(joined.contains("scale=iw*2:ih"), "HSBS 必须横向还原");
        assert!(joined.contains("pad=400:240"), "每眼 pad 保底");
        assert!(joined.contains("hstack"), "双眼 hstack");
        // stereo_mode 选项已移除（ffmpeg 9.x 无此 muxer 选项）
        assert!(!joined.contains("-stereo_mode"));
        // x264 params / color
        assert!(joined.contains("-x264-params"));
        assert!(joined.contains("-color_primaries bt709"));
        // crf 16
        assert!(joined.contains("-crf 16"));
    }

    #[test]
    fn mono_output_chain_for_3d_input() {
        // #4 核心场景：HSBS 片源 → PSP（mono 2D）——左眼提取+整帧缩放
        let mut spec = spec_for("psp");
        spec.input3d = Input3DFormat::SbsHalf;
        spec.output3d = Output3DFormat::Mono2D;
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("-filter_complex"), "3D 输入必须走 complex 链: {joined}");
        assert!(joined.contains("crop=iw/2:ih:0:0"), "左眼区域裁剪");
        assert!(joined.contains("scale=iw*2:ih"), "HSBS 横向还原");
        assert!(joined.contains("pad=480:272"), "PSP 整帧 pad");
        assert!(!joined.contains("hstack"), "mono 无堆叠");
        assert!(joined.contains("-map [v]"));
    }

    #[test]
    fn hsbs_output_chain_half_width() {
        // #4：SBS 片源 → HSBS 输出——hstack 后横向压缩一半
        let mut spec = spec_for("3ds-sbs");
        spec.input3d = Input3DFormat::Sbs;
        spec.output3d = Output3DFormat::SbsHalf;
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("hstack,scale=iw/2:ih"), "HSBS 输出=堆叠后半宽: {joined}");
    }

    #[test]
    fn flat_input_never_splits() {
        // #4：平面输入即使进 SBS 预设也不拆眼（误检防护）
        let mut spec = spec_for("3ds-sbs");
        spec.input3d = Input3DFormat::Flat2D;
        spec.output3d = Output3DFormat::Sbs;
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(!joined.contains("split=2"), "平面输入不拆眼: {joined}");
        assert!(!joined.contains("hstack"));
        assert!(joined.contains("pad=800:240"), "整帧缩放 pad 到预设画幅");
    }

    #[test]
    fn anaglyph_output_chain_stereo3d() {
        // 红蓝输出：眼全帧尺寸+hstack+stereo3d dubois 转换
        let mut spec = spec_for("3ds-sbs");
        spec.input3d = Input3DFormat::Sbs;
        spec.output3d = Output3DFormat::AnaglyphRedCyan;
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("stereo3d=sbsl:arcd"), "红蓝 dubois 转换: {joined}");
        assert!(joined.contains("scale=800:240"), "红蓝眼全帧尺寸（非半宽）");
    }

    #[test]
    fn interlace_rows_output_chain() {
        let mut spec = spec_for("3ds-sbs");
        spec.input3d = Input3DFormat::Sbs;
        spec.output3d = Output3DFormat::InterleaveRows;
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("stereo3d=sbsl:irl"), "行交错转换: {joined}");
    }

    #[test]
    fn ou_output_chain_vstack() {
        let mut spec = spec_for("3ds-sbs");
        spec.input3d = Input3DFormat::Sbs;
        spec.output3d = Output3DFormat::Ou;
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("vstack"), "OU 输出=vstack: {joined}");
    }

    #[test]
    fn seek_and_duration_positions() {
        let mut spec = spec_for("3ds-2d");
        spec.seek_secs = Some(12.3);
        spec.duration_secs = Some(10.0);
        let args = build_args(&spec);
        let i_pos = args.iter().position(|a| a == "-i").unwrap();
        let ss_pos = args.iter().position(|a| a == "-ss").unwrap();
        assert!(ss_pos < i_pos, "-ss 必须在 -i 之前（输入寻址）");
        let t_pos = args.iter().position(|a| a == "-t").unwrap();
        assert!(t_pos > i_pos, "-t 必须在 -i 之后");
        let ss_val = &args[ss_pos + 1];
        assert_eq!(ss_val, "12.300");
        assert_eq!(args[t_pos + 1], "10.000");
    }

    #[test]
    fn audio_track_mapping() {
        let mut spec = spec_for("3ds-2d");
        spec.audio_track = Some(1);
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("-map 0:a:1"), "指定第 2 音轨");
        assert!(!joined.contains("-map 0:a?"));
    }

    #[test]
    fn burn_mode_embeds_subtitle_filter() {
        let mut spec = spec_for("3ds-sbs");
        spec.subtitles.source = SubtitleSource::External(PathBuf::from("/subs/test.srt"));
        spec.subtitles.mode = SubtitleMode::Burn;
        spec.burn_ass_file = Some(PathBuf::from("/tmp/gen.ass"));
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("subtitles='gen.ass'"), "burn 滤镜注入（裸文件名——cwd 语义）: {joined}");
        // 样式烘焙进 ASS 文件，无 force_style（规避转义地狱）
        assert!(!joined.contains("force_style"), "样式已烘焙进 ASS，不用 force_style");
        // burn 模式排除内嵌字幕轨
        assert!(joined.contains("-map -0:s"));
    }

    #[test]
    fn burn_filter_uses_bare_filename() {
        // v0.5.0 审计修复：filtergraph 撇号转义无解（ffmpeg lexer 层），
        // 滤镜只许引用裸文件名——任何目录成分泄漏都是回归
        let mut spec = spec_for("3ds-2d");
        spec.subtitles.source = SubtitleSource::External(PathBuf::from("/x.srt"));
        spec.burn_ass_file = Some(PathBuf::from("/tmp/user's nasty dir, with comma/burn_7.ass"));
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("subtitles='burn_7.ass'"), "必须裸文件名: {joined}");
        assert!(!joined.contains("nasty"), "目录成分不得进入 filtergraph: {joined}");
    }

    #[test]
    fn burn_filter_in_simple_vf_chain() {
        let mut spec = spec_for("3ds-2d");
        spec.subtitles.source = SubtitleSource::External(PathBuf::from("/x.srt"));
        spec.burn_ass_file = Some(PathBuf::from("/tmp/g.ass"));
        let args = build_args(&spec);
        let joined = args.join(" ");
        // subtitles 追加在 scale/pad 之后
        let vf_idx = joined.find("scale=800:240").unwrap();
        let sub_idx = joined.find("subtitles=").unwrap();
        assert!(sub_idx > vf_idx, "字幕滤镜在缩放之后");
    }

    #[test]
    fn mux_embedded_track() {
        let mut spec = spec_for("psvita");
        spec.input3d = Input3DFormat::Sbs;
        spec.subtitles.mode = SubtitleMode::Mux;
        spec.subtitles.source = SubtitleSource::Embedded { track: 0 };
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("-map 0:s:0"), "内嵌轨 mux 映射");
        assert!(joined.contains("-c:s ass"), "MKV 内嵌转 ass");
        assert!(!joined.contains("-map -0:s"));
    }

    #[test]
    fn mux_external_second_input() {
        let mut spec = spec_for("psvita");
        spec.input3d = Input3DFormat::Sbs;
        spec.subtitles.mode = SubtitleMode::Mux;
        spec.subtitles.source = SubtitleSource::External(PathBuf::from("/subs/ext.srt"));
        let args = build_args(&spec);
        let joined = args.join(" ");
        // 第二输入 + 映射
        assert!(joined.contains("1:s:0"), "外挂第二输入映射");
        assert!(joined.contains("-c:s srt"), "srt 源 MKV 保留 srt");
    }

    #[test]
    fn mux_ass_file_forces_ass_codec() {
        // v0.4.9 审计修复：样式化 ASS 生成后，即使原始源是 srt，
        // MKV 编解码也必须 ass——否则 ffmpeg 转码回 srt 剥光用户样式
        let mut spec = spec_for("psvita");
        spec.input3d = Input3DFormat::Sbs;
        spec.subtitles.mode = SubtitleMode::Mux;
        spec.subtitles.source = SubtitleSource::External(PathBuf::from("/subs/ext.srt"));
        spec.mux_ass_file = Some(PathBuf::from("/tmp/mux_style.ass"));
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("-c:s ass"), "生成 ASS 必须 ass 编解码保样式: {joined}");
        assert!(!joined.contains("-c:s srt"), "不得回退 srt: {joined}");
    }

    #[test]
    fn mp4_mux_uses_mov_text() {
        let mut spec = spec_for("psp");
        spec.input3d = Input3DFormat::Sbs;
        spec.subtitles.mode = SubtitleMode::Mux;
        spec.subtitles.source = SubtitleSource::Embedded { track: 0 };
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("-c:s mov_text"), "MP4 用 mov_text");
        assert!(joined.contains("-movflags faststart"));
        // psp baseline profile
        assert!(joined.contains("-profile:v baseline"));
        assert!(joined.contains("-level 2.1"));
    }

    #[test]
    fn stereo_metadata_injected_for_packed_output() {
        // v0.7.1：SBS/OU 族输出必须注入 stereo_mode——Video player for 3DS 靠它切眼
        let mut spec = spec_for("3ds-sbs");
        spec.input3d = Input3DFormat::Sbs;
        spec.output3d = Output3DFormat::Sbs;
        let joined = build_args(&spec).join(" ");
        assert!(joined.contains("-metadata:s:v:0 stereo_mode=left_right"), "SBS→left_right: {joined}");

        spec.output3d = Output3DFormat::SbsReversed;
        assert!(build_args(&spec).join(" ").contains("stereo_mode=right_left"), "反序→right_left");
        spec.output3d = Output3DFormat::Ou;
        assert!(build_args(&spec).join(" ").contains("stereo_mode=top_bottom"), "OU→top_bottom");
        spec.output3d = Output3DFormat::OuHalfReversed;
        assert!(build_args(&spec).join(" ").contains("stereo_mode=bottom_top"), "HOU反序→bottom_top");
    }

    #[test]
    fn stereo_metadata_absent_for_non_packed_output() {
        let mut spec = spec_for("3ds-sbs");
        spec.input3d = Input3DFormat::Sbs;
        for f in [Output3DFormat::Mono2D, Output3DFormat::AnaglyphRedCyan, Output3DFormat::InterleaveRows, Output3DFormat::InterleaveCols] {
            spec.output3d = f;
            assert!(!build_args(&spec).join(" ").contains("stereo_mode"), "{f:?} 不应注入立体元数据");
        }
    }

    #[test]
    fn burnandmux_combines() {
        let mut spec = spec_for("psvita");
        spec.input3d = Input3DFormat::Sbs;
        spec.subtitles.mode = SubtitleMode::BurnAndMux;
        spec.subtitles.source = SubtitleSource::Embedded { track: 1 };
        spec.burn_ass_file = Some(PathBuf::from("/tmp/g.ass"));
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(joined.contains("subtitles='g.ass'"), "烧录滤镜（裸文件名）");
        assert!(joined.contains("-map 0:s:1"), "同时封装轨");
    }

    #[test]
    fn no_burn_without_ass_file() {
        // burn 模式但 ass 未生成（异常情况）→ 不应注入滤镜，但仍排除字幕轨
        let mut spec = spec_for("3ds-2d");
        spec.subtitles.mode = SubtitleMode::Burn;
        spec.subtitles.source = SubtitleSource::External(PathBuf::from("/x.srt"));
        spec.burn_ass_file = None;
        let args = build_args(&spec);
        let joined = args.join(" ");
        assert!(!joined.contains("subtitles="));
        assert!(joined.contains("-map -0:s"));
    }

    #[test]
    fn estimate_sizes_reasonable() {
        let reg = PresetRegistry::load_with_user_dir(PathBuf::from("/nonexistent")).unwrap();
        let preset = reg.get("3ds-sbs").unwrap();
        // 2.7Mbps * 100s / 8 ≈ 33MB
        let est = estimate_output_size(preset, 100.0);
        assert!(est > 10_000_000 && est < 100_000_000, "估算量级: {}", est);
    }
}
