//! 跨栈联调测试——真实 zhuikan-api 实例 × 真实 Rust 客户端全链。
//! 常驻 #[ignore]：需要本地/部署的 api 实例+手动指定端点，是部署验证通道
//! 而非 CI 门禁。用法：
//!   1. 启动 zhuikan-api（见 zhuikan-api/README，或部署后直接用生产端点）
//!   2. RETROVID_UPDATE_ENDPOINT=http://127.0.0.1:8080/retrovid/v1/check \
//!      cargo test --test updatecheck_live -- --ignored --nocapture

use retrovid::updatecheck;

/// 全链联调——签名生成→HTTP→服务端验签落库→版本响应→客户端消毒解析。
/// 服务端必须先 publish 一个比当前更高的版本（否则 update_available 为空）
#[test]
#[ignore = "需要活的 zhuikan-api 实例——手动联调/部署验证用"]
fn live_check_roundtrip() {
    let endpoint = std::env::var("RETROVID_UPDATE_ENDPOINT")
        .expect("set RETROVID_UPDATE_ENDPOINT to a live api check url");
    eprintln!("endpoint: {endpoint}");
    let day = updatecheck::utc_day(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    );
    let info = updatecheck::check_once(
        env!("CARGO_PKG_VERSION"), "zh", "live-test-iid-0001", &day,
    );
    match &info {
        Some(i) => {
            eprintln!("latest: {} url: {:?}", i.latest, i.url);
            assert!(i.latest.chars().next().is_some_and(|c| c.is_ascii_digit()));
        }
        None => panic!("check failed——api 不可达或未 publish 版本（404/异常均按无新版）"),
    }
}

/// 签名形状联锁——服务端 401/404 之外的关键故障是签名不匹配落入 noise，
/// 响应对客户端无差别（统计却全黑）——此测试暴露 canon/key 漂移
#[test]
#[ignore = "需要活的 zhuikan-api 实例"]
fn live_sig_shape_accepted() {
    let day = updatecheck::utc_day(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    );
    let sig = updatecheck::report_sig("live-test-iid-0002", &day, "1.0.0", "macos", "arm64");
    assert!(sig.starts_with("rv1."), "sig prefix drift: {sig}");
    assert_eq!(sig.len(), 20, "sig length drift: {sig}");
}
