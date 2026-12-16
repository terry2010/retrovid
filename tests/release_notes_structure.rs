//! release notes 结构门禁（v1.0.6 起用户裁决：固定两段式=升级公告+安装指南）。
//! 这是"以后每次升级都要显示升级公告"的机械执法点——macOS CI 全量测试
//! 在 release job 之前运行，契约违反=发版在出仓前爆炸而非发出去才发现。
//!
//! 执法对象：v1.0.6 起的 notes 文件（更老版本 grandfathered 不追溯）。
//! 契约：
//!   ①三语公告配对标记 `<!-- announcement:{en,zh,ja}:start/end -->` 齐备且非空
//!   ②extract_announcement.py --check 退出码 0（脚本本体正确性的活体验）
//!   ③打包预算内（服务端 PublishIn notes 上限 4000 的余量约束）

use std::path::PathBuf;
use std::process::Command;

mod common;
use common::python_cmd;

fn notes_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("release-notes")
}

/// 文件名版本号解析——v1.0.5.md → (1,0,5)；非语义名（first-launch-appendix 等）跳过
fn parse_version(name: &str) -> Option<(u32, u32, u32)> {
    let stem = name.strip_prefix('v')?.strip_suffix(".md")?;
    let mut it = stem.split('.');
    Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?))
}

fn governed_files() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(notes_dir()).unwrap().flatten() {
        let p = e.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
        if let Some(v) = parse_version(name) {
            // v1.0.6 起的文件受两段式契约约束（v1.0.5 标记已植入但发布于契约前，
            // 结构上同样满足——故门槛放在 (1,0,5) 含）
            if v >= (1, 0, 5) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

#[test]
fn governed_notes_have_trilingual_announcement_markers() {
    let files = governed_files();
    assert!(!files.is_empty(), "release-notes/ 应有受契约约束的文件（v1.0.5+）");
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        for lang in ["en", "zh", "ja"] {
            let start = format!("<!-- announcement:{lang}:start -->");
            let end = format!("<!-- announcement:{lang}:end -->");
            assert!(text.contains(&start), "{}: 缺 {lang} 公告 start 标记", f.display());
            assert!(text.contains(&end), "{}: 缺 {lang} 公告 end 标记", f.display());
            // 区间非空——空公告等于没有公告
            let si = text.find(&start).unwrap() + start.len();
            let ei = text.find(&end).unwrap();
            assert!(si < ei && !text[si..ei].trim().is_empty(),
                    "{}: {lang} 公告段为空", f.display());
        }
    }
}

#[test]
fn extractor_accepts_every_governed_file() {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/extract_announcement.py");
    for f in governed_files() {
        // --check 模式：契约校验的活体执行（标记配对/非空/预算三重判定）
        let out = Command::new(python_cmd())
            .arg(&script).arg("--check").arg(&f)
            .output().expect("python 解释器应可用（提取器依赖）");
        assert!(out.status.success(),
                "{}: extract_announcement --check 失败: {}",
                f.display(), String::from_utf8_lossy(&out.stderr));
        // --json 模式：产出必须是含 en/zh/ja 三键的可解析 JSON（publish 载荷直通）
        let out = Command::new(python_cmd())
            .arg(&script).arg("--json").arg(&f)
            .output().unwrap();
        assert!(out.status.success());
        let v: serde_json::Value = serde_json::from_slice(&out.stdout)
            .expect("--json 输出必须可解析");
        let obj = v.as_object().expect("输出必须是对象");
        for lang in ["en", "zh", "ja"] {
            assert!(obj.get(lang).and_then(|b| b.as_str()).is_some_and(|b| !b.is_empty()),
                    "{}: --json 缺 {lang} 非空段", f.display());
        }
    }
}

#[test]
fn extractor_rejects_broken_contract() {
    // 阴性对照——缺 ja 标记的文件必须被拒（门禁不是橡皮图章）
    let dir = std::env::temp_dir().join(format!("retrovid-notes-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let broken = dir.join("v9.9.9.md");
    std::fs::write(&broken, "## English\n\n<!-- announcement:en:start -->\n- x\n<!-- announcement:en:end -->\n").unwrap();
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/extract_announcement.py");
    let out = Command::new(python_cmd()).arg(&script).arg("--check").arg(&broken).output().unwrap();
    assert!(!out.status.success(), "缺 zh/ja 标记的文件必须被拒");
    let _ = std::fs::remove_dir_all(&dir);
}

/// v1.0.10 彻底方案的机械执法：提取产物的**纯文本无残留**断言。
/// 弹窗是纯文本渲染——markdown 语法（`**`/反引号/`](`）一旦漏进 API，
/// 用户看到字面符号。规范化若有漏网，此门爆炸强制处理而非静默带病。
#[test]
fn extracted_segments_contain_no_markdown_residue() {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/extract_announcement.py");
    for f in governed_files() {
        let out = Command::new(python_cmd()).arg(&script).arg("--json").arg(&f).output().unwrap();
        assert!(out.status.success());
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        for (lang, body) in v.as_object().unwrap() {
            let b = body.as_str().unwrap();
            assert!(!b.contains("**"), "{}[{lang}]: 残留粗体标记 **——规范化漏网: {b}", f.display());
            assert!(!b.contains('`'), "{}[{lang}]: 残留反引号: {b}", f.display());
            assert!(!b.contains("]("), "{}[{lang}]: 残留链接语法 ](: {b}", f.display());
            assert!(!b.contains('\x00'), "{}[{lang}]: 残留占位控制符: {b}", f.display());
            assert!(!b.contains("<!--"), "{}[{lang}]: 残留 HTML 注释: {b}", f.display());
        }
    }
}

/// 规范化转换的端到端对照实证——重型 markdown 输入进提取器，
/// 逐条验证输出纯文本语义正确（不满足于"无残留"，要"转换正确"）。
#[test]
fn markdown_normalization_end_to_end() {
    let dir = std::env::temp_dir().join(format!("retrovid-mdnorm-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fixture = dir.join("v9.9.9.md");
    // 重型输入：粗体/链接/反引号/snake_case 陷阱/HTML 注释全覆盖
    let en = "- **Bold feature** — run `brew upgrade` now\n- see [the guide](https://example.com/g) for fit_window_size details\n";
    let zh = "- **粗体功能**——运行 `brew upgrade`\n";
    let ja = "- **太字機能**——`brew upgrade` を実行\n";
    let mut text = String::new();
    for (lang, body) in [("en", en), ("zh", zh), ("ja", ja)] {
        text.push_str(&format!("<!-- announcement:{lang}:start -->\n{body}<!-- announcement:{lang}:end -->\n\n"));
    }
    std::fs::write(&fixture, &text).unwrap();

    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/extract_announcement.py");
    let out = Command::new(python_cmd()).arg(&script).arg("--json").arg(&fixture).output().unwrap();
    assert!(out.status.success(), "提取失败: {}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let en_out = v["en"].as_str().unwrap();
    assert!(en_out.contains("- Bold feature — run brew upgrade now"),
            "粗体剥除+代码剥反引号应并存，实得: {en_out}");
    assert!(en_out.contains("see the guide (https://example.com/g) for fit_window_size details"),
            "链接应转为 text (url) 且 snake_case 完整保留，实得: {en_out}");
    assert!(!en_out.contains("**"), "无粗体残留: {en_out}");
    let zh_out = v["zh"].as_str().unwrap();
    assert!(zh_out.contains("粗体功能"), "zh 粗体内容保留: {zh_out}");
    assert!(!zh_out.contains("**"), "zh 无残留: {zh_out}");
    let _ = std::fs::remove_dir_all(&dir);
}
