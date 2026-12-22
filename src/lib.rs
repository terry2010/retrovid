pub mod app;
pub mod ffmpeg;
pub mod i18n;
pub mod lanserver;
pub mod input3d;
pub mod stereodetect;
pub mod presets;
pub mod procx;
pub mod preview;
pub mod queue;
pub mod selfupdate;
pub mod settings;
pub mod subtitles;
pub mod tempclean;
pub mod ui;
pub mod updatecheck;
pub mod worker;

/// 本地时区时分秒（v1.0.1 审计统一）——libc::localtime_r 真时区解析。
/// 此前 app 日志与 server.log 各自手写 `(s/3600)%24` 是 **UTC** 时分秒——
/// UTC+8/+9 用户对照壁钟排查错位 8-9 小时。非 unix 退化 UTC 近似
pub fn local_hms(epoch_secs: i64) -> (u32, u32, u32) {
    #[cfg(unix)]
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&epoch_secs as *const i64, &mut tm);
        (tm.tm_hour as u32, tm.tm_min as u32, tm.tm_sec as u32)
    }
    #[cfg(not(unix))]
    ((epoch_secs / 3600 % 24) as u32, (epoch_secs / 60 % 60) as u32, (epoch_secs % 60) as u32)
}

/// 测试隔离支持（v0.5.0 审计）——harness 测试进程启动时调用一次，
/// 将配置目录重定向到进程专属临时目录，防读写真实用户配置
pub mod test_support {
    use std::path::{Path, PathBuf};
    use std::sync::Once;
    static INIT: Once = Once::new();
    pub fn isolate_config() {
        INIT.call_once(|| {
            let dir = std::env::temp_dir().join(format!("retrovid-test-config-{}", std::process::id()));
            std::fs::create_dir_all(&dir).ok();
            unsafe {
                std::env::set_var("RETROVID_CONFIG_DIR", &dir);
                // headless 闸（v1.0.12 审计修复）：测试进程绝不弹真实 GUI——
                // explorer/open 弹的是 OS 级窗口，且目标目录可能先被
                // tempclean 按死 PID 清扫（retrovid-test-config-<pid> 命中
                // retrovid* 前缀+pid 后缀规则）→ "位置不可用" 弹窗实证。
                // open_in_file_manager 见此 env 直接 Ok(()) 不 spawn
                std::env::set_var("RETROVID_HEADLESS", "1");
            }
        });
    }

    /// e2e 资产目录——tests/e2e.rs 与全部资产消费型测试的共享根。
    /// temp 残留由 tempclean 的 retrovid* 规则顺带清扫（非本目录专属义务）
    pub fn e2e_assets_dir() -> PathBuf {
        let dir = std::env::temp_dir().join("retrovid-e2e-assets");
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// e2e 标准资产幂等生成（v1.0.12 测试治理根修）——
    /// 此前资产只由 tests/e2e.rs 私有 ensure_assets 生成，13 个测试文件只查
    /// exists() 就静默 return：cargo 按名字序跑测试二进制，coverage_*/
    /// app_state 等在 e2e 之前执行——全新机器首跑这批测试全部假绿；
    /// standard.mkv/2d.mp4 更是从未被任何代码生成=永久死测试（实证抓获）。
    /// 语义：ffmpeg 可用→幂等生成全套标准资产（存在且非空即跳过）；
    /// 不可用/生成失败→eprintln 显式说明返回 false（环境跳过保留，不再静默，
    /// 调用方 `if !ensure { return }` 与旧 exists 检查同形）。
    /// OnceLock 每进程至多真跑一次；e2e.rs 私有资产（legacy/rot/vert 等）不在此列
    pub fn ensure_e2e_assets() -> bool {
        static DONE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *DONE.get_or_init(|| {
            let Ok(bins) = crate::ffmpeg::locate(None) else {
                eprintln!("skip: ffmpeg 不可用——e2e 资产无法生成");
                return false;
            };
            let ffmpeg = &bins.ffmpeg;
            let dir = e2e_assets_dir();
            // 文本素材（编码无关先写）
            write_if_missing(&dir.join("embedded.srt"), "1\n00:00:00,500 --> 00:00:03,500\n内嵌字幕测试\n");
            write_if_missing(&dir.join("ext_utf8.srt"), "1\n00:00:00,500 --> 00:00:03,500\n外挂字幕测试ABC\n");
            let gbk = dir.join("ext_gbk.srt");
            if !gbk.exists() {
                let text = "1\n00:00:00,500 --> 00:00:03,500\n中文字幕编码\n";
                let (encoded, _, _) = encoding_rs::GBK.encode(text);
                let _ = std::fs::write(&gbk, encoded);
            }
            let embedded_srt = dir.join("embedded.srt").to_string_lossy().into_owned();
            // 视频资产——配方与原 tests/e2e.rs ensure_assets 逐字一致，
            // 另补 standard.mkv（此前从未生成）与 2d.mp4（faststart——
            // lanserver_it 两例 Range/直发测试的永久死资产）
            let mut ok = true;
            ok &= e2e_gen(ffmpeg, &dir.join("2d.mkv"), &[
                "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=5",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=5",
                "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
            ]);
            ok &= e2e_gen(ffmpeg, &dir.join("2d.mp4"), &[
                "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=5",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=5",
                "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
                "-movflags", "+faststart",
            ]);
            ok &= e2e_gen(ffmpeg, &dir.join("standard.mkv"), &[
                "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=5",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=5",
                "-map", "0:v", "-map", "1:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
            ]);
            ok &= e2e_gen(ffmpeg, &dir.join("sbs.mkv"), &[
                "-y", "-f", "lavfi", "-i", "testsrc2=size=960x540:rate=24:duration=4",
                "-f", "lavfi", "-i", "smptebars=size=960x540:rate=24:duration=4",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
                "-filter_complex", "[0:v][1:v]hstack[out]",
                "-map", "[out]", "-map", "2:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
            ]);
            ok &= e2e_gen(ffmpeg, &dir.join("hsbs.mkv"), &[
                "-y", "-f", "lavfi", "-i", "testsrc2=size=960x540:rate=24:duration=4",
                "-f", "lavfi", "-i", "smptebars=size=960x540:rate=24:duration=4",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
                "-filter_complex", "[0:v][1:v]hstack,scale=iw/2:ih[out]",
                "-map", "[out]", "-map", "2:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
            ]);
            ok &= e2e_gen(ffmpeg, &dir.join("ou.mkv"), &[
                "-y", "-f", "lavfi", "-i", "testsrc2=size=960x540:rate=24:duration=4",
                "-f", "lavfi", "-i", "smptebars=size=960x540:rate=24:duration=4",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
                "-filter_complex", "[0:v][1:v]vstack[out]",
                "-map", "[out]", "-map", "2:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
            ]);
            ok &= e2e_gen(ffmpeg, &dir.join("anaglyph.mkv"), &[
                "-y", "-f", "lavfi", "-i", "testsrc2=size=960x540:rate=24:duration=4",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
                "-filter_complex", "[0:v]hue=s=0.6[out]",
                "-map", "[out]", "-map", "1:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
            ]);
            ok &= e2e_gen(ffmpeg, &dir.join("multi_audio.mkv"), &[
                "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=4",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
                "-filter_complex", "[1:a]volume=0.05[quiet];[2:a]volume=0.9[loud]",
                "-map", "0:v", "-map", "[quiet]", "-map", "[loud]",
                "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
            ]);
            ok &= e2e_gen(ffmpeg, &dir.join("with_subs.mkv"), &[
                "-y", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=24:duration=4",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
                "-i", embedded_srt.as_str(),
                "-map", "0:v", "-map", "1:a", "-map", "2:s",
                "-c:v", "libx264", "-crf", "23", "-c:a", "aac", "-c:s", "srt",
            ]);
            ok &= e2e_gen(ffmpeg, &dir.join("narrow43.mkv"), &[
                "-y", "-f", "lavfi", "-i", "testsrc2=size=640x480:rate=24:duration=4",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=4",
                "-filter_complex", "[0:v]split[a][b];[a][b]hstack[out]",
                "-map", "[out]", "-map", "1:a", "-c:v", "libx264", "-crf", "23", "-c:a", "aac",
            ]);
            if !ok {
                eprintln!("e2e 标准资产生成存在失败项——依赖方将按 skip 处理");
            }
            ok
        })
    }

    fn write_if_missing(path: &Path, content: &str) {
        if !path.exists() {
            let _ = std::fs::write(path, content);
        }
    }

    /// 单资产生成——gen_once 同款语义（存在且非空跳过；空/残缺=失败残留重生成）。
    /// 返回 bool 不 panic——批量资产里单点失败不拖垮整批，调用方按 false skip
    fn e2e_gen(ffmpeg: &Path, path: &Path, args: &[&str]) -> bool {
        if path.exists() && std::fs::metadata(path).map(|m| m.len() > 0).unwrap_or(false) {
            return true;
        }
        let _ = std::fs::remove_file(path);
        let out = std::process::Command::new(ffmpeg)
            .arg("-hide_banner").arg("-loglevel").arg("error")
            .args(args).arg(path)
            .output();
        match out {
            Ok(o) if o.status.success() => true,
            Ok(o) => {
                eprintln!("e2e 资产合成失败 {}: {}", path.display(),
                    String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or(""));
                false
            }
            Err(e) => {
                eprintln!("e2e 资产合成 spawn 失败 {}: {e}", path.display());
                false
            }
        }
    }
}
