pub mod app;
pub mod ffmpeg;
pub mod i18n;
pub mod lanserver;
pub mod input3d;
pub mod presets;
pub mod preview;
pub mod queue;
pub mod settings;
pub mod subtitles;
pub mod tempclean;
pub mod ui;
pub mod worker;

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
            }
        });
    }
}
