fn main() {
    // Windows 资源嵌入：exe 文件图标（资源管理器/任务栏显示）+ 版本信息。
    // 运行时窗口图标由 main.rs with_icon 覆盖——此处只影响 PE 文件本身。
    // 仅 windows 目标生效（交叉/原生通用——embed-resource 走 llvm-rc 不依赖 MSVC）
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/windows.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("windows 资源编译失败");
    }
}
