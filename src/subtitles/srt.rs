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
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let mut events = Vec::new();
    let mut blocks = normalized.split("\n\n");

    while let Some(block) = blocks.next() {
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
        let text_lines: Vec<String> = lines.map(|l| strip_tags(l)).collect();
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
    let end_part = end.trim().split_whitespace().next()?;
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
    Some(h * 3600_000 + m * 60_000 + s * 1000 + ms)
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
    }

    #[test]
    fn ass_ts() {
        assert_eq!(ass_timestamp(83_456), "0:01:23.45");
        assert_eq!(ass_timestamp(3_600_000), "1:00:00.00");
        assert_eq!(ass_timestamp(500), "0:00:00.50");
    }

    #[test]
    fn crlf_handling() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,000\r\ntest\r\n\r\n";
        let events = parse_srt(srt).unwrap();
        assert_eq!(events.len(), 1);
    }
}
