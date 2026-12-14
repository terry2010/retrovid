//! i18n 完整性机械门禁（v1.0.1 审计补建）——三语硬性规则的可执行化。
//! 此前规则宣称"测试门禁不放行"但实际只有抽查——本测试是真门禁：
//! ①UI 代码直接引用的每个字面 key 必须在 zh/ja 双表有译
//! ②zh/ja 双表 key 集严格对称（翻译不对称=某语种静默回落英文）
//! 方法：运行时解析源码本身——raw token 对 raw token 比较，
//! 转义语义天然一致（不做 unescape 避免语义失真）

use std::path::PathBuf;

fn src_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn collect_rs(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_rs(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// 提取 tr(lang, "..." 与 trf( 同形的字面 key（raw 形式不去转义）
fn used_keys(src: &str) -> Vec<String> {
    let mut keys = Vec::new();
    // 简易扫描——找 tr( 或 trf( 后第一个字符串字面量
    let bytes = src.as_bytes();
    let mut i = 0;
    while i + 4 < bytes.len() {
        let is_trf = &bytes[i..i+3] == b"trf";
        let is_tr = &bytes[i..i+2] == b"tr";
        if (is_trf && i + 3 < bytes.len() && bytes[i+3] == b'(')
            || (is_tr && !is_trf && i + 2 < bytes.len() && bytes[i+2] == b'(')
        {
            // 前面不得是标识符字符（防 xtr( 误匹配）
            if i > 0 && (bytes[i-1].is_ascii_alphanumeric() || bytes[i-1] == b'_') {
                i += 1;
                continue;
            }
            let start = i + if is_trf { 4 } else { 3 };
            // 跳过空白+第一个参数（lang 表达式到逗号）——简化：找第一个引号
            let mut j = start;
            while j < bytes.len() && bytes[j] != b'"' && bytes[j] != b')' && j - start < 200 {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                // 提取 raw 字符串内容（处理转义跳过）
                let mut k = j + 1;
                let mut raw_bytes: Vec<u8> = Vec::new();
                while k < bytes.len() {
                    if bytes[k] == b'\\' && k + 1 < bytes.len() {
                        raw_bytes.push(b'\\');
                        raw_bytes.push(bytes[k+1]);
                        k += 2;
                        continue;
                    }
                    if bytes[k] == b'"' { break; }
                    raw_bytes.push(bytes[k]);
                    k += 1;
                }
                // 字节忠实收集后 UTF-8 解码——逐字节 push(char) 会把多字节
                // 序列拆成乱码（× 二字节变两个拉丁字符）造成假缺译报警
                if k < bytes.len() && bytes[k] == b'"' && !raw_bytes.is_empty()
                    && let Ok(raw) = String::from_utf8(raw_bytes) {
                        keys.push(raw);
                    }
                i = k;
            }
        }
        i += 1;
    }
    keys
}

/// 提取 i18n.rs 指定表函数的 match 臂 key（raw 形式）
fn table_keys(src: &str, fnname: &str) -> std::collections::HashSet<String> {
    let mut keys = std::collections::HashSet::new();
    let start = src.find(&format!("fn {fnname}")).expect("表函数必须存在");
    let body = &src[start..];
    let end = body[10..].find("\nfn ").map(|p| p + 10).unwrap_or(body.len());
    let body = &body[..end];
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with('"')
            && let Some(close) = find_closing_quote(t)
            && t[close+1..].trim_start().starts_with("=>")
        {
            keys.insert(t[1..close].to_string());
        }
    }
    keys
}

fn find_closing_quote(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[test]
fn all_used_keys_translated_in_both_languages() {
    let root = src_root();
    let mut files = Vec::new();
    collect_rs(&root, &mut files);
    let i18n_src = std::fs::read_to_string(root.join("i18n.rs")).unwrap();
    let zh = table_keys(&i18n_src, "zh");
    let ja = table_keys(&i18n_src, "ja");
    assert!(zh.len() > 100, "zh 表解析失败——条数异常少: {}", zh.len());
    assert_eq!(zh, ja, "zh/ja 表不对称——翻译缺口语种静默回落英文");

    let mut missing: Vec<String> = Vec::new();
    for f in &files {
        if f.ends_with("i18n.rs") { continue; } // 表内自引用（label 助手）豁免
        let src = std::fs::read_to_string(f).unwrap();
        for key in used_keys(&src) {
            if !zh.contains(&key) {
                missing.push(format!("{}: {}", f.display(), key.chars().take(60).collect::<String>()));
            }
        }
    }
    assert!(missing.is_empty(),
        "以下使用中的 key 缺 zh/ja 翻译（硬性规则违反）:\n{}", missing.join("\n"));
}
