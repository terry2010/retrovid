use anyhow::{anyhow, Result};

/// 一条字幕事件（毫秒时间轴）
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleEvent {
    pub start_ms: u64,
    pub end_ms: u64,
    /// 文本行（已按行拆分；ASS 用 \N 连接）
    pub lines: Vec<String>,
}

impl SubtitleEvent {
    pub fn text_ass(&self) -> String {
        self.lines.join("\\N")
    }
}

/// 解析 SRT 文本（UTF-8）
pub fn parse_srt(input: &str) -> Result<Vec<SubtitleEvent>> {
    // UTF-8 BOM 剥除（2026-12-16 审计实证）——U+FEFF 非 unicode 空白，
    // trim 不剥；无序号形态首行时间戳因此 parse 失败=首事件蒸发
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut events = Vec::new();
    let blocks = normalized.split("\n\n");

    for block in blocks {
        let block = block.trim();
        if block.is_empty() {
            continue;
        }
        let mut lines = block.lines();
        // 第一行应为序号（容忍缺序号：检查是否直接是时间行）
        let first = lines.next().unwrap_or("");
        let time_line = if first.contains("-->") {
            first
        } else {
            lines.next().unwrap_or("")
        };
        let Some((start, end)) = parse_time_line(time_line) else {
            continue; // 跳过无法解析的块
        };
        let text_lines: Vec<String> = lines.map(strip_tags).collect();
        if !text_lines.is_empty() {
            events.push(SubtitleEvent { start_ms: start, end_ms: end, lines: text_lines });
        }
    }
    if events.is_empty() && normalized.contains("-->") {
        return Err(anyhow!("SRT 解析失败：未提取到任何事件"));
    }
    Ok(events)
}

fn parse_time_line(line: &str) -> Option<(u64, u64)> {
    let (start, end) = line.split_once("-->")?;
    let start = parse_timestamp(start.trim())?;
    // end 可能带位置参数 "00:00:02,000 X1:10 X2:20"
    let end_part = end.split_whitespace().next()?;
    let end = parse_timestamp(end_part)?;
    Some((start, end))
}

/// "00:01:23,456" 或 "00:01:23.456" → 毫秒
pub fn parse_timestamp(ts: &str) -> Option<u64> {
    let ts = ts.trim().replace('.', ",");
    let mut parts = ts.splitn(2, ',');
    let hms = parts.next()?;
    let ms: u64 = parts.next().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    let hms_parts: Vec<&str> = hms.split(':').collect();
    if hms_parts.len() != 3 {
        return None;
    }
    let h: u64 = hms_parts[0].parse().ok()?;
    let m: u64 = hms_parts[1].parse().ok()?;
    let s: u64 = hms_parts[2].parse().ok()?;
    // 检查算术（2026-12-31 审计根修）——恶意/畸形 SRT 的超大小时字段
    // 在 debug 构建 panic、release 环绕为畸形时间轴（与 parse_ass_time 同纪律）
    Some(
        h.checked_mul(3_600_000)?
            .checked_add(m.checked_mul(60_000)?)?
            .checked_add(s.checked_mul(1_000)?)?
            .checked_add(ms)?,
    )
}

/// 毫秒 → ASS 时间格式 "H:MM:SS.cc"（厘秒）
pub fn ass_timestamp(ms: u64) -> String {
    let cs = (ms % 1000) / 10;
    let total_secs = ms / 1000;
    let s = total_secs % 60;
    let m = (total_secs / 60) % 60;
    let h = total_secs / 3600;
    format!("{}:{:02}:{:02}.{:02}", h, m, s, cs)
}

/// 去除 SRT 常见 HTML 标签（<i> <b> <font> 等），保留文本
fn strip_tags(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_tag = false;
    for c in line.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_SRT: &str = "1\n00:00:01,000 --> 00:00:03,500\nHello world\n\n2\n00:00:04,000 --> 00:00:06,000\n两行\n字幕测试\n\n3\n00:00:07.000 --> 00:00:09.000 X1:10 X2:20\n<i>italic</i> text\n";

    #[test]
    fn parse_sample_srt() {
        let events = parse_srt(SAMPLE_SRT).unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].start_ms, 1000);
        assert_eq!(events[0].end_ms, 3500);
        assert_eq!(events[0].lines, vec!["Hello world"]);
        assert_eq!(events[1].lines.len(), 2);
        assert_eq!(events[1].text_ass(), "两行\\N字幕测试");
        assert_eq!(events[2].start_ms, 7000); // 点号毫秒也支持
        assert_eq!(events[2].lines, vec!["italic text"]); // 标签被剥离
    }

    #[test]
    fn timestamp_parsing() {
        assert_eq!(parse_timestamp("00:01:23,456"), Some(83_456));
        assert_eq!(parse_timestamp("01:00:00,000"), Some(3_600_000));
        assert_eq!(parse_timestamp("00:00:02.500"), Some(2500));
        assert_eq!(parse_timestamp("invalid"), None);
        // 溢出字段必须拒绝而非 panic/环绕
        assert_eq!(parse_timestamp("18446744073709551615:00:00,000"), None);
        assert_eq!(parse_timestamp("0:0:1,18446744073709551615"), None);
        assert_eq!(parse_timestamp("0:184467440737095516:0,0"), None);
        // 畸形 SRT 整体解析不得 panic——坏块跳过
        let evil = "1\n18446744073709551615:00:00,000 --> 00:00:02,000\nboom\n";
        assert_eq!(parse_srt(evil).unwrap_or_default().len(), 0);
    }

    #[test]
    fn ass_ts() {
        assert_eq!(ass_timestamp(83_456), "0:01:23.45");
        assert_eq!(ass_timestamp(3_600_000), "1:00:00.00");
        assert_eq!(ass_timestamp(500), "0:00:00.50");
    }

    /// BOM 首事件丢失回归锁（2026-12-16 审计实证）——Windows Notepad 系
    /// 编辑器产物普遍带 UTF-8 BOM；U+FEFF 非 unicode 空白故 trim 不剥——
    /// 无序号形态文件首行 "\u{feff}00:00:01" 小时字段 parse 失败=首事件
    /// 静默蒸发（用户看到的症状：第一条字幕永不出现）
    #[test]
    fn bom_first_event_not_dropped() {
        let noseq = "\u{feff}00:00:01,000 --> 00:00:02,000\nhello\n\n00:00:03,000 --> 00:00:04,000\nworld\n";
        let ev = parse_srt(noseq).unwrap();
        assert_eq!(ev.len(), 2, "BOM 不得吞掉首事件——实得 {} 条", ev.len());
        assert_eq!(ev[0].start_ms, 1000);
        // 带序号形态阴性对照——本就无损不得退化
        let withseq = "\u{feff}1\n00:00:01,000 --> 00:00:02,000\nhello\n";
        assert_eq!(parse_srt(withseq).unwrap().len(), 1);
    }

    #[test]
    fn crlf_handling() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,000\r\ntest\r\n\r\n";
        let events = parse_srt(srt).unwrap();
        assert_eq!(events.len(), 1);
    }
}
