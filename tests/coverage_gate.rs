//! check_coverage.py 门禁自测——门禁的门禁（v1.0.10 后审计轮元缺口修复）。
//! 门禁脚本若被改坏（正则漂移/列位误判）会静默失效或误判——与
//! release_notes_structure 对 extract_announcement 的夹具验证同标准：
//! 阳性（真实形状通过）/阴性（低值拒收）/缺行（清单不同步拒收）三对照。

use std::path::PathBuf;
use std::process::Command;

mod common;
use common::python_cmd;

fn script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/check_coverage.py")
}

fn fixture(dir: &std::path::Path, total_lines: &str, worker_lines: &str) -> PathBuf {
    // 与 cargo llvm-cov --summary-only 输出同构的最小夹具——列位即契约：
    // name regions missed cover% funcs missed exec% lines missed lines-cover% ...
    let row = |name: &str, cover: &str| format!(
        "{name:<32}100 10 90.00% 10 1 90.00% 100 10 {cover} 0 0 -\n"
    );
    let mut text = String::from("Filename Regions Missed Cover\ntotal-placeholder\n");
    for m in [
        "ffmpeg/command.rs", "ffmpeg/probe.rs", "ffmpeg/progress.rs", "input3d.rs",
        "lanserver/transcode.rs", "selfupdate.rs", "queue.rs", "subtitles/ass_generate.rs",
    ] {
        text.push_str(&row(m, "95.00%"));
    }
    text.push_str(&row("worker.rs", worker_lines));
    text.push_str(&row("TOTAL", total_lines));
    let f = dir.join("cov.txt");
    std::fs::write(&f, text).unwrap();
    f
}

fn run(f: &std::path::Path) -> std::process::Output {
    Command::new(python_cmd()).arg(script()).arg(f).output().expect("python 解释器应可用（python3/python/py 任一）")
}

#[test]
fn gate_accepts_healthy_coverage() {
    let dir = std::env::temp_dir().join(format!("covgate-ok-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = run(&fixture(&dir, "88.69%", "90.30%"));
    assert!(out.status.success(),
            "健康形状必须通过: {}", String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_rejects_low_total_and_low_key_module() {
    let dir = std::env::temp_dir().join(format!("covgate-bad-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 双低：总体 80<85 且 worker 75<88——两个维度都必须被咬住
    let out = run(&fixture(&dir, "80.00%", "75.00%"));
    assert!(!out.status.success(), "低覆盖必须被拒（阴性对照——门禁不是橡皮图章）");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("80.0") && err.contains("worker.rs"),
            "失败输出须点名违规项: {err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_rejects_missing_key_module_row() {
    let dir = std::env::temp_dir().join(format!("covgate-miss-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 删掉一个关键模块行——模拟文件改名后门禁清单未同步（防静默漏网）
    let f = fixture(&dir, "90.00%", "90.00%");
    let text = std::fs::read_to_string(&f).unwrap();
    let text: String = text.lines().filter(|ln| !ln.starts_with("worker.rs"))
        .map(|ln| format!("{ln}\n")).collect();
    std::fs::write(&f, text).unwrap();
    let out = run(&f);
    assert!(!out.status.success(), "关键模块行缺失必须被拒");
    assert!(String::from_utf8_lossy(&out.stderr).contains("worker.rs"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_rejects_malformed_file() {
    let dir = std::env::temp_dir().join(format!("covgate-mal-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("cov.txt");
    std::fs::write(&f, "garbage\nno table here\n").unwrap();
    let out = run(&f);
    assert!(!out.status.success(), "无 TOTAL 行的畸形文件必须非零退出");
    let _ = std::fs::remove_dir_all(&dir);
}
