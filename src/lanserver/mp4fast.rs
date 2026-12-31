//! MP4 faststart 检测——moov 索引相对 mdat 的位置决定 progressive seek 生死
//! 非 faststart（moov 在尾部）时 stagefright/浏览器无法按需定位帧——
//! 表现为起播慢+进度条不可拖。此类文件不得直发，必须走转码链路
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// 扫描 mp4 顶层 box 序列——moov 是否出现在首个 mdat 之前
/// 只读头部少量字节（moov 通常几十 KB 内见分晓；扫到 mdat 即停）
/// 非 mp4/解析失败一律按 false 处理（保守不直发）
pub fn is_faststart(path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut header_offset = 0u64;
    // 最多扫 512 个 box 防畸形文件死循环
    for _ in 0..512 {
        let mut hdr = [0u8; 8];
        if f.read_exact(&mut hdr).is_err() {
            return false;
        }
        let mut size = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let kind = &hdr[4..8];
        let mut header_len = 8u64;
        if size == 1 {
            // 64 位扩展长度
            let mut ext = [0u8; 8];
            if f.read_exact(&mut ext).is_err() {
                return false;
            }
            size = u64::from_be_bytes(ext);
            header_len = 16;
        } else if size == 0 {
            // box 延伸到文件尾——只能是 mdat 类：moov 还没出现即非 faststart
            return false;
        }
        if size < header_len {
            return false; // 畸形
        }
        match kind {
            b"moov" => return true,  // mdat 之前遇到 moov——faststart
            b"mdat" => return false, // 数据先行——索引在尾
            _ => {}
        }
        // 跳过 box 体——检查算术（2026-12-31 审计根修）：64 位扩展长度
        // u64::MAX 在 debug 下 header_offset += size 溢出 panic、cast i64
        // 变负回跳；畸形文件必须保守判非 faststart
        let Some(next_offset) = header_offset.checked_add(size) else {
            return false;
        };
        let skip = size - header_len;
        if skip > i64::MAX as u64 {
            return false;
        }
        if f.seek(SeekFrom::Current(skip as i64)).is_err() {
            return false;
        }
        header_offset = next_offset;
        if header_offset > 256 * 1024 * 1024 {
            return false; // 头部扫 256MB 还没见 moov/mdat——异常文件保守处理
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_mp4(dir: &Path, name: &str, boxes: &[(&[u8; 4], usize)]) -> std::path::PathBuf {
        let p = dir.join(name);
        let mut data = Vec::new();
        for (kind, payload_len) in boxes {
            let size = (8 + payload_len) as u32;
            data.extend_from_slice(&size.to_be_bytes());
            data.extend_from_slice(kind.as_slice());
            data.extend(std::iter::repeat_n(0u8, *payload_len));
        }
        std::fs::write(&p, &data).unwrap();
        p
    }

    #[test]
    fn faststart_and_plain_detection() {
        let dir = std::env::temp_dir().join(format!("faststart-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // faststart：ftyp → moov → mdat
        let fs = write_mp4(&dir, "fast.mp4", &[(b"ftyp", 16), (b"moov", 100), (b"mdat", 1000)]);
        assert!(is_faststart(&fs));
        // 非 faststart：ftyp → mdat → moov
        let nfs = write_mp4(&dir, "plain.mp4", &[(b"ftyp", 16), (b"mdat", 1000), (b"moov", 100)]);
        assert!(!is_faststart(&nfs));
        // free 填充 box 跳过正确性
        let fs2 = write_mp4(&dir, "fast2.mp4", &[(b"ftyp", 16), (b"free", 64), (b"moov", 100), (b"mdat", 500)]);
        assert!(is_faststart(&fs2));
        // 垃圾文件
        let junk = dir.join("junk.bin");
        std::fs::write(&junk, b"not an mp4 at all").unwrap();
        assert!(!is_faststart(&junk));
        // 不存在
        assert!(!is_faststart(&dir.join("ghost.mp4")));
        // 64 位扩展长度溢出载荷——不得 panic/回跳
        let mut evil = Vec::new();
        evil.extend_from_slice(&1u32.to_be_bytes());
        evil.extend_from_slice(b"junk");
        evil.extend_from_slice(&u64::MAX.to_be_bytes());
        let evil_path = dir.join("evil.mp4");
        std::fs::write(&evil_path, &evil).unwrap();
        assert!(!is_faststart(&evil_path), "畸形 64 位 box 长度必须保守判 false");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
