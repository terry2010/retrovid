//! 集成测试共享 helper（v1.0.12 测试重组）——原 coverage_boost*/coverage_wave/
//! ui_interactions/ui_deep_interactions 脚手架文件按语义归位时抽出的公共件。
//! 用法：测试文件顶部 `#[macro_use] mod common;` + `use common::*;`
//! （只用到子集的文件按需取用——dead_code 已放行）
#![allow(dead_code)]
#![allow(unused_macros)]

use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use retrovid::app::AppState;
use retrovid::ffmpeg::FFmpegBins;
use retrovid::ffmpeg::probe::{AudioStreamInfo, ProbeResult, SubtitleStreamInfo};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

/// bundled ffmpeg——locate 失败即 panic（资产型测试前置 ensure_e2e_assets 已挡缺失）
pub fn ffmpeg_bins() -> FFmpegBins {
    retrovid::ffmpeg::locate(None).expect("bundled ffmpeg 必须可用")
}

/// 真实资产 job（hsbs.mkv + 3ds-sbs 预设 + 等 probe 回填）——ffmpeg 缺失返回 None
/// （调用方 `let Some(app) = ... else { return }` skip 语义与原私有版一致）。
/// output_dir 每次调用唯一（pid+原子计数器）——并行测试零互踩，
/// 顺带根治了原 covN-out 共享目录的隐性互踩面
pub fn app_with_real_job() -> Option<AppState> {
    if !retrovid::test_support::ensure_e2e_assets() {
        return None;
    }
    let asset = retrovid::test_support::e2e_assets_dir().join("hsbs.mkv");
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    app.settings.default_preset = "3ds-sbs".into(); // 测试隔离：不依赖本机持久化默认预设
    static CNT: AtomicU32 = AtomicU32::new(0);
    let n = CNT.fetch_add(1, Ordering::SeqCst);
    app.settings.output_dir = std::env::temp_dir().join(format!("retrovid-job-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&app.settings.output_dir).unwrap();
    app.add_files(vec![asset]);
    // v0.5.0 异步 probe——等回填再返回，否则下游 probes.get_mut 全落空
    if let Some(job) = app.queue.jobs.first() {
        let id = job.id;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.probes.contains_key(&id) && std::time::Instant::now() < deadline {
            app.handle_events();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    Some(app)
}

/// 富样例 probe——UI 测试共用底案（多音轨+字幕轨，覆盖下拉/徽章全分支）
pub fn sample_probe() -> ProbeResult {
    ProbeResult {
        duration_secs: 754.0,
        size_bytes: 95_000_000,
        format_name: "matroska,webm".into(),
        width: 1920,
        height: 1080,
        fps: 24.0,
        video_codec: "h264".into(),
        video_pix_fmt: "yuv420p".into(),
        video_profile: "High".into(),
        stereo_mode: None,
        rotation: 0,
        interlaced: false,
        audio_streams: vec![
            AudioStreamInfo { index: 0, abs_index: 1, codec: "aac".into(), channels: 2, language: Some("eng".into()), title: None },
            AudioStreamInfo { index: 1, abs_index: 2, codec: "ac3".into(), channels: 6, language: Some("jpn".into()), title: Some("环绕".into()) },
        ],
        subtitle_streams: vec![
            SubtitleStreamInfo { index: 0, codec: "subrip".into(), language: Some("eng".into()), title: None, is_image: false },
        ],
    }
}

/// 合成 job（无真实媒体）——队列/详情/顶栏面板 UI 测试的轻量底座
pub fn app_with_job() -> AppState {
    retrovid::test_support::isolate_config();
    let mut app = AppState::new();
    app.settings.language = "en".into();
    let id = app.queue.add(PathBuf::from("/tmp/TestVideos.mkv"), "3ds-sbs");
    if let Some(j) = app.queue.get_mut(id) {
        j.duration_us = 754_000_000;
    }
    app.probes.insert(id, sample_probe());
    app.selected = Some(id);
    app
}

/// egui harness 构造——CJK 字体注入已内置（各 UI 测试文件统一入口）
pub fn ui_harness<State>(
    build: impl Fn(&mut egui::Ui, &mut State) + 'static,
    state: State,
) -> Harness<'static, State> {
    let h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .build_ui_state(build, state);
    retrovid::ui::install_cjk_fonts(&h.ctx.clone());
    h
}

/// 定尺寸变体——需要宽视口（下拉/长路径截断）时用
pub fn ui_harness_sized<State>(
    build: impl Fn(&mut egui::Ui, &mut State) + 'static,
    state: State,
    w: f32,
    h: f32,
) -> Harness<'static, State> {
    let mut harness = ui_harness(build, state);
    harness.set_size(egui::vec2(w, h));
    harness
}

/// egui harness 字体注入（自建 Harness 的测试用）
pub fn fonts<State>(h: &mut Harness<'_, State>) {
    let ctx = h.ctx.clone();
    retrovid::ui::install_cjk_fonts(&ctx);
}

/// python 解释器探测——CI/unix 是 `python3`，Windows 裸机通常只有 `python`/`py`
/// （python3.exe 别名并非 Python 官方安装器默认产物）。返回首个 `--version` 成功者；
/// 全缺时回退 "python3"——调用方 expect 的报错信息仍指向最可能的名字
pub fn python_cmd() -> &'static str {
    static CMD: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    *CMD.get_or_init(|| {
        for c in ["python3", "python", "py"] {
            let ok = std::process::Command::new(c)
                .arg("--version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if ok {
                return c;
            }
        }
        "python3"
    })
}

/// 进程内唯一临时目录（pid+tag+原子计数）——资产/输出路径决策类测试共用
pub fn unique_dir(tag: &str) -> PathBuf {
    static CNT: AtomicU32 = AtomicU32::new(0);
    let n = CNT.fetch_add(1, Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("rvtest-{tag}-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// 容错点击——节点不存在返回 false（交互覆盖型测试用；断言型用 assert_exists!）
pub fn click_if_exists(h: &Harness<'_, AppState>, label: &str) -> bool {
    let nodes: Vec<_> = h.query_all_by_label_contains(label).collect();
    if let Some(n) = nodes.first() {
        n.click();
        true
    } else {
        false
    }
}

/// 无尺寸 harness 宏——等价原 boost3/ui_deep 版（测试自调 set_size 者不受影响）
macro_rules! new_harness {
    ($closure:expr, $state:expr) => {{
        let h = $crate::common::ui_harness($closure, $state);
        h
    }};
}

/// 定尺寸 harness 宏——等价原 boost4/5/6 版（宽视口 1000x950）
macro_rules! new_harness_sized {
    ($closure:expr, $state:expr) => {{
        $crate::common::ui_harness_sized($closure, $state, 1000.0, 950.0)
    }};
}

/// 断言节点存在（accesskit label 包含匹配）
macro_rules! assert_exists {
    ($h:expr, $label:expr) => {
        assert!(
            $h.get_all_by_label_contains($label).count() > 0,
            "应存在节点: {}",
            $label
        );
    };
}

/// 点击第一个匹配节点——找不到即 panic（确定性断言型交互用）
macro_rules! click_label {
    ($h:expr, $label:expr) => {
        $h.get_all_by_label_contains($label)
            .next()
            .unwrap_or_else(|| panic!("找不到可点击节点: {}", $label))
            .click();
    };
}
