//! 对抗输入 fuzz——畸形/损毁输入过解析与转换链的行为断言（v1.0.1 实证轮）
//! 核心不变量：永不 panic、永不挂死、失败有错误信息而非静默

/// 畸形 srt 语料族——解析器不许 panic，结果要么 Ok 要么Err 但不许死循环
#[test]
fn malformed_srt_never_panics() {
    let cases: Vec<Vec<u8>> = vec![
        vec![], // 空
        b"\x00\x01\x02\x03binary garbage".to_vec(),
        b"1\n99:99:99,999 --> 99:99:99,999\n huge ts\n".to_vec(),
        b"1\n00:00:01,000 --> \ntruncated arrow\n".to_vec(),
        b"abc\n00:00:01,000 --> 00:00:02,000\nno numeric index\n".to_vec(),
        b"1\n00:00:02,000 --> 00:00:01,000\nend before start\n".to_vec(),
        vec![0xff; 4096], // 纯 ff 字节
        b"1\n00:00:01,000 --> 00:00:02,000\n".repeat(2000), // 2000 正常 cue 洪水
        "1\n00:00:01,000 --> 00:00:02,000\n{\\pos(99999,99999)}evil tags{}\n".as_bytes().to_vec(),
        b"\xff\xfe1\x000\x00:\x000\x000\x00".to_vec(), // utf16le 碎片
    ];
    for (i, bytes) in cases.iter().enumerate() {
        let text = retrovid::subtitles::decode_to_utf8(bytes);
        // parse_srt 不许 panic——catch_unwind 兜底验证
        let r = std::panic::catch_unwind(|| {
            retrovid::subtitles::srt::parse_srt(&text)
        });
        assert!(r.is_ok(), "case {i} panic 了——解析器必须容错");
    }
}

/// 损毁容器过 probe——必须干净返回 Err 而非 panic/挂死
#[test]
fn corrupted_container_probe_clean_failure() {
    let bins = retrovid::ffmpeg::locate(None).expect("bins");
    let dir = std::env::temp_dir().join(format!("retrovid-fuzz-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // 三类损毁：全零/随机/截断真 mkv
    for (name, bytes) in [
        ("zeros.mkv", vec![0u8; 8192]),
        ("random.mkv", (0..8192u32).map(|i| (i.wrapping_mul(2654435761) % 256) as u8).collect::<Vec<_>>()),
    ] {
        let p = dir.join(name);
        std::fs::write(&p, &bytes).unwrap();
        let start = std::time::Instant::now();
        let r = retrovid::ffmpeg::probe::probe(&bins.ffprobe, &p);
        let elapsed = start.elapsed();
        assert!(r.is_err(), "{name} 应 probe 失败而非成功");
        assert!(elapsed.as_secs() < 20, "{name} probe 耗时 {elapsed:?}——超时装甲失效？");
    }
    // 截断真 mkv——头部有效尾部缺失
    let src = std::env::temp_dir().join("retrovid-e2e-assets/2d.mkv");
    if src.exists() {
        let data = std::fs::read(&src).unwrap();
        let truncated = dir.join("truncated.mkv");
        std::fs::write(&truncated, &data[..data.len().min(4096)]).unwrap();
        let start = std::time::Instant::now();
        let _ = retrovid::ffmpeg::probe::probe(&bins.ffprobe, &truncated); // 成败皆可——不许 panic/挂死
        assert!(start.elapsed().as_secs() < 20, "截断 probe 挂死");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
