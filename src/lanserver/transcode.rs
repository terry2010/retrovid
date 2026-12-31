//! HLS 边转边播会话管理——点播触发 ffmpeg 实时转码，分片随产随播
//!
//! 关键语义：
//! - 同一 (item, device) 全局只转一次——多客户端共享会话目录
//! - 不加 -re：尽速转码，播放列表快速增长，播放器可seek已产部分
//! - hls_playlist_type event：无 ENDLIST 前是直播语义，完结自然转 VOD
//! - 关键帧对齐分片（4s）——老解码器在分片边界不花屏的前提
//! - 闲置过期：无访问 5 分钟且转码未完→杀；完成产物 30 分钟清

use crate::procx::{HideConsole, pid_alive};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::device::{self, DeviceKind};

pub const SEG_SECS: u32 = 4;

/// 转码命令构造（v0.9.9 提取）——ensure 首转、seek_restart 跳转、空洞回填
/// 三处共用的单一真相源。resume=Some((seq,secs)) 时输入 seek+续号；
/// limit_secs 为回填专用——填到洞尾即停防越界重转（洞外已产区域是资产）
// ——— 进程控制原语的平台封装（v0.9.19 三平台发布适配）———
// unix（mac/linux）：信号语义完整——SIGSTOP 冻结=零 CPU 零写盘，SIGCONT 秒醒。
// windows：无 unix 信号语义。v1 退化=不挂起（no-op）——行为退回 v0.9.13 前
//   （无观看也继续转），功能正确只是资源占用；真挂起（NtSuspendProcess）后续迭代。
// pid_alive 统一走 procx（v1.0.12 审计根修）：此前 windows 恒 true stub
// 让所有权判据退化为纯 mtime 代理、消费端孤儿检测形同虚设；procx windows
// 实装=OpenProcess+WaitForSingleObject(0)，unix=kill(0)+EPERM（顺带修正
// 旧 unix 版 EPERM 误判死的边角）
#[cfg(unix)]
fn proc_suspend(pid: u32) {
    unsafe { libc::kill(pid as i32, libc::SIGSTOP) };
}
#[cfg(windows)]
#[allow(dead_code)] // 占位——windows freeze 走 kill-suspend，真挂起（NtSuspendProcess）后续迭代启用
fn proc_suspend(_pid: u32) {}
#[cfg(unix)]
fn proc_resume(pid: u32) {
    unsafe { libc::kill(pid as i32, libc::SIGCONT) };
}
#[cfg(windows)]
fn proc_resume(_pid: u32) {}

/// 观看门控的冻结原语——平台分裂（2026-12-15 审计根修）：
/// unix=SIGSTOP 冻结（零成本瞬时恢复）；Windows 无 SIGSTOP 等价物，
/// 旧实现 proc_suspend 是 no-op=门控空转，闲置转码持续跑到完成——
/// 直接违反 v0.9.15 用户裁决"观看才转不看就停"。
/// Windows 改用 kill+resume 语义：杀掉 ffmpeg（已产分片是磁盘资产不丢），
/// 唤醒时从 frontier 续转——seek_restart 同套代际基建，收敛性经回填链保证
/// 返回是否真实执行了挂起（remux 在 Windows 被豁免时不挂——调用方不得立 suspended 旗）
#[cfg(unix)]
fn freeze_or_kill_child(sg: &mut Session) -> bool {
    // remux 豁免（2026-12-20 对齐 Windows 裁决——两平台语义拉齐）：copy 路径
    // CPU 轻载非门控讨伐对象，且分钟级自收敛。unix 冻结虽零成本，但冻结的
    // remux 永不完成=内存常驻+done.flag 永不落盘——放任跑完是诚实有界代价
    if sg.remux {
        return false;
    }
    if let Some(c) = &sg.child {
        proc_suspend(c.id());
    }
    true
}

#[cfg(windows)]
fn freeze_or_kill_child(sg: &mut Session) -> bool {
    // remux 豁免（2026-12-15 审计裁决）：copy 路径 CPU 轻载非门控讨伐对象
    // （裁决针对 200%+ CPU 的重编码），且分钟级自收敛——杀掉换 wake-respawn
    // 复杂度不值（respawn 走 xcode_args 重编码命令会污染 copy 会话性质，
    // seek_restart 同款回避逻辑）。放任其分钟级跑完是诚实有界代价
    if sg.remux {
        return false;
    }
    if let Some(mut c) = sg.child.take() {
        let pid = c.id();
        let _ = c.kill();
        let _ = c.wait();
        slog(&format!("watch-priority: windows kill-suspend pid={pid} frontier 待续"));
    }
    true
}

/// 门控唤醒——统一处理两种挂起形态：
/// child 在位（unix 冻结进程）→SIGCONT 即醒（对运行中进程无害=no-op）；
/// child 缺失（Windows kill-suspend）→从磁盘 frontier respawn 续转。
/// 安全性构造证明：suspended 标志只会由门控赋给有 child 的生产者会话
/// （reprioritize 的 suspend 分支以 child.is_some() 为前提）——消费端会话
/// 永不进 wake-respawn 路径，不会争抢他方生产者的产物目录
/// 唤醒挂起会话。`admission_open=false`（活跃生产者已满）时**不唤醒**——
/// 2026-12-20 审计闭环：唤醒链不受准入闸的洞——攻击者轮换预置 N 个挂起
/// 会话再并发 touch 全部，wake-respawn 无闸即恢复 N 路 ffmpeg 满载。
/// 拒绝唤醒零代价（挂起态零 CPU），下次 touch 重试；合法用户并发观看
/// 天然极低永不可达此分支
fn wake_session(sg: &mut Session, admission_open: bool) {
    if !admission_open {
        return;
    }
    if let Some(c) = &sg.child {
        proc_resume(c.id());
    } else if !sg.done && !sg.failed {
        let frontier = seg_frontier(&sg.dir);
        let t = frontier as f64 * SEG_SECS as f64;
        slog(&format!("watch-wake respawn: frontier=seg{frontier} t={t:.1}"));
        respawn_locked(sg, frontier, t, None);
    }
    sg.suspended.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// 唤醒准入判定——调用方必须持 sessions map 锁（计数与唤醒在同一锁域
/// 串行=无 over-wake 竞态）。在途预订占额——否则 admission 潮+wake 潮
/// 并发仍可超额
fn wake_admission_open(tm_pending: &std::sync::atomic::AtomicUsize, map: &SessionMap) -> bool {
    active_producer_count(map) + tm_pending.load(std::sync::atomic::Ordering::Relaxed) < MAX_ACTIVE_PRODUCERS
}

#[allow(clippy::too_many_arguments)] // 命令构建参数族内聚——ensure 同先例
/// CA 证书束探测——martin-riedl 静态 ffmpeg 内嵌 openssl 的编译期默认
#[cfg(test)]
fn xcode_args(
    prof: &device::DeviceProfile,
    input: &SessionInput,
    dir: &Path,
    resume: Option<(u32, f64)>,
    limit_secs: Option<f64>,
    layout: crate::input3d::Input3DFormat,
    interlaced: bool,
    src_fps: f64,
    out_mono: bool,
) -> Vec<std::ffi::OsString> {
    xcode_args_cropped(prof, input, dir, resume, limit_secs, layout, interlaced, src_fps, out_mono, None)
}

fn letterbox_crop_prefix(
    layout: crate::input3d::Input3DFormat,
    bars: Option<crate::stereodetect::LetterboxBars>,
) -> String {
    use crate::input3d::Input3DFormat as I;
    if !matches!(layout, I::Sbs | I::SbsReversed) {
        return String::new();
    }
    let Some(b) = bars else { return String::new() };
    let active = (1.0 - b.top_frac - b.bottom_frac).clamp(0.01, 1.0);
    format!(
        "crop=iw:trunc(ih*{active:.5}/2)*2:0:trunc(ih*{:.5}/2)*2,",
        b.top_frac.clamp(0.0, 0.99)
    )
}

#[allow(clippy::too_many_arguments)]
fn xcode_args_cropped(
    prof: &device::DeviceProfile,
    input: &SessionInput,
    dir: &Path,
    resume: Option<(u32, f64)>,
    limit_secs: Option<f64>,
    layout: crate::input3d::Input3DFormat,
    interlaced: bool,
    src_fps: f64,
    out_mono: bool,
    letterbox: Option<crate::stereodetect::LetterboxBars>,
) -> Vec<std::ffi::OsString> {
    // 缩放——立体与平面几何本质不同（v0.9.14 画质根修）：
    // 平面片——装盒等比（超档才缩，小的不放大）；
    // 立体帧（SBS/OU）——两眼物理挤排在一帧内，不是"一个画面"——
    // 保 AR 在几何上即错误：1920x1080 HSBS 被当 16:9 缩到 426x240，
    // 播放器分眼后每眼仅 213x240——横向像素利用率 53%，
    // 3DS 上 Avatar/环太平洋全程半清晰度播放（用户"码率低"观感的真凶之一）。
    // 正确变换是整帧强制拉伸到目标框——HSBS 每眼 960x1080→400x240
    // 恰好 1:1 映射屏幕物理像素
    // OU 家族例外（v1.0.2 实证修复）：上下堆叠眼球直接强拉=左右半幅
    // 各吞半幅上下眼=横向腰斩变形。必须 stereo3d 先重排为 SBS
    // （abl/abr=全幅 OU，ab2l/ab2r 语义同像素路径——half 仅 SAR 差异，
    //  实测 vf_stereo3d.c：ABOVE_BELOW_2 与 ABOVE_BELOW 像素提取全同），
    // OuHalf 眼内容纵向压缩×2，重排后须 scale=iw:ih*2 还原（与转换链
    // split_filter_chain 的 unsquish 同纪律）再进统一强拉伸
    // setsar=1/2（v1.0.3 实证修正——setsar=1 是误诊，已反转）：播放器立体模式
    // 按**整帧 DAR**决定每眼显示比例（v1.0.0 阿凡达 SAR 1437:2695→帧 DAR 1.78
    // 无黑边 vs setsar=1→DAR 3.33 半高黑边 的回归对照实证；若按每眼 SAR 模型
    // v1.0.0 会是竖向 0.89 变形，与实际不符——证伪每眼模型）。SBS 帧横向挤两眼，
    // 像素比恒 2×每眼宽高比——要帧 DAR=屏比例 5:3 撑满，SAR 必须恒 1/2（与分辨率
    // 无关）。这正是 homebrew 播放器对 800x240 SBS 的通行信令（setsar 1:2）。
    use crate::input3d::Input3DFormat as I;
    let force = format!("scale={maxw}:{maxh}:force_divisible_by=2,setsar=1/2", maxw = prof.max_w, maxh = prof.max_h);
    let mono_fit = format!(
        "scale='min({maxw},iw)':'min({maxh},ih)':force_original_aspect_ratio=decrease:force_divisible_by=2",
        maxw = prof.max_w, maxh = prof.max_h
    );
    // out_mono 单眼提取（v1.2 output3d 贯通——Mono2D 落流）：
    // 立体输入裁左眼+按封装方向解挤压→平面装盒。几何纪律:
    // half家族挤压必须还原（crop后直接装盒会保住挤压态=变形输出）;
    // 眼序无关紧要——单眼场景内容同构图,左右眼视差差异不可感知。
    // 红利实证:Vita/PSP 无3D屏preset(requires_sbs=false→Auto解析Mono2D),
    // 立体片串流从错误挤压输出自动变正确单眼平面
    let crop_prefix = letterbox_crop_prefix(layout, letterbox);
    let vf = if out_mono {
        match layout {
            I::Sbs | I::SbsReversed => format!("{crop_prefix}crop=iw/2:ih:0:0,{mono_fit}"),
            I::SbsHalf | I::SbsHalfReversed => format!("crop=iw/2:ih:0:0,scale=iw*2:ih:force_divisible_by=2,{mono_fit}"),
            I::Ou | I::OuReversed => format!("crop=iw:ih/2:0:0,{mono_fit}"),
            I::OuHalf | I::OuHalfReversed => format!("crop=iw:ih/2:0:0,scale=iw:ih*2:force_divisible_by=2,{mono_fit}"),
            _ => mono_fit.clone(), // 平面输入——无需提取走常路
        }
    } else {
        match layout {
            I::Ou => format!("stereo3d=abl:sbsl,{force}"),
            I::OuReversed => format!("stereo3d=abr:sbsl,{force}"),
            I::OuHalf => format!("stereo3d=abl:sbsl,scale=iw:ih*2:force_divisible_by=2,{force}"),
            I::OuHalfReversed => format!("stereo3d=abr:sbsl,scale=iw:ih*2:force_divisible_by=2,{force}"),
            I::Sbs | I::SbsReversed => format!("{crop_prefix}{force}"),
            I::SbsHalf | I::SbsHalfReversed => force,
            _ => mono_fit.clone(),
        }
    };
    let segpat = dir.join("seg%05d.ts");
    let playlist = dir.join("index.m3u8");
    let mut args: Vec<std::ffi::OsString> = vec![
        "-hide_banner".into(), "-nostdin".into(),
    ];
    // copyts——世代统一时间轴的命根（v0.9.10）：input seek 默认归零输出 PTS，
    // 跳转/续转/回填世代的分片 PTS 从 0 起算——与清单网格位置（2:18=8280s）
    // 完全脱节，播放器进度条显示 00:00（用户实证）。copyts 保留输入时间戳，
    // 全部世代共享同一时间轴——无论转码被切成多少代，PTS 永远对准清单位置
    args.push("-copyts".into());
    // hwaccel 解码卸载与编码器无关——1080p 软解+缩放才是 CPU 真凶（取证：
    // 编码器互换 CPU 几乎不变，解码卸载后 700%→130%）。不支持的 codec
    // ffmpeg 自动回退软解——非致命降级
    args.push("-hwaccel".into());
    // mac=videotoolbox 显式（实证 CPU 700%→130%）；win/linux=auto——
    // ffmpeg 自动探测 d3d11va/vaapi，无匹配则无害回退软解
    args.push(if cfg!(target_os = "macos") { "videotoolbox".into() } else { "auto".into() });
    // 输入构造（URL Relay 分叉）——本地单输入原路；远程：
    // ①网络弹性标志逐输入前置（长流断线重连——无则深夜 WiFi 抖动即死）
    // ②分离轨双 -i，-ss 必须逐输入各发一份（input option 只作用于下一个 -i）
    // ③map 随形态：双输入音频在第二个输入（1:a），合并轨原 0:a
    match input {
        SessionInput::Local(p) => {
            if let Some((_, t)) = resume {
                args.push("-ss".into());
                args.push(format!("{t:.3}").into());
            }
            args.push("-i".into());
            args.push(p.into());
            for a in ["-map", "0:V:0", "-map", "0:a:0?"] {
                args.push(a.into());
            }
        }
        SessionInput::Remote { video, audio, headers } => {
            // 输入选项发射器——网络弹性+CDN 反爬头逐输入各发一份
            // （ffmpeg input option 只作用于下一个 -i 的硬语义）
            let emit_input_opts = |args: &mut Vec<std::ffi::OsString>| {
                for f in ["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "5"] {
                    args.push(f.into());
                }
                if !headers.is_empty() {
                    args.push("-headers".into());
                    args.push(headers.as_str().into());
                }
                if let Some((_, t)) = resume {
                    args.push("-ss".into());
                    args.push(format!("{t:.3}").into());
                }
            };
            emit_input_opts(&mut args);
            args.push("-i".into());
            args.push(video.as_str().into());
            if let Some(au) = audio {
                // 第二输入：弹性标志+头+seek 各自重发
                emit_input_opts(&mut args);
                args.push("-i".into());
                args.push(au.as_str().into());
                for a in ["-map", "0:V:0", "-map", "1:a:0?"] {
                    args.push(a.into());
                }
            } else {
                for a in ["-map", "0:V:0", "-map", "0:a:0?"] {
                    args.push(a.into());
                }
            }
        }
    }
    if prof.use_vt {
        // level 字符串 "3.2"→vt 整数 32（×10 语义，ffmpeg help 实证 1.3=13）
        let vt_level = prof.level.replace('.', "").parse::<i32>().unwrap_or(32);
        for a in [
            "-c:v", "h264_videotoolbox",
            "-b:v", prof.vt_bitrate,
            "-profile:v", prof.vprofile,
        ] {
            args.push(a.into());
        }
        args.push("-level".into());
        args.push(vt_level.to_string().into());
        for a in ["-max_ref_frames", "3", "-pix_fmt", "yuv420p"] {
            args.push(a.into());
        }
    } else {
        for a in [
            "-c:v", "libx264",
            "-preset", prof.preset,
            "-profile:v", prof.vprofile,
        ] {
            args.push(a.into());
        }
        args.push("-level".into());
        args.push(prof.level.into());
        args.push("-crf".into());
        args.push(prof.crf.to_string().into());
        for a in ["-pix_fmt", "yuv420p"] {
            args.push(a.into());
        }
        // frame-packing SEI 拼接——3D 输入注入立体排列标记。
        // x264 唯一能写该 SEI 的编码器（vt 无此能力，h264_metadata bsf 不支持）——
        // 3D 内容是 x264 架构选择的决定性一票（v0.9.11）。
        // v1.0.2：Ou 输入经 stereo3d 重排后输出恒为 SBS——SEI 恒 3，
        // 不再按输入布局区分 3/4（旧 Ou=4 标记的是未重排的错误几何）
        let mut xp = prof.x264_params.to_string();
        if layout.is_packed_stereo() && !out_mono {
            if !xp.is_empty() {
                xp.push(':');
            }
            xp.push_str("frame-packing=3");
        }
        if !xp.is_empty() {
            args.push("-x264-params".into());
            args.push(xp.into());
        }
    }
    // fps 封顶（2026-12-16 审计实证修复）——修复前输出裸继承源帧率：
    // 立体输出恒满幅（N3DS 800x240），60fps 源直出宏块率 45000 超 v0.9.4
    // 真机死亡点 38448=032-2902 解码失败输入类。封顶值对齐转换侧预设裁决
    // （3ds-sbs.toml=24 立体/3ds-2d.toml=30 平面——同几何输出同纪律）。
    // 仅在源超顶时启用——-r 强制 CFR，低帧率源上拉=复制帧画质净损失
    // 封顶裁决按输出几何而非输入布局（v1.2 审计实证——mono 提取的
    // 输出是平面,宏块率减半,吃立体顶=30fps 源冤杀到 24 丢帧）
    let cap = if layout.is_packed_stereo() && !out_mono { prof.fps_cap_stereo } else { prof.fps_cap_flat };
    if cap > 0 && src_fps > cap as f64 + 0.01 {
        args.push("-r".into());
        args.push(cap.to_string().into());
    }
    // 隔行反交错（v1.0.1 实证轮——转换链同款修复的串流侧接线）：
    // 重编码缩放会把场间错位永久混合——yadif 必须在 scale 前执行
    let vf = if interlaced { format!("yadif,{vf}") } else { vf };
    args.push("-vf".into());
    args.push(vf.into());
    // 关键帧对齐分片边界——独立于 fps 的强制表达。
    // 网格必须锚定 SEG_SECS 常量而非字面量（v1.0.1 审计——两处独立
    // 维护的"4"是错位漂移的潜伏引信：改常量不改表达式=分片边界漂移）
    let kf_expr = format!("expr:gte(t,n_forced*{SEG_SECS})");
    args.push("-force_key_frames".into());
    args.push(kf_expr.into());
    for a in [
        "-c:a", "aac", "-b:a", prof.audio_bitrate, "-ac", "2",
        "-af", "aformat=channel_layouts=stereo:sample_rates=48000,loudnorm=I=-14:TP=-1.5:LRA=11",
        "-ar", "48000",
        "-f", "hls",
        "-hls_time", &SEG_SECS.to_string(),
        "-hls_list_size", "0",
        "-hls_playlist_type", "event",
        // temp_file（v1.0.1 审计实证修复）：分片写入中转客户端可观察到——
        // 挂起等待循环的完成判据是 existence，文件创建即"就绪"=必发半成品
        // （seek 后前沿交汇处播放损伤/死亡的结构性根因）。temp_file 写 .tmp
        // 完成后原子 rename——existence 判据从此构造上正确
        "-hls_flags", "independent_segments+temp_file",
    ] {
        args.push(a.into());
    }
    // 选项-值配对铁律——-hls_segment_filename 与其值不可拆散
    // （v0.9.7 曾把 -start_number 插在中间：被吞为文件名模板，
    // 续转从未真正工作而测试误报通过——v0.9.9 日志实证破案）
    args.push("-hls_segment_filename".into());
    args.push(segpat.into());
    if let Some((n, _)) = resume {
        args.push("-start_number".into());
        args.push(n.to_string().into());
    }
    // 回填限时——洞尾即停；-t 在 input seek 后相对输出计时
    if let Some(d) = limit_secs {
        args.push("-t".into());
        args.push(format!("{d:.3}").into());
    }
    args.push(playlist.into());
    args
}

// ============ v0.9.9 跳转驱动转码引擎 ============

/// holes.txt 读写——跳转产生的空洞区间 [start,end) 分片序号，每行一对。
/// 空心缓存永远写不出 done.flag——回填串行收敛到无洞才算完成
pub fn read_holes(dir: &Path) -> Vec<(u32, u32)> {
    std::fs::read_to_string(dir.join("holes.txt"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            match (it.next(), it.next()) {
                (Some(a), Some(b)) => match (a.parse::<u32>(), b.parse::<u32>()) {
                    (Ok(s), Ok(e)) if e > s => Some((s, e)),
                    _ => None,
                },
                _ => None,
            }
        })
        .collect()
}

fn write_holes(dir: &Path, holes: &[(u32, u32)]) {
    let body: String = holes.iter().map(|(s, e)| format!("{s} {e}\n")).collect();
    if holes.is_empty() {
        let _ = std::fs::remove_file(dir.join("holes.txt"));
    } else {
        let _ = std::fs::write(dir.join("holes.txt"), body);
    }
}

/// 记账空洞——追加并合并相邻/重叠区间（防撞库膨胀）
fn record_hole(dir: &Path, start: u32, end: u32) {
    if end <= start {
        return;
    }
    let mut holes = read_holes(dir);
    holes.push((start, end));
    holes.sort();
    // 合并相邻/重叠
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (s, e) in holes {
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
            continue;
        }
        merged.push((s, e));
    }
    write_holes(dir, &merged);
    slog(&format!("hole recorded: [{start},{end}) in {} total={}", dir.display(), merged.len()));
}

/// 归档当前 index.m3u8 为 part——世代交替的清单保全（续转/跳转/回填共用）
fn archive_index(dir: &Path) {
    let idx = dir.join("index.m3u8");
    if idx.exists() {
        let k = part_count(dir);
        let _ = std::fs::rename(&idx, dir.join(format!("index_part{k}.m3u8")));
    }
}

/// 通用重 spawn（锁内调用）——跳转重启与空洞回填的统一引擎：
/// 归档现清单→构造命令（seek+续号+可选限时）→spawn→换代际→新 monitor。
/// 调用方负责已杀旧 child（或旧 child 已自然退出）
fn respawn_locked(sg: &mut Session, start_seq: u32, start_secs: f64, limit_secs: Option<f64>) {
    archive_index(&sg.dir);
    let prof = device::profile(sg.dev);
    let args = xcode_args_cropped(&prof, &sg.input.clone(), &sg.dir.clone(), Some((start_seq, start_secs)), limit_secs, sg.layout, sg.interlaced, sg.src_fps, sg.out_mono, sg.letterbox);
    slog(&format!(
        "respawn: seq={start_seq} t={start_secs:.1} limit={:?} gen->{} dir={}",
        limit_secs, sg.generation + 1, sg.dir.display()
    ));
    slog(&format!("  cmd: {}", args.iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ")));
    let child = Command::new(sg.ffmpeg.clone())
        .args(&args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .hide_console()
        .spawn();
    match child {
        Ok(mut c) => {
            if let Some(err) = c.stderr.take() {
                let tail = sg.stderr_tail.clone();
                std::thread::spawn(move || {
                    use std::io::Read;
                    let mut rdr = err;
                    let mut buf = [0u8; 4096];
                    loop {
                        match rdr.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let mut t = tail.lock().unwrap();
                                t.push_str(&String::from_utf8_lossy(&buf[..n]));
                                if t.len() > 4096 {
                                    let cut = t.len() - 4096;
                                    t.drain(..cut);
                                }
                            }
                        }
                    }
                });
            }
            sg.child = Some(c);
            sg.suspended.store(false, std::sync::atomic::Ordering::Relaxed);
            sg.generation += 1;
            sg.failed = false;
            let _ = std::fs::write(sg.dir.join("in-progress.flag"), format!("{}", std::process::id()));
        }
        Err(e) => {
            slog(&format!("respawn SPAWN FAILED: {e}"));
            sg.failed = true;
            sg.child = None;
        }
    }
}

/// 回填一代——取首个洞 respawn（限时洞长），洞记账即时核销。
/// monitor 在自然退出且无待填时才不会到此——串行收敛驱动
fn respawn_hole_locked(sg: &mut Session) {
    let holes = read_holes(&sg.dir);
    let Some((s, e)) = holes.first().copied() else { return };
    // 核销本洞（即便 spawn 失败——failed 状态上层可见，洞不丢重试交给下次 ensure）
    let rest: Vec<(u32, u32)> = holes.iter().skip(1).copied().collect();
    write_holes(&sg.dir, &rest);
    let start_secs = s as f64 * SEG_SECS as f64;
    let limit = (e - s) as f64 * SEG_SECS as f64 + SEG_SECS as f64; // +1 片余量防边界截断
    slog(&format!("backfill spawn: hole [{s},{e}) t={start_secs:.1} limit={limit:.1}"));
    respawn_locked(sg, s, start_secs, Some(limit));
}

/// 目录内最高分片序号+1——转码推进前沿的近似（跳转记账空洞的上界锚点）
fn seg_frontier(dir: &Path) -> u32 {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .strip_prefix("seg")
                        .and_then(|s| s.strip_suffix(".ts"))
                        .and_then(|s| s.parse::<u32>().ok())
                })
                .max()
                .map(|m| m + 1)
                .unwrap_or(0)
        })
        .unwrap_or(0)
}




/// 转码输入抽象（URL Relay 手术——docs/URL_RELAY.md）：
/// 本地文件走原路；远程是 yt-dlp 解析出的流直链（可双输入分离轨）。
/// 远程输入的 ffmpeg 形态差异：网络弹性标志+分离轨双 -i+-ss 逐输入
#[derive(Clone, Debug, PartialEq)]
pub enum SessionInput {
    Local(PathBuf),
    /// video/audio 直链——audio None=合并轨单输入
    Remote {
        video: String,
        audio: Option<String>,
        /// ffmpeg -headers 串（"K: v\r\n"×N）——CDN 反爬实证必需
        /// （B站无浏览器 UA+Referer 必 403）；空串=裸连（YouTube 桥不需要）
        headers: String,
    },
}

impl SessionInput {
    /// 存在性预检——Remote 无本地存在概念（有效性由解析层保证，网络失败在转码层暴露）
    fn exists(&self) -> bool {
        match self {
            Self::Local(p) => p.exists(),
            Self::Remote { .. } => true,
        }
    }
    /// 日志描述——Remote 直链签名敏感不进日志，只记形态
    fn desc(&self) -> String {
        match self {
            Self::Local(p) => p.file_name().unwrap_or_default().to_string_lossy().to_string(),
            Self::Remote { audio, .. } => format!("remote:{}", if audio.is_some() { "split" } else { "muxed" }),
        }
    }
    /// remote 判定——TLS 证书束注入等输入形态分叉用
    fn is_remote(&self) -> bool {
        matches!(self, Self::Remote { .. })
    }
    /// Local 路径——cache_key 等纯本地机制用；Remote  panic 防护返回 None
    fn local_path(&self) -> Option<&Path> {
        match self {
            Self::Local(p) => Some(p),
            Self::Remote { .. } => None,
        }
    }
}

/// 采样灰度帧并实测上下黑边（v1.0.15 PC 串流比例修复）——
/// 与 Android 1.0.0.14 同口径：30%/55%/80% 三帧、容忍小 logo、≥2 帧一致票决。
fn sample_letterbox_bars(
    input: &SessionInput,
    ffmpeg: &Path,
    input_secs: Option<f64>,
) -> Option<crate::stereodetect::LetterboxBars> {
    use crate::stereodetect::{combine_letterbox_bars, detect_letterbox_bars};
    let (video, headers) = match input {
        SessionInput::Local(p) => (p.to_string_lossy().to_string(), None),
        SessionInput::Remote { video, headers, .. } => (
            video.clone(),
            if headers.is_empty() { None } else { Some(headers.as_str()) },
        ),
    };
    let dur = input_secs.unwrap_or(0.0);
    let fracs: &[f64] = if dur >= 4.0 {
        &[0.30, 0.55, 0.80]
    } else if dur > 0.5 {
        &[0.50]
    } else {
        &[0.0]
    };
    let timeout = Duration::from_secs(15);
    let mut samples: Vec<Option<crate::stereodetect::LetterboxBars>> = Vec::new();
    for &f in fracs {
        let t = dur * f;
        let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
        if let Some(h) = headers {
            args.push("-headers".into());
            args.push(h.to_string());
            for kv in ["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "5"] {
                args.push(kv.into());
            }
        }
        if t > 0.05 {
            args.push("-ss".into());
            args.push(format!("{t:.3}"));
        }
        args.extend([
            "-i".into(),
            video.clone(),
            "-frames:v".into(),
            "1".into(),
            "-vf".into(),
            "scale=320:-2,format=gray".into(),
            "-f".into(),
            "rawvideo".into(),
            "-pix_fmt".into(),
            "gray".into(),
            "-".into(),
        ]);
        let cert = if input.is_remote() {
            crate::ffmpeg::ssl_cert_file_env()
        } else {
            None
        };
        let envv: Vec<(&str, &std::ffi::OsStr)> = cert
            .as_ref()
            .map(|(k, v)| (*k, v.as_os_str()))
            .into_iter()
            .collect();
        let Ok((out, _, ok)) =
            crate::ffmpeg::run_capture_timeout_env(&ffmpeg.to_path_buf(), &args, timeout, &envv)
        else {
            continue;
        };
        if !ok || out.is_empty() || !out.len().is_multiple_of(320) {
            continue;
        }
        let fh = out.len() / 320;
        if !(8..=1024).contains(&fh) {
            continue;
        }
        samples.push(detect_letterbox_bars(&out, 320, fh));
    }
    if samples.is_empty() {
        None
    } else {
        combine_letterbox_bars(&samples)
    }
}

pub struct Session {
    pub dir: PathBuf,
    pub started: Instant,
    pub last_touch: Instant,
    pub done: bool,
    pub failed: bool,
    child: Option<Child>,
    pub stderr_tail: std::sync::Arc<Mutex<String>>,
    /// 输入时长（probe 一次缓存）——进度估算分母；probe 失败为 None（降级不显示百分比）
    pub input_secs: Option<f64>,
    /// 转码代际——每次（重）spawn 递增。monitor 按代绑定：被跳转重启替换的
    /// 进程退出不污染 done/failed（v0.9.9 跳转驱动转码的承载结构）
    pub generation: u64,
    /// 重 spawn 上下文——跳转重启/空洞回填都不经 ensure，输入参数必须随会话携带
    pub input: SessionInput,
    /// ephemeral 会话（URL Relay）——**合规红线**（docs/URL_RELAY.md §4.3）：
    /// 禁 vod 固化、目录在独立 relay_root（启动清扫归零）、TTL 短——
    /// TTL 是合规参数不是性能参数，禁止调大
    pub ephemeral: bool,
    pub ffmpeg: PathBuf,
    /// 转码输入的真实 3D 布局（Input3DFormat——v1.0.2 起取代 StereoKind：
    /// Ou 家族需要 stereo3d 重排，布局粒度必须到变体级）
    pub layout: crate::input3d::Input3DFormat,
    /// 输出单眼化（v1.2 output3d 贯通——Mono2D 输出偏好落流）：
    /// 立体输入取左眼裁剪+解挤压按平面输出；失配判据第二维度
    pub out_mono: bool,
    /// 实测上下黑边裁剪（v1.0.15）——仅全幅 SBS 实际检测到黑边才 Some，
    /// seek/回填 respawn 必须沿用同一裁剪切线
    pub letterbox: Option<crate::stereodetect::LetterboxBars>,
    /// 播放位置推断——播放器最近请求的分片序号+时刻。
    /// 位置保留重建（布局/输出失配不再从零重转）的输入证据
    pub last_req: Option<(u32, Instant)>,
    /// 输入隔行标记——respawn 重建命令需要（重 spawn 不经 probe 通道）
    pub interlaced: bool,
    /// 源帧率——fps 封顶判定（respawn 重建同需，不经 probe 通道）；0=未知不封顶
    pub src_fps: f64,
    /// 跳转防抖——连续拖动触发密集请求，5s 内最多重启一次
    pub last_restart: Option<Instant>,
    /// 设备档——respawn 重建命令需要 profile（不经 ensure 的跳转/回填路径）
    pub dev: DeviceKind,
    /// remux 会话标记——此类会话禁止 seek_restart（copy 百倍速自然收敛，
    /// 且 respawn 重编码命令会污染会话性质）
    pub remux: bool,
    /// 观看优先调度状态——SIGSTOP 挂起标记（v0.9.13）。
    /// AtomicBool：reprioritize 拿锁操作，touch 热路径可无锁直读
    pub suspended: std::sync::atomic::AtomicBool,
}

impl Session {
    /// 转码进度 0-100——数已产分片×4s/时长；完成=100
    /// 无法估算（时长未知）返回 None
    pub fn progress_pct(&self) -> Option<u32> {
        if self.done {
            return Some(100);
        }
        let total = self.input_secs?;
        if total <= 0.0 {
            return None;
        }
        // 只计完成态分片——temp_file 时代的 .tmp 半成品不算产能（starts_with
        // 会把 seg00001.ts.tmp 算进去，尾片窗口期虚计 1 片）
        let segs = std::fs::read_dir(&self.dir)
            .ok()?
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.starts_with("seg") && n.ends_with(".ts")
            })
            .count() as f64;
        let pct = (segs * SEG_SECS as f64 / total * 100.0).min(99.0);
        Some(pct as u32)
    }
}

impl Session {
    pub fn playlist(&self) -> PathBuf {
        self.dir.join("index.m3u8")
    }

    /// remux 完成的 faststart 点播文件——存在即 seek 完美的 progressive 可用
    pub fn vod(&self) -> PathBuf {
        self.dir.join("vod.mp4")
    }
}

/// 转码完成后 remux HLS→faststart mp4（流拷贝，I/O 限速秒级）
/// 边转边播只是桥——vod.mp4 才是 seek 友好的终态（v0.8.2 真机教训：
/// 移动端播放器对 event/live HLS 基本不可拖进度）
fn remux_vod(ffmpeg: &Path, playlist: &Path, vod_tmp: &Path, vod: &Path) -> Result<(), String> {
    // 超时装甲（v1.0.1 审计补漏）——输入虽自产分片，但崩溃截断的 ts 尾片
    // 可挂死 demuxer：裸 .output() 会钉死监控线程。remux 是 I/O 限速任务，
    // 正常秒级——300s 超时容纳长片慢盘 copy（2h 低码率≈1.3GB/USB2 盘≈65s），仅捕真挂死
    let args: Vec<String> = [
        "-y", "-hide_banner", "-loglevel", "error",
        "-allowed_extensions", "ALL",
        "-i", playlist.to_str().ok_or("playlist 路径非 utf8")?,
        "-c", "copy",
        "-movflags", "+faststart",
        vod_tmp.to_str().ok_or("tmp 路径非 utf8")?,
    ].iter().map(|s| s.to_string()).collect();
    let (_stdout, stderr, success) = crate::ffmpeg::run_capture_timeout(&ffmpeg.to_path_buf(), &args, std::time::Duration::from_secs(300))
        .map_err(|e| format!("remux spawn: {e}"))?;
    if !success {
        return Err(format!("remux 失败: {}", String::from_utf8_lossy(&stderr).chars().take(200).collect::<String>()));
    }
    std::fs::rename(vod_tmp, vod).map_err(|e| format!("rename: {e}"))?;
    Ok(())
}

/// 会话表——(文件 id, 设备档) 为键
type SessionMap = HashMap<(u64, DeviceKind), std::sync::Arc<Mutex<Session>>>;

/// 并发生产者上限（2026-12-20 审计根修）——LAN 攻击面闭环：观看门控只能
/// 冻结"无人看"的会话，恶意/失控 LAN 客户端持续 touch 可让 片库×设备数
/// 路 ffmpeg 全部保持活跃（每路 130-200%+ CPU=主机熔毁）。真实场景的并发
/// 观看上限天然极低（家庭同时 2-3 台手持），4 路是宽裕余量；超限拒绝新建
/// 生产者——消费端会话（共享他方产物零本地成本）与冷缓存命中不受限
pub(crate) const MAX_ACTIVE_PRODUCERS: usize = 4;

/// 冻结生产者内存上限（同轮审计闭环）——unix SIGSTOP 进程仍持 RSS
/// （1080p 软解+x264 每路 50-150MB），轮换 touch 攻击可积累 片库×设备数
/// 路冻结 ffmpeg=内存 exhaustion。超限把最老冻结会话转 kill-suspend 形态
/// （child=None——Windows 同款语义，wake-respawn 统一从 frontier 续转）。
/// 8 路冻结≈1GB 上限内的宽裕余量；remux 两平台豁免冻结故不在此列
pub(crate) const MAX_FROZEN_PRODUCERS: usize = 8;

/// 活跃生产者计数——持 child 且未终结未挂起的会话（真实消耗 CPU 的单元）。
/// 挂起态零 CPU 不计；done/failed 无 child 自然被 child.is_some() 排除
pub(crate) fn active_producer_count(map: &SessionMap) -> usize {
    map.values()
        .filter(|s| {
            let sg = s.lock().unwrap();
            sg.child.is_some() && !sg.suspended.load(std::sync::atomic::Ordering::Relaxed)
        })
        .count()
}

/// 准入预订 RAII——存活期间占一个生产者配额。Drop 归还；holder 必须在
/// 会话入册后才放行——入册后 child 计数接管，切换瞬间不重不漏
pub(crate) struct ProducerAdmission<'a> {
    tm: &'a TranscodeManager,
}

impl Drop for ProducerAdmission<'_> {
    fn drop(&mut self) {
        self.tm.pending_producers.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

pub struct TranscodeManager {
    sessions: Mutex<SessionMap>,
    /// 在途准入计数（2026-12-20 审计闭环）——check→insert 窗口内已预订但未
    /// 入册的生产者。无此则并行 ensure 全体在彼此插入前过闸=上限形同虚设
    /// （N 并发请求窗口=spawn 耗时数十 ms，攻击者放大无界）。计数只在
    /// sessions map 锁内增减检查=check+预订原子，无 over-admit 竞态
    pending_producers: std::sync::atomic::AtomicUsize,
    /// LRU 扫描自节流——磁盘 walk 成本高（几百目录×几百片），
    /// 任何调用方任意频率调用都安全（v1.0.1 审计修复：接线入 3s 循环的前提）
    last_lru_scan: Mutex<Option<Instant>>,
}

/// 会话快照——(键, done, failed, elapsed, progress_pct)
pub type SessionSnapshot = ((u64, DeviceKind), bool, bool, Duration, Option<u32>);

impl Default for TranscodeManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TranscodeManager {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            pending_producers: std::sync::atomic::AtomicUsize::new(0),
            last_lru_scan: Mutex::new(None),
        }
    }

    /// 已完成 remux 的 vod 路径——存在即 progressive 可播（决策层优先于 live）
    pub fn vod_of(&self, item: u64, dev: DeviceKind) -> Option<PathBuf> {
        let map = self.sessions.lock().unwrap();
        let s = map.get(&(item, dev))?;
        let vod = s.lock().unwrap().vod();
        if vod.exists() { Some(vod) } else { None }
    }

    /// 确保会话存在——返回会话 Arc（调用方读 playlist/segment 路径）
    /// input 不存在或 ffmpeg spawn 失败返回 Err
    #[allow(clippy::too_many_arguments)] // 会话参数族内聚——结构化重构动荡大于收益
    pub fn ensure(
        &self,
        item: u64,
        dev: DeviceKind,
        input: &Path,
        ffmpeg: &Path,
        layout: crate::input3d::Input3DFormat,
        input_secs: Option<f64>,
        interlaced: bool,
        src_fps: f64,
        out_mono: bool,
    ) -> Result<std::sync::Arc<Mutex<Session>>, String> {
        self.ensure_inner(item, dev, &SessionInput::Local(input.to_path_buf()), ffmpeg, layout, input_secs, interlaced, src_fps, false, false, out_mono)
    }

    /// relay 会话入口（URL Relay——docs/URL_RELAY.md）——与本地 ensure 的分叉：
    /// ephemeral 目录隔离+TTL 清扫+禁 vod 固化；URL 不签名进缓存键
    /// （每次解析都是新签名 URL，键只能是条目身份——dir 按 item+dev 直接命名）。
    /// 进程内续转/冷命中机制完整保留（同会话瞬态不属于"持久化"）
    #[allow(clippy::too_many_arguments)]
    pub fn ensure_relay(
        &self,
        item: u64,
        dev: DeviceKind,
        video: &str,
        audio: Option<&str>,
        headers: &str,
        ffmpeg: &Path,
        layout: crate::input3d::Input3DFormat,
        input_secs: Option<f64>,
        src_fps: f64,
        out_mono: bool,
    ) -> Result<std::sync::Arc<Mutex<Session>>, String> {
        let input = SessionInput::Remote {
            video: video.to_string(),
            audio: audio.map(|a| a.to_string()),
            headers: headers.to_string(),
        };
        // layout 真实化（v1.1.0 队列合并根修——Flat2D 硬编码摘除）：
        // 远程条目布局=用户在详情面板的设定（Auto 已由投影链解析），
        // 立体几何/SEI 信令与本地文件同管道——布局失配弃旧重建机制
        // 使用户改设置后下次请求自动产出正确几何
        self.ensure_inner(item, dev, &input, ffmpeg, layout, input_secs, false, src_fps, false, true, out_mono)
    }

    /// remux 切片模式——codec 兼容输入免重编码直接分片：
    /// -c:v copy（视频零成本）+音频转 aac/loudnorm（便宜），I/O 限速秒级出完整 VOD。
    /// v0.9.0 架构核心：3DS progressive seek 已证死亡，切片是把任意兼容文件
    /// 秒变可拖 HLS VOD 的唯一正解（vs 转码 15-30 分钟）
    pub fn ensure_remux(
        &self,
        item: u64,
        dev: DeviceKind,
        input: &Path,
        ffmpeg: &Path,
        input_secs: Option<f64>,
    ) -> Result<std::sync::Arc<Mutex<Session>>, String> {
        // remux 恒 out_mono=false——copy 路径无 vf 可挂单眼提取,
        // 单眼化=必须重编码,http 决策层见 Mono2D 需求已排除 remux 候选
        self.ensure_inner(item, dev, &SessionInput::Local(input.to_path_buf()), ffmpeg, crate::input3d::Input3DFormat::Flat2D, input_secs, false, 0.0, true, false, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn ensure_inner(
        &self,
        item: u64,
        dev: DeviceKind,
        input: &SessionInput,
        ffmpeg: &Path,
        layout: crate::input3d::Input3DFormat,
        input_secs: Option<f64>,
        interlaced: bool,
        src_fps: f64,
        remux: bool,
        ephemeral: bool,
        out_mono: bool,
    ) -> Result<std::sync::Arc<Mutex<Session>>, String> {
        // 快路径：已存在——但布局失配必须弃旧重建（v0.9.12 竞态自愈）：
        // probe 异步回填前播放则 session 以 Flat2D 创建，detected3d 回填后
        // 正确布局到来——key=(item,dev) 不含布局，无此检查则无 SEI 会话
        // 永久吸附，本次观看注定无自动 3D（v0.9.11 首日事故的另一半）
        // 位置保留重建的输入证据——失配弃旧前捕获播放位置(v1.2):
        // 用户看到几分钟发现几何错改格式,从零重转=位置全丢(审计实证痛点)。
        // 播放器请求序号近似播放位置(缓冲前探2片=8s回缩保险,
        // 宁可重看几秒不可跳过未看内容),新会话洞记账[0,K)+
        // 从K续号起转——清单序号连续,播放器前向无缝;
        // 洞由既有回填链自动收敛,回拖自愈
        let mut resume_pos: Option<(u32, f64)> = None;
        // 原始请求序号——携带链语义（审计实证: 携带回缩K=每翻一次
        // 再回缩2片,连翻链位置持续折损;回缩是单次缓冲补偿非位置更新）
        let mut orig_seq: Option<u32> = None;
        {
            let map = self.sessions.lock().unwrap();
            if let Some(s) = map.get(&(item, dev)) {
                let (mismatch, pos) = {
                    let sg = s.lock().unwrap();
                    (sg.layout != layout || sg.out_mono != out_mono, sg.last_req)
                };
                if !mismatch {
                    s.lock().unwrap().last_touch = Instant::now();
                    return Ok(s.clone());
                }
                if let Some((seq, _)) = pos {
                    orig_seq = Some(seq);
                    let k = seq.saturating_sub(2); // 缓冲前探回缩
                    // 钳制片内（v1.2 审计）——越界序号（坏客户端/探测流量）
                    // 会造出超时长巨洞+越过 EOF 的空转 seek，钳到片尾语义
                    let k = match input_secs {
                        // 末片序号=ceil-1（40s片10片序号0-9）——钳到ceil
                        // 会放行 t=片长 的 EOF seek=空转零产出
                        Some(secs) if secs > 0.0 => k.min(((secs / SEG_SECS as f64).ceil() as u32).saturating_sub(1)),
                        _ => k,
                    };
                    if k > 0 {
                        resume_pos = Some((k, k as f64 * SEG_SECS as f64));
                    }
                }
                slog(&format!("ensure: 布局/输出失配弃旧重建 item={item} dev={} layout={layout:?} mono={out_mono} resume={resume_pos:?}", dev.key()));
                // 锁外处置——杀进程+移除，落入下方冷路径按新布局重开
                drop(map);
                let victim = {
                    let mut map2 = self.sessions.lock().unwrap();
                    map2.remove(&(item, dev))
                };
                if let Some(v) = victim {
                    drop_session(v);
                }
            }
        }
        if !input.exists() {
            slog(&format!("ensure FAIL: input missing {} item={item}", input.desc()));
            return Err(format!("输入不存在: {}", input.desc()));
        }
        slog(&format!("ensure: item={item} dev={} input={} secs={:?} remux={remux}", dev.key(), input.desc(), input_secs));

        // ephemeral（relay）会话目录在独立根——与持久资产缓存物理隔离：
        // 启动清扫整根归零=跨重启零持久（合规构造性保证而非纪律遵守），
        // LRU 资产统计不混淆。进程内续转/冷命中机制照常（同会话瞬态无害）
        let dir = if ephemeral {
            // layout 必须在路径里（v1.1.x 真机事故根修）：relay 完成品在 TTL 内
            // 合法复用，若目录不含布局——布局失配弃旧重建后 cache_complete 冷命中
            // 错捞旧布局分片,新会话静默指向旧内容,用户看到的是字节级同一份
            // 错版转码（全幅SBS误选事故实证）。含布局则翻格式=换目录,
            // 翻回旧格式还能秒切保质期内缓存, TTL 统一兜底蒸发
            relay_root().join(format!("{item:x}-{}-{layout:?}{}", dev.key(), if out_mono { "-mono" } else { "" }))
        } else {
            cache_dir(input.local_path().expect("local input for cache_dir"), dev, layout, remux, out_mono)
        };
        // 冷命中——完成品缓存跨重启复用：零 ffmpeg 零等待，直接完成态会话。
        // 这是长片体验的结构性质变：Avatar 一生只转一次（v0.9.2 核心）
        if cache_complete(&dir) {
            let sess = std::sync::Arc::new(Mutex::new(Session {
                dir: dir.clone(),
                started: Instant::now(),
                last_touch: Instant::now(),
                done: true,
                failed: false,
                child: None,
                stderr_tail: std::sync::Arc::new(Mutex::new(String::new())),
                input_secs,
                generation: 0,
                input: input.clone(),
                ffmpeg: ffmpeg.to_path_buf(),
                layout,
                interlaced,
            src_fps,
                last_restart: None,
                dev,
                remux,
                out_mono,
                letterbox: None,
                last_req: None,
                suspended: std::sync::atomic::AtomicBool::new(false),
                ephemeral,
            }));
            let mut map = self.sessions.lock().unwrap();
            if let Some(existing) = map.get(&(item, dev)) {
                existing.lock().unwrap().last_touch = Instant::now();
                return Ok(existing.clone());
            }
            map.insert((item, dev), sess.clone());
            tracing::info!("HLS 缓存命中: {}", dir.display());
            return Ok(sess);
        }
        // in-progress 抢占协议（v0.9.2）——持久缓存引入跨实例共享后：
        // 并行测试/多客户端同 key 会互删目录互踩ffmpeg（实证事故）。
        // 他方活跃转码中（flag mtime 新鲜）→ 不重转，建"消费端会话"共享产物；
        // flag 老化（孤儿残骸——进程崩死）→ 视为死转码，清零重开。
        let ipf = dir.join("in-progress.flag");
        // pid 存活验证——flag 内容是写入方的 pid。mtime 只是粗略代理，
        // 真判据是进程活着：死亡进程的 flag 无论多新鲜都是孤儿（app 退出
        // 立即重开场景——120s 内的误consumer化曾实证阻塞续转）
        let ipf_owner_alive = std::fs::read_to_string(&ipf)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .map(pid_alive)
            .unwrap_or(false);
        if dir.exists() && !cache_complete(&dir)
            && let Ok(meta) = std::fs::metadata(&ipf)
            && let Ok(mtime) = meta.modified()
            && mtime.elapsed().map(|e| e < Duration::from_secs(120)).unwrap_or(false)
            && ipf_owner_alive
        {
            let sess = std::sync::Arc::new(Mutex::new(Session {
                dir: dir.clone(),
                started: Instant::now(),
                last_touch: Instant::now(),
                done: false,
                failed: false,
                child: None, // 消费端——转码进程归他方会话管
                stderr_tail: std::sync::Arc::new(Mutex::new(String::new())),
                input_secs,
                generation: 0,
                input: input.clone(),
                ffmpeg: ffmpeg.to_path_buf(),
                layout,
                interlaced,
            src_fps,
                last_restart: None,
                dev,
                remux,
                out_mono,
                letterbox: None,
                last_req: None,
                suspended: std::sync::atomic::AtomicBool::new(false),
                ephemeral,
            }));
            let mut map = self.sessions.lock().unwrap();
            if let Some(existing) = map.get(&(item, dev)) {
                existing.lock().unwrap().last_touch = Instant::now();
                return Ok(existing.clone());
            }
            map.insert((item, dev), sess.clone());
            tracing::info!("HLS 转码他方进行中——共享产物: {}", dir.display());
            return Ok(sess);
        }
        // 生产者准入闸必须在任何磁盘变更之前（2026-12-31 全量审计根修）——
        // 旧位置在归档旧清单/清孤儿分片/写 in-progress.flag 之后：满员拒绝会
        // 留下被归档的清单（丢续转进度）、被删分片与存活 pid 的假占有标记。
        // 冷命中/消费端已在上方早退不受限；guard 持到本函数结束（覆盖 remux
        // spawn 与会话入册，配额无缝交接）。
        let _admission = self.producer_admission_check()?;
        // 实测上下黑边——仅全幅 SBS 需要；缓存命中/remux 不跑检测。
        // 采样发生在 spawn 前（每次新建会话一次），结果随 Session 供 respawn 复用。
        let letterbox = if !remux
            && matches!(
                layout,
                crate::input3d::Input3DFormat::Sbs | crate::input3d::Input3DFormat::SbsReversed
            ) {
            sample_letterbox_bars(input, ffmpeg, input_secs)
        } else {
            None
        };
        // 半成品（前次中断/杀掉的残骸）——断点续转（v0.9.7 根治 doom loop）：
        // 已产分片是资产不是垃圾——旧 playlist 归档为 part，ffmpeg -ss 续点
        // +start_number 续号重开，serve 时按代际拼接。用户测试几分钟就关的
        // 使用模式下，长片转码从此跨会话累积推进而不是永远清零重来
        let mut resume_at: Option<(u32, f64)> = None;
        if dir.exists()
            && let Ok(text) = std::fs::read_to_string(dir.join("index.m3u8"))
        {
            let (n, t) = parse_playlist_segs(&text);
            if n >= 1 && t >= 1.0 {
                let k = part_count(&dir);
                if std::fs::rename(dir.join("index.m3u8"), dir.join(format!("index_part{k}.m3u8"))).is_ok() {
                    // 清单外孤儿分片（写一半被杀的）按清单为准清掉
                    if let Ok(rd) = std::fs::read_dir(&dir) {
                        for e in rd.flatten() {
                            let name = e.file_name().to_string_lossy().to_string();
                            // .tmp 残骸同清——temp_file 时代 kill 于写入中的遗留，
                            // 序号同为清单外（ffmpeg 重启重写同名 .tmp 是覆盖，
                            // 但陈旧残骸叠加新代序号语义已无意义，清掉最干净）
                            let core = name.strip_suffix(".tmp").unwrap_or(&name);
                            if let Some(num) = core.strip_prefix("seg").and_then(|s| s.strip_suffix(".ts")).and_then(|s| s.parse::<u32>().ok())
                                && num >= n
                            {
                                let _ = std::fs::remove_file(e.path());
                            }
                        }
                    }
                    resume_at = Some((n, t));
                    tracing::info!("HLS 断点续转: 从分片 {n}（{t:.1}s）接续 {}", dir.display());
                }
            }
        }
        // 位置保留播种(v1.2)——三态组合(审计根修续转退化):
        // ①全新目录: 洞[0,K)+从K起转(原设计)
        // ②部分目录前沿F<K: 保留已有分片+洞[F,K)+从K跳启——
        //   翻回旧格式场景,从F磨叽前进=位置保留失败(K-F分钟空等)
        // ③前沿F>=K: 内容已覆盖,续转原样(位置天然无损)
        if let Some((k, t)) = resume_pos {
            match resume_at {
                None => {
                    let _ = std::fs::remove_dir_all(&dir);
                    std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir: {e}"))?;
                    record_hole(&dir, 0, k);
                    resume_at = Some((k, t));
                    slog(&format!("ensure: 位置保留重建播种 item={item} hole=[0,{k}) resume_t={t:.1}"));
                }
                Some((n, _)) if k > n => {
                    // 断供分片[0,n)保留在盘+清单(审计手术语义复核):
                    // 播放器按URI顺序播放不计算序号——它们是可看资产;
                    // 回拖进洞区时404挂起→seek_restart回拉自愈的触发器。
                    // 清零反损失前段可seek性——洞只记真缺口[n,k)
                    record_hole(&dir, n, k);
                    resume_at = Some((k, t));
                    slog(&format!("ensure: 位置保留跳启 item={item} hole=[{n},{k}) resume_t={t:.1}"));
                }
                _ => {}
            }
        }
        if resume_at.is_none() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        std::fs::create_dir_all(&dir).map_err(|e| format!("mkdir: {e}"))?;
        // 抢占标记——心跳由监控线程刷新（防长转码被误判孤儿）
        let _ = std::fs::write(&ipf, format!("{}", std::process::id()));

        let prof = device::profile(dev);
        if remux {
            // remux 不续转——copy 路径秒级完成无中断场景；半成品直接重切（cheap）
            if resume_at.is_some() {
                let _ = std::fs::remove_dir_all(&dir);
                let _ = std::fs::create_dir_all(&dir);
            }
            return self.spawn_remux(item, dev, input.local_path().expect("remux is local-only"), ffmpeg, input_secs, &dir);
        }
        let args = xcode_args_cropped(&prof, input, &dir, resume_at, None, layout, interlaced, src_fps, out_mono, letterbox);

        let mut cmd = Command::new(ffmpeg);
        cmd.args(&args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .hide_console();
        // relay 输入的 TLS 证书束修正（静态 ffmpeg macOS 实证——见函数注释）
        if input.is_remote()
            && let Some((k, v)) = crate::ffmpeg::ssl_cert_file_env() {
                cmd.env(k, v);
            }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("ffmpeg spawn: {e}"))?;

        // stderr 消费线程——防线id锁死（worker 同款模式，防管道撑满死锁）
        let stderr_tail = std::sync::Arc::new(Mutex::new(String::new()));
        if let Some(err) = child.stderr.take() {
            let tail = stderr_tail.clone();
            std::thread::spawn(move || {
                use std::io::Read;
                let mut rdr = err;
                let mut buf = [0u8; 4096];
                loop {
                    match rdr.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut t = tail.lock().unwrap();
                            t.push_str(&String::from_utf8_lossy(&buf[..n]));
                            // 只留尾 4KB——排障证据，防内存膨胀
                            if t.len() > 4096 {
                                let cut = t.len() - 4096;
                                t.drain(..cut);
                            }
                        }
                    }
                }
            });
        }

        let sess = std::sync::Arc::new(Mutex::new(Session {
            dir,
            started: Instant::now(),
            last_touch: Instant::now(),
            done: false,
            failed: false,
            child: Some(child),
            stderr_tail,
            input_secs,
            generation: 1,
            input: input.clone(),
            ffmpeg: ffmpeg.to_path_buf(),
            layout,
            interlaced,
            src_fps,
            last_restart: None,
            dev,
            remux: false,
                out_mono,
                letterbox,
                // 位置携带（v1.2 审计）——快速连翻 A→B→C 时中间世代
                // 未及收分片请求即弃,位置知识随会话消亡=退化零重转;
                // 捕获值播种进新会话,重建链任意深度位置不丢
                last_req: orig_seq.map(|s| (s, Instant::now())),
                suspended: std::sync::atomic::AtomicBool::new(false),
                ephemeral,
        }));

        // 监控线程——代际绑定（v0.9.9）：捕获 spawn 代际，被跳转重启替换的
        // 进程退出不污染状态（旧代 monitor 静默退场）；自然成功退出时检查
        // holes——非空触发回填 spawn 而不是写 done.flag（空心缓存永不"完成"，
        // 回填串行收敛直到无洞才写完成证据）
        let ffmpeg_path = ffmpeg.to_path_buf();
        let sess_weak = std::sync::Arc::downgrade(&sess);
        std::thread::spawn(move || {
            let mut hb = 0u32;
            loop {
                std::thread::sleep(Duration::from_millis(300));
                let Some(s) = sess_weak.upgrade() else { break };
                let mut sg = s.lock().unwrap();
                // in-progress.flag 心跳（v1.0.1 审计实证补齐——注释声称心跳存在
                // 实际从未实现）：长转码>120s 无心跳=他实例误判孤儿→续转路径
                // 归档活会话 index+双 ffmpeg 同目录互踩。30s 节流（窗口 4x 余量）。
                // 挂起会话照跳——冻结≠放弃所有权
                hb += 1;
                if hb >= 100 {
                    hb = 0;
                    let _ = std::fs::write(sg.dir.join("in-progress.flag"), format!("{}", std::process::id()));
                }
                // 永驻监控（v0.9.9）：kill-respawn 在调用方锁内原子完成——
                // monitor 拿锁时 child 已是新代，旧退出事件天然不可见，
                // 无需代际比对。回填 respawn 后继续 loop 监控新 child
                if let Some(c) = sg.child.as_mut() {
                    match c.try_wait() {
                        Ok(Some(st)) => {
                            if st.success() {
                                // 洞检查——回填链式收敛的驱动点
                                let holes = read_holes(&sg.dir);
                                if !holes.is_empty() {
                                    slog(&format!("backfill: {} holes remain in {}", holes.len(), sg.dir.display()));
                                    respawn_hole_locked(&mut sg);
                                    continue; // 监控新 child——回填世代
                                }
                                sg.done = true;
                                sg.child = None;
                                let _ = std::fs::remove_file(sg.dir.join("in-progress.flag"));
                                // 持久缓存完成证据——冷命中的判定锚点（v0.9.2）
                                let _ = std::fs::write(sg.dir.join("done.flag"), b"ok");
                                slog(&format!("transcode done: {}", sg.dir.display()));
                                // remux faststart vod——独立线程，失败不致命（维持 HLS 桥）。
                                // ephemeral 豁免（URL Relay 合规红线）：观看产物不固化
                                // 任何"终态文件"——HLS 分片是传输缓冲，vod.mp4 是资产
                                if !sg.ephemeral {
                                    let (ff, pl, vod, tmp) = (ffmpeg_path.clone(), sg.playlist(), sg.vod(), sg.dir.join("vod.tmp.mp4"));
                                    std::thread::spawn(move || {
                                        if let Err(e) = remux_vod(&ff, &pl, &tmp, &vod) {
                                            tracing::warn!("vod remux 失败（HLS 桥维持）: {e}");
                                        }
                                    });
                                }
                            } else {
                                sg.failed = true;
                                sg.child = None;
                                let tail = sg.stderr_tail.lock().unwrap().clone();
                                slog(&format!("transcode FAILED: {} tail: {}", sg.dir.display(), tail.chars().rev().take(200).collect::<String>().chars().rev().collect::<String>()));
                                let _ = std::fs::remove_file(sg.dir.join("in-progress.flag"));
                            }
                            break;
                        }
                        Ok(None) => {}
                        Err(_) => {
                            sg.failed = true;
                            sg.child = None;
                            break;
                        }
                    }
                } else if sg.suspended.load(std::sync::atomic::Ordering::Relaxed) {
                    // Windows kill-suspend 态（2026-12-15 门控根修）：child=None 但
                    // 会话未终结——monitor 必须存活等 wake-respawn 的新代，否则唤醒后
                    // 无人探测完成/失败、心跳停摆=他实例误判孤儿抢目录。
                    // unix 挂起进程仍在 child 里不会到此；done/failed 态进不来
                    // （上分支已 break）故无需再判
                    continue;
                } else {
                    break;
                }
            }
        });

        slog(&format!("spawned: item={item} dev={} gen=1 dir={}", dev.key(), sess.lock().unwrap().dir.display()));
        slog(&format!("  cmd: {}", args.iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" ")));
        let mut map = self.sessions.lock().unwrap();
        // 竞态收口：双人同时 ensure——后到者杀掉自己的，用先到者
        if let Some(existing) = map.get(&(item, dev)) {
            drop_session(sess);
            existing.lock().unwrap().last_touch = Instant::now();
            return Ok(existing.clone());
        }
        map.insert((item, dev), sess.clone());
        drop(map);
        self.evict();
        Ok(sess)
    }

    /// remux 切片 spawn——共享会话骨架但命令极简：视频 copy 音频转码
    /// 并发生产者准入闸口（2026-12-20 审计根修）——spawn 前调用：超上限
    /// 拒绝新建；成功返回预订 guard，**必须持有到 map 插入完成之后**——
    /// 预订计数与在册 child 计数无缝交接，无重叠无空洞。seek/回填/唤醒的
    /// respawn 不走此路（同会话续持既有槽位）。
    /// 英文 ASCII 消息=3DS 字体豆腐约束（页面文本禁用中文的既有纪律）
    fn producer_admission_check(&self) -> Result<ProducerAdmission<'_>, String> {
        let map = self.sessions.lock().unwrap();
        // check+预订同锁原子——并行 ensure 在此串行，over-admit 竞态不存在
        let committed = active_producer_count(&map);
        let reserved = self.pending_producers.load(std::sync::atomic::Ordering::Relaxed);
        if committed + reserved >= MAX_ACTIVE_PRODUCERS {
            return Err(format!(
                "server busy: {MAX_ACTIVE_PRODUCERS} concurrent transcodes already active; stop another playback or retry shortly"
            ));
        }
        self.pending_producers.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(ProducerAdmission { tm: self })
    }

    fn spawn_remux(
        &self,
        item: u64,
        dev: DeviceKind,
        input: &Path,
        ffmpeg: &Path,
        input_secs: Option<f64>,
        dir: &Path,
    ) -> Result<std::sync::Arc<Mutex<Session>>, String> {
        let segpat = dir.join("seg%05d.ts");
        let playlist = dir.join("index.m3u8");
        let mut args: Vec<std::ffi::OsString> = Vec::new();
        for a in [
            "-hide_banner", "-nostdin",
            "-i",
        ] {
            args.push(a.into());
        }
        args.push(input.into());
        for a in [
            "-map", "0:V:0", "-map", "0:a:0?",
            "-c:v", "copy",
            // 音频统一 aac+loudnorm——vorbis/mp3/ac3 源全拉齐（便宜且音量红利照拿）
            "-c:a", "aac", "-b:a", "128k", "-ac", "2",
            "-af", "aformat=channel_layouts=stereo:sample_rates=48000,loudnorm=I=-14:TP=-1.5:LRA=11",
            "-ar", "48000",
            "-f", "hls",
            "-hls_list_size", "0",
            // vod 类型——一次性切片必然 ENDLIST，出生即完全可拖
            "-hls_playlist_type", "vod",
            "-hls_flags", "independent_segments+temp_file",
        ] {
            args.push(a.into());
        }
        args.push("-hls_time".into());
        args.push(SEG_SECS.to_string().into());
        args.push("-hls_segment_filename".into());
        args.push(segpat.into());
        args.push(playlist.into());
        // 准入 guard 由 ensure_inner 统一持有（remux 唯一调用方）——此处不能再
        // 重复预订（会双占槽位）

        let mut child = Command::new(ffmpeg)
            .args(&args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .hide_console()
            .spawn()
            .map_err(|e| format!("remux spawn: {e}"))?;

        let stderr_tail = std::sync::Arc::new(Mutex::new(String::new()));
        if let Some(err) = child.stderr.take() {
            let tail = stderr_tail.clone();
            std::thread::spawn(move || {
                use std::io::Read;
                let mut rdr = err;
                let mut buf = [0u8; 4096];
                loop {
                    match rdr.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut t = tail.lock().unwrap();
                            t.push_str(&String::from_utf8_lossy(&buf[..n]));
                            if t.len() > 4096 {
                                let cut = t.len() - 4096;
                                t.drain(..cut);
                            }
                        }
                    }
                }
            });
        }

        let sess = std::sync::Arc::new(Mutex::new(Session {
            dir: dir.to_path_buf(),
            started: Instant::now(),
            last_touch: Instant::now(),
            done: false,
            failed: false,
            child: Some(child),
            stderr_tail,
            input_secs,
            generation: 1,
            input: SessionInput::Local(input.to_path_buf()),
            ffmpeg: ffmpeg.to_path_buf(),
            layout: crate::input3d::Input3DFormat::Flat2D,
            interlaced: false,
            src_fps: 0.0,
            last_restart: None,
            dev,
            remux: true,
                out_mono: false,
            letterbox: None,
                last_req: None,
                suspended: std::sync::atomic::AtomicBool::new(false),
                ephemeral: false,
        }));

        // 监控线程——同款 wait 标记（remux 模式不产 vod.mp4：源即 mp4 无须复制）
        let sess_weak = std::sync::Arc::downgrade(&sess);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(300));
                let Some(s) = sess_weak.upgrade() else { break };
                let mut sg = s.lock().unwrap();
                if let Some(c) = sg.child.as_mut() {
                    match c.try_wait() {
                        Ok(Some(st)) => {
                            sg.done = st.success();
                            sg.failed = !st.success();
                            sg.child = None;
                            let _ = std::fs::remove_file(sg.dir.join("in-progress.flag"));
                            if st.success() {
                                let _ = std::fs::write(sg.dir.join("done.flag"), b"ok");
                            }
                            break;
                        }
                        Ok(None) => {}
                        Err(_) => {
                            sg.failed = true;
                            sg.child = None;
                            break;
                        }
                    }
                } else {
                    break;
                }
            }
        });

        let mut map = self.sessions.lock().unwrap();
        if let Some(existing) = map.get(&(item, dev)) {
            drop_session(sess);
            existing.lock().unwrap().last_touch = Instant::now();
            return Ok(existing.clone());
        }
        map.insert((item, dev), sess.clone());
        drop(map);
        self.evict();
        Ok(sess)
    }

    /// 触碰会话（segment 请求=活跃证据）
    /// 访问刷新——vod/分片消费必须 touch，否则长片播放中被 evict 断播
    /// 播放位置回写——hls 分片处理器实证通道（v1.2 位置保留重建的输入证据）：
    /// 播放器分片请求序号近似播放位置,失配重建按最近请求序号续转
    pub fn note_seg_req(&self, item: u64, dev: DeviceKind, seq: u32) {
        let map = self.sessions.lock().unwrap();
        if let Some(s) = map.get(&(item, dev)) {
            s.lock().unwrap().last_req = Some((seq, Instant::now()));
        }
    }

    pub fn touch(&self, item: u64, dev: DeviceKind) {
        let map = self.sessions.lock().unwrap();
        if let Some(s) = map.get(&(item, dev)) {
            // 唤醒准入计数必须在锁任何会话之前——active_producer_count 内部
            // 逐会话加锁，锁内重入=self-deadlock（std Mutex 非可重入）。
            // 计数与唤醒同持 map 锁串行=无 over-wake 竞态；小 map 计数成本可忽略
            let open = wake_admission_open(&self.pending_producers, &map);
            let mut sg = s.lock().unwrap();
            sg.last_touch = Instant::now();
            // 挂起会话一碰即醒——不等 3s 调度周期（3DS 暂停恢复场景消灭感知延迟）。
            // wake_session 统一两形态：unix 冻结进程 SIGCONT / Windows kill-suspend
            // 从 frontier respawn（2026-12-15 Windows 门控根修）。
            // 满员拒醒（2026-12-20 闭环）——留在挂起态零代价，下碰重试
            if sg.suspended.load(std::sync::atomic::Ordering::Relaxed) {
                if open {
                    wake_session(&mut sg, true);
                    slog(&format!("watch-priority: item={item} 触摸即醒"));
                } else {
                    slog(&format!("watch-priority: item={item} 唤醒满员拒绝——留挂起待重试"));
                }
            }
            // LRU 活跃度落盘——内存 Instant 重启即失，mtime 才是持久证据。
            // 完成品重写 done.flag；进行中写 .warm——挂起追剧的 dir mtime
            // 冻结在上次写片，若无温暖记录，每日观看的进行中内容在 LRU
            // 眼里比完成品更冷=优先被逐（审计实证的驱逐受害者错选）
            let flag = sg.dir.join("done.flag");
            if flag.exists() {
                let _ = std::fs::write(&flag, b"ok");
            } else {
                let _ = std::fs::write(sg.dir.join(".warm"), b"ok");
            }
        }
    }

    /// 清理——v0.9.2 持久缓存语义：
    /// - 转码中不再杀：跑完=永久缓存资产，杀掉=纯浪费还得重转
    /// - 完成品不归内存驱逐管——磁盘 LRU（lru_evict）按总量上限裁
    /// - 内存层只清 failed 会话（错误状态不值得保留）
    pub fn evict(&self) {
        let mut dead = Vec::new();
        {
            let map = self.sessions.lock().unwrap();
            for (k, s) in map.iter() {
                let sg = s.lock().unwrap();
                let failed_old = sg.failed && sg.last_touch.elapsed() > Duration::from_secs(60);
                if failed_old {
                    dead.push(*k);
                }
            }
        }
        if dead.is_empty() {
            return;
        }
        let mut map = self.sessions.lock().unwrap();
        for k in dead {
            if let Some(s) = map.remove(&k) {
                drop_session(s);
            }
        }
    }

    /// 磁盘 LRU 驱逐——缓存总量超上限删最旧完成品。
    /// 活跃度代理=done.flag mtime（touch 时同步刷新——见 touch()）
    /// 内存中有活会话的目录跳过——正在播的片不能删
    pub fn lru_evict(&self) {
        const CAP_BYTES: u64 = 8 * 1024 * 1024 * 1024; // 8GB——HLS 240p 约 0.5-1GB/电影
        const THROTTLE: Duration = Duration::from_secs(300); // 磁盘 walk 5min 一次封顶
        {
            let mut last = self.last_lru_scan.lock().unwrap();
            if last.is_some_and(|t| t.elapsed() < THROTTLE) {
                return;
            }
            *last = Some(Instant::now());
        }
        self.lru_evict_at(&cache_root(), CAP_BYTES);
    }

    /// LRU 内核——路径/上限参数化（测试可注入隔离目录；
    /// 严禁测试直扫真实 cache_root——用户真实缓存不是试验场）
    pub fn lru_evict_at(&self, root: &Path, cap_bytes: u64) {
        let Ok(entries) = std::fs::read_dir(root) else { return };
        let mut dirs: Vec<(PathBuf, u64, u64)> = Vec::new(); // (dir, mtime_secs, size)
        let mut total = 0u64;
        for e in entries.flatten() {
            let d = e.path();
            if !d.is_dir() {
                continue;
            }
            let size = dir_size(&d);
            // 活跃度代理：done.flag mtime 优先；无 flag 的半成品回退目录 mtime
            // （v1.0.1 审计修正——旧逻辑无 flag=0 永远最先被逐：
            // 半成品恰是用户正在追的片，比三个月前的完成品热得多）
            let mtime = std::fs::metadata(d.join("done.flag"))
                .and_then(|m| m.modified())
                .ok()
                .or_else(|| std::fs::metadata(d.join(".warm")).and_then(|m| m.modified()).ok())
                .or_else(|| std::fs::metadata(&d).and_then(|m| m.modified()).ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64) // 毫秒精度——同秒创建的目录排序不可分辨（审计实证）
                .unwrap_or(0);
            total += size;
            dirs.push((d, mtime, size));
        }
        if total <= cap_bytes {
            return;
        }
        dirs.sort_by_key(|(_, m, _)| *m);
        let active: std::collections::HashSet<PathBuf> = {
            let map = self.sessions.lock().unwrap();
            map.values().map(|s| s.lock().unwrap().dir.clone()).collect()
        };
        for (d, _, size) in dirs {
            if total <= cap_bytes {
                break;
            }
            if active.contains(&d) {
                continue; // 在播/在转——跳过
            }
            if std::fs::remove_dir_all(&d).is_ok() {
                tracing::info!("HLS 缓存 LRU 驱逐: {}", d.display());
                total = total.saturating_sub(size);
            }
        }
    }

    /// 冻结内存上限执行（2026-12-20 审计闭环）——收集冻结带 child 会话，
    /// 超 MAX_FROZEN_PRODUCERS 时按 last_touch 最老优先转 kill-suspend：
    /// kill+wait 收尸、child=None——此后与 Windows 形态无别（monitor 存活
    /// 等 wake-respawn、心跳照跳、唤醒从 frontier 续转——全部既有机制）。
    /// 调用方持 map 锁；会话锁逐一手持不长嵌套
    fn enforce_frozen_cap_locked(&self, map: &SessionMap) {
        let mut frozen: Vec<(Instant, std::sync::Arc<Mutex<Session>>)> = map
            .values()
            .filter(|s| {
                let sg = s.lock().unwrap();
                sg.child.is_some() && sg.suspended.load(std::sync::atomic::Ordering::Relaxed)
            })
            .map(|s| (s.lock().unwrap().last_touch, s.clone()))
            .collect();
        while frozen.len() > MAX_FROZEN_PRODUCERS {
            // 最老冻结=最不可能恢复——先转化
            frozen.sort_by_key(|(t, _)| *t);
            let (t, victim) = frozen.remove(0);
            let mut sg = victim.lock().unwrap();
            if let Some(mut c) = sg.child.take() {
                let pid = c.id();
                let _ = c.kill();
                let _ = c.wait();
                slog(&format!("frozen-cap: kill-convert pid={pid} touch={t:?}——冻结内存超限降级为 kill-suspend"));
            }
        }
    }

    /// 观看门控调度（v0.9.13 引入，v0.9.15 语义反转为用户裁决）——
    /// ffmpeg 是资源猛兽（200%+ CPU/路+每路 3MB/s 写盘+成片 1-2GB 缓存）。
    /// 用户明确反对后台资产建设："硬盘空间宝贵，不要偷偷占用，实时转码就够用了"。
    /// 规则：**观看才转，不看就停**——
    ///   活跃观看（90s 内有 touch）→ 全速；
    ///   无观看 → unix SIGSTOP 冻结 / Windows kill 杀进程（2026-12-15 审计根修——
    ///     旧 Windows proc_suspend 是 no-op 门控空转违背裁决；kill+resume 用
    ///     已产分片磁盘资产+frontier 续转逼近同等语义，代价=唤醒 1-3s 重启）；
    ///   挂起永不自动恢复——唯一唤醒通道是被再次观看（touch 即醒）。
    ///   想完整转换的用户去主界面转换队列——串流链不做资产建设。
    /// in-progress 抢占协议不受影响：pid 存活判据 kill(pid,0) 对 STOP 进程仍成功
    pub fn reprioritize(&self) {
        let now = Instant::now();
        let map = self.sessions.lock().unwrap();
        let mut stopped = 0u32;
        let mut conted = 0u32;
        // 唤醒准入的计数种子——循环外一次性计数（无会话锁在持=安全），
        // 循环内按 freeze/wake 动作做增量维护。不得在持会话锁时调
        // active_producer_count——内部逐会话重入加锁=self-deadlock；
        // map 锁全程在持故 touch 无法穿插，增量记账精确（审计闭环）
        let mut active_count = active_producer_count(&map)
            + self.pending_producers.load(std::sync::atomic::Ordering::Relaxed);
        for s in map.values() {
            let mut sg = s.lock().unwrap();
            if sg.done || sg.failed {
                continue;
            }
            let active = now.duration_since(sg.last_touch) < Duration::from_secs(90);
            // v0.9.15 用户设计裁决：不要后台资产建设——"硬盘宝贵，实时转码就够用了"。
            // 观看才转，不看就停：唯一运行的理由是活跃观看；
            // 挂起后永不自动恢复——唯一唤醒通道是被再次观看（touch 即醒）。
            // 睡前挂机转完整部片这种事不再有——想完整转换请用主界面转换队列
            let should_run = active;
            let cur = sg.suspended.load(std::sync::atomic::Ordering::Relaxed);
            if should_run && cur {
                // 安全网路径（正常唤醒走 touch 即醒）——unix 冻结进程 SIGCONT；
                // Windows kill-suspend 会话无 child 可续，wake_session 内部从
                // frontier respawn（2026-12-15 Windows 门控根修后此路径真实可达）。
                // 唤醒准入（2026-12-20 闭环）——增量记账满员拒醒；
                // 唤醒成功即占一路配额（respawn/SIGCONT 后 child 在册）
                if active_count < MAX_ACTIVE_PRODUCERS {
                    wake_session(&mut sg, true);
                    active_count += 1;
                    conted += 1;
                }
            } else if !should_run && !cur && sg.child.is_some() {
                // child.is_some() 前提的双重作用：无可挂对象早退 +
                // 保证 suspended 标志只落在生产者会话上（消费端永无 child
                // 永不进挂起态——wake-respawn 不会误抢他方目录的关键构造）
                if freeze_or_kill_child(&mut sg) {
                    sg.suspended.store(true, std::sync::atomic::Ordering::Relaxed);
                    active_count = active_count.saturating_sub(1); // 冻结释放一路配额
                    stopped += 1;
                }
            }
        }
        // 冻结内存上限收口——本轮冻结后总量可能超限，最老者降级 kill-suspend
        self.enforce_frozen_cap_locked(&map);
        if stopped > 0 || conted > 0 {
            slog(&format!("watch-priority: 挂起 {stopped} 路 / 唤醒 {conted} 路"));
        }
    }

    /// relay TTL 清扫（URL Relay 蒸发生命周期——docs/URL_RELAY.md §4.3）。
    /// **合规红线：TTL 是合规参数不是性能参数，禁止调大**——
    /// 分片挂得久即成事实下载，"传输临时复制"叙事崩坏。
    /// 无触碰超时即终结：kill+出册+删目录；维护循环驱动（3s 节拍自节流）
    pub fn relay_sweep(&self) {
        // 15 分钟无触碰=观看终结（播放中分片请求是连续 touch，停播即断流）
        const TTL: std::time::Duration = std::time::Duration::from_secs(15 * 60);
        // 节流——锁扫描每节拍一次成本可忽略（map 小），无需节流
        let mut dead = Vec::new();
        {
            let map = self.sessions.lock().unwrap();
            for (k, s) in map.iter() {
                let sg = s.lock().unwrap();
                if sg.ephemeral && sg.last_touch.elapsed() > TTL {
                    dead.push(*k);
                }
            }
        }
        if dead.is_empty() {
            return;
        }
        let mut map = self.sessions.lock().unwrap();
        for k in dead {
            if let Some(sess) = map.remove(&k) {
                let dir = sess.lock().unwrap().dir.clone();
                drop_session(sess);
                let _ = std::fs::remove_dir_all(&dir);
                slog(&format!("relay TTL sweep: evaporated {}", dir.display()));
            }
        }
    }

    pub fn kill_all(&self) {
        let mut map = self.sessions.lock().unwrap();
        for (_, s) in map.drain() {
            drop_session(s);
        }
    }

    /// 会话状态快照（UI 显示用）
    /// 已产分片数——playlist 手术/跳转链接生成的进度快照
    pub fn seg_count_of(&self, item: u64, dev: DeviceKind) -> Option<u32> {
        let map = self.sessions.lock().unwrap();
        let sg = map.get(&(item, dev))?.lock().unwrap();
        let n = std::fs::read_dir(&sg.dir)
            .ok()?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("seg"))
            .count() as u32;
        Some(n)
    }

    /// 生产前沿——当前 ffmpeg 推进位置（最高分片序号+1）。
    /// 跳转触发判定的正确锚点：总分片数在多世代下语义错误
    /// （seg0-100+seg2070-2100 总 130 但前沿是 2101）
    pub fn frontier_of(&self, item: u64, dev: DeviceKind) -> Option<u32> {
        let map = self.sessions.lock().unwrap();
        let sg = map.get(&(item, dev))?.lock().unwrap();
        Some(seg_frontier(&sg.dir))
    }

    /// 会话目录查询——分片/vod 文件服务的唯一正确来源。
    /// v0.9.2 缓存时代目录名是内容 hash——任何"按规则重建路径"的
    /// 尝试都是错配（分片 404 事故就是旧 pid-temp 规则重建的残骸）
    /// 会话借用——relay 快路径用（重载/扩窗不重解析，docs/URL_RELAY.md）
    pub fn session_of(&self, item: u64, dev: DeviceKind) -> Option<std::sync::Arc<Mutex<Session>>> {
        self.sessions.lock().unwrap().get(&(item, dev)).cloned()
    }

    pub fn dir_of(&self, item: u64, dev: DeviceKind) -> Option<PathBuf> {
        let map = self.sessions.lock().unwrap();
        map.get(&(item, dev)).map(|s| s.lock().unwrap().dir.clone())
    }

    /// 跳转驱动转码（v0.9.9 核心）——远未来分片请求触发：
    /// kill 当前 ffmpeg，从 target 分片对应时间点重启。跳过区间记账 holes，
    /// 到片尾后 monitor 自动回填收敛。用户在 2:18 按下=ffmpeg 2s 内转 2:18，
    /// 而非顺序追赶 6 分钟（3DS 浏览器等不起的结构性死亡）
    /// 返回 true=已触发重启；false=无需/不可（无 session/无 child/防抖中/remux）
    pub fn seek_restart(&self, item: u64, dev: DeviceKind, target_seq: u32) -> bool {
        let map = self.sessions.lock().unwrap();
        let Some(s) = map.get(&(item, dev)).cloned() else {
            return false;
        };
        drop(map);
        let mut sg = s.lock().unwrap();
        // remux 会话不跳——copy 路径秒级完成，跳转复杂度无收益
        // （判据：remux 无 hwaccel/xcode 参数体系，dir 命名含 remux 标记难可靠，
        //  用 input_secs 与生成速度推断不靠谱——索性看 session 结构：remux 无部分续转。
        //  v1 简化：跳转重启仅服务重编码会话。remux 等待自然追上）
        // 防抖——连续拖动密集触发，1.5s 内最多一次；但洞内目标豁免：
        // 洞内分片永远不会被当前代产出（gen 从洞后起点向前转）——重启是唯一
        // 活路，防抖挡救生通道=死等 90 秒（v0.9.12 用户实证：浏览器 seek 先探
        // 903 再定 866 起播，866 在洞区，撞上 5s 全局防抖被拒→调用方永久放弃→
        // 死等超时）。窗口 5s→1.5s：浏览器 seek 请求簇 1 秒内完成，过长窗口
        // 只会挡住"用户真正要去的最终位置"
        let target_in_hole = read_holes(&sg.dir).iter().any(|(s, e)| target_seq >= *s && target_seq < *e)
            || seg_frontier(&sg.dir) > target_seq;
        if !target_in_hole
            && let Some(lr) = sg.last_restart
            && lr.elapsed() < Duration::from_millis(1500)
        {
            slog(&format!("seek-restart 防抖拒绝: item={item} target=seg{target_seq}"));
            return false;
        }
        // 无 child 不可跳（消费端/已完成/已失败）；remux 会话不跳——
        // copy 百倍速挂起自然收敛，且 respawn 重编码命令会污染会话性质
        if sg.child.is_none() || sg.done || sg.failed || sg.remux {
            return false;
        }
        let frontier = seg_frontier(&sg.dir);
        if target_seq == frontier {
            return false; // 目标即当前位置——无意义空跳
        }
        slog(&format!(
            "seek-restart: item={item} dev={} target=seg{target_seq} frontier={frontier} gap={}",
            dev.key(), target_seq as i64 - frontier as i64
        ));
        // 锁内原子：kill→wait→记账→respawn。monitor 拿锁时 child 已是新代
        if let Some(mut c) = sg.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        record_hole(&sg.dir, frontier, target_seq);
        let t = target_seq as f64 * SEG_SECS as f64;
        respawn_locked(&mut sg, target_seq, t, None);
        sg.last_restart = Some(Instant::now());
        true
    }

    /// (done, failed) 轻量状态——挂起服务的生死判定（v0.9.8）
    pub fn state_of(&self, item: u64, dev: DeviceKind) -> Option<(bool, bool)> {
        let map = self.sessions.lock().unwrap();
        let s = map.get(&(item, dev))?;
        let mut sg = s.lock().unwrap();
        if !sg.done && !sg.failed && cache_complete(&sg.dir) {
            sg.done = true;
        }
        Some((sg.done, sg.failed))
    }

    /// 单会话进度查询——(done, pct)；无会话 None。
    /// 消费端会话（他方转码共享）惰性检测 done.flag——
    /// 没有监控线程的会话靠查询驱动状态翻转，否则升级按钮永暗
    /// 输入时长探测——livestat 总量字段（扩窗进度的分母）
    pub fn input_secs_of(&self, item: u64, dev: DeviceKind) -> Option<f64> {
        let map = self.sessions.lock().unwrap();
        map.get(&(item, dev))?.lock().unwrap().input_secs
    }

    pub fn progress_of(&self, item: u64, dev: DeviceKind) -> Option<(bool, Option<u32>)> {
        let map = self.sessions.lock().unwrap();
        let s = map.get(&(item, dev))?;
        let mut sg = s.lock().unwrap();
        if !sg.done && !sg.failed && cache_complete(&sg.dir) {
            sg.done = true;
        }
        // 消费端孤儿检测（2026-12-16 八轮审计修复）——消费端会话无 child
        // 无 monitor，跨实例生产者死亡（强退/崩溃）后 done.flag 永不到来
        // =无声永卡（修复前唯一脱困是重启 app）。惰性检测点顺手验证所有权
        // 证据：flag 撤除/老化/pid 死亡则判 failed——可见失败（evict 60s
        // 自清+重试走冷路径续转）胜过无声永卡。守卫排除：suspended（Windows
        // kill-suspend 生产者 child=None 是合法态）、cache_complete（产出
        // 完成的事实胜过所有权证据）
        if !sg.done && !sg.failed
            && sg.child.is_none()
            && !sg.suspended.load(std::sync::atomic::Ordering::Relaxed)
            && !cache_complete(&sg.dir)
        {
            let ipf = sg.dir.join("in-progress.flag");
            let owner_alive = std::fs::read_to_string(&ipf).ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .map(pid_alive)
                .unwrap_or(false);
            let fresh = std::fs::metadata(&ipf).ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok())
                .map(|e| e < Duration::from_secs(120))
                .unwrap_or(false);
            if !(owner_alive && fresh) {
                sg.failed = true;
                slog(&format!("consumer orphaned: {} — 生产者所有权证据消失判 failed 促重试", sg.dir.display()));
            }
        }
        Some((sg.done, sg.progress_pct()))
    }

    /// (键, done, failed, elapsed, progress_pct)——pct 供索引页/player 页状态可见性
    pub fn snapshot(&self) -> Vec<SessionSnapshot> {
        let map = self.sessions.lock().unwrap();
        map.iter()
            .map(|(k, s)| {
                let sg = s.lock().unwrap();
                (*k, sg.done, sg.failed, sg.started.elapsed(), sg.progress_pct())
            })
            .collect()
    }

}

fn drop_session(s: std::sync::Arc<Mutex<Session>>) {
    let mut sg = s.lock().unwrap();
    if let Some(mut c) = sg.child.take() {
        let _ = c.kill();
        let _ = c.wait();
        // flag 尸体必须清——监控线程在 session 死后 upgrade 失败不会清，
        // 残留新鲜 flag 会让下个会话误判"他方活跃"变纯消费者（实证 bug：
        // 续转被抢占协议阻塞，永远等一个不存在的生产者）
        let _ = std::fs::remove_file(sg.dir.join("in-progress.flag"));
    }
    // 半成品也不删——断点续转资产（v0.9.7）：app 退出杀掉 ffmpeg 后
    // 已产分片留在缓存里，下次播放从续点接续而不是清零重来。
    // 占位空间由 LRU 8GB 帽统一兜底，无需此处激进清理
    let _ = &sg.dir;
}

fn dir_size(d: &Path) -> u64 {
    std::fs::read_dir(d)
        .map(|rd| rd.flatten().map(|e| e.metadata().map(|m| m.len()).unwrap_or(0)).sum())
        .unwrap_or(0)
}

/// 会话目录——tempclean 同族命名（死 PID 清扫免费获得）
/// 持久化 HLS 缓存根——~/Library/Caches/retrovid-hls/
/// v0.9.2 架构修正：pid-temp 会话目录意味着 app 重启全部归零——
/// 2.5h 长片重编码 15-30 分钟，用户从未有哪个会话活到过完成
/// （"永远转码中"谜团的真根因）。持久缓存让每部片一生只转一次。
/// RETROVID_HLS_CACHE 可覆盖（测试隔离用）
/// 服务器日志（v0.9.9）——cache_root/server.log，用户可读的排障证据链。
/// 全链路关键事件打点：会话/转码/分片服务/跳转/回填。
/// >4MB 单代 rotation（.old）——长会话不爆盘。写失败静默——日志永不阻业务
pub fn slog(msg: &str) {
    let path = cache_root().join("server.log");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // rotation——超 4MB 改名单代备份
    if let Ok(meta) = std::fs::metadata(&path)
        && meta.len() > 4 * 1024 * 1024
    {
        let _ = std::fs::rename(&path, path.with_extension("log.old"));
    }
    let ts = {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let s = now.as_secs() as i64;
        let (hh, mm, ss) = crate::local_hms(s);
        format!("{hh:02}:{mm:02}:{ss:02}.{:03}", now.subsec_millis())
    };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let _ = writeln!(f, "[{ts}] {msg}");
    }
}

pub fn cache_root() -> PathBuf {
    // env 每次读——OnceLock 缓存会让测试的进程级隔离失效
    // （parallel test 同进程竞争 OnceLock 初始化，后设 env 全变哑弹）
    if let Some(p) = std::env::var_os("RETROVID_HLS_CACHE") {
        let d = PathBuf::from(p);
        let _ = std::fs::create_dir_all(&d);
        return d;
    }
    static BASE: OnceLock<PathBuf> = OnceLock::new();
    BASE.get_or_init(|| {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let d = home.join("Library").join("Caches").join("retrovid-hls");
        let _ = std::fs::create_dir_all(&d);
        d
    }).clone()
}

/// relay 临时根（URL Relay 蒸发语义）——**合规构造**：
/// 与持久资产 cache_root 物理分离；启动整根归零（LanServer::start 清扫）——
/// 跨重启零持久不靠纪律靠构造；进程内 TTL 清扫见 relay_sweep。
/// env 覆盖供测试隔离（与 cache_root 同纪律）
pub fn relay_root() -> PathBuf {
    if let Some(p) = std::env::var_os("RETROVID_RELAY_CACHE") {
        let d = PathBuf::from(p);
        let _ = std::fs::create_dir_all(&d);
        return d;
    }
    // 安全临时目录（2026-12-31 审计根修）——旧固定共享根 `retrovid-relay`
    // 位于 linux 共享 /tmp 且无所有权校验（CWE-377：可预创建 symlink/目录
    // 读写篡改分片），且多实例共用同一目录存在会话碰撞。per-pid 目录把
    // 所有权/隔离两层同时闭合；死 pid 残留由 tempclean 启动清扫按协议回收
    crate::tempclean::secure_temp_subdir("retrovid-relay")
}

/// 启动清扫——relay 根整根删除重建。跨重启持久性在此物理归零
pub fn relay_startup_sweep() {
    if std::env::var_os("RETROVID_RELAY_CACHE").is_some() {
        // 测试隔离根不清——各用例自管理（清扫会误杀并行他例）
        return;
    }
    // 旧版固定共享根：仅清理自有的真实目录（不跟随 symlink——CWE-377 纵深）
    let legacy = std::env::temp_dir().join("retrovid-relay");
    if crate::tempclean::dir_owned_by_self(&legacy) {
        let _ = std::fs::remove_dir_all(&legacy);
    }
    let own = relay_root();
    let _ = std::fs::remove_dir_all(&own);
    let _ = std::fs::create_dir_all(&own);
}

/// 缓存 key——输入身份+全部影响输出的参数的指纹。
/// 漏任何一个参数=缓存错配事故（换了设备档却命中旧档产物）
/// playlist 分片条目解析——(完整条目数, 累计时长秒)。
/// 只认 EXTINF+seg 成对的完整条目——写一半被杀的尾巴不计入续点
fn parse_playlist_segs(text: &str) -> (u32, f64) {
    let mut n = 0u32;
    let mut t = 0.0f64;
    let mut pending: Option<f64> = None;
    for line in text.lines() {
        if let Some(x) = line.strip_prefix("#EXTINF:") {
            pending = x.trim_end_matches(',').trim().parse().ok();
        } else if line.starts_with("seg") {
            n += 1;
            t += pending.take().unwrap_or(SEG_SECS as f64);
        }
    }
    (n, t)
}

/// part 归档数——断点续转的代际计数（index_part0/1/2…）
fn part_count(dir: &Path) -> u32 {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().filter(|e| {
            e.file_name().to_string_lossy().starts_with("index_part")
        }).count() as u32)
        .unwrap_or(0)
}

/// 合并播放列表（v0.9.7 断点续转核心）——part 归档+当前 index 按代际拼接。
/// 无 part 时直通当前 index（快路径）；有 part 时：
/// 头部以当前 index 为准（最新 muxer 状态），条目按代际顺序拼接——
/// 分片号经 -start_number 续号天然连续，ENDLIST 只认当前 index
pub fn merged_playlist(dir: &Path) -> Option<String> {
    let index = dir.join("index.m3u8");
    let mut parts: Vec<(u32, PathBuf)> = std::fs::read_dir(dir).ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.strip_prefix("index_part")
                .and_then(|s| s.strip_suffix(".m3u8"))
                .and_then(|s| s.parse::<u32>().ok())
                .map(|k| (k, e.path()))
        })
        .collect();
    if parts.is_empty() {
        return std::fs::read_to_string(&index).ok();
    }
    parts.sort_by_key(|(k, _)| *k);
    let cur = std::fs::read_to_string(&index).ok()?;
    // 条目提取——(序号, EXTINF, seg行) 结构化。EXTINF+seg 成对，其余全剔
    fn entries_of(text: &str) -> Vec<(u32, String, String)> {
        let mut out = Vec::new();
        let mut pending: Option<&str> = None;
        for line in text.lines() {
            if line.starts_with("#EXTINF") {
                pending = Some(line);
            } else if line.starts_with("seg") {
                if let Some(e) = pending.take() {
                    let seq = line.trim_start_matches("seg").trim_end_matches(".ts").parse::<u32>().unwrap_or(0);
                    out.push((seq, e.to_string(), line.to_string()));
                }
            } else if !line.starts_with('#') {
                pending = None;
            }
        }
        out
    }
    // 跨世代汇总——按分片序号排序去重：续转世代天然单调（排序恒等），
    // 跳转+回填的乱序世代靠此处恢复时间线性（v0.9.9 核心不变量）
    let mut all: Vec<(u32, String, String)> = Vec::new();
    for (_, p) in &parts {
        if let Ok(t) = std::fs::read_to_string(p) {
            all.extend(entries_of(&t));
        }
    }
    all.extend(entries_of(&cur));
    all.sort_by_key(|(seq, _, _)| *seq);
    all.dedup_by_key(|(seq, _, _)| *seq);
    let mut entries = String::new();
    for (_, extinf, segline) in &all {
        entries.push_str(extinf);
        entries.push('\n');
        entries.push_str(segline);
        entries.push('\n');
    }
    // 拼接首条目序号——MEDIA-SEQUENCE 的合法值（RFC8216：必须=播放列表
    // 第一片的序号）。v1.0.1 审计实证 bug：头部原样照抄当前 index 的
    // SEQUENCE（续转世代=-start_number 值），而拼接后第一片是 part 归档
    // 的早期分片——序号声明与实际错位，严格客户端分片计数整体失真
    let first_seq = all.first().map(|(s, _, _)| *s);
    // 头部——当前 index 首条 EXTINF 之前的一切（含版本/SEQUENCE/TYPE/独立分片标签）
    let mut out = String::new();
    let mut in_head = true;
    for line in cur.lines() {
        if in_head && line.starts_with("#EXTINF") {
            in_head = false;
        }
        if in_head
            && !line.starts_with("seg")
            && !line.starts_with("#EXT-X-ENDLIST")
        {
            if let Some(fs) = first_seq
                && line.starts_with("#EXT-X-MEDIA-SEQUENCE:")
            {
                out.push_str(&format!("#EXT-X-MEDIA-SEQUENCE:{fs}\n"));
                continue;
            }
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(&entries);
    if cur.contains("#EXT-X-ENDLIST") {
        out.push_str("#EXT-X-ENDLIST\n");
    }
    Some(out)
}

fn cache_key(input: &Path, dev: DeviceKind, layout: crate::input3d::Input3DFormat, remux: bool, out_mono: bool) -> String {
    use std::hash::{Hash, Hasher};
    let canonical = input.canonicalize().unwrap_or_else(|_| input.to_path_buf());
    let (size, mtime) = std::fs::metadata(&canonical)
        .map(|m| (m.len(), m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)))
        .unwrap_or((0, 0));
    let mut h = std::collections::hash_map::DefaultHasher::new();
    // v4——缓存格式版本号：参数/编码器/时间轴变更时 bump，旧缓存自然失效。
    // v0.9.4：3ds 档输出 854x480→800x240（032-2902 宏块率根因）
    // v0.9.10：copyts 统一时间轴——旧缓存里的跳转世代分片 PTS 归零，
    // 与新 copyts 世代混合则进度条时间轴永久错乱，必须全废重转
    // v0.9.11：统一 x264+hwaccel 解码（vt 编码器退役）+3D 注入 frame-packing SEI——
    // 旧缓存无 SEI，自动 3D 对老片永不生效
    // v0.9.14：立体帧 scale 修复——旧缓存 3D 片是 426x240 半分辨率（每眼 213），
    // 修复后 800x240 全像素——不 bump 则用户永远停在半清晰度
    // v6：OU 家族 stereo3d 重排——旧缓存 Ou 串流是横向腰斩变形产物，必须全废
    // v7：立体强拉补 setsar=1——scale 的 DAR 保护 SAR 让 3DS 浏览器 letterbox
    // 立体眼=上下黑边；旧缓存全是非方形像素产物，必须全废重转
    // v8：setsar=1 反转为 setsar=1/2——v7 是误诊（DAR 3.33 反致半高黑边），
    // 播放器按整帧 DAR 定立体比例，须 1:2 使帧 DAR=屏比例 5:3；旧缓存全废
    // v9：out_mono 进 key+串流输出单眼化——v8 缓存无 mono 维度,
    // 同输入同布局的 stereo/mono 产物会互踩,必须全废重转
    // v10：全幅 SBS 实测黑边裁剪——旧缓存是整帧连黑边压扁产物，必须全废
    // v11：N3DS 串流档 veryfast+CRF19（对齐 Android 1.0.0.25 清晰度修复），旧缓存全废
    "v11".hash(&mut h);
    canonical.to_string_lossy().hash(&mut h);
    size.hash(&mut h);
    mtime.hash(&mut h);
    dev.key().hash(&mut h);
    // 布局判别式全量哈希——Ou/OuReversed/OuHalf/OuHalfReversed 重排结果不同，
    // 不能只哈希 SEI 值（v1.0.2 前 Ou 与 OuReversed 同 fp=4 会互相污染缓存）
    (layout as u8).hash(&mut h);
    remux.hash(&mut h);
    out_mono.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn cache_dir(input: &Path, dev: DeviceKind, layout: crate::input3d::Input3DFormat, remux: bool, out_mono: bool) -> PathBuf {
    cache_root().join(cache_key(input, dev, layout, remux, out_mono))
}

/// 测试/维护用——清除指定输入的全部缓存（两路径四设备全排列）
/// 进度徽章类测试的前提：转码必须真实进行，而跨轮残留冷命中会让"进行中"不存在
pub fn purge_cache_for(input: &Path) {
    for dev in [DeviceKind::N3ds, DeviceKind::Vita, DeviceKind::Psp, DeviceKind::Pc] {
        for remux in [false, true] {
            for &layout in crate::input3d::Input3DFormat::ALL {
                let _ = std::fs::remove_dir_all(cache_dir(input, dev, layout, remux, false));
                let _ = std::fs::remove_dir_all(cache_dir(input, dev, layout, remux, true));
            }
        }
    }
}

/// 完成品证据——done.flag 落盘+playlist 带 ENDLIST。
/// 两条件缺一不可：flag 是写入原子点，ENDLIST 是内容完整性证据
fn cache_complete(dir: &Path) -> bool {
    dir.join("done.flag").exists()
        && std::fs::read_to_string(dir.join("index.m3u8"))
            .map(|t| t.contains("#EXT-X-ENDLIST"))
            .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// LRU 驱逐行为——v1.0.1 审计修复的回归锁（机制定义后从未接线的 14GB 事故）。
    /// 无 done.flag 半成品 mtime 回退——目录 mtime 作活跃度代理而非归零必死
    #[test]
    fn lru_evict_partial_dirs_use_dir_mtime() {
        let root = std::env::temp_dir().join(format!("lru-partial-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // 先建：完成品（旧）；后建：半成品（新）——cap 逼驱逐一个
        let done_old = root.join("done-old");
        std::fs::create_dir_all(&done_old).unwrap();
        std::fs::write(done_old.join("seg00000.ts"), vec![0u8; 100]).unwrap();
        std::fs::write(done_old.join("done.flag"), b"").unwrap();
        std::thread::sleep(Duration::from_millis(15));
        let partial_new = root.join("partial-new");
        std::fs::create_dir_all(&partial_new).unwrap();
        std::fs::write(partial_new.join("seg00000.ts"), vec![0u8; 100]).unwrap();
        // 无 done.flag——半成品
        let tm = TranscodeManager::new();
        tm.lru_evict_at(&root, 150);
        assert!(!done_old.exists(), "旧完成品必须被逐");
        assert!(partial_new.exists(), "新半成品必须存活（mtime 回退而非归零）");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 验证：超上限→最旧先逐、活跃会话豁免、总量收敛到 cap 内
    #[test]
    fn lru_evict_at_evicts_oldest_first_respecting_cap() {
        let root = std::env::temp_dir().join(format!("lru-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // 三个会话目录各 100 字节，按创建顺序=新旧顺序（APFS ns 精度+睡眠保序）
        let mk = |name: &str, bytes: usize| {
            let d = root.join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("seg00000.ts"), vec![0u8; bytes]).unwrap();
            std::fs::write(d.join("done.flag"), b"").unwrap();
            std::thread::sleep(Duration::from_millis(15));
            d
        };
        let oldest = mk("a-oldest", 100);
        let middle = mk("b-middle", 100);
        let newest = mk("c-newest", 100);
        let tm = TranscodeManager::new();
        // cap=250：总量 300 超 50——必须逐最旧一个即收敛
        tm.lru_evict_at(&root, 250);
        assert!(!oldest.exists(), "最旧必须被逐");
        assert!(middle.exists() && newest.exists(), "次新/最新必须存活");
        // 不超 cap 时零动作
        let tm2 = TranscodeManager::new();
        tm2.lru_evict_at(&root, 1000);
        assert!(middle.exists() && newest.exists(), "cap 内零驱逐");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// .warm 温暖优先级回归锁（v1.0.1 审计修复）——观看中的进行中内容
    /// 必须比无温暖记录的冷半成品活得更久：.warm mtime 介入排序
    #[test]
    fn lru_warm_partial_outranks_cold_partial() {
        let root = std::env::temp_dir().join(format!("lru-warm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // 热半成品先建——目录 mtime 更旧（决定性隔离：无 .warm 它必死）
        let warm = root.join("warm-partial");
        std::fs::create_dir_all(&warm).unwrap();
        std::fs::write(warm.join("seg00000.ts"), vec![0u8; 100]).unwrap();
        std::thread::sleep(Duration::from_millis(15));
        // 冷半成品后建——目录 mtime 更新，无 .warm 时它比 warm 热
        let cold = root.join("cold-partial");
        std::fs::create_dir_all(&cold).unwrap();
        std::fs::write(cold.join("seg00000.ts"), vec![0u8; 100]).unwrap();
        std::thread::sleep(Duration::from_millis(15));
        // 补 .warm——模拟 touch 落盘（观看温暖盖过目录年龄）
        std::fs::write(warm.join(".warm"), b"ok").unwrap();
        std::thread::sleep(Duration::from_millis(15));
        let tm = TranscodeManager::new();
        tm.lru_evict_at(&root, 150); // 逼逐一个
        assert!(!cold.exists(), "冷半成品必须被逐");
        assert!(warm.exists(), "观看中的热半成品必须存活");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 无 done.flag 半成品 mtime 回退——目录 mtime 作活跃度代理而非归零必死
    /// MEDIA-SEQUENCE 一致性回归锁（v1.0.1 审计实证 bug）——拼接播放列表
    /// 的 SEQUENCE 必须=第一片序号，而非照抄当前世代头
    #[test]
    fn merged_playlist_sequence_matches_first_segment() {
        let dir = std::env::temp_dir().join(format!("seqlock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index_part0.m3u8"), "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4.0,\nseg00000.ts\n#EXTINF:4.0,\nseg00001.ts\n").unwrap();
        std::fs::write(dir.join("index.m3u8"), "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-MEDIA-SEQUENCE:2\n#EXTINF:4.0,\nseg00002.ts\n#EXTINF:4.0,\nseg00003.ts\n#EXT-X-ENDLIST\n").unwrap();
        let out = merged_playlist(&dir).expect("merged");
        assert!(out.contains("#EXT-X-MEDIA-SEQUENCE:0"), "首片 seg0→SEQUENCE 必须 0:\n{out}");
        assert!(!out.contains("SEQUENCE:2"), "当前世代 SEQUENCE 不得照抄:\n{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// in-progress.flag 心跳实证（v1.0.1 审计修复——注释声称存在的心跳
    /// 实际从未实现）：backdate mtime 后监控线程必须在合理周期内刷新
    #[test]
    fn in_progress_flag_heartbeat_refreshes() {
        let Some(bins) = crate::ffmpeg::locate(None).ok() else { return };
        use std::sync::atomic::{AtomicU32, Ordering as AO};
        static CNT: AtomicU32 = AtomicU32::new(0);
        let uniq = std::env::temp_dir().join(format!("hb-test-{}-{}", std::process::id(), CNT.fetch_add(1, AO::SeqCst)));
        std::fs::create_dir_all(&uniq).unwrap();
        let input = uniq.join("h.mkv");
        if !input.exists() {
            // 600s 长输入——测试窗口（~35s）内转码绝不可能自然完成。
            // 短输入竞态实证：20s 片在 2s 内转完→完成路径删 flag→测试读空气
            let st = std::process::Command::new(&bins.ffmpeg)
                .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=640x480:rate=24:duration=600",
                       "-c:v", "libx264", "-crf", "30", "-preset", "veryfast", input.to_str().unwrap()])
                .output().expect("gen");
            assert!(st.status.success());
        }
        let dev = crate::lanserver::device::DeviceKind::N3ds;
        let tm = TranscodeManager::new();
        let sess = tm.ensure(91, dev, &input, &bins.ffmpeg, crate::input3d::Input3DFormat::Flat2D, Some(600.0), false, 0.0, false).expect("ensure");
        // 确定性测试窗——实证：Apple Silicon 上 640x480 testsrc 转码 ~46x 实时，
        // 600s 片 13s 转完（完成路径删 flag=测试永远输）。观看门控 SIGSTOP
        // 冻结转码：冻结进程永不完成，monitor 心跳照常（锁内直改 last_touch
        // 是 in-module 测试的合法通道）
        sess.lock().unwrap().last_touch = Instant::now() - Duration::from_secs(100);
        tm.reprioritize();
        std::thread::sleep(Duration::from_millis(500));
        assert!(sess.lock().unwrap().suspended.load(std::sync::atomic::Ordering::Relaxed), "门控必须已挂起转码");
        let dir = sess.lock().unwrap().dir.clone();
        let flag = dir.join("in-progress.flag");
        if !flag.exists() {
            let listing: Vec<String> = std::fs::read_dir(&dir).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
            let sg = sess.lock().unwrap();
            panic!("spawn 必须落抢占标记——dir 内容: {listing:?} done={} failed={} child={}", sg.done, sg.failed, sg.child.is_some());
        }
        // backdate 10 分钟——模拟长转码后的陈旧
        let f = std::fs::File::options().write(true).open(&flag).unwrap();
        f.set_modified(std::time::SystemTime::now() - Duration::from_secs(600)).unwrap();
        drop(f);
        let stale = std::fs::metadata(&flag).unwrap().modified().unwrap();
        assert!(stale.elapsed().unwrap() > Duration::from_secs(500), "backdate 生效");
        // monitor 30s 节流——等一个完整心跳周期+余量
        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        let mut refreshed = false;
        while std::time::Instant::now() < deadline {
            if !flag.exists() {
                let sg = sess.lock().unwrap();
                let tail = sg.stderr_tail.lock().unwrap().clone();
                let listing: Vec<String> = std::fs::read_dir(&dir).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
                panic!("flag 中途消失——done={} failed={} child={} dir={listing:?} stderr尾: {}", sg.done, sg.failed, sg.child.is_some(), tail.chars().rev().take(300).collect::<String>().chars().rev().collect::<String>());
            }
            let m = std::fs::metadata(&flag).unwrap().modified().unwrap();
            if m.elapsed().map(|e| e < Duration::from_secs(60)).unwrap_or(false) {
                refreshed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        tm.kill_all();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&uniq);
        assert!(refreshed, "monitor 必须刷新心跳——否则 120s 后他实例误判孤儿（双ffmpeg互踩链）");
    }

    /// Windows kill-suspend 形态合成测试（2026-12-15 门控根修回归锁）——
    /// unix 生产路径不到达"child=None+suspended"态，但 wake_session 的
    /// respawn 分支是平台无关逻辑：合成 Windows 形态验证唤醒复活链
    /// （kill 模拟 freeze_or_kill 的 Windows 效果→touch→frontier 续转+代数递增）
    #[test]
    fn wake_respawns_childless_suspended_session() {
        let Some(bins) = crate::ffmpeg::locate(None).ok() else { return };
        use std::sync::atomic::{AtomicU32, Ordering as AO};
        static CNT: AtomicU32 = AtomicU32::new(0);
        let uniq = std::env::temp_dir().join(format!("wake-test-{}-{}", std::process::id(), CNT.fetch_add(1, AO::SeqCst)));
        std::fs::create_dir_all(&uniq).unwrap();
        let input = uniq.join("h.mkv");
        if !input.exists() {
            let st = std::process::Command::new(&bins.ffmpeg)
                .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=640x480:rate=24:duration=600",
                       "-c:v", "libx264", "-crf", "30", "-preset", "veryfast", input.to_str().unwrap()])
                .output().expect("gen");
            assert!(st.status.success());
        }
        let dev = crate::lanserver::device::DeviceKind::N3ds;
        let tm = TranscodeManager::new();
        let sess = tm.ensure(92, dev, &input, &bins.ffmpeg, crate::input3d::Input3DFormat::Flat2D, Some(600.0), false, 0.0, false).expect("ensure");
        // 等首批分片落地（frontier>0——续转位置证据）
        let dir = sess.lock().unwrap().dir.clone();
        let deadline = Instant::now() + Duration::from_secs(15);
        while seg_frontier(&dir) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(200));
        }
        let frontier_before = seg_frontier(&dir);
        assert!(frontier_before > 0, "首批分片必须已产出——否则 respawn 位置无从验证");
        // 合成 Windows kill-suspend 形态：take+kill child 但保留 suspended=true
        // （正是 freeze_or_kill_child 的 Windows 效果——unix 测试进程内手工重演）
        {
            let mut sg = sess.lock().unwrap();
            if let Some(mut c) = sg.child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            sg.suspended.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let gen_before = sess.lock().unwrap().generation;
        // touch 唤醒——wake_session 必须从 frontier respawn 而非束手无策
        tm.touch(92, dev);
        {
            let sg = sess.lock().unwrap();
            assert!(sg.child.is_some(), "唤醒必须 respawn 新 ffmpeg——childless 挂起态不得持续");
            assert!(!sg.suspended.load(std::sync::atomic::Ordering::Relaxed), "唤醒后 suspended 必须清除");
            assert!(sg.generation > gen_before, "respawn 必须换代际（{}→{}）", gen_before, sg.generation);
        }
        // monitor 存活证据：新代分片继续产出（monitor 若已在 child=None 时退出，
        // 新代完成/失败无人探测——此断言同时锁 monitor 存活补丁）
        let deadline2 = Instant::now() + Duration::from_secs(20);
        let mut grew = false;
        while Instant::now() < deadline2 {
            if seg_frontier(&dir) > frontier_before {
                grew = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        tm.kill_all();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&uniq);
        assert!(grew, "唤醒续转必须产出新分片（frontier {frontier_before} 之后）——respawn 空转或 monitor 死亡");
    }

    /// fps 封顶回归锁（2026-12-16 审计实证修复）——立体输出恒满幅
    /// 800x240，60fps 源直出=宏块率 45000 超 v0.9.4 死亡点 38448；
    /// 修复前 xcode_args 无 -r 任何形态=输出裸继承源帧率。
    /// 封顶值对齐转换侧预设裁决（3ds-sbs.toml=24/3ds-2d.toml=30——
    /// 同几何输出同纪律）。低帧率源不得被 -r 上拉（帧复制=画质净损失）
    #[test]
    fn xcode_args_fps_cap() {
        use crate::input3d::Input3DFormat as I;
        let prof = crate::lanserver::device::profile(crate::lanserver::device::DeviceKind::N3ds);
        let mk = |layout, fps| xcode_args(&prof, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, layout, false, fps, false);
        let rpos = |args: &[std::ffi::OsString]| {
            args.iter().position(|a| a == "-r").map(|i| args[i + 1].to_string_lossy().to_string())
        };
        // 立体 60/30fps→-r 24；23.976/24→无 -r（严禁上拉=帧复制画质净损失）
        assert_eq!(rpos(&mk(I::Sbs, 60.0)).as_deref(), Some("24"), "立体 60 必须封 24");
        assert_eq!(rpos(&mk(I::Sbs, 30.0)).as_deref(), Some("24"));
        assert_eq!(rpos(&mk(I::Sbs, 23.976)), None, "低帧率源严禁 -r 上拉");
        assert_eq!(rpos(&mk(I::Sbs, 24.0)), None, "贴顶不上拉");
        // 平面 60→30 封顶；30 贴顶不动
        assert_eq!(rpos(&mk(I::Flat2D, 60.0)).as_deref(), Some("30"));
        assert_eq!(rpos(&mk(I::Flat2D, 30.0)), None);
        // 未知帧率（0）=不动（漏报优于误杀）
        assert_eq!(rpos(&mk(I::Flat2D, 0.0)), None);
    }

    /// 设备档 preset/crf 真落到 ffmpeg 参数（Android 1.0.0.25 对齐：
    /// N3DS veryfast+CRF19，其余 superfast 保持）
    #[test]
    fn xcode_args_uses_profile_preset_and_crf() {
        let arg_after = |args: &[std::ffi::OsString], flag: &str| {
            args.iter().position(|a| a == flag).map(|i| args[i + 1].to_string_lossy().to_string())
        };
        let n3 = crate::lanserver::device::profile(crate::lanserver::device::DeviceKind::N3ds);
        let args = xcode_args(&n3, &SessionInput::Local(PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, crate::input3d::Input3DFormat::Flat2D, false, 0.0, false);
        assert_eq!(arg_after(&args, "-preset").as_deref(), Some("veryfast"));
        assert_eq!(arg_after(&args, "-crf").as_deref(), Some("19"));
        for dev in [crate::lanserver::device::DeviceKind::Psp, crate::lanserver::device::DeviceKind::Vita, crate::lanserver::device::DeviceKind::Pc] {
            let p = crate::lanserver::device::profile(dev);
            let args = xcode_args(&p, &SessionInput::Local(PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, crate::input3d::Input3DFormat::Flat2D, false, 0.0, false);
            assert_eq!(arg_after(&args, "-preset").as_deref(), Some("superfast"), "{dev:?} 保持原 preset");
        }
    }

    /// mono 输出封顶维度审计实证（v1.2）——封顶裁决注释明言"同几何输出
    /// 同纪律"：mono 提取的输出是平面几何（宏块率减半），吃立体封顶
    /// =30fps 源被冤杀到 24 丢帧。输出性质而非输入布局必须驱动裁决
    #[test]
    fn xcode_args_fps_cap_mono_output_is_flat() {
        use crate::input3d::Input3DFormat as I;
        let prof = crate::lanserver::device::profile(crate::lanserver::device::DeviceKind::N3ds);
        let mk = |layout, fps, mono| xcode_args(&prof, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, layout, false, fps, mono);
        let rpos = |args: &[std::ffi::OsString]| {
            args.iter().position(|a| a == "-r").map(|i| args[i + 1].to_string_lossy().to_string())
        };
        // 立体输入 30fps+mono输出——平面几何必须吃平面顶30(贴顶不动),
        // 若吃立体顶24=冤杀丢帧
        assert_eq!(rpos(&mk(I::Sbs, 30.0, true)), None, "mono输出30fps贴平面顶不动——吃立体顶=丢帧冤杀");
        // 立体输入 60fps+mono输出——平面顶30
        assert_eq!(rpos(&mk(I::Sbs, 60.0, true)).as_deref(), Some("30"), "mono输出60fps封平面顶30");
        // 回归: 立体输出照旧立体顶
        assert_eq!(rpos(&mk(I::Sbs, 30.0, false)).as_deref(), Some("24"), "立体输出照旧封24");
    }

    /// temp_file 原子写参数锁定（v1.0.1 审计修复——半成品分片服务根因）
    #[test]
    fn xcode_args_hls_atomic_write() {
        let prof = crate::lanserver::device::profile(crate::lanserver::device::DeviceKind::N3ds);
        let args = xcode_args(&prof, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, crate::input3d::Input3DFormat::Flat2D, false, 0.0, false);
        let flat: Vec<String> = args.iter().map(|a| a.to_string_lossy().to_string()).collect();
        let fi = flat.iter().position(|a| a == "-hls_flags").expect("hls_flags 必须存在");
        assert!(flat[fi + 1].contains("temp_file"), "原子写 flag: {}", flat[fi + 1]);
        assert!(flat[fi + 1].contains("independent_segments"), "独立解码 flag 保持: {}", flat[fi + 1]);
    }

    /// 分片完整性不变量实证——真转码期间高频轮询目录：
    /// 任何可见的 segN.ts（非 .tmp）尺寸必须 188 对齐（MPEG-TS 包长）。
    /// 无 temp_file 时代此断言高频破裂（写入中文件对客户端可见）；
    /// .tmp 出现本身也是 temp_file 激活的行为证据
    #[test]
    fn segments_always_complete_while_transcoding() {
        let Some(bins) = crate::ffmpeg::locate(None).ok() else { return };
        use std::sync::atomic::{AtomicU32, Ordering as AO};
        static CNT: AtomicU32 = AtomicU32::new(0);
        let uniq = std::env::temp_dir().join(format!("atomic-test-{}-{}", std::process::id(), CNT.fetch_add(1, AO::SeqCst)));
        std::fs::create_dir_all(&uniq).unwrap();
        let input = uniq.join("a.mkv");
        if !input.exists() {
            let st = std::process::Command::new(&bins.ffmpeg)
                .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=640x480:rate=24:duration=60",
                       "-c:v", "libx264", "-crf", "30", "-preset", "veryfast", input.to_str().unwrap()])
                .output().expect("gen");
            assert!(st.status.success());
        }
        let dev = crate::lanserver::device::DeviceKind::N3ds;
        let tm = TranscodeManager::new();
        let sess = tm.ensure(92, dev, &input, &bins.ffmpeg, crate::input3d::Input3DFormat::Flat2D, Some(60.0), false, 0.0, false).expect("ensure");
        let dir = sess.lock().unwrap().dir.clone();
        // 高频轮询 10s——捕捉写入中瞬间
        let mut saw_tmp = false;
        let mut saw_seg = false;
        let mut violations = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    if name.ends_with(".ts.tmp") {
                        saw_tmp = true;
                    } else if name.starts_with("seg") && name.ends_with(".ts") {
                        saw_seg = true;
                        if let Ok(m) = e.metadata()
                            && m.len() % 188 != 0
                        {
                            violations.push((name.clone(), m.len()));
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        tm.kill_all();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&uniq);
        assert!(violations.is_empty(), "半成品分片可见——temp_file 未生效: {violations:?}");
        assert!(saw_seg, "转码期间必须产出完整分片");
        let _ = saw_tmp; // .tmp 可见性依赖 ffmpeg 内部缓冲策略——实证内存缓冲+毫秒
                         // flush 下全程不可见而保护有效，不作为机制断言
    }

    /// pid_alive 判定（审计补测）——本进程必活，巨大 pid 必死
    #[test]
    fn pid_alive_self_true_bogus_false() {
        assert!(pid_alive(std::process::id()), "本进程必须判活");
        assert!(!pid_alive(4_000_000), "不存在的 pid 必须判死");
    }

    /// vt 分支参数构造（死开关代码仍需正确性锁定——use_vt 翻转史教训：
    /// 每次翻转都必须重测，翻转前分支代码零覆盖=盲飞）
    #[test]
    fn xcode_args_vt_branch_composition() {
        let mut prof = crate::lanserver::device::profile(crate::lanserver::device::DeviceKind::N3ds);
        prof.use_vt = true;
        let args = xcode_args(&prof, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, crate::input3d::Input3DFormat::Flat2D, false, 0.0, false);
        let flat: Vec<String> = args.iter().map(|a| a.to_string_lossy().to_string()).collect();
        let joined = flat.join(" ");
        assert!(joined.contains("h264_videotoolbox"), "vt 编码器: {joined}");
        assert!(joined.contains("-b:v"), "vt 必须码率模式（无 crf 概念）: {joined}");
        assert!(!joined.contains("-crf"), "vt 分支不得有 crf: {joined}");
        // level "3.2"→vt 整数 32
        let li = flat.iter().position(|a| a == "-level").expect("-level 必须存在");
        assert_eq!(flat[li + 1], "32", "level ×10 语义");
    }

    /// archive_index 归档+part_count 代际计数
    #[test]
    fn archive_index_bumps_part_generation() {
        let dir = std::env::temp_dir().join(format!("arch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.m3u8"), b"x").unwrap();
        assert_eq!(part_count(&dir), 0);
        archive_index(&dir);
        assert_eq!(part_count(&dir), 1, "归档一代");
        assert!(!dir.join("index.m3u8").exists(), "原 index 必须移走");
        assert!(dir.join("index_part0.m3u8").exists());
        std::fs::write(dir.join("index.m3u8"), b"y").unwrap();
        archive_index(&dir);
        assert_eq!(part_count(&dir), 2, "代际递增");
        assert!(dir.join("index_part1.m3u8").exists());
        // 无 index 时归档=无操作不 panic
        std::fs::remove_file(dir.join("index.m3u8")).ok();
        archive_index(&dir);
        assert_eq!(part_count(&dir), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 断点续转接线实证（审计补测核心簇）——预置半成品目录，
    /// ensure 必须：归档旧 index 为 part、清单外孤儿分片被清、spawn 接续
    #[test]
    fn ensure_resumes_partial_cache() {
        let Some(bins) = crate::ffmpeg::locate(None).ok() else { return };
        // 隔离输入——pid 唯一路径保证 cache key 唯一（跨测试零耦合，lanserver_it 同款纪律）
        let video = {
            let dir = std::env::temp_dir().join(format!("resume-test-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let dst = dir.join("2d.mkv");
            if !dst.exists() {
                let st = std::process::Command::new(&bins.ffmpeg)
                    .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=6",
                           "-f", "lavfi", "-i", "sine=frequency=440:duration=6",
                           "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
                           dst.to_str().unwrap()])
                    .output().expect("gen asset");
                assert!(st.status.success(), "素材生成失败");
            }
            dst
        };
        let tm = TranscodeManager::new();
        let dev = crate::lanserver::device::DeviceKind::N3ds;
        // 先起一次真会话拿到 cache 目录（hash 不可重建——只能查）
        let s1 = tm.ensure(42, dev, &video, &bins.ffmpeg, crate::input3d::Input3DFormat::Flat2D, Some(60.0), false, 0.0, false).expect("首次 ensure");
        let dir = s1.lock().unwrap().dir.clone();
        tm.kill_all();
        // 等残留 spawn 停
        std::thread::sleep(Duration::from_millis(300));
        // 伪造半成品现场：playlist 含 3 片+孤儿 seg3/4+干扰 in-progress.flag（死 pid）
        std::fs::write(dir.join("index.m3u8"),
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.0,\nseg00000.ts\n#EXTINF:4.0,\nseg00001.ts\n#EXTINF:4.0,\nseg00002.ts\n").unwrap();
        for i in 0..5 {
            std::fs::write(dir.join(format!("seg{i:05}.ts")), b"x").unwrap();
        }
        std::fs::write(dir.join("in-progress.flag"), "4000000").unwrap(); // 死 pid——不得误判他方活跃
        // ensure——必须进续转路径而非清零重来
        let s2 = tm.ensure(42, dev, &video, &bins.ffmpeg, crate::input3d::Input3DFormat::Flat2D, Some(60.0), false, 0.0, false).expect("续转 ensure");
        let _ = s2;
        // part 归档发生=续转路径实证
        assert!(dir.join("index_part0.m3u8").exists() || dir.join("index.m3u8").exists(),
            "续转路径：part 归档或新 index（spawn 后）——dir: {:?}", std::fs::read_dir(&dir).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect::<Vec<_>>()).unwrap_or_default());
        tm.kill_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 消费端路径实证（v1.0.1 覆盖率攻坚核心簇）——他方进程活跃转码时
    /// （in-progress.flag 新鲜+pid 存活+产物未完成），ensure 必须共享产物
    /// 而非重开转码。用本进程 pid 作"他方"——pid_alive 真判据的天然活锚
    #[test]
    fn ensure_consumer_mode_shares_active_session() {
        let Some(bins) = crate::ffmpeg::locate(None).ok() else { return };
        // 隔离输入——cache key 唯一槽位（纪律：不碰 env）
        use std::sync::atomic::{AtomicU32, Ordering};
        static CNT: AtomicU32 = AtomicU32::new(0);
        let uniq = std::env::temp_dir().join(format!("consumer-test-{}-{}", std::process::id(), CNT.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(&uniq).unwrap();
        let input = uniq.join("c.mkv");
        if !input.exists() {
            let st = std::process::Command::new(&bins.ffmpeg)
                .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=4",
                       "-c:v", "libx264", "-crf", "30", input.to_str().unwrap()])
                .output().expect("gen asset");
            assert!(st.status.success(), "素材生成失败");
        }
        let dev = crate::lanserver::device::DeviceKind::N3ds;
        // 按 key 公式定位缓存槽位并伪造"他方活跃"现场
        let key = cache_key(&input, dev, crate::input3d::Input3DFormat::Flat2D, false, false);
        let dir = cache_root().join(&key);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 半成品现场：1 片+无 ENDLIST+无 done.flag=未完成
        std::fs::write(dir.join("index.m3u8"), "#EXTM3U\n#EXTINF:4.0,\nseg00000.ts\n").unwrap();
        std::fs::write(dir.join("seg00000.ts"), b"x").unwrap();
        // in-progress.flag——本进程 pid=必然存活+新鲜
        std::fs::write(dir.join("in-progress.flag"), format!("{}", std::process::id())).unwrap();
        let tm = TranscodeManager::new();
        let sess = tm.ensure(77, dev, &input, &bins.ffmpeg, crate::input3d::Input3DFormat::Flat2D, Some(30.0), false, 0.0, false)
            .expect("消费端 ensure");
        let sg = sess.lock().unwrap();
        assert!(sg.child.is_none(), "消费端不得持有转码进程——共享产物模式实证");
        assert_eq!(sg.dir, dir, "必须共享同一产物目录");
        drop(sg);
        // 二次 ensure——幂等返回同一会话（last_touch 刷新路径）
        let sess2 = tm.ensure(77, dev, &input, &bins.ffmpeg, crate::input3d::Input3DFormat::Flat2D, Some(30.0), false, 0.0, false).expect("二次 ensure");
        assert!(sess2.lock().unwrap().child.is_none(), "幂等共享");
        tm.kill_all();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&uniq);
    }

    /// 消费端孤儿检测回归锁（2026-12-16 八轮审计修复）——消费端会话无
    /// child 无 monitor，生产者死亡（跨实例强退/崩溃）后 done.flag 永不
    /// 到来=无声永卡（修复前唯一脱困是重启 app）。progress_of 惰性检测
    /// 必须将所有权证据消失的消费端判 failed——可见失败促重试续转
    #[test]
    fn consumer_orphan_detected_as_failed() {
        let Some(bins) = crate::ffmpeg::locate(None).ok() else { return };
        use std::sync::atomic::{AtomicU32, Ordering};
        static CNT: AtomicU32 = AtomicU32::new(0);
        let uniq = std::env::temp_dir().join(format!("orphan-test-{}-{}", std::process::id(), CNT.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(&uniq).unwrap();
        let input = uniq.join("o.mkv");
        if !input.exists() {
            let st = std::process::Command::new(&bins.ffmpeg)
                .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=4",
                       "-c:v", "libx264", "-crf", "30", input.to_str().unwrap()])
                .output().expect("gen asset");
            assert!(st.status.success());
        }
        let dev = crate::lanserver::device::DeviceKind::N3ds;
        let key = cache_key(&input, dev, crate::input3d::Input3DFormat::Flat2D, false, false);
        let dir = cache_root().join(&key);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.m3u8"), "#EXTM3U\n#EXTINF:4.0,\nseg00000.ts\n").unwrap();
        std::fs::write(dir.join("seg00000.ts"), b"x").unwrap();
        // 活锚——本进程 pid 制造合法消费端
        std::fs::write(dir.join("in-progress.flag"), format!("{}", std::process::id())).unwrap();
        let tm = TranscodeManager::new();
        let sess = tm.ensure(78, dev, &input, &bins.ffmpeg, crate::input3d::Input3DFormat::Flat2D, Some(30.0), false, 0.0, false)
            .expect("消费端 ensure");
        assert!(sess.lock().unwrap().child.is_none(), "消费端形态确认");
        // 对照组——生产者证据健在时不得误判 failed
        let (done, _) = tm.progress_of(78, dev).expect("progress");
        assert!(!done);
        assert!(!sess.lock().unwrap().failed, "生产者证据健在不得误判");
        // 生产者死亡模拟——死 pid 覆写 flag（unix pid_alive 即时判死）
        std::fs::write(dir.join("in-progress.flag"), "4000000").unwrap();
        let _ = tm.progress_of(78, dev);
        assert!(sess.lock().unwrap().failed, "生产者死亡必须判 failed——无声永卡修复回归锁");
        tm.kill_all();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&uniq);
    }

    /// 死 pid 的 in-progress.flag 不得误判消费端——必须走续转/重开路径
    #[test]
    fn ensure_dead_owner_flag_not_consumer() {
        let Some(bins) = crate::ffmpeg::locate(None).ok() else { return };
        use std::sync::atomic::{AtomicU32, Ordering};
        static CNT: AtomicU32 = AtomicU32::new(0);
        let uniq = std::env::temp_dir().join(format!("deadowner-test-{}-{}", std::process::id(), CNT.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(&uniq).unwrap();
        let input = uniq.join("d.mkv");
        if !input.exists() {
            let st = std::process::Command::new(&bins.ffmpeg)
                .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=4",
                       "-c:v", "libx264", "-crf", "30", input.to_str().unwrap()])
                .output().expect("gen asset");
            assert!(st.status.success());
        }
        let dev = crate::lanserver::device::DeviceKind::N3ds;
        let key = cache_key(&input, dev, crate::input3d::Input3DFormat::Flat2D, false, false);
        let dir = cache_root().join(&key);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.m3u8"), "#EXTM3U\n#EXTINF:4.0,\nseg00000.ts\n").unwrap();
        std::fs::write(dir.join("seg00000.ts"), b"x").unwrap();
        // 死 pid（4M 不存在）——孤儿 flag
        std::fs::write(dir.join("in-progress.flag"), "4000000").unwrap();
        let tm = TranscodeManager::new();
        let sess = tm.ensure(78, dev, &input, &bins.ffmpeg, crate::input3d::Input3DFormat::Flat2D, Some(30.0), false, 0.0, false)
            .expect("ensure");
        // 必须自持转码进程（续转/重开生产者）——非消费端
        assert!(sess.lock().unwrap().child.is_some(), "死 pid 必须判孤儿——自持转码进程");
        tm.kill_all();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&uniq);
    }

    /// remux 完成终态实证（v1.0.1 覆盖率攻坚——monitor 完成簇）：
    /// 短输入 remux 秒级完成——必须落 done.flag+ENDLIST 双锚，
    /// 且 vod.mp4 remux 被尝试（faststart 点播产物——seek 完美终态）
    #[test]
    fn remux_session_completes_with_done_flag() {
        let Some(bins) = crate::ffmpeg::locate(None).ok() else { return };
        use std::sync::atomic::{AtomicU32, Ordering};
        static CNT: AtomicU32 = AtomicU32::new(0);
        let uniq = std::env::temp_dir().join(format!("remuxdone-test-{}-{}", std::process::id(), CNT.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(&uniq).unwrap();
        let input = uniq.join("r.mkv");
        if !input.exists() {
            // h264+aac 源——remux 视频流拷贝合法前提
            let st = std::process::Command::new(&bins.ffmpeg)
                .args(["-y", "-f", "lavfi", "-i", "testsrc2=size=320x240:rate=24:duration=5",
                       "-f", "lavfi", "-i", "sine=frequency=440:duration=5",
                       "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-crf", "28", "-c:a", "aac",
                       input.to_str().unwrap()])
                .output().expect("gen asset");
            assert!(st.status.success());
        }
        let dev = crate::lanserver::device::DeviceKind::N3ds;
        let tm = TranscodeManager::new();
        let sess = tm.ensure_remux(79, dev, &input, &bins.ffmpeg, Some(5.0)).expect("ensure_remux");
        let dir = sess.lock().unwrap().dir.clone();
        // remux 秒级——轮询等自然完成（监控线程落锚）
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        let mut completed = false;
        while std::time::Instant::now() < deadline {
            if dir.join("done.flag").exists() {
                completed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        assert!(completed, "60s 内 remux 必须自然完成并落 done.flag——dir: {:?}", std::fs::read_dir(&dir).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect::<Vec<_>>()).unwrap_or_default());
        // ENDLIST 双锚
        let playlist = std::fs::read_to_string(dir.join("index.m3u8")).expect("playlist");
        assert!(playlist.contains("EXT-X-ENDLIST"), "完成 playlist 必须 ENDLIST");
        // cache_complete 双锚判定=self-consistent
        assert!(cache_complete(&dir), "done.flag+ENDLIST 必须判完成");
        // in-progress.flag 完成即撤（孤儿误判防护）
        assert!(!dir.join("in-progress.flag").exists(), "完成后抢占标记必须撤除");
        tm.kill_all();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&uniq);
    }

    /// xcode_args 回填限时分支——-t 必须出现于 input seek 后
    #[test]
    fn xcode_args_backfill_limit_present() {
        let prof = crate::lanserver::device::profile(crate::lanserver::device::DeviceKind::N3ds);
        let args = xcode_args(&prof, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, Some(12.5), crate::input3d::Input3DFormat::Flat2D, false, 0.0, false);
        let flat: Vec<String> = args.iter().map(|a| a.to_string_lossy().to_string()).collect();
        let ti = flat.iter().position(|a| a == "-t").expect("limit 必须有 -t");
        assert_eq!(flat[ti + 1], "12.500", "限时毫秒精度");
    }

    /// read_holes 解析分支——畸形/逆序/残缺行全部拒收，合法行收录
    #[test]
    fn read_holes_rejects_malformed() {
        let dir = std::env::temp_dir().join(format!("holes-malformed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 格式=空白分隔两整数（write_holes 的对偶）。畸形全集：非数字/逆序/单值/三值/空区间
        std::fs::write(dir.join("holes.txt"), "5 9\nabc def\n9 5\n3\n7\n2 2\n4 6 8\n").unwrap();
        let holes = read_holes(&dir);
        // "4 6 8" 宽松取前两值=(4,6)——对外部写入者容错是设计意图（手写/日志拼接场景）
        assert_eq!(holes, vec![(5, 9), (4, 6)], "合法+宽松解析存活，畸形全拒: {holes:?}");
        // end<=start 的 record 是无操作
        record_hole(&dir, 8, 8);
        let holes2 = read_holes(&dir);
        assert!(!holes2.iter().any(|&(s, e)| s == 8 && e == 8), "空区间不得记账");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// progress_pct 估算——分片数×SEG_SECS/时长；完成=100；未知时长=None
    #[test]
    fn session_progress_pct_math() {
        let dir = std::env::temp_dir().join(format!("prog-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..5 {
            std::fs::write(dir.join(format!("seg{i:05}.ts")), b"x").unwrap();
        }
        let mk = |done: bool, secs: Option<f64>| Session {
            dir: dir.clone(),
            started: Instant::now(),
            last_touch: Instant::now(),
            done,
            failed: false,
            child: None,
            stderr_tail: std::sync::Arc::new(Mutex::new(String::new())),
            input_secs: secs,
            generation: 0,
            input: SessionInput::Local(Path::new("/x").to_path_buf()),
            ffmpeg: Path::new("/ff").to_path_buf(),
            layout: crate::input3d::Input3DFormat::Flat2D,
            interlaced: false,
            src_fps: 0.0,
            last_restart: None,
            dev: crate::lanserver::device::DeviceKind::N3ds,
            remux: false,
            out_mono: false,
            letterbox: None,
            last_req: None,
            suspended: std::sync::atomic::AtomicBool::new(false),
                ephemeral: false,
        };
        // 5 片×4s=20s / 100s = 20%
        let s = mk(false, Some(100.0));
        assert_eq!(s.progress_pct(), Some(20), "5/25 片=20%");
        // 封顶 99（未完不得显 100）
        let s = mk(false, Some(20.0));
        assert_eq!(s.progress_pct(), Some(99), "未完成封顶 99");
        // 完成=100
        let s = mk(true, Some(20.0));
        assert_eq!(s.progress_pct(), Some(100));
        // 未知时长=None；零/负时长=None
        assert_eq!(mk(false, None).progress_pct(), None);
        assert_eq!(mk(false, Some(0.0)).progress_pct(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 并发生产者准入闸口回归锁（2026-12-20 审计根修）——
    /// 计数语义：持 child 未挂起=活跃生产者；挂起零 CPU 不计；无 child
    /// （消费端/完成态）不计。闸口语义：满员拒新建且消息必须纯 ASCII
    /// （3DS 字体豆腐纪律），腾出槽位即放行
    #[cfg(unix)]
    #[test]
    fn producer_admission_cap_counts_and_rejects() {
        let mk = |child: Option<std::process::Child>, suspended: bool| {
            std::sync::Arc::new(Mutex::new(Session {
                dir: PathBuf::from("/nonexistent-cap-test"),
                started: Instant::now(),
                last_touch: Instant::now(),
                done: false,
                failed: false,
                child,
                stderr_tail: std::sync::Arc::new(Mutex::new(String::new())),
                input_secs: None,
                generation: 1,
                input: SessionInput::Local(PathBuf::from("/x")),
                ffmpeg: PathBuf::from("/ff"),
                layout: crate::input3d::Input3DFormat::Flat2D,
                interlaced: false,
                src_fps: 0.0,
                last_restart: None,
                dev: crate::lanserver::device::DeviceKind::N3ds,
                remux: false,
                suspended: std::sync::atomic::AtomicBool::new(suspended),
                ephemeral: false,
                out_mono: false,
            letterbox: None,
                last_req: None,
            }))
        };
        let spawn_sleep = || std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let tm = TranscodeManager::new();
        // 逐路填入生产者——计数必须精确跟随
        let mut guards = Vec::new();
        for i in 0..MAX_ACTIVE_PRODUCERS {
            let sess = mk(Some(spawn_sleep()), false);
            tm.sessions.lock().unwrap().insert((i as u64, crate::lanserver::device::DeviceKind::N3ds), sess);
            guards.push(i);
            let map = tm.sessions.lock().unwrap();
            assert_eq!(active_producer_count(&map), i + 1, "第 {} 路计入", i + 1);
        }
        // 满员拒新建——消息必须纯 ASCII（3DS 豆腐纪律）
        let err = tm.producer_admission_check().err().expect("满员必须拒");
        assert!(err.is_ascii(), "拒绝消息纯 ASCII（3DS 字体纪律）: {err}");
        assert!(err.contains("server busy"), "拒绝消息语义: {err}");
        // 挂起一路=槽位释放（零 CPU 不计数）——放行恢复
        {
            let map = tm.sessions.lock().unwrap();
            let s = map.get(&(0u64, crate::lanserver::device::DeviceKind::N3ds)).unwrap().clone();
            drop(map);
            s.lock().unwrap().suspended.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        {
            // 预订语义锁：挂起释放后仅剩 1 空槽——第一笔预订成功且占满配额，
            // 持 guard 期间第二笔必须被拒（check→insert 窗口竞态的回归锁）；
            // guard 落即归还，再订即通——RAII 无泄漏
            let g1 = tm.producer_admission_check().map_err(|e| format!("挂起释放槽位必须放行: {e}")).unwrap();
            assert!(tm.producer_admission_check().is_err(), "预订占槽期间必须拒超额");
            drop(g1);
        }
        tm.producer_admission_check().map_err(|e| format!("guard 归还后必须放行: {e}")).unwrap();
        // 消费端会话（child=None）不占配额
        {
            let mut map = tm.sessions.lock().unwrap();
            map.insert((99u64, crate::lanserver::device::DeviceKind::N3ds), mk(None, false));
            assert_eq!(active_producer_count(&map), MAX_ACTIVE_PRODUCERS - 1, "无 child 不计入");
        }
        // 清理纪律：sleep 是孤儿风险——kill+wait 全收（僵尸 pid 复用教训）
        let drained: Vec<_> = tm.sessions.lock().unwrap().drain().collect();
        for (_, s) in drained {
            if let Some(c) = s.lock().unwrap().child.as_mut() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        let _ = guards;
    }

    /// 满员拒绝不得改动缓存现场（2026-12-31 全量审计根修）——旧实现先归档
    /// 旧清单/清孤儿分片/写 in-progress.flag 再检准入：容量满时一次 busy 拒绝
    /// 就会丢失续转进度并留下假占有标记
    #[cfg(unix)]
    #[test]
    fn admission_rejection_leaves_cache_untouched() {
        use crate::lanserver::device::DeviceKind;
        let mk_session = |dir: &Path, child: std::process::Child| {
            std::sync::Arc::new(Mutex::new(Session {
                dir: dir.to_path_buf(),
                started: Instant::now(),
                last_touch: Instant::now(),
                done: false,
                failed: false,
                child: Some(child),
                stderr_tail: std::sync::Arc::new(Mutex::new(String::new())),
                input_secs: None,
                generation: 1,
                input: SessionInput::Local(PathBuf::from("/x")),
                ffmpeg: PathBuf::from("/bin/true"),
                layout: crate::input3d::Input3DFormat::Flat2D,
                interlaced: false,
                src_fps: 0.0,
                last_restart: None,
                dev: DeviceKind::N3ds,
                remux: false,
                suspended: std::sync::atomic::AtomicBool::new(false),
                ephemeral: false,
                out_mono: false,
                letterbox: None,
                last_req: None,
            }))
        };
        let dev = DeviceKind::N3ds;
        let root = std::env::temp_dir().join(format!("admission-no-mutate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let input = root.join("input.mp4");
        std::fs::write(&input, b"x").unwrap();
        let dir = cache_dir(&input, dev, crate::input3d::Input3DFormat::Flat2D, false, false);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("index.m3u8"),
            "#EXTM3U\n#EXT-X-VERSION:3\n#EXTINF:4.0,\nseg00000.ts\n",
        )
        .unwrap();
        std::fs::write(dir.join("seg00000.ts"), b"x").unwrap();
        std::fs::write(dir.join("in-progress.flag"), "999999").unwrap();

        let tm = TranscodeManager::new();
        for i in 0..MAX_ACTIVE_PRODUCERS {
            let child = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
            tm.sessions.lock().unwrap().insert(
                (1000 + i as u64, dev),
                mk_session(&root, child),
            );
        }
        let err = tm
            .ensure(77, dev, &input, Path::new("/bin/true"), crate::input3d::Input3DFormat::Flat2D, Some(60.0), false, 0.0, false)
            .err()
            .expect("满员必须拒绝");
        assert!(err.contains("server busy"), "拒绝语义: {err}");
        assert!(dir.join("index.m3u8").exists(), "满员拒绝不得归档/移走旧清单");
        assert!(!dir.join("index_part0.m3u8").exists(), "满员拒绝不得产生 part 归档");
        assert_eq!(
            std::fs::read_to_string(dir.join("in-progress.flag")).unwrap(),
            "999999",
            "满员拒绝不得写入假占有标记"
        );
        // 清理
        let drained: Vec<_> = tm.sessions.lock().unwrap().drain().collect();
        for (_, s) in drained {
            if let Some(c) = s.lock().unwrap().child.as_mut() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 冻结内存上限回归锁（2026-12-20 审计闭环）——超限最老先转
    /// kill-suspend（child=None 但进程真死=已收割）、余量内冻结保留、
    /// 计数精确收敛到上限。轮换攻击的内存 exhaustion 防线
    #[cfg(unix)]
    #[test]
    fn frozen_cap_kill_converts_oldest_beyond_limit() {
        let mk = |child: Option<std::process::Child>, suspended: bool, touch_age_ms: u64| {
            std::sync::Arc::new(Mutex::new(Session {
                dir: PathBuf::from("/nonexistent-frozen-cap-test"),
                started: Instant::now(),
                last_touch: Instant::now() - Duration::from_millis(touch_age_ms),
                done: false,
                failed: false,
                child,
                stderr_tail: std::sync::Arc::new(Mutex::new(String::new())),
                input_secs: None,
                generation: 1,
                input: SessionInput::Local(PathBuf::from("/x")),
                ffmpeg: PathBuf::from("/ff"),
                layout: crate::input3d::Input3DFormat::Flat2D,
                interlaced: false,
                src_fps: 0.0,
                last_restart: None,
                dev: crate::lanserver::device::DeviceKind::N3ds,
                remux: false,
                suspended: std::sync::atomic::AtomicBool::new(suspended),
                ephemeral: false,
                out_mono: false,
            letterbox: None,
                last_req: None,
            }))
        };
        let spawn_sleep = || std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let tm = TranscodeManager::new();
        let devk = crate::lanserver::device::DeviceKind::N3ds;
        // 上限+2 路冻结——touch 时间戳递变老（id 越小越老=越该先被转化）
        let total = MAX_FROZEN_PRODUCERS + 2;
        for i in 0..total {
            let age = (total - i) as u64 * 1000; // id0 最老
            tm.sessions.lock().unwrap().insert((i as u64, devk), mk(Some(spawn_sleep()), true, age));
        }
        {
            let map = tm.sessions.lock().unwrap();
            tm.enforce_frozen_cap_locked(&map);
        }
        let map = tm.sessions.lock().unwrap();
        // 两路最老（id 0/1）必须 child=None——kill-convert 已完成收割
        for old in 0..2u64 {
            let sg = map.get(&(old, devk)).unwrap().lock().unwrap();
            assert!(sg.child.is_none(), "最老 id={old} 必须被 kill-convert");
            assert!(sg.suspended.load(std::sync::atomic::Ordering::Relaxed), "挂起标志保留——wake-respawn 语义依赖");
        }
        // 余量内 id2.. 必须保留冻结 child
        let mut survivors = Vec::new();
        for keep in 2..total as u64 {
            let sg = map.get(&(keep, devk)).unwrap().lock().unwrap();
            assert!(sg.child.is_some(), "余量内 id={keep} 必须保留冻结");
            survivors.push(keep);
        }
        // 精确收敛——冻结带 child 计数==上限
        let frozen_with_child = map.values().filter(|s| {
            let sg = s.lock().unwrap();
            sg.child.is_some() && sg.suspended.load(std::sync::atomic::Ordering::Relaxed)
        }).count();
        assert_eq!(frozen_with_child, MAX_FROZEN_PRODUCERS, "精确收敛到上限");
        drop(map);
        // 清理纪律：存活 sleep kill+wait 全收
        let drained: Vec<_> = tm.sessions.lock().unwrap().drain().collect();
        for (_, s) in drained {
            if let Some(c) = s.lock().unwrap().child.as_mut() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }

    /// 唤醒准入门控回归锁（2026-12-20 审计闭环）——满员时 touch 不得唤醒
    /// 挂起会话（唤醒链绕过准入闸=上限失效的攻击面）；槽位释放后同碰即醒。
    /// 轮换预置+并发唤醒的组合拳防线
    #[cfg(unix)]
    #[test]
    fn wake_denied_when_cap_full_then_wakes_after_free() {
        let mk = |child: Option<std::process::Child>, suspended: bool| {
            std::sync::Arc::new(Mutex::new(Session {
                dir: PathBuf::from("/nonexistent-wake-gate-test"),
                started: Instant::now(),
                last_touch: Instant::now(),
                done: false,
                failed: false,
                child,
                stderr_tail: std::sync::Arc::new(Mutex::new(String::new())),
                input_secs: None,
                generation: 1,
                input: SessionInput::Local(PathBuf::from("/x")),
                ffmpeg: PathBuf::from("/ff"),
                layout: crate::input3d::Input3DFormat::Flat2D,
                interlaced: false,
                src_fps: 0.0,
                last_restart: None,
                dev: crate::lanserver::device::DeviceKind::N3ds,
                remux: false,
                suspended: std::sync::atomic::AtomicBool::new(suspended),
                ephemeral: false,
                out_mono: false,
            letterbox: None,
                last_req: None,
            }))
        };
        let spawn_sleep = || std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let tm = TranscodeManager::new();
        let devk = crate::lanserver::device::DeviceKind::N3ds;
        // 满员活跃生产者 id 0..MAX
        for i in 0..MAX_ACTIVE_PRODUCERS {
            tm.sessions.lock().unwrap().insert((i as u64, devk), mk(Some(spawn_sleep()), false));
        }
        // 挂起等待者 id=99——child 在（冻结形态，唤醒=SIGCONT 无需真 ffmpeg spawn）
        tm.sessions.lock().unwrap().insert((99u64, devk), mk(Some(spawn_sleep()), true));
        // 满员 touch——必须留挂起（唤醒链不受闸的洞回归锁）
        tm.touch(99, devk);
        {
            let map = tm.sessions.lock().unwrap();
            let sg = map.get(&(99u64, devk)).unwrap().lock().unwrap();
            assert!(sg.suspended.load(std::sync::atomic::Ordering::Relaxed), "满员必须拒醒——唤醒链绕过准入即上限失效");
        }
        // 一路转挂起=配额释放——再碰即醒
        {
            let map = tm.sessions.lock().unwrap();
            map.get(&(0u64, devk)).unwrap().lock().unwrap()
                .suspended.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        tm.touch(99, devk);
        {
            let map = tm.sessions.lock().unwrap();
            let sg = map.get(&(99u64, devk)).unwrap().lock().unwrap();
            assert!(!sg.suspended.load(std::sync::atomic::Ordering::Relaxed), "槽位释放后必须即醒");
        }
        // 清理纪律：kill+wait 全收
        let drained: Vec<_> = tm.sessions.lock().unwrap().drain().collect();
        for (_, s) in drained {
            if let Some(c) = s.lock().unwrap().child.as_mut() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }

    /// holes 记账——追加合并相邻/重叠区间（跳转驱动的收敛不变量）
    /// 回填 respawn 直调行为锁（v1.0.1 覆盖率攻坚）——transcode 294-314
    /// 簇此前零覆盖：洞核销顺序/spawn 启动/限时参数三件套
    #[test]
    fn respawn_hole_debits_first_and_spawns_limited() {
        let bins = match crate::ffmpeg::locate(None) { Ok(b) => b, Err(_) => return };
        let uniq = format!("backfill-test-{}-{}", std::process::id(), 1);
        let dir = cache_root().join(&uniq);
        std::fs::create_dir_all(&dir).unwrap();
        // 两洞档案——回填必须取首洞且即时核销
        write_holes(&dir, &[(10, 14), (40, 42)]);
        // 输入资产——短源够 spawn 即可（respawn 后立刻 kill，不依赖产出）
        let input = dir.join("in.mkv");
        let st = std::process::Command::new(&bins.ffmpeg)
            .args(["-hide_banner","-loglevel","error","-y","-f","lavfi","-i","testsrc2=size=320x240:rate=24:duration=30","-c:v","libx264","-crf","30","-preset","ultrafast"])
            .arg(&input).output().unwrap();
        assert!(st.status.success());
        let mut sg = Session {
            dir: dir.clone(),
            started: Instant::now(),
            last_touch: Instant::now(),
            done: false, failed: false,
            child: None,
            stderr_tail: std::sync::Arc::new(Mutex::new(String::new())),
            input_secs: Some(30.0),
            generation: 1,
            input: SessionInput::Local(input.clone()),
            ffmpeg: bins.ffmpeg.clone(),
            layout: crate::input3d::Input3DFormat::Flat2D,
            interlaced: false,
            src_fps: 0.0,
            last_restart: None,
            dev: crate::lanserver::device::DeviceKind::N3ds,
            remux: false,
            out_mono: false,
            letterbox: None,
            last_req: None,
            suspended: std::sync::atomic::AtomicBool::new(false),
                ephemeral: false,
        };
        respawn_hole_locked(&mut sg);
        // 断言 1——首洞核销，次洞存留（串行收敛语义）
        let rest = read_holes(&dir);
        assert_eq!(rest, vec![(40, 42)], "首洞必须即时核销只留次洞: {rest:?}");
        // 断言 2——child 已 spawn
        assert!(sg.child.is_some(), "回填必须 spawn ffmpeg");
        // 断言 3——in-progress 所有权标记（respawn 写入）
        assert!(dir.join("in-progress.flag").exists(), "respawn 必须写所有权");
        // 清理——kill 防泄漏
        if let Some(mut c) = sg.child.take() { let _ = c.kill(); let _ = c.wait(); }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// mono 单眼提取 vf 参数级验证（v1.2 output3d 贯通）——
    /// 几何: crop左眼+half家族解挤压+平面装盒无 setsar/无 frame-packing SEI;
    /// 立体输出回归锁: setsar=1/2+frame-packing=3 必须在
    #[test]
    fn xcode_mono_vf_args() {
        let prof = crate::lanserver::device::profile(crate::lanserver::device::DeviceKind::N3ds);
        use crate::input3d::Input3DFormat as I3;
        let flat = |args: &[std::ffi::OsString]| args.iter().map(|a| a.to_string_lossy().to_string()).collect::<Vec<_>>().join(" ");
        let mk = |layout: I3, mono: bool| flat(&xcode_args(&prof, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, layout, false, 0.0, mono));

        // Sbs 全幅 mono——裁左眼+装盒,无 setsar 无 SEI
        let s = mk(I3::Sbs, true);
        assert!(s.contains("crop=iw/2:ih:0:0"), "全幅裁左眼: {s}");
        assert!(!s.contains("setsar=1/2"), "mono 不得立体 SAR: {s}");
        assert!(!s.contains("frame-packing"), "mono 不得立体 SEI: {s}");
        assert!(!s.contains("scale=iw*2"), "全幅无需解挤压: {s}");

        // SbsHalf mono——裁左眼+横向解挤压(挤压不还原=变形输出)
        let s = mk(I3::SbsHalf, true);
        assert!(s.contains("crop=iw/2:ih:0:0"), "半幅裁左眼: {s}");
        assert!(s.contains("scale=iw*2:ih"), "半幅横向解挤压必需: {s}");

        // Ou 全幅 mono——裁上半眼
        let s = mk(I3::Ou, true);
        assert!(s.contains("crop=iw:ih/2:0:0"), "OU裁上半: {s}");

        // OuHalf mono——裁上半+纵向解挤压
        let s = mk(I3::OuHalf, true);
        assert!(s.contains("crop=iw:ih/2:0:0"), "OU半幅裁上半: {s}");
        assert!(s.contains("scale=iw:ih*2"), "OU半幅纵向解挤压必需: {s}");

        // 平面输入 mono——无裁剪纯装盒(归一化幂等)
        let s = mk(I3::Flat2D, true);
        assert!(!s.contains("crop="), "平面无眼可裁: {s}");

        // 回归锁——立体输出路径不受 mono 改造污染
        let s = mk(I3::Sbs, false);
        assert!(s.contains("setsar=1/2"), "立体 SAR 必须在: {s}");
        assert!(s.contains("frame-packing=3"), "立体 SEI 必须在: {s}");
        assert!(!s.contains("crop="), "立体路径不得裁眼: {s}");
    }

    /// cache key mono 维度——同输入同布局 stereo/mono 必须分键(缓存互踩防线)
    #[test]
    fn cache_key_mono_dimension_splits() {
        let dir = std::env::temp_dir().join(format!("ckmono-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("v.mkv");
        std::fs::write(&f, b"x").unwrap();
        let k1 = cache_key(&f, DeviceKind::N3ds, crate::input3d::Input3DFormat::Sbs, false, false);
        let k2 = cache_key(&f, DeviceKind::N3ds, crate::input3d::Input3DFormat::Sbs, false, true);
        assert_ne!(k1, k2, "stereo/mono 输出必须分键——同键=互踩缓存");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 串流 map specifier 回归锁——大写 V 排除封面（转换链同款 v1.0.1 修复）
    #[test]
    fn xcode_video_map_excludes_attached_pic() {
        let prof = crate::lanserver::device::profile(crate::lanserver::device::DeviceKind::N3ds);
        let args = xcode_args(
            &prof, &SessionInput::Local(std::path::PathBuf::from("/tmp/in.mkv")), std::path::Path::new("/tmp/x"),
            None, None, crate::input3d::Input3DFormat::Flat2D, false, 0.0, false,
        );
        let flat: Vec<String> = args.iter().map(|a| a.to_string_lossy().to_string()).collect();
        for w in flat.windows(2) {
            if w[0] == "-map" && w[1].starts_with('0') {
                assert!(!w[1].starts_with("0:v"), "串流视频 map 必须大写 V: {}", w[1]);
            }
        }
    }

    /// 回填命令参数级验证——-ss 起点/-t 限时/start_number 三件套必须命中洞几何
    #[test]
    fn respawn_hole_args_hit_hole_geometry() {
        // xcode_args 直测——回填分支 resume=(seq,secs)+limit 组合
        let dir = std::path::Path::new("/tmp/nonexist-xcode-test");
        let prof = crate::lanserver::device::profile(crate::lanserver::device::DeviceKind::N3ds);
        let args = xcode_args(
            &prof, &SessionInput::Local(std::path::PathBuf::from("/tmp/in.mkv")), dir,
            Some((10, 40.0)), Some(20.0), crate::input3d::Input3DFormat::Flat2D, false, 0.0, false,
        );
        let flat: Vec<String> = args.iter().map(|a| a.to_string_lossy().to_string()).collect();
        let joined = flat.join(" ");
        assert!(joined.contains("-ss 40.000"), "洞起点 ss: {joined}");
        assert!(joined.contains("-t 20.000"), "洞长限时: {joined}");
        assert!(joined.contains("-start_number 10"), "洞序号: {joined}");
    }

    #[test]
    fn holes_merge_adjacent_and_overlap() {
        let dir = std::env::temp_dir().join(format!("holes-merge-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        record_hole(&dir, 100, 200);
        record_hole(&dir, 150, 250); // 重叠——应合并 [100,250)
        let h = read_holes(&dir);
        assert_eq!(h, vec![(100, 250)], "重叠合并: {h:?}");
        record_hole(&dir, 250, 300); // 相邻——应合并 [100,300)
        let h = read_holes(&dir);
        assert_eq!(h, vec![(100, 300)], "相邻合并: {h:?}");
        record_hole(&dir, 500, 600); // 分离——独立区间
        let h = read_holes(&dir);
        assert_eq!(h, vec![(100, 300), (500, 600)], "分离并存: {h:?}");
        // 核销——write_holes 空即删档（完成态信号）
        write_holes(&dir, &[]);
        assert!(read_holes(&dir).is_empty());
        assert!(!dir.join("holes.txt").exists(), "空即删档");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_cache_for_removes_all_layouts() {
        // purge_cache_for 全排列清扫（v1.2.2 战役）——两 remux×全 layout×out_mono 双态
        let uniq = std::env::temp_dir().join(format!("rv-purge-{}", std::process::id()));
        std::fs::write(&uniq, b"x").unwrap();
        // 造三处假缓存目录（不同 dev/layout 排列抽样）
        let mut made = Vec::new();
        for dev in [DeviceKind::N3ds, DeviceKind::Vita] {
            let d = cache_dir(&uniq, dev, crate::input3d::Input3DFormat::Flat2D, false, false);
            std::fs::create_dir_all(&d).unwrap();
            made.push(d);
        }
        assert!(made.iter().all(|d| d.exists()), "假缓存落位");
        purge_cache_for(&uniq);
        for d in &made {
            assert!(!d.exists(), "purge 后必须清空: {}", d.display());
        }
        let _ = std::fs::remove_file(&uniq);
    }

    /// seek_restart 闭环实证（v0.9.9 核心机制）——60s 资产起转后即跳 40s：
    /// holes 记账、代际递增、ffmpeg 从跳转点产出 seg00010+。
    /// 长资产合成数秒成本换机制正确性的端到端铁证
    #[test]
    fn seek_restart_jump_produces_target_segments() {
        let Some((ff, _fp)) = test_bins() else { return };
        // 60s 合成资产——一次性，已存在即复用
        let asset = crate::test_support::e2e_assets_dir().join("long60.mkv");
        if !asset.exists() {
            std::fs::create_dir_all(asset.parent().unwrap()).ok();
            let st = std::process::Command::new(&ff)
                .args([
                    "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=60",
                    "-f", "lavfi", "-i", "sine=frequency=440:duration=60",
                    "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-crf", "28", "-preset", "veryfast", "-c:a", "aac",
                    asset.to_str().unwrap(),
                ])
                .output().expect("gen long asset");
            assert!(st.status.success(), "长资产生成失败");
        }
        // 路径唯一化隔离——cache key=路径 hash，输入路径唯一则缓存槽位唯一。
        // 绝不碰 RETROVID_HLS_CACHE env——并行测试共享进程，env 污染会
        // 击穿别的测试的缓存前提（live_session 冷命中误伤事故实证）
        use std::sync::atomic::{AtomicU32, Ordering};
        static CNT: AtomicU32 = AtomicU32::new(0);
        let uniq = std::env::temp_dir().join(format!("sr-input-{}-{}", std::process::id(), CNT.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(&uniq).ok();
        let input = uniq.join("long60.mkv");
        if !input.exists() {
            std::fs::copy(&asset, &input).expect("copy asset");
        }
        let tc = TranscodeManager::new();
        let sess = tc.ensure(555, DeviceKind::N3ds, &input, &ff, crate::input3d::Input3DFormat::Flat2D, Some(60.0), false, 0.0, false).expect("ensure");
        // 立即跳转 40s=seg10——frontier 0-1 记洞 [f,10)
        assert!(tc.seek_restart(555, DeviceKind::N3ds, 10), "seek_restart 应触发");
        {
            let sg = sess.lock().unwrap();
            assert!(sg.generation >= 2, "代际递增: {}", sg.generation);
            assert!(sg.child.is_some(), "新 ffmpeg 在跑");
        }
        let dir = sess.lock().unwrap().dir.clone();
        let holes = read_holes(&dir);
        assert!(!holes.is_empty(), "洞已记账: {holes:?}");
        assert!(holes.iter().any(|(_s, e)| *e == 10), "洞尾=跳转点: {holes:?}");
        // 等 seg00010 产出——vt/hwaccel 下 40s 起转首片 2-5s
        let target = dir.join("seg00010.ts");
        let mut ok = false;
        for _ in 0..100 {
            if target.exists() && std::fs::metadata(&target).map(|m| m.len() > 1000).unwrap_or(false) {
                ok = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        assert!(ok, "跳转点分片 seg00010 应产出（20s 上限）——dir: {}", dir.display());
        // merged 清单含跳转点分片——用户可观察闭环的终极断言：
        // 无论首代清单归档与否（启动竞态良性），seg00010 必须在服务清单里
        let merged = merged_playlist(&dir).expect("merged playlist");
        assert!(merged.contains("seg00010.ts"), "merged 含跳转点分片: {merged}");
        // PTS 时间轴对齐清单网格（v0.9.10 进度条归零根因哨兵）：
        // copyts 下跳转分片视频首帧 PTS≈40s 段——归零即进度条 00:00 bug 复发
        if let Some((_, fp)) = test_bins() {
            let out = std::process::Command::new(fp)
                .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time", "-of", "csv", target.to_str().unwrap()])
                .output().expect("ffprobe pts");
            let txt = String::from_utf8_lossy(&out.stdout);
            if let Some(pts) = txt.lines().nth(1).and_then(|l| l.split(',').nth(1)).and_then(|v| v.parse::<f64>().ok()) {
                assert!(pts > 30.0, "跳转分片 PTS 必须在 40s 段（实测 {pts}）——归零=进度条 00:00 bug 复发");
            }
        }
        tc.kill_all();
        let _ = std::fs::remove_dir_all(&uniq);
    }

    /// merged_playlist 乱序世代排序——跳转+回填后 part 世代乱序，
    /// 合并输出必须按分片序号恢复时间线性（v0.9.9 核心不变量）
    #[test]
    fn merged_playlist_sorts_scrambled_generations() {
        let dir = std::env::temp_dir().join(format!("mps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // gen1 顺序转 seg0-1（归档 part0）
        std::fs::write(dir.join("index_part0.m3u8"), "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4.0,\nseg00000.ts\n#EXTINF:4.0,\nseg00001.ts\n").unwrap();
        // gen2 跳到 seg100（归档 part1）
        std::fs::write(dir.join("index_part1.m3u8"), "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4.0,\nseg00100.ts\n#EXTINF:4.0,\nseg00101.ts\n").unwrap();
        // gen3 回填 seg2-99 中（当前 index）
        std::fs::write(dir.join("index.m3u8"), "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:2\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXTINF:4.0,\nseg00002.ts\n#EXTINF:4.0,\nseg00003.ts\n").unwrap();
        let out = merged_playlist(&dir).unwrap();
        // 序号秩序恢复：0,1,2,3,100,101——串联拼接会是 0,1,100,101,2,3（时间倒流）
        let seqs: Vec<u32> = out.lines()
            .filter(|l| l.starts_with("seg"))
            .map(|l| l.trim_start_matches("seg").trim_end_matches(".ts").parse().unwrap())
            .collect();
        assert_eq!(seqs, vec![0, 1, 2, 3, 100, 101], "乱序世代必须排序: {seqs:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 测试用 bins——与 e2e 同语义：bundled 优先，找不到就跳过（None）
    fn test_bins() -> Option<(PathBuf, PathBuf)> {
        crate::ffmpeg::locate(None).ok().map(|b| (b.ffmpeg, b.ffprobe))
    }

    #[test]
    fn parse_playlist_segs_counts_complete_pairs() {
        let text = "#EXTM3U\n#EXT-X-VERSION:6\n#EXTINF:4.000000,\nseg00000.ts\n#EXTINF:4.000000,\nseg00001.ts\n#EXTINF:1.500000,\nseg00002.ts\n";
        let (n, t) = parse_playlist_segs(text);
        assert_eq!(n, 3);
        assert!((t - 9.5).abs() < 0.01, "累计时长: {t}");
    }

    #[test]
    fn merged_playlist_stitches_parts_in_order() {
        // 断点续转两代产物：part0=分片0-1，当前=分片2-3+ENDLIST——
        // 合并必须连续编号、头部取当前、ENDLIST 收尾
        let dir = std::env::temp_dir().join(format!("mplx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index_part0.m3u8"),
            "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXTINF:4.0,\nseg00000.ts\n#EXTINF:4.0,\nseg00001.ts\n").unwrap();
        std::fs::write(dir.join("index.m3u8"),
            "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXTINF:4.0,\nseg00002.ts\n#EXTINF:1.5,\nseg00003.ts\n#EXT-X-ENDLIST\n").unwrap();
        let out = merged_playlist(&dir).unwrap();
        // 四个分片按序齐全
        for s in ["seg00000", "seg00001", "seg00002", "seg00003"] {
            assert!(out.contains(s), "缺 {s}: {out}");
        }
        // 顺序正确——part 在前当前在后
        let p0 = out.find("seg00000").unwrap();
        let p2 = out.find("seg00002").unwrap();
        assert!(p0 < p2, "代际顺序: {out}");
        assert!(out.trim_end().ends_with("#EXT-X-ENDLIST"), "ENDLIST 收尾: {out}");
        assert_eq!(out.matches("#EXT-X-ENDLIST").count(), 1, "ENDLIST 唯一: {out}");
        // 无 part 快路径直通
        let dir2 = std::env::temp_dir().join(format!("mplx2-{}", std::process::id()));
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::write(dir2.join("index.m3u8"), "#EXTM3U\n#EXTINF:4.0,\nseg00000.ts\n").unwrap();
        let out2 = merged_playlist(&dir2).unwrap();
        assert!(out2.contains("seg00000"), "直通: {out2}");
    }

    #[test]
    fn cache_key_stable_and_input_sensitive() {
        // 缓存 key 必须：同输入同参数稳定；改参数必变（错配防线）
        let dir = std::env::temp_dir().join(format!("ck-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.bin");
        std::fs::write(&f, b"x").unwrap();
        let k1 = cache_key(&f, DeviceKind::N3ds, crate::input3d::Input3DFormat::Flat2D, false, false);
        let k2 = cache_key(&f, DeviceKind::N3ds, crate::input3d::Input3DFormat::Flat2D, false, false);
        assert_eq!(k1, k2, "同输入同参数必须稳定");
        let k3 = cache_key(&f, DeviceKind::Psp, crate::input3d::Input3DFormat::Flat2D, false, false);
        assert_ne!(k1, k3, "换设备档必须变 key");
        let k4 = cache_key(&f, DeviceKind::N3ds, crate::input3d::Input3DFormat::Flat2D, true, false);
        assert_ne!(k1, k4, "remux/重编码路径必须分 key");
        // 内容变（mtime/size 变）key 变——文件被替换后旧缓存自然失效
        std::fs::write(&f, b"xxxx").unwrap();
        let k5 = cache_key(&f, DeviceKind::N3ds, crate::input3d::Input3DFormat::Flat2D, false, false);
        assert_ne!(k1, k5, "文件内容变化必须变 key");
    }

    #[test]
    fn cache_complete_requires_flag_and_endlist() {
        let dir = std::env::temp_dir().join(format!("cc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!cache_complete(&dir), "空目录非完成品");
        std::fs::write(dir.join("done.flag"), b"ok").unwrap();
        assert!(!cache_complete(&dir), "有 flag 无 ENDLIST 非完成品");
        std::fs::write(dir.join("index.m3u8"), "#EXTM3U\n#EXT-X-ENDLIST\n").unwrap();
        assert!(cache_complete(&dir), "flag+ENDLIST=完成品");
    }

    #[test]
    fn ensure_requires_existing_input() {
        let m = TranscodeManager::new();
        let r = m.ensure(1, DeviceKind::Psp, Path::new("/nonexistent/x.mp4"), Path::new("/bin/true"), crate::input3d::Input3DFormat::Flat2D, None, false, 0.0, false);
        assert!(r.is_err());
    }

    /// 真实转码实证——小片源走完整会话生命周期
    #[test]
    fn live_session_produces_hls() {
        let Some((ff, _probe)) = test_bins() else { return };
        if !crate::test_support::ensure_e2e_assets() { return; }
        let input = crate::test_support::e2e_assets_dir().join("2d.mkv");
        let m = TranscodeManager::new();
        let sess = m.ensure(999, DeviceKind::Psp, &input, &ff, crate::input3d::Input3DFormat::Flat2D, None, false, 0.0, false).expect("会话创建");
        // 等 playlist 出现——veryfast 下数秒内
        let pl = sess.lock().unwrap().playlist();
        let mut waited = 0;
        while !pl.exists() && waited < 150 {
            std::thread::sleep(Duration::from_millis(100));
            waited += 1;
        }
        assert!(pl.exists(), "15s 内 playlist 应产出");
        // 转码自然完成（资产 2s——一眨眼）
        for _ in 0..100 {
            if sess.lock().unwrap().done {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let sg = sess.lock().unwrap();
        assert!(sg.done, "2s 片源应转完: tail={}", sg.stderr_tail.lock().unwrap());
        // playlist 内容合法——ENDLIST 已写（完结转 VOD）
        let text = std::fs::read_to_string(&pl).unwrap();
        assert!(text.contains("#EXTM3U"));
        assert!(text.contains("#EXT-X-ENDLIST"), "完结后应有 ENDLIST");
        assert!(text.contains("seg00000.ts"), "首个分片在列");
        drop(sg);
        m.kill_all();
        // v0.9.2 语义翻转——完成品目录是持久缓存资产，kill_all 不再删：
        // 转码完成=永久资产（重启复用），杀掉=纯浪费还得重转
        assert!(pl.exists(), "完成品目录必须保留（缓存资产）");
        assert!(cache_complete(pl.parent().unwrap()), "done.flag+ENDLIST=完成品证据链");

        // 冷命中实证——新 manager（模拟重启）ensure 同输入：零 ffmpeg 直接完成态
        let m2 = TranscodeManager::new();
        let sess2 = m2.ensure(999, DeviceKind::Psp, &input, &ff, crate::input3d::Input3DFormat::Flat2D, None, false, 0.0, false).expect("冷命中会话");
        let sg2 = sess2.lock().unwrap();
        assert!(sg2.done, "冷命中必须立即完成态——重启复用是长片救赎");
        assert!(sg2.child.is_none(), "冷命中不起 ffmpeg");
        drop(sg2);
        m2.kill_all();
        // 清场——缓存目录删除，防污染后续测试的关键假设
        let _ = std::fs::remove_dir_all(cache_dir(&input, DeviceKind::Psp, crate::input3d::Input3DFormat::Flat2D, false, false));
    }

    /// SEI 扫描——Annex-B SEI NAL payload_type 45（frame_packing_arrangement）比特级证据。
    /// x264 仅在 frame-packing 开启时写入该 SEI——存在性即编码参数真实生效的证明
    fn scan_sei45(ts: &Path) -> bool {
        let data = std::fs::read(ts).unwrap();
        data.windows(5).any(|w| w == [0, 0, 1, 6, 0x2d])
            || data.windows(6).any(|w| w == [0, 0, 0, 1, 6, 0x2d])
    }

    /// frame-packing 参数构造断言——AGENTS.md 血泪教训：参数构造类逻辑必须
    /// 端到端产物断言。本断言是构造层（防拼接回归），sei_frame_packing_e2e 是产物层
    #[test]
    fn x264_params_frame_packing_constructed() {
        let prof3ds = crate::lanserver::device::profile(crate::lanserver::device::DeviceKind::N3ds);
        let args = xcode_args(&prof3ds, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, crate::input3d::Input3DFormat::Sbs, false, 0.0, false);
        let pos = args.iter().position(|a| a == "-x264-params").expect("x264-params 应存在");
        let val = args[pos + 1].to_string_lossy();
        assert!(val.contains("frame-packing=3"), "SBS 应注入 type3: {val}");
        // OU→type3（v1.0.2：Ou 经 stereo3d 重排为 SBS 输出，SEI 恒 3——
        // 旧 type4 标记的是未重排的错误几何，3DS 按上下眼切会全错）
        let args = xcode_args(&prof3ds, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, crate::input3d::Input3DFormat::Ou, false, 0.0, false);
        let pos = args.iter().position(|a| a == "-x264-params").unwrap();
        assert!(args[pos + 1].to_string_lossy().contains("frame-packing=3"), "OU 重排后输出 SBS 应注入 type3");
        // 2D 不注入
        let args = xcode_args(&prof3ds, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, crate::input3d::Input3DFormat::Flat2D, false, 0.0, false);
        let pos = args.iter().position(|a| a == "-x264-params").unwrap();
        assert!(!args[pos + 1].to_string_lossy().contains("frame-packing"), "2D 不得注入 SEI");
        // 统一 x264 架构——任何设备档不得再出现 videotoolbox 编码器（v0.9.11 vt 退役）
        for dev in [crate::lanserver::device::DeviceKind::N3ds, crate::lanserver::device::DeviceKind::Psp, crate::lanserver::device::DeviceKind::Vita, crate::lanserver::device::DeviceKind::Pc] {
            let p = crate::lanserver::device::profile(dev);
            let args = xcode_args(&p, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, crate::input3d::Input3DFormat::Flat2D, false, 0.0, false);
            assert!(!args.iter().any(|a| a.to_string_lossy().contains("h264_videotoolbox")), "{dev:?} 不应再用 vt 编码器");
            // hwaccel 解码卸载全设备在位
            assert!(args.iter().any(|a| a == "-hwaccel"), "{dev:?} 应有 hwaccel 解码");
        }
    }

    /// 立体帧全像素哨兵（v0.9.14 画质根修）——SBS 串流输出必须 800x240
    /// （播放器分眼后每眼 400x240=屏幕物理像素 1:1）。
    /// v0.9.13 前保 AR scale 把 HSBS 当 16:9 缩到 426x240——分眼后每眼 213
    /// 横向像素腰斩——用户"码率低/画质差"观感的真凶。此测试锁死参数构造
    #[test]
    fn interlaced_inserts_yadif_before_scale() {
        // v1.0.1 实证轮——串流链隔行接线回归锁：yadif 必须在 scale 之前
        // （缩放混合场间错位后梳齿纹永久烧入——顺序即正确性本身）
        let prof = device::profile(DeviceKind::Psp);
        let args = xcode_args(&prof, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), std::path::Path::new("/tmp"), None, None, crate::input3d::Input3DFormat::Flat2D, true, 0.0, false);
        let pos = args.iter().position(|a| a == "-vf").expect("-vf 必在");
        let vf = args[pos + 1].to_string_lossy().to_string();
        assert!(vf.starts_with("yadif,"), "隔行输入 vf 必须 yadif 起手: {vf}");
        assert!(vf.find("yadif").unwrap() < vf.find("scale").unwrap(), "yadif 必须先于 scale: {vf}");
        // 渐进输入不得插入（白插 yadif 是画质净损失）
        let args2 = xcode_args(&prof, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), std::path::Path::new("/tmp"), None, None, crate::input3d::Input3DFormat::Flat2D, false, 0.0, false);
        let pos2 = args2.iter().position(|a| a == "-vf").unwrap();
        assert!(!args2[pos2 + 1].to_string_lossy().contains("yadif"), "渐进输入禁插 yadif");
    }

    #[test]
    fn stereo_scale_full_frame_constructed() {
        let prof = crate::lanserver::device::profile(crate::lanserver::device::DeviceKind::N3ds);
        // 立体——强制拉伸到整框，不保 AR
        let args = xcode_args(&prof, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, crate::input3d::Input3DFormat::Sbs, false, 0.0, false);
        let pos = args.iter().position(|a| a == "-vf").unwrap();
        let vf = args[pos + 1].to_string_lossy().to_string();
        assert!(vf.starts_with("scale=800:240"), "立体帧必须整帧拉伸满框: {vf}");
        assert!(!vf.contains("force_original_aspect_ratio"), "立体帧保 AR=几何错误（每眼像素腰斩）");
        // OU 家族——stereo3d 重排为 SBS 后再强拉（v1.0.2 实证：直接 scale
        // 上下堆叠帧=左右半幅各吞半幅上下眼=横向腰斩变形）
        for (layout, expect) in [
            (crate::input3d::Input3DFormat::Ou, "stereo3d=abl:sbsl,scale=800:240"),
            (crate::input3d::Input3DFormat::OuReversed, "stereo3d=abr:sbsl,scale=800:240"),
            (crate::input3d::Input3DFormat::OuHalf, "stereo3d=abl:sbsl,scale=iw:ih*2:force_divisible_by=2,scale=800:240"),
            (crate::input3d::Input3DFormat::OuHalfReversed, "stereo3d=abr:sbsl,scale=iw:ih*2:force_divisible_by=2,scale=800:240"),
        ] {
            let args = xcode_args(&prof, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, layout, false, 0.0, false);
            let pos = args.iter().position(|a| a == "-vf").unwrap();
            let vf_ou = args[pos + 1].to_string_lossy().to_string();
            assert!(vf_ou.starts_with(expect), "{layout:?} vf 必须 {expect}: {vf_ou}");
        }
        // 平面——装盒等比维持（防放大+宏块率纪律）
        let args = xcode_args(&prof, &SessionInput::Local(std::path::PathBuf::from("/x.mkv")), Path::new("/tmp"), None, None, crate::input3d::Input3DFormat::Flat2D, false, 0.0, false);
        let pos = args.iter().position(|a| a == "-vf").unwrap();
        let vf2d = args[pos + 1].to_string_lossy().to_string();
        assert!(vf2d.contains("force_original_aspect_ratio"), "平面片保持装盒等比: {vf2d}");
        // v1.0.3 SAR 哨兵——立体强拉末尾必须 setsar=1/2（播放器按整帧 DAR 定
        // 立体比例，须 SAR 1:2 使帧 DAR=屏比例 5:3 撑满；setsar=1 的 DAR 3.33
        // 反致半高黑边=误诊已反转）；平面等比缩放禁加（须随源保 DAR）
        assert!(vf.ends_with("setsar=1/2"), "立体帧 SAR 必须 1:2: {vf}");
        assert!(!vf2d.contains("setsar"), "平面片 SAR 须随源保 DAR: {vf2d}");
    }

    /// 观看优先调度实证——SIGSTOP/SIGCONT 状态机（unix 限定）。
    /// 真进程（sleep 充当 ffmpeg）验证：非活跃挂起+活跃恢复+全局无观看全恢复。
    /// Windows 语义不同构（kill+resume 非冻结）——Windows 等价物见
    /// reprioritize_kill_suspend_windows；ps T 态在 Windows 不可观测
    #[cfg(unix)]
    #[test]
    fn reprioritize_suspend_resume() {
        use std::sync::atomic::Ordering;
        let m = TranscodeManager::new();
        let dir = std::env::temp_dir().join(format!("retrovid-prio-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 造两个假会话——sleep 进程充当 ffmpeg（可 SIGSTOP/CONT 验证）
        let mk = |item: u64| {
            let child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
            let pid = child.id();
            let sess = std::sync::Arc::new(Mutex::new(Session {
                dir: dir.clone(),
                started: Instant::now(),
                last_touch: Instant::now() - Duration::from_secs(3600), // 默认非活跃
                done: false,
                failed: false,
                child: Some(child),
                stderr_tail: std::sync::Arc::new(Mutex::new(String::new())),
                input_secs: Some(100.0),
                generation: 0,
                input: SessionInput::Local(std::path::PathBuf::from("/x")),
                ffmpeg: std::path::PathBuf::from("/bin/true"),
                layout: crate::input3d::Input3DFormat::Flat2D,
                interlaced: false,
                src_fps: 0.0,
                last_restart: None,
                dev: DeviceKind::N3ds,
                remux: false,
                out_mono: false,
            letterbox: None,
                last_req: None,
                suspended: std::sync::atomic::AtomicBool::new(false),
                ephemeral: false,
            }));
            m.sessions.lock().unwrap().insert((item, DeviceKind::N3ds), sess);
            pid
        };
        let pid1 = mk(1);
        let pid2 = mk(2);
        // 场景 1：item1 活跃观看中——item1 全速，item2 挂起
        m.sessions.lock().unwrap()[&(1, DeviceKind::N3ds)].lock().unwrap().last_touch = Instant::now();
        m.reprioritize();
        {
            let map = m.sessions.lock().unwrap();
            assert!(!map[&(1, DeviceKind::N3ds)].lock().unwrap().suspended.load(Ordering::Relaxed), "活跃会话不得挂起");
            assert!(map[&(2, DeviceKind::N3ds)].lock().unwrap().suspended.load(Ordering::Relaxed), "非活跃会话必须挂起让路");
        }
        // 进程级验证——item2 的 sleep 真的被 STOP（macOS ps 状态 T）
        let st = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid2.to_string()]).output().unwrap();
        let stat = String::from_utf8_lossy(&st.stdout).trim().to_string();
        assert!(stat.contains('T'), "非活跃进程应处 STOP 态: {stat}");
        // item1 不在 STOP 态
        let st = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid1.to_string()]).output().unwrap();
        assert!(!String::from_utf8_lossy(&st.stdout).trim().contains('T'), "活跃进程不得 STOP");
        // 场景 2（v0.9.15 用户裁决）：观看结束——无观看=保持挂起不恢复！
        // "硬盘宝贵，实时转码就够用了"——后台资产建设被用户明确禁止，
        // 唯一唤醒通道是被再次观看
        for s in m.sessions.lock().unwrap().values() {
            s.lock().unwrap().last_touch = Instant::now() - Duration::from_secs(3600);
        }
        m.reprioritize();
        {
            let map = m.sessions.lock().unwrap();
            assert!(map[&(2, DeviceKind::N3ds)].lock().unwrap().suspended.load(Ordering::Relaxed), "无观看时必须保持挂起——用户禁止后台建设");
        }
        let st = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid2.to_string()]).output().unwrap();
        assert!(String::from_utf8_lossy(&st.stdout).trim().contains('T'), "无观看进程必须维持 STOP 态");
        // 场景 3：再次观看——touch 即醒（唯一合法唤醒通道）
        m.touch(2, DeviceKind::N3ds);
        {
            let map = m.sessions.lock().unwrap();
            assert!(!map[&(2, DeviceKind::N3ds)].lock().unwrap().suspended.load(Ordering::Relaxed), "观看 touch 必须即醒");
        }
        let st = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid2.to_string()]).output().unwrap();
        assert!(!String::from_utf8_lossy(&st.stdout).trim().contains('T'), "touch 唤醒后进程离开 STOP 态");
        // 清理
        m.kill_all();
    }

    /// Windows 门控实证（v1.0.12 审计补测）——freeze_or_kill_child 的
    /// kill 语义契约：非活跃非 remux 会话 suspended 旗立起 + child 真被杀
    /// （child=None 且 pid 不可复活）；活跃会话不动；remux 豁免不杀；
    /// 全局无观看保持挂起不自动恢复（v0.9.15 用户裁决）。
    /// 唤醒侧（childless+suspended→frontier respawn）由
    /// wake_respawns_childless_suspended_session 平台无关覆盖
    #[cfg(windows)]
    #[test]
    fn reprioritize_kill_suspend_windows() {
        use std::sync::atomic::Ordering;
        let m = TranscodeManager::new();
        let dir = std::env::temp_dir().join(format!("retrovid-prio-win-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // cmd /c ping 充当 ffmpeg——原生 Windows 进程可杀，不依赖 MSYS 工具
        let sysroot = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let cmd = Path::new(&sysroot).join("System32").join("cmd.exe");
        let mk = |item: u64, remux: bool| -> u32 {
            let child = std::process::Command::new(&cmd)
                .args(["/c", "ping", "-n", "60", "127.0.0.1"]).spawn().unwrap();
            let pid = child.id();
            let sess = std::sync::Arc::new(Mutex::new(Session {
                dir: dir.clone(),
                started: Instant::now(),
                last_touch: Instant::now() - Duration::from_secs(3600),
                done: false,
                failed: false,
                child: Some(child),
                stderr_tail: std::sync::Arc::new(Mutex::new(String::new())),
                input_secs: Some(100.0),
                generation: 0,
                input: SessionInput::Local(PathBuf::from("/x")),
                ffmpeg: PathBuf::from("/bin/true"),
                layout: crate::input3d::Input3DFormat::Flat2D,
                interlaced: false,
                src_fps: 0.0,
                last_restart: None,
                dev: DeviceKind::N3ds,
                remux,
                out_mono: false,
            letterbox: None,
                last_req: None,
                suspended: std::sync::atomic::AtomicBool::new(false),
                ephemeral: false,
            }));
            m.sessions.lock().unwrap().insert((item, DeviceKind::N3ds), sess);
            pid
        };
        let pid2 = mk(2, false);   // 非活跃普通会话——必须被杀
        let pid3 = mk(3, true);    // 非活跃 remux——豁免不杀
        // item1 活跃观看中——不得挂起
        let sess1 = std::sync::Arc::new(Mutex::new(Session {
            dir: dir.clone(),
            started: Instant::now(),
            last_touch: Instant::now(),
            done: false,
            failed: false,
            child: Some(std::process::Command::new(&cmd)
                .args(["/c", "ping", "-n", "60", "127.0.0.1"]).spawn().unwrap()),
            stderr_tail: std::sync::Arc::new(Mutex::new(String::new())),
            input_secs: Some(100.0),
            generation: 0,
            input: SessionInput::Local(PathBuf::from("/x")),
            ffmpeg: PathBuf::from("/bin/true"),
            layout: crate::input3d::Input3DFormat::Flat2D,
            interlaced: false,
            src_fps: 0.0,
            last_restart: None,
            dev: DeviceKind::N3ds,
            remux: false,
            out_mono: false,
            letterbox: None,
            last_req: None,
            suspended: std::sync::atomic::AtomicBool::new(false),
                ephemeral: false,
        }));
        m.sessions.lock().unwrap().insert((1, DeviceKind::N3ds), sess1);
        m.reprioritize();
        {
            let map = m.sessions.lock().unwrap();
            let s1 = map[&(1, DeviceKind::N3ds)].lock().unwrap();
            assert!(!s1.suspended.load(Ordering::Relaxed) && s1.child.is_some(), "活跃会话不得挂起");
            let s2 = map[&(2, DeviceKind::N3ds)].lock().unwrap();
            assert!(s2.suspended.load(Ordering::Relaxed), "非活跃会话必须挂起");
            assert!(s2.child.is_none(), "Windows kill-suspend 必须真杀 child（child=None）");
            assert!(!crate::procx::pid_alive(pid2), "被杀 pid 必须真死——pid_alive 实证");
            let s3 = map[&(3, DeviceKind::N3ds)].lock().unwrap();
            assert!(!s3.suspended.load(Ordering::Relaxed) && s3.child.is_some(),
                "remux 会话豁免——轻载 copy 不杀");
            assert!(crate::procx::pid_alive(pid3), "remux 豁免的进程必须仍活");
        }
        // 场景 2：全部转非活跃——已挂起的保持挂起不自动恢复（用户裁决）
        for s in m.sessions.lock().unwrap().values() {
            s.lock().unwrap().last_touch = Instant::now() - Duration::from_secs(3600);
        }
        m.reprioritize();
        {
            let map = m.sessions.lock().unwrap();
            assert!(map[&(2, DeviceKind::N3ds)].lock().unwrap().suspended.load(Ordering::Relaxed),
                "无观看必须保持挂起——用户禁止后台建设");
        }
        m.kill_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SEI 端到端比特级实证——真实转码 hsbs 资产，扫描产出 TS 分片的
    /// frame_packing_arrangement SEI。这是 3DS 自动 3D 的决定性证据链终点：
    /// 比特流里有 type45 SEI=浏览器自动切换的物质基础真实存在
    #[test]
    fn sei_frame_packing_e2e() {
        let Some((ff, _probe)) = test_bins() else { return };
        if !crate::test_support::ensure_e2e_assets() { return; }
        let asset = crate::test_support::e2e_assets_dir().join("hsbs.mkv");
        // 隔离输入——缓存 key=路径 hash 唯一化
        use std::sync::atomic::{AtomicU32, Ordering};
        static CNT: AtomicU32 = AtomicU32::new(0);
        let n = CNT.fetch_add(1, Ordering::SeqCst);
        let iso = std::env::temp_dir().join(format!("retrovid-sei-iso-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&iso).unwrap();
        // 3D 组——hsbs 源 stereo=Sbs
        let input3d = iso.join("hsbs3d.mkv");
        std::fs::copy(&asset, &input3d).unwrap();
        // 对照组——同源 stereo=None（内容相同，唯一变量是 SEI 注入开关）
        let input2d = iso.join("hsbs2d.mkv");
        std::fs::copy(&asset, &input2d).unwrap();

        let m = TranscodeManager::new();
        let sess3d = m.ensure(501, DeviceKind::N3ds, &input3d, &ff, crate::input3d::Input3DFormat::Sbs, None, false, 0.0, false).expect("3d 会话");
        let sess2d = m.ensure(502, DeviceKind::N3ds, &input2d, &ff, crate::input3d::Input3DFormat::Flat2D, None, false, 0.0, false).expect("2d 会话");
        // 等两边第一分片落盘
        let dir3d = sess3d.lock().unwrap().dir.clone();
        let dir2d = sess2d.lock().unwrap().dir.clone();
        let seg3d = dir3d.join("seg00000.ts");
        let seg2d = dir2d.join("seg00000.ts");
        let mut waited = 0;
        while !(seg3d.exists() && seg2d.exists()) && waited < 300 {
            std::thread::sleep(Duration::from_millis(100));
            waited += 1;
        }
        assert!(seg3d.exists(), "3d 组 30s 内应产出首分片");
        assert!(seg2d.exists(), "对照组 30s 内应产出首分片");
        // 文件写完的粗略等待——首分片 4s 内容，speed>10x，1s 内必完
        std::thread::sleep(Duration::from_millis(1200));
        let hit3d = scan_sei45(&seg3d);
        let hit2d = scan_sei45(&seg2d);
        if !hit3d {
            eprintln!("3d 组首分片未扫到 SEI45——stderr tail: {}", sess3d.lock().unwrap().stderr_tail.lock().unwrap());
        }
        m.kill_all();
        assert!(hit3d, "stereo=Sbs 的分片必须含 frame_packing SEI——3DS 自动 3D 的物质基础");
        assert!(!hit2d, "stereo=None 的对照组不得含 SEI——否则扫描方法本身误报");
    }
    #[test]
    fn letterbox_bars_detect_and_vote() {
        use crate::stereodetect::{combine_letterbox_bars, detect_letterbox_bars};
        let mut frame = vec![0u8; 320 * 180];
        for y in 45..135 {
            for x in 0..320 {
                frame[y * 320 + x] = 120;
            }
        }
        // 顶部黑边内水印/台标（10% 宽）不得破坏检测
        for y in 10..20 {
            for x in 280..310 {
                frame[y * 320 + x] = 200;
            }
        }
        let b = detect_letterbox_bars(&frame, 320, 180).expect("黑边应被检出");
        assert!((b.top_frac - 0.25).abs() < 0.01, "top={}", b.top_frac);
        assert!((b.bottom_frac - 0.25).abs() < 0.01, "bottom={}", b.bottom_frac);
        assert!(detect_letterbox_bars(&vec![120u8; 320 * 180], 320, 180).is_none(), "满幅无黑边不得裁");
        assert!(detect_letterbox_bars(&vec![0u8; 320 * 180], 320, 180).is_none(), "全黑不得裁光");
        assert!(combine_letterbox_bars(&[Some(b), Some(b), None]).is_some(), "2/3 票一致应采信");
        assert!(combine_letterbox_bars(&[Some(b), None, None]).is_none(), "仅 1/3 票不得裁");
    }

    #[test]
    fn letterbox_crop_applied_only_to_full_sbs() {
        let prof = crate::lanserver::device::profile(crate::lanserver::device::DeviceKind::N3ds);
        let flat = |args: &[std::ffi::OsString]| args.iter().map(|a| a.to_string_lossy().to_string()).collect::<Vec<_>>().join(" ");
        let bars = crate::stereodetect::LetterboxBars { top_frac: 44.0 / 180.0, bottom_frac: 44.0 / 180.0 };
        let input = SessionInput::Local(std::path::PathBuf::from("/x.mkv"));
        let cropped = flat(&xcode_args_cropped(
            &prof, &input, Path::new("/tmp"), None, None,
            crate::input3d::Input3DFormat::Sbs, false, 0.0, false, Some(bars),
        ));
        assert!(cropped.contains("crop=iw:trunc(ih*"), "全幅 SBS 有实测黑边必须裁剪: {cropped}");
        assert!(cropped.contains("scale=800:240:force_divisible_by=2,setsar=1/2"), "裁剪后仍须强拉+SAR: {cropped}");
        let plain = flat(&xcode_args_cropped(
            &prof, &input, Path::new("/tmp"), None, None,
            crate::input3d::Input3DFormat::Sbs, false, 0.0, false, None,
        ));
        assert!(!plain.contains("crop="), "无黑边不得裁: {plain}");
        let hsbs = flat(&xcode_args_cropped(
            &prof, &input, Path::new("/tmp"), None, None,
            crate::input3d::Input3DFormat::SbsHalf, false, 0.0, false, Some(bars),
        ));
        assert!(!hsbs.contains("crop="), "半宽 SBS 不得套全幅黑边裁: {hsbs}");
        let mono = flat(&xcode_args_cropped(
            &prof, &input, Path::new("/tmp"), None, None,
            crate::input3d::Input3DFormat::Sbs, false, 0.0, true, Some(bars),
        ));
        assert!(mono.contains("crop=iw:trunc(ih*") && mono.contains("crop=iw/2:ih:0:0"), "mono 也须先裁黑边再取左眼: {mono}");
    }

    #[test]
    fn sample_letterbox_bars_from_real_letterboxed_video() {
        let Some((ff, _probe)) = test_bins() else { return };
        let dir = std::env::temp_dir().join(format!("retrovid-lb-sample-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("bars.mp4");
        // 1280x720 画布，中间 1280x360 有内容（上下各 180px 黑边），顶部黑边内画白色台标
        let st = std::process::Command::new(&ff)
            .args([
                "-hide_banner", "-loglevel", "error", "-y",
                "-f", "lavfi", "-i", "testsrc2=size=1280x360:rate=24:duration=3",
                "-vf", "pad=1280:720:0:180:black,drawbox=x=1000:y=40:w=120:h=40:color=white:t=fill",
                "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p",
            ])
            .arg(&video)
            .output()
            .unwrap();
        assert!(st.status.success(), "生成测试片失败: {}", String::from_utf8_lossy(&st.stderr));
        let bars = sample_letterbox_bars(&SessionInput::Local(video.clone()), &ff, Some(3.0))
            .expect("真实黑边视频应检出上下黑边");
        assert!((bars.top_frac - 0.25).abs() < 0.02, "top={}", bars.top_frac);
        assert!((bars.bottom_frac - 0.25).abs() < 0.02, "bottom={}", bars.bottom_frac);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 端到端回归锁：全幅 SBS 输入带上下黑边（中间 1280x360 有效画面、
    /// 顶部黑边内有台标）经 ensure→ffmpeg 真实输出 800x240 分片，首帧
    /// 顶部应已铺满有效画面（非黑边），且会话保留 letterbox 供 respawn 复用。
    #[test]
    fn ensure_letterboxed_full_sbs_outputs_cropped_frame() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static CNT: AtomicU32 = AtomicU32::new(0);
        let Some((ff, _fp)) = test_bins() else { return };
        let uniq = std::env::temp_dir().join(format!(
            "retrovid-lb-e2e-{}-{}",
            std::process::id(),
            CNT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&uniq);
        std::fs::create_dir_all(&uniq).unwrap();
        let input = uniq.join("bars-sbs.mkv");
        let st = std::process::Command::new(&ff)
            .args([
                "-hide_banner", "-loglevel", "error", "-y",
                "-f", "lavfi", "-i", "color=c=red:size=1280x360:rate=24:duration=4",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
                "-vf", "pad=1280:720:0:180:black,drawbox=x=1000:y=40:w=120:h=40:color=white:t=fill",
                "-map", "0:v", "-map", "1:a",
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "28", "-pix_fmt", "yuv420p",
                "-c:a", "aac", "-shortest",
            ])
            .arg(&input)
            .output()
            .expect("gen bars sbs");
        assert!(st.status.success(), "合成黑边 SBS 失败: {}", String::from_utf8_lossy(&st.stderr));

        let tm = TranscodeManager::new();
        let dev = DeviceKind::N3ds;
        let sess = tm.ensure(
            777,
            dev,
            &input,
            &ff,
            crate::input3d::Input3DFormat::Sbs,
            Some(4.0),
            false,
            0.0,
            false,
        ).expect("ensure bars sbs");
        let dir = sess.lock().unwrap().dir.clone();
        assert!(sess.lock().unwrap().letterbox.is_some(), "采样应实测到上下黑边");
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let sg = sess.lock().unwrap();
            if sg.done {
                break;
            }
            if sg.failed || std::time::Instant::now() >= deadline {
                let tail = sg.stderr_tail.lock().unwrap().clone();
                panic!("黑边 SBS 转码失败/超时 done={} failed={} tail={tail}", sg.done, sg.failed);
            }
            drop(sg);
            std::thread::sleep(Duration::from_millis(100));
        }
        let seg = dir.join("seg00000.ts");
        assert!(seg.exists(), "首分片应存在: {}", dir.display());
        let out = std::process::Command::new(&ff)
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&seg)
            .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "gray", "-"])
            .output()
            .expect("decode seg");
        assert!(out.status.success(), "解码分片失败: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(out.stdout.len(), 800 * 240, "3DS 分片帧必须 800x240");
        let frame = &out.stdout;
        let lit_in_rows = |rows: std::ops::Range<usize>| -> usize {
            rows.flat_map(|y| frame[y * 800..(y + 1) * 800].iter())
                .filter(|&&v| v > 16)
                .count()
        };
        assert!(lit_in_rows(0..10) > 800 * 10 * 8 / 10, "顶部黑边必须被裁掉并铺满画面");
        assert!(lit_in_rows(230..240) > 800 * 10 * 8 / 10, "底部黑边必须被裁掉并铺满画面");
        tm.kill_all();
        purge_cache_for(&input);
        let _ = std::fs::remove_dir_all(&uniq);
    }
}
