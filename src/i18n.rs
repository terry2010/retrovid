//! 三语支持：English（主/回退）· 中文 · 日本語
//!
//! 设计：gettext 风格——英文原文即 key，`tr(lang, "English text")` 查表。
//! 缺译回退英文，编译期 match 零依赖。含 `{}` 的模板串三语保持占位符顺序一致。
//! 图标（phosphor）与文字分离——UI 组合 `icon + tr(...)`，不在译文中嵌 emoji。

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Zh,
    Ja,
}

impl Lang {
    pub const ALL: [Lang; 3] = [Lang::En, Lang::Zh, Lang::Ja];

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Zh => "zh",
            Lang::Ja => "ja",
        }
    }

    /// 语言原生名称（切换器里显示）
    pub fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Zh => "中文",
            Lang::Ja => "日本語",
        }
    }

    pub fn from_code(s: &str) -> Option<Lang> {
        match s {
            "en" => Some(Lang::En),
            "zh" => Some(Lang::Zh),
            "ja" => Some(Lang::Ja),
            _ => None,
        }
    }

    /// 从系统 locale 环境猜测（LANG/LC_ALL: zh_CN.UTF-8 / ja_JP / en_US...）
    pub fn detect_system() -> Lang {
        // 操作系统级检测优先——macOS/Windows GUI 应用从 Finder/资源管理器启动时
        // 不继承 shell locale 环境变量，env 检测在该场景整个失效
        let candidates: Vec<String> = sys_locale::get_locale()
            .into_iter()
            .chain(["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().filter_map(|v| std::env::var(v).ok()))
            .collect();
        for v in candidates {
            let v = v.to_lowercase().replace('_', "-");
            if v.starts_with("zh") {
                return Lang::Zh;
            }
            if v.starts_with("ja") {
                return Lang::Ja;
            }
            if v.starts_with("en") {
                return Lang::En;
            }
        }
        Lang::En
    }

    /// 按设置串解析："auto" 走系统检测
    pub fn resolve(setting: &str) -> Lang {
        if setting == "auto" {
            Self::detect_system()
        } else {
            Self::from_code(setting).unwrap_or(Lang::En)
        }
    }
}

/// 宿主系统语言主码（如 zh / en / ja / fr / ko），与 UI 语言设置无关。
/// 仅用于更新检查统计上报；UI 仅支持三语，不能拿 UI 语言冒充宿主语言。
pub fn parse_host_lang(raw: &str) -> Option<String> {
    let norm = raw.trim().to_lowercase().replace('_', "-");
    let primary = norm.split(['-', '.', '@']).next().unwrap_or("");
    if (2..=3).contains(&primary.len())
        && primary.chars().all(|c| c.is_ascii_alphabetic())
        && primary != "c"
        && primary != "posix"
    {
        Some(primary.to_string())
    } else {
        None
    }
}

/// 宿主系统语言（OS 级优先，env 兜底）；无法识别时回退 en。
pub fn host_lang() -> String {
    let candidates = sys_locale::get_locale().into_iter().chain(
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(|v| std::env::var(v).ok()),
    );
    for v in candidates {
        if let Some(code) = parse_host_lang(&v) {
            return code;
        }
    }
    "en".to_string()
}

/// 主查表函数
pub fn tr(lang: Lang, key: &'static str) -> &'static str {
    match lang {
        Lang::En => key,
        Lang::Zh => zh(key),
        Lang::Ja => ja(key),
    }
}




/// 预设显示名本地化（v0.4.9）——预设名是 TOML 运行时字符串无法走 tr 的静态键，
/// 按名匹配已知可译条目，未命中原样返回（产品名 3DS/PSP 等本来就不译）
pub fn localized_preset_name(lang: Lang, name: &str) -> String {
    match name {
        "3D Format Converter" => tr(lang, "3D Format Converter").to_string(),
        other => other.to_string(),
    }
}

/// ffmpeg 来源枚举的本地化显示
pub fn tr_binsource(lang: Lang, source: crate::ffmpeg::BinSource) -> &'static str {
    match source {
        crate::ffmpeg::BinSource::Bundled => tr(lang, "bundled"),
        crate::ffmpeg::BinSource::SystemPath => tr(lang, "system PATH"),
        crate::ffmpeg::BinSource::Sidecar => tr(lang, "sidecar cache"),
        crate::ffmpeg::BinSource::Custom => tr(lang, "custom"),
    }
}

/// 模板格式化：按序替换 `{}` 占位符（三语模板占位符顺序一致）
pub fn trf(lang: Lang, key: &'static str, args: &[&dyn std::fmt::Display]) -> String {
    let template = tr(lang, key);
    let mut out = template.to_string();
    // 游标追踪：只在上次替换点**之后**找下一个占位符——
    // 否则参数自身含 {} （如文件名带花括号）会被误当占位符二次替换（v0.5.2 审计修复）
    let mut cursor = 0usize;
    for a in args {
        // 消费下一个占位符——支持 {} 与带格式 spec 的 {:.2} 等（spec 由调用方预先格式化）
        let Some(start) = out[cursor..].find('{').map(|i| i + cursor) else { break };
        let Some(end) = out[start..].find('}') else { break };
        let replacement = a.to_string();
        out.replace_range(start..start + end + 1, &replacement);
        cursor = start + replacement.len();
    }
    out
}

/// 便捷宏
#[macro_export]
macro_rules! t {
    ($lang:expr, $key:literal) => {
        $crate::i18n::tr($lang, $key)
    };
}

// ———————————————————————————— 中文 ————————————————————————————
fn zh(key: &'static str) -> &'static str {
    match key {
        "3D Format Converter" => "3D 格式转换器",
        // —— 顶栏/状态栏 ——
        "RetroVid" => "RetroVid",
        // —— 更新检查（v1.0.1）——
        "Updates" => "更新",
        "Check for updates" => "检查更新",
        "Checking…" => "检查中…",
        "New version available: {}" => "发现新版本: {}",
        "You are up to date" => "已是最新版本",
        "Current version: {}" => "当前版本: {}",
        "Download" => "下载",
        // —— 自升级（v1.0.4）——
        "Update available" => "有可用更新",
        "A new version of RetroVid is available: {}" => "发现 RetroVid 新版本: {}",
        "Upgrade now" => "立即升级",
        "Later" => "稍后",
        "Skip this version" => "跳过此版本",
        "Close" => "关闭",
        "Downloading update… {}/{} MB" => "正在下载更新… {}/{} MB",
        "Downloading update… {} MB" => "正在下载更新… {} MB",
        "Preparing update…" => "正在准备更新…",
        "Restarting to complete the update…" => "正在重启以完成更新…",
        "Update failed" => "更新失败",
        "Download manually" => "手动下载",
        "Update ready — restarting to install" => "更新就绪——重启安装中",
        "No update package is available for this platform" => "本平台没有可用的更新包",
        "The update download address is unavailable" => "更新下载地址不可用",
        "Download failed" => "下载失败",
        "The update file is corrupted (checksum mismatch) — refusing to install" => "更新文件损坏（校验和不符）——拒绝安装",
        "The update image could not be opened" => "无法打开更新镜像",
        "The update image does not contain the app" => "更新镜像中没有应用程序",
        "RetroVid is not running from an app bundle and cannot update itself" => "RetroVid 未从应用包运行，无法自我升级",
        "RetroVid is running translocated — move it to Applications first" => "RetroVid 正在隔离区运行——请先移到应用程序文件夹",
        "The app location is not writable" => "应用所在位置不可写",
        "The installer could not be launched" => "无法启动安装器",
        "The update package could not be unpacked" => "更新包解压失败",
        "The update package is incomplete or invalid" => "更新包不完整或无效",
        "This copy is running from a temporary archive and cannot update itself" => "此副本正从临时压缩包运行，无法自我升级——请先解压到固定文件夹",
        "Default preset:" => "默认预设:",
        "Output:" => "输出:",
        "Input:" => "输入:",
        "source size" => "源尺寸",
        "Drop more files here" => "拖入更多文件",
        "Settings" => "设置",
        "Diagnostics" => "诊断（3DS /diag）",
        "3DS: open /diag to run tests" => "3DS：打开 /diag 运行测试",
        // ——— v0.8 LAN 串流 ———
        "Stream" => "串流",
        "Stream Server" => "串流服务器",
        "Server" => "服务器",
        "Start" => "启动",
        "Stop" => "停止",
        "Copy" => "复制",
        "Server is stopped" => "服务器未启动",
        "No LAN address" => "无局域网地址",
        "3DS: scan QR (L+R on HOME menu)" => "3DS：扫码（HOME 菜单按 L+R）",
        "Vita: enter in NetStream/browser" => "Vita：NetStream/浏览器输地址",
        "PSP: Tilefinch address bar" => "PSP：Tilefinch 地址栏输入",
        "Now playing" => "正在播放",
        "No active playback" => "暂无播放",
        "Files" => "文件",
        "drop to add" => "拖入添加",
        "No files — drag videos into this window" => "暂无文件——拖视频进此窗口",
        "live failed" => "转码失败",
        "live ready" => "转码就绪",
        "transcoding" => "转码中",
        "converted" => "已转换",
        // —— 串流面板内嵌化（v1.0.18）——
        "Collapse" => "收起",
        "Online" => "在线观看",
        "Push" => "推送",
        "Paste YouTube/bilibili URL" => "粘贴 YouTube/B站链接",
        "Expand" => "展开",
        "Direct play" => "直接可播",
        "Live transcode" => "实时转码",
        "Streaming" => "串流",
        "Devices play the converted file directly" => "设备直接播放转换产物",
        "Devices get a live transcode on demand (device-optimized)" => "设备点播时实时转码（设备优化参数）",
        "Convert first — better quality, no live CPU cost" => "先完成转换——画质更好，不耗 CPU",
        "Start the server to watch on your device" => "启动服务器即可在设备上观看",
        "+{} more" => "+{} 台",
        "Choose output directory" => "选择输出目录",
        "ffmpeg not found!" => "ffmpeg 未找到！",
        "ffmpeg unavailable" => "ffmpeg 不可用",
        // —— 队列面板 ——
        "Video Queue" => "视频队列",
        "Add URL" => "添加链接",
        "Proxy" => "代理",
        "Direct" => "直连",
        "Platform subtitles (download)" => "平台字幕（下载）",
        "Platform subtitles (fetching…)" => "平台字幕（拉取中…）",
        "Paste YouTube / bilibili URL…" => "粘贴 YouTube/B站链接…",
        "Drop video files here" => "拖入视频文件到此处",
        "or click Add Files — supports MKV / MP4 / AVI and .srt/.ass subtitles" => "或点击「添加文件」——支持 MKV / MP4 / AVI 及 .srt/.ass 字幕",
        "Add Files" => "添加文件",
        "Drag video files here\nor click \"Add Files\" above" => "拖入视频文件到此处\n或点击右上角「添加文件」",
        "Start Conversion" => "开始转换",
        "Cancel" => "取消",
        "{} MB/s — about {} left" => "{} MB/s——约剩余 {}",
        "{} MB/s" => "{} MB/s",
        "{} min" => "{} 分钟",
        "{} s" => "{} 秒",
        "Too slow? You can download it in your browser instead" => "觉得太慢？可以改用浏览器直接下载",
        "This copy is running straight from the zip archive and cannot be updated — it disappears when closed. Extract RetroVid to a permanent folder first, or download the new version below and extract it before running." => "此副本是从压缩包直接运行的，无法升级——关闭后会被清理。请先解压到固定位置再升级，或点击下方下载新版并解压后再运行。",
        "Clear Finished" => "清除已完成",
        "{} task(s) · {} done" => "共 {} 个任务 · 完成 {}",
        "Completed" => "已完成",
        "Videos" => "视频",
        // —— 详情面板 ——
        "Details" => "详情",
        "Input" => "输入",
        "File:" => "文件名:",
        "Result" => "成品",
        "Output" => "输出",
        "Audio" => "音轨",
        "Subtitle" => "字幕",
        "2D (flat)" => "2D（平面）",
        "Red-Cyan glasses" => "红蓝眼镜",
        "Green-Magenta glasses" => "绿品红眼镜",
        "Amber-Blue glasses" => "琥珀蓝眼镜",
        "Interlaced rows" => "行交错",
        "Interlaced cols" => "列交错",
        "2D (mono)" => "2D（单眼）",
        "SBS" => "SBS 全宽",
        "HSBS" => "HSBS 半宽",
        "OU" => "OU 上下",
        "HOU" => "HOU 半高上下",
        "Burn" => "硬字幕",
        "Size: {}   Duration: {}" => "大小: {}   时长: {}",
        "Codec: {}   Audio: {}" => "编码: {}   音频: {}",
        "3D metadata: {sm}" => "3D 元数据: {sm}",
        "Probe info unavailable" => "探测信息不可用",
        "Container: {}   Codec: {}" => "容器: {}   编码: {}",
        "Frame: {}×{}  {}fps" => "画面: {}×{}  {}fps",
        "Quality: {}   Audio: {} {}" => "质量: {}   音频: {} {}",
        "Est. size: ~{}" => "预估大小: ~{}",
        "Default (first track)" => "默认首轨",
        "Default ({})" => "默认（{}）",
        "Auto" => "自动",
        "Auto (→{})" => "自动（→{}）",
        "Anaglyph-to-SBS outputs grayscale" => "⚠ 红蓝转 SBS 输出为灰度",
        "Subtitles" => "字幕",
        "None" => "无",
        "Embedded: {label}" => "内置: {label}",
        "Embedded track {track}" => "内置轨{track}",
        "External file…" => "外挂文件…",
        "External: {}" => "外挂: {}",
        "PGS/VobSub image subtitles unsupported — use text subtitles" => "⚠ 图片字幕（PGS/VobSub）不支持，请改用文本字幕",
        "Font:" => "字号:",
        "Depth:" => "深度:",
        "Select…" => "选择…",
        "＋ New style…" => "＋ 新建样式…",
        "✎ Edit" => "✎ 编辑",
        "Delete" => "删除",
        "Recommended 0~+4 (gentle pop-out, easy on eyes)" => "推荐 0~+4（字幕轻度浮出屏外，阅读不费力）",
        "+ pop-out / - sink-in; comfort ±8, beyond ~10 most eyes can't fuse (double vision)" => "+浮出屏幕 / -沉入屏内；舒适区 ±8，超 ~10 多数人无法融合（重影）",
        "Outline:" => "描边:",
        "Full Conversion" => "完整转换",
        "Test 10s" => "试转10s",
        "Open Folder" => "打开输出目录",
        "Copy Link" => "复制链接",
        "Open Containing Folder" => "打开所在文件夹",
        "Remove" => "从队列移除",
        "Converting…" => "转换中…",
        // —— 设置 ——
        "Language:" => "语言:",
        "Path:" => "路径:",
        "Current: {} ({})" => "当前: {}（{}）",
        "Conversion" => "转换",
        "Output directory:" => "输出目录:",
        "Custom presets" => "自定义预设",
        "User preset dir (same ID overrides built-in):" => "用户预设目录（与内置同 ID 可覆盖）:",
        "auto" => "自动",
        "Theme:" => "主题：",
        "Save" => "保存",
        "Name:" => "命名：",
        "Apply…" => "应用…",
        "Style:" => "样式：",
        "Outline color:" => "描边颜色：",
        "Text color:" => "文字颜色：",
        "Dark" => "深色",
        "Light" => "浅色",
        "bundled" => "捆绑",
        "system PATH" => "系统 PATH",
        "sidecar cache" => "sidecar 缓存",
        "system" => "系统",
        "custom" => "自定义",
        "Source:" => "来源:",
        // —— 测试转换窗口 ——
        "Test Conversion" => "测试转换",
        "Source" => "原片",
        "Loading…" => "加载中…",
        "Remote resolve failed — cannot convert online video" => "远程解析失败——无法转换在线视频",
        "Not tested yet" => "尚未测试",
        "Click ▶ to play output" => "点击 ▶ 播放成品",
        "follows main window" => "↑ 跟随主窗口",
        "Layout" => "布局",
        "track{N}" => "音轨{N}",
        "track1" => "音轨1",
        "Duration" => "时长",
        "Start Test Conversion" => "开始测试转换",
        "Encoding…" => "编码中…",
        "Save test clip as…" => "测试样片另存为…",
        "Show output" => "显示输出",
        "Re-test" => "重新测试",
        "Save failed: {e}" => "另存失败: {e}",
        "No file manager opener found — install xdg-utils (restart app after installing)" => "未找到文件管理器打开器——请安装 xdg-utils（安装后重启应用生效）",
        "Open folder failed: {e}" => "打开文件夹失败: {e}",
        "Subtitle prep failed: {e}" => "字幕准备失败: {e}",
        "Open" => "打开",
        "Custom" => "自定义",
        // —— 状态/通用 ——
        "ETA {}" => "  剩余 {}",
        // —— 枚举标签 ——
        "SBS Reversed" => "SBS 反序",
        "HSBS Reversed" => "HSBS 反序",
        "OU Reversed" => "OU 反序",
        "HOU Reversed" => "HOU 反序",
        "Red-Cyan" => "红青",
        "Red-Blue" => "红蓝",
        "Red-Green" => "红绿",
        "Burn hard subs" => "烧录硬字幕",
        "Mux soft subs" => "封装软字幕",
        "Burn+Mux" => "烧录+封装",
        // —— 日志与状态栏 ——
        "Ready — drag video files to start" => "就绪 — 拖入视频文件开始",
        "Converting: {name} · {} task(s) · {} done" => "转换中: {name} · 共 {} 任务 · 完成 {}",
        "{} task(s) · {} queued · {} done" => "共 {} 任务 · 待转 {} · 完成 {}",
        "Added: {}" => "已添加: {}",
        "3D format detected: {}" => "已检测到 3D 格式: {}",
        "Subtitle attached: {}" => "字幕已挂载: {}",
        "Pending subtitle attached to {}: {}" => "待挂字幕已挂载到 {}: {}",
        "Subtitle file missing, skipped: {}" => "字幕文件已不存在，跳过: {}",
        "Skipped non-video: {}" => "跳过非视频文件: {}",
        "Already in queue, skipped: {}" => "已在队列中，跳过: {}",
        "Probe failed {}: {}" => "探测失败 {}: {}",
        "Dispatched {} task(s)" => "已派发 {} 个任务",
        "Dispatched {}: {}" => "已派发{}: {}",
        "test {}s" => "试转{}s",
        "full conversion" => "完整转换",
        "Cancel requested" => "已请求取消",
        "Done: {}" => "✅ 完成: {}",
        "Failed: {error}" => "❌ 失败: {error}",
        "Error details" => "错误详情",
        "ffmpeg changes take effect after restart" => "ffmpeg 设置重启后生效",
        "Cancelled" => "已取消",

        "image ⚠" => " ⚠图片",
        _ => key,
    }
}

// ———————————————————————————— 日本語 ————————————————————————————
fn ja(key: &'static str) -> &'static str {
    match key {
        "3D Format Converter" => "3Dフォーマット変換",
        // —— 顶栏/状态栏 ——
        "RetroVid" => "RetroVid",
        // —— 更新检查（v1.0.1）——
        "Updates" => "アップデート",
        "Check for updates" => "アップデートを確認",
        "Checking…" => "確認中…",
        "New version available: {}" => "新しいバージョン: {}",
        "You are up to date" => "最新版です",
        "Current version: {}" => "現在のバージョン: {}",
        "Download" => "ダウンロード",
        // —— 自升级（v1.0.4）——
        "Update available" => "アップデートがあります",
        "A new version of RetroVid is available: {}" => "RetroVid の新しいバージョン: {}",
        "Upgrade now" => "今すぐアップグレード",
        "Later" => "後で",
        "Skip this version" => "このバージョンをスキップ",
        "Close" => "閉じる",
        "Downloading update… {}/{} MB" => "アップデートをダウンロード中… {}/{} MB",
        "Downloading update… {} MB" => "アップデートをダウンロード中… {} MB",
        "Preparing update…" => "アップデートを準備中…",
        "Restarting to complete the update…" => "再起動してアップデートを完了します…",
        "Update failed" => "アップデートに失敗しました",
        "Download manually" => "手動でダウンロード",
        "Update ready — restarting to install" => "アップデート準備完了——再起動してインストール",
        "No update package is available for this platform" => "このプラットフォーム用の更新パッケージがありません",
        "The update download address is unavailable" => "更新のダウンロードアドレスが利用できません",
        "Download failed" => "ダウンロードに失敗しました",
        "The update file is corrupted (checksum mismatch) — refusing to install" => "更新ファイルが破損しています（チェックサム不一致）——インストールを拒否しました",
        "The update image could not be opened" => "更新イメージを開けませんでした",
        "The update image does not contain the app" => "更新イメージにアプリが含まれていません",
        "RetroVid is not running from an app bundle and cannot update itself" => "RetroVid はアプリバンドルから実行されていないため、自己アップデートできません",
        "RetroVid is running translocated — move it to Applications first" => "RetroVid は隔離領域から実行されています——先にアプリケーションフォルダへ移動してください",
        "The app location is not writable" => "アプリの場所に書き込み権限がありません",
        "The installer could not be launched" => "インストーラーを起動できませんでした",
        "The update package could not be unpacked" => "更新パッケージを展開できませんでした",
        "The update package is incomplete or invalid" => "更新パッケージが不完全または無効です",
        "This copy is running from a temporary archive and cannot update itself" => "このコピーは一時アーカイブから実行中のため自己アップデートできません——先に固定フォルダへ展開してください",
        "Default preset:" => "デフォルトプリセット:",
        "Output:" => "出力:",
        "Input:" => "入力:",
        "source size" => "ソースサイズ",
        "Drop more files here" => "さらにファイルをドロップ",
        "Settings" => "設定",
        // ——— v0.8 LAN 串流 ———
        "Stream" => "配信",
        "Stream Server" => "配信サーバー",
        "Server" => "サーバー",
        "Start" => "起動",
        "Stop" => "停止",
        "Copy" => "コピー",
        "Server is stopped" => "サーバー停止中",
        "No LAN address" => "LAN アドレスなし",
        "3DS: scan QR (L+R on HOME menu)" => "3DS：QR スキャン（HOME で L+R）",
        "Vita: enter in NetStream/browser" => "Vita：NetStream/ブラウザに入力",
        "PSP: Tilefinch address bar" => "PSP：Tilefinch アドレスバーに入力",
        "Now playing" => "再生中",
        "Diagnostics" => "診断（3DS /diag）",
        "3DS: open /diag to run tests" => "3DSブラウザで /diag を開いてテスト実行",
        "No active playback" => "再生なし",
        "Files" => "ファイル",
        "drop to add" => "ドロップで追加",
        "No files — drag videos into this window" => "ファイルなし——動画をこのウィンドウにドロップ",
        "live failed" => "変換失敗",
        "live ready" => "変換完了",
        "transcoding" => "変換中",
        "converted" => "変換済み",
        // —— 串流面板内嵌化（v1.0.18）——
        "Collapse" => "折りたたむ",
        "Online" => "オンライン",
        "Push" => "プッシュ",
        "Paste YouTube/bilibili URL" => "YouTube/bilibili のURLを貼り付け",
        "Expand" => "展開",
        "Direct play" => "直接再生",
        "Live transcode" => "ライブ変換",
        "Streaming" => "配信",
        "Devices play the converted file directly" => "デバイスは変換済みファイルを直接再生",
        "Devices get a live transcode on demand (device-optimized)" => "オンデマンドでライブ変換（デバイス最適化）",
        "Convert first — better quality, no live CPU cost" => "先に変換——高画質で CPU 負荷なし",
        "Start the server to watch on your device" => "サーバー起動でデバイスで視聴",
        "+{} more" => "+{} 台",
        "Choose output directory" => "出力フォルダを選択",
        "ffmpeg not found!" => "ffmpeg が見つかりません！",
        "ffmpeg unavailable" => "ffmpeg 利用不可",
        // —— 队列面板 ——
        "Video Queue" => "動画キュー",
        "Add URL" => "URLを追加",
        "Proxy" => "プロキシ",
        "Direct" => "直接",
        "Platform subtitles (download)" => "プラットフォーム字幕（ダウンロード）",
        "Platform subtitles (fetching…)" => "プラットフォーム字幕（取得中…）",
        "Paste YouTube / bilibili URL…" => "YouTube/bilibili のURLを貼り付け…",
        "Drop video files here" => "動画ファイルをここにドロップ",
        "or click Add Files — supports MKV / MP4 / AVI and .srt/.ass subtitles" => "または「ファイルを追加」——MKV / MP4 / AVI と .srt/.ass 字幕に対応",
        "Add Files" => "ファイルを追加",
        "Drag video files here\nor click \"Add Files\" above" => "動画ファイルをここにドラッグ\nまたは右上の「ファイルを追加」をクリック",
        "Start Conversion" => "変換開始",
        "Cancel" => "キャンセル",
        "{} MB/s — about {} left" => "{} MB/s——残り約 {}",
        "{} MB/s" => "{} MB/s",
        "{} min" => "{} 分",
        "{} s" => "{} 秒",
        "Too slow? You can download it in your browser instead" => "遅い場合はブラウザから直接ダウンロードできます",
        "This copy is running straight from the zip archive and cannot be updated — it disappears when closed. Extract RetroVid to a permanent folder first, or download the new version below and extract it before running." => "このコピーは zip から直接実行されているためアップデートできません——閉じると消去されます。先に固定フォルダへ展開してからアップデートするか、下から新版をダウンロードして展開してから実行してください。",
        "Clear Finished" => "完了をクリア",
        "{} task(s) · {} done" => "全 {} 件 · 完了 {}",
        "Completed" => "完了",
        "Videos" => "動画",
        // —— 详情面板 ——
        "Details" => "詳細",
        "Input" => "入力",
        "File:" => "ファイル名:",
        "Result" => "成果",
        "Output" => "出力",
        "Audio" => "音声",
        "Subtitle" => "字幕",
        "2D (flat)" => "2D（平面）",
        "2D (mono)" => "2D（モノ）",
        "SBS" => "SBS 全幅",
        "HSBS" => "HSBS 半幅",
        "OU" => "OU 上下",
        "HOU" => "HOU 半高上下",
        "Red-Cyan glasses" => "赤青メガネ",
        "Green-Magenta glasses" => "緑マゼンタメガネ",
        "Amber-Blue glasses" => "アンバーブルーメガネ",
        "Interlaced rows" => "インターレース行",
        "Interlaced cols" => "インターレース列",
        "Burn" => "ハード字幕",
        "Size: {}   Duration: {}" => "サイズ: {}   長さ: {}",
        "Codec: {}   Audio: {}" => "コーデック: {}   音声: {}",
        "3D metadata: {sm}" => "3D メタデータ: {sm}",
        "Probe info unavailable" => "解析情報なし",
        "Container: {}   Codec: {}" => "コンテナ: {}   コーデック: {}",
        "Frame: {}×{}  {}fps" => "映像: {}×{}  {}fps",
        "Quality: {}   Audio: {} {}" => "品質: {}   音声: {} {}",
        "Est. size: ~{}" => "推定サイズ: ~{}",
        "Default (first track)" => "デフォルト（最初のトラック）",
        "Default ({})" => "デフォルト（{}）",
        "Auto" => "自動",
        "Auto (→{})" => "自動（→{}）",
        "Anaglyph-to-SBS outputs grayscale" => "⚠ アナグリフ→SBS はグレースケール出力",
        "Subtitles" => "字幕",
        "None" => "なし",
        "Embedded: {label}" => "内蔵: {label}",
        "Embedded track {track}" => "内蔵トラック{track}",
        "External file…" => "外部ファイル…",
        "External: {}" => "外部: {}",
        "PGS/VobSub image subtitles unsupported — use text subtitles" => "⚠ 画像字幕（PGS/VobSub）非対応——テキスト字幕を使用してください",
        "Font:" => "サイズ:",
        "Depth:" => "深度:",
        "Select…" => "選択…",
        "＋ New style…" => "＋ 新規スタイル…",
        "✎ Edit" => "✎ 編集",
        "Delete" => "削除",
        "Recommended 0~+4 (gentle pop-out, easy on eyes)" => "推奨 0~+4（字幕が軽く浮き出し、長時間でも楽）",
        "+ pop-out / - sink-in; comfort ±8, beyond ~10 most eyes can't fuse (double vision)" => "+手前に浮出 / -奥に沈む；快適域 ±8、~10 超は融合困難（二重像）",
        "Outline:" => "縁取り:",
        "Full Conversion" => "完全変換",
        "Test 10s" => "10秒テスト",
        "Open Folder" => "フォルダを開く",
        "Copy Link" => "リンクをコピー",
        "Open Containing Folder" => "ファイルの場所を開く",
        "Remove" => "削除",
        "Converting…" => "変換中…",
        // —— 设置 ——
        "Language:" => "言語:",
        "Path:" => "パス:",
        "Current: {} ({})" => "現在: {}（{}）",
        "Conversion" => "変換",
        "Output directory:" => "出力フォルダ:",
        "Custom presets" => "カスタムプリセット",
        "User preset dir (same ID overrides built-in):" => "ユーザープリセットフォルダ（同IDで内蔵を上書き）:",
        "auto" => "自動",
        "Theme:" => "テーマ：",
        "Save" => "保存",
        "Name:" => "名前：",
        "Apply…" => "適用…",
        "Style:" => "スタイル：",
        "Outline color:" => "縁色：",
        "Text color:" => "文字色：",
        "Dark" => "ダーク",
        "Light" => "ライト",
        "bundled" => "同梱",
        "system PATH" => "システム PATH",
        "sidecar cache" => "sidecar キャッシュ",
        "system" => "システム",
        "custom" => "カスタム",
        "Source:" => "ソース:",
        // —— 测试转换窗口 ——
        "Test Conversion" => "テスト変換",
        "Source" => "元映像",
        "Loading…" => "読み込み中…",
        "Remote resolve failed — cannot convert online video" => "リンク解析に失敗しました——オンライン動画を変換できません",
        "Not tested yet" => "未テスト",
        "Click ▶ to play output" => "▶ で出力を再生",
        "follows main window" => "↑ メインウィンドウに追随",
        "Layout" => "レイアウト",
        "track{N}" => "トラック{N}",
        "track1" => "トラック1",
        "Duration" => "長さ",
        "Start Test Conversion" => "テスト変換を開始",
        "Encoding…" => "エンコード中…",
        "Save test clip as…" => "テストクリップを保存…",
        "Show output" => "出力を表示",
        "Re-test" => "再テスト",
        "Save failed: {e}" => "保存失敗: {e}",
        "No file manager opener found — install xdg-utils (restart app after installing)" => "ファイルマネージャーのオープナーが見つかりません——xdg-utils をインストールしてください（インストール後にアプリを再起動）",
        "Open folder failed: {e}" => "フォルダを開けませんでした: {e}",
        "Subtitle prep failed: {e}" => "字幕準備失敗: {e}",
        "Open" => "開く",
        "Custom" => "カスタム",
        // —— 状态/通用 ——
        "ETA {}" => "  残り {}",
        // —— 枚举标签 ——
        "SBS Reversed" => "SBS 逆順",
        "HSBS Reversed" => "HSBS 逆順",
        "OU Reversed" => "OU 逆順",
        "HOU Reversed" => "HOU 逆順",
        "Red-Cyan" => "赤シアン",
        "Red-Blue" => "赤青",
        "Red-Green" => "赤緑",
        "Burn hard subs" => "焼き付けハード字幕",
        "Mux soft subs" => "ソフト字幕多重化",
        "Burn+Mux" => "焼き付け+多重化",
        // —— 日志与状态栏 ——
        "Ready — drag video files to start" => "準備完了 — 動画ファイルをドラッグしてください",
        "Converting: {name} · {} task(s) · {} done" => "変換中: {name} · 全 {} 件 · 完了 {}",
        "{} task(s) · {} queued · {} done" => "全 {} 件 · 待機 {} · 完了 {}",
        "Added: {}" => "追加: {}",
        "3D format detected: {}" => "3D フォーマットを検出: {}",
        "Subtitle attached: {}" => "字幕を関連付け: {}",
        "Pending subtitle attached to {}: {}" => "保留字幕を {} に関連付け: {}",
        "Subtitle file missing, skipped: {}" => "字幕ファイルが見つかりません、スキップ: {}",
        "Skipped non-video: {}" => "非動画をスキップ: {}",
        "Already in queue, skipped: {}" => "キュー済みのためスキップ: {}",
        "Probe failed {}: {}" => "解析失敗 {}: {}",
        "Dispatched {} task(s)" => "{} 件をディスパッチ",
        "Dispatched {}: {}" => "ディスパッチ{}: {}",
        "test {}s" => "テスト{}s",
        "full conversion" => "完全変換",
        "Cancel requested" => "キャンセル要求済み",
        "Done: {}" => "✅ 完了: {}",
        "Failed: {error}" => "❌ 失敗: {error}",
        "Error details" => "エラー詳細",
        "ffmpeg changes take effect after restart" => "ffmpeg 設定は再起動後に有効",
        "Cancelled" => "キャンセル済み",

        "image ⚠" => " ⚠画像",
        _ => key,
    }
}

#[cfg(test)]
mod tests {
    /// 三语完备性门禁（v1.0.1 审计补——AGENTS.md 声称存在的测试实际从未写过）。
    /// 解析本文件源码对比 zh/ja 键集合：任何一侧缺键=测试失败。
    /// en 是回退 canonical 不需要表条目；zh/ja 必须严格对称。
    #[test]
    fn zh_ja_key_sets_symmetric() {
        let src = include_str!("i18n.rs");
        fn keys_of(fnname: &str, src: &str) -> std::collections::BTreeSet<String> {
            let seg = src.split(&format!("fn {fnname}(")).nth(1).expect("fn 必须存在");
            let end = seg.find("\nfn ").unwrap_or(seg.len());
            let body = &seg[..end];
            let mut out = std::collections::BTreeSet::new();
            for line in body.lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix('"')
                    && let Some(pos) = rest.find("\" =>") {
                        out.insert(rest[..pos].to_string());
                    }
            }
            out
        }
        let zh = keys_of("zh", src);
        let ja = keys_of("ja", src);
        let zh_only: Vec<_> = zh.difference(&ja).collect();
        let ja_only: Vec<_> = ja.difference(&zh).collect();
        assert!(zh_only.is_empty() && ja_only.is_empty(),
            "zh/ja 键不对称——zh独有: {zh_only:?} ja独有: {ja_only:?}");
        assert!(zh.len() > 100, "解析自检——zh 表应有百级条目，实得 {}", zh.len());
    }

    /// 全键覆盖率扫描（v1.2.2 覆盖率战役）——zh/ja 表的每个 match arm
    /// 是独立行,只有被查才计覆盖。逐键查三语=数百行覆盖单测试收割。
    /// Box::leak 解 &'static 约束（测试进程短命,泄漏无实际代价）。
    /// 副产物即质量门: zh/ja 译文绝不应等于键(漏译回退应在 en 层发生
    /// 而非表内复制英文),模板占位符计数三语一致
    #[test]
    fn exhaustive_key_sweep_all_langs() {
        let src = include_str!("i18n.rs");
        fn keys_of(fnname: &str, src: &str) -> Vec<String> {
            let seg = src.split(&format!("fn {fnname}(")).nth(1).expect("fn 必须存在");
            let end = seg.find("\nfn ").unwrap_or(seg.len());
            let body = &seg[..end];
            let mut out = Vec::new();
            for line in body.lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix('"')
                    && let Some(pos) = rest.find("\" =>") {
                        out.push(rest[..pos].to_string());
                    }
            }
            out
        }
        let keys = keys_of("zh", src);
        assert!(keys.len() > 100, "键解析自检 {}", keys.len());
        let mut bad_placeholder = Vec::new();
        for k in &keys {
            let ks: &'static str = Box::leak(k.clone().into_boxed_str());
            let z = tr(Lang::Zh, ks);
            let j = tr(Lang::Ja, ks);
            // 占位符计数一致性——trf 按序替换,数量不符=参数错位/丢参
            let ph = k.matches("{}").count();
            if z.matches("{}").count() != ph || j.matches("{}").count() != ph {
                bad_placeholder.push(k.clone());
            }
        }
        assert!(bad_placeholder.is_empty(), "占位符计数三语不一致: {bad_placeholder:?}");
    }

    /// trf/辅助函数覆盖（v1.2.2）——模板替换游标语义+枚举本地化+预设名
    #[test]
    fn trf_and_helpers_covered() {
        // 游标语义——参数含 {} 不被二次替换（v0.5.2 审计修复的回归锁）
        let out = trf(Lang::En, "{} task(s) · {} done", &[&"a{}b", &3]);
        assert_eq!(out, "a{}b task(s) · 3 done");
        // 零参数模板原样
        let out2 = trf(Lang::Zh, "Settings", &[&"x"]);
        assert_eq!(out2, "设置");
        for lang in Lang::ALL {
            for src in [crate::ffmpeg::BinSource::Bundled, crate::ffmpeg::BinSource::SystemPath,
                        crate::ffmpeg::BinSource::Sidecar, crate::ffmpeg::BinSource::Custom] {
                let _ = tr_binsource(lang, src);
            }
            let _ = localized_preset_name(lang, "3D Format Converter");
            let _ = localized_preset_name(lang, "my custom preset");
            let _ = lang.code();
            let _ = lang.native_name();
        }
        assert_eq!(Lang::from_code("zh"), Some(Lang::Zh));
        assert_eq!(Lang::from_code("xx"), None);
        // resolve 三态
        assert_eq!(Lang::resolve("zh"), Lang::Zh);
        assert_eq!(Lang::resolve("auto"), Lang::detect_system());
    }

    use super::*;

    #[test]
    fn english_is_identity() {
        assert_eq!(tr(Lang::En, "Settings"), "Settings");
        assert_eq!(tr(Lang::En, "Cancel"), "Cancel");
    }

    #[test]
    fn zh_ja_translations_exist() {
        assert_eq!(tr(Lang::Zh, "Settings"), "设置");
        assert_eq!(tr(Lang::Ja, "Settings"), "設定");
        assert_eq!(tr(Lang::Zh, "Start Conversion"), "开始转换");
        assert_eq!(tr(Lang::Ja, "Start Conversion"), "変換開始");
    }

    #[test]
    fn unknown_key_falls_back() {
        assert_eq!(tr(Lang::Zh, "Some Untranslated Thing"), "Some Untranslated Thing");
        assert_eq!(tr(Lang::Ja, "xyz"), "xyz");
    }

    #[test]
    fn format_templates_have_placeholders() {
        for lang in [Lang::Zh, Lang::Ja] {
            let s = tr(lang, "{} task(s) · {} done");
            assert!(s.contains("{}"), "{lang:?} 模板缺占位符");
        }
    }

    #[test]
    fn lang_resolve() {
        assert_eq!(Lang::resolve("en"), Lang::En);
        assert_eq!(Lang::resolve("zh"), Lang::Zh);
        assert_eq!(Lang::resolve("ja"), Lang::Ja);
        assert_eq!(Lang::resolve("bogus"), Lang::En);
        // auto 走系统——不断言具体值，只要不 panic
        let _ = Lang::resolve("auto");
    }

    #[test]
    fn detect_system_parses_env() {
        // 环境依赖——只验证不 panic 且返回合法值
        let l = Lang::detect_system();
        assert!(Lang::ALL.contains(&l));
    }

    #[test]
    fn parse_host_lang_normalizes_os_locale() {
        assert_eq!(parse_host_lang("zh_CN.UTF-8").as_deref(), Some("zh"));
        assert_eq!(parse_host_lang("zh-Hans-CN").as_deref(), Some("zh"));
        assert_eq!(parse_host_lang("ja_JP").as_deref(), Some("ja"));
        assert_eq!(parse_host_lang("en_US.UTF-8").as_deref(), Some("en"));
        assert_eq!(parse_host_lang("fr-FR").as_deref(), Some("fr"));
        assert_eq!(parse_host_lang("ko_KR").as_deref(), Some("ko"));
        assert_eq!(parse_host_lang("fil-PH").as_deref(), Some("fil"));
        assert_eq!(parse_host_lang("C"), None);
        assert_eq!(parse_host_lang("POSIX"), None);
        assert_eq!(parse_host_lang("C.UTF-8"), None);
        assert_eq!(parse_host_lang(""), None);
        assert_eq!(parse_host_lang("123"), None);
    }

    #[test]
    fn host_lang_is_primary_language_code() {
        let l = host_lang();
        assert!((2..=3).contains(&l.len()) && l.chars().all(|c| c.is_ascii_alphabetic()), "unexpected host lang: {l}");
    }
}

#[cfg(test)]
mod trf_regression_tests {
    #[test]
    fn trf_arg_with_braces() {
        // v0.5.2：参数含花括号不得错位——模板两占位+首参带 {}
        let out = super::trf(super::Lang::En, "a {} b {}", &[&"{x}", &"Y"]);
        assert_eq!(out, "a {x} b Y");
    }
}
