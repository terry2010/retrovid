pub mod app;
pub mod ffmpeg;
pub mod i18n;
pub mod lanserver;
pub mod input3d;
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
}
