//! RetroVid 设计系统——语义色板/间距/圆角/字体/图标/组件助手
//!
//! 参考 rerun（商业 egui 产品）路线：不用第三方主题库，
//! 在 stock egui 上以设计令牌 + 组件助手实现商业级观感。
//! 视频工具惯例深色优先。

use egui::{Color32, CornerRadius, Stroke, Visuals};

// ——— 语义色板（深色） ———
pub mod colors {
    use egui::Color32;
    /// 窗口底色（最深）
    pub const BG_DEEP: Color32 = Color32::from_rgb(15, 16, 19);
    /// 面板底色
    pub const BG_PANEL: Color32 = Color32::from_rgb(24, 26, 31);
    /// 卡片/控件表面
    pub const SURFACE: Color32 = Color32::from_rgb(40, 44, 51);
    /// 悬停表面
    pub const SURFACE_HOVER: Color32 = Color32::from_rgb(52, 57, 66);
    /// 按下表面
    pub const SURFACE_ACTIVE: Color32 = Color32::from_rgb(58, 64, 74);
    /// 发丝边框
    pub const BORDER: Color32 = Color32::from_rgb(52, 56, 65);
    /// 主文字
    pub const TEXT: Color32 = Color32::from_rgb(232, 233, 236);
    /// 次要文字
    pub const TEXT_DIM: Color32 = Color32::from_rgb(176, 180, 189);
    /// 弱文字（占位/说明）
    pub const TEXT_FAINT: Color32 = Color32::from_rgb(130, 135, 144);
    /// 品牌强调色（专业蓝）
    pub const ACCENT: Color32 = Color32::from_rgb(79, 140, 255);
    /// 强调色悬停
    pub const ACCENT_HOVER: Color32 = Color32::from_rgb(105, 158, 255);
    /// 强调色上的文字
    pub const ON_ACCENT: Color32 = Color32::WHITE;
    pub const SUCCESS: Color32 = Color32::from_rgb(63, 185, 80);
    pub const WARNING: Color32 = Color32::from_rgb(210, 153, 34);
    pub const DANGER: Color32 = Color32::from_rgb(248, 81, 73);
    /// 进度条填充
    pub const PROGRESS: Color32 = ACCENT;
}

// ——— 尺寸令牌 ———
pub mod metrics {
    pub const SPACE_XS: f32 = 5.0;
    pub const SPACE_SM: f32 = 9.0;
    pub const SPACE_MD: f32 = 14.0;
    pub const SPACE_LG: f32 = 18.0;
    pub const SPACE_XL: f32 = 28.0;
    pub const ROUNDING_BTN: u8 = 6;
    pub const ROUNDING_CARD: u8 = 8;
    pub const FONT_MICRO: f32 = 11.0;
    pub const FONT_SMALL: f32 = 12.5;
    pub const FONT_BODY: f32 = 14.5;
    pub const FONT_HEADING: f32 = 17.0;
    pub const FONT_TITLE: f32 = 19.0;
}

/// 把设计系统应用到 egui 上下文（启动时一次）
///
/// egui 0.38 关键坑：dark/light 两套 style 并存，`global_style_mut` 只改"当前激活"那套，
/// 而激活套由系统主题决定——macOS 浅色模式下我们的深色系定制会整个落空（控件渲染 stock 浅色）。
/// 本应用只做深色专业工具风：强制 Theme::Dark + 两套 style 都写死我们的设计系统。
pub fn install(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();

    // 字号阶梯
    use egui::{FontFamily, FontId, TextStyle};
    style.text_styles.insert(TextStyle::Small, FontId::new(metrics::FONT_SMALL, FontFamily::Proportional));
    style.text_styles.insert(TextStyle::Body, FontId::new(metrics::FONT_BODY, FontFamily::Proportional));
    style.text_styles.insert(TextStyle::Button, FontId::new(metrics::FONT_BODY, FontFamily::Proportional));
    style.text_styles.insert(TextStyle::Heading, FontId::new(metrics::FONT_TITLE, FontFamily::Name("semibold".into())));
    style.text_styles.insert(TextStyle::Monospace, FontId::new(metrics::FONT_SMALL, FontFamily::Monospace));

    // 间距节奏
    style.spacing.item_spacing = egui::vec2(metrics::SPACE_SM, metrics::SPACE_SM);
    style.spacing.button_padding = egui::vec2(metrics::SPACE_MD + 2.0, metrics::SPACE_XS + 2.0);
    style.spacing.menu_margin = egui::Margin::same(metrics::ROUNDING_BTN as i8);
    style.spacing.window_margin = egui::Margin::same(metrics::SPACE_LG as i8);
    style.spacing.indent = metrics::SPACE_LG;
    style.spacing.interact_size = egui::vec2(44.0, 26.0);

    // 深色视觉
    let v = &mut style.visuals;
    *v = Visuals::dark();
    v.panel_fill = colors::BG_PANEL;
    v.window_fill = colors::BG_PANEL;
    v.extreme_bg_color = colors::BG_DEEP;
    v.faint_bg_color = colors::SURFACE;
    v.override_text_color = Some(colors::TEXT);

    // 控件三态
    v.widgets.noninteractive.bg_fill = colors::SURFACE;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, colors::TEXT);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(metrics::ROUNDING_BTN);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, colors::BORDER);

    v.widgets.inactive.bg_fill = colors::SURFACE;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, colors::TEXT);
    v.widgets.inactive.corner_radius = CornerRadius::same(metrics::ROUNDING_BTN);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, colors::BORDER.gamma_multiply(0.6));

    v.widgets.hovered.bg_fill = colors::SURFACE_HOVER;
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, colors::TEXT);
    v.widgets.hovered.corner_radius = CornerRadius::same(metrics::ROUNDING_BTN);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, colors::ACCENT);

    v.widgets.active.bg_fill = colors::SURFACE_ACTIVE;
    v.widgets.active.fg_stroke = Stroke::new(1.0, colors::TEXT);
    v.widgets.active.corner_radius = CornerRadius::same(metrics::ROUNDING_BTN);
    v.widgets.active.bg_stroke = Stroke::new(1.0, colors::ACCENT);

    // 选中态（下拉高亮等）
    v.selection.bg_fill = colors::ACCENT.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, colors::ACCENT);

    // 超链接/强调
    v.hyperlink_color = colors::ACCENT;
    // 打开态（combo 按下）也保持暗色镀铬
    v.widgets.open.bg_fill = colors::SURFACE_ACTIVE;
    v.widgets.open.fg_stroke = Stroke::new(1.0, colors::TEXT);
    v.widgets.open.corner_radius = CornerRadius::same(metrics::ROUNDING_BTN);
    v.widgets.open.bg_stroke = Stroke::new(1.0, colors::ACCENT.gamma_multiply(0.7));

    // 窗口
    v.window_corner_radius = CornerRadius::same(metrics::ROUNDING_CARD);
    v.window_stroke = Stroke::new(1.0, colors::BORDER);
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(90),
    };

    // 弹出菜单
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 2],
        blur: 10,
        spread: 0,
        color: Color32::from_black_alpha(70),
    };

    ctx.all_styles_mut(|s| *s = style.clone());
}

// ——— 组件助手 ———

/// 半粗强调的便捷构造（egui strong() 不换字体，层级出不来——用真字重）
pub fn semibold(text: impl Into<String>, size: f32) -> egui::RichText {
    egui::RichText::new(text.into()).family(egui::FontFamily::Name("semibold".into())).size(size)
}


/// 主按钮（强调色填充）
pub fn primary_button(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    let text = text.into();
    ui.add(
        egui::Button::new(egui::RichText::new(text).color(colors::ON_ACCENT))
            .fill(colors::ACCENT)
            .corner_radius(metrics::ROUNDING_BTN)
            .stroke(Stroke::NONE),
    )
}

pub fn primary_button_enabled(ui: &mut egui::Ui, enabled: bool, text: impl Into<String>) -> egui::Response {
    let text = text.into();
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(text).color(colors::ON_ACCENT))
            .fill(colors::ACCENT)
            .corner_radius(metrics::ROUNDING_BTN)
            .stroke(Stroke::NONE),
    )
}

/// 危险按钮
pub fn danger_button(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    let text = text.into();
    ui.add(
        egui::Button::new(egui::RichText::new(text).color(colors::ON_ACCENT))
            .fill(colors::DANGER.gamma_multiply(0.85))
            .corner_radius(metrics::ROUNDING_BTN)
            .stroke(Stroke::NONE),
    )
}

/// 小节标题——商业软件分区 micro-label：拉丁转大写+小字号+弱色+间距
pub fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.add_space(metrics::SPACE_SM);
    // 拉丁文大写化（CJK 无大小写概念，保持原样但同样弱化）
    let label = if text.is_ascii() { text.to_uppercase() } else { text.to_string() };
    ui.label(
        semibold(&label, metrics::FONT_MICRO).color(colors::TEXT_FAINT),
    );
    ui.add_space(metrics::SPACE_XS / 2.0);
}

/// 细发丝分隔线（比 egui 默认 separator 克制）
pub fn hairline(ui: &mut egui::Ui) {
    ui.add_space(metrics::SPACE_XS);
    let rect = ui.available_rect_before_wrap();
    let h = rect.height().min(1.0);
    let line = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width().min(ui.available_width()), h));
    ui.painter().rect_filled(line, 0.0, colors::BORDER.gamma_multiply(0.5));
    ui.add_space(metrics::SPACE_XS);
}

/// 说明性弱文字
pub fn dim_text(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(egui::RichText::new(text.into()).size(metrics::FONT_SMALL).color(colors::TEXT_DIM));
}


/// 信息行（正文亮度、小字号——比 dim_text 更强调）
pub fn info_text(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(egui::RichText::new(text.into()).size(metrics::FONT_SMALL + 0.5).color(colors::TEXT));
}

/// 卡片容器帧
pub fn card_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::group(ui.style())
        .fill(colors::SURFACE)
        .corner_radius(metrics::ROUNDING_CARD)
        .inner_margin(egui::Margin::symmetric(metrics::SPACE_LG as i8, metrics::SPACE_MD as i8))
        .stroke(Stroke::new(1.0, colors::BORDER))
}

/// 状态徽标（彩色小胶囊文字）
pub fn status_badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::NONE
        .fill(color.gamma_multiply(0.18))
        .corner_radius(4)
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(metrics::FONT_SMALL).color(color).strong());
        });
}

// ——— phosphor 图标（与文字分离，UI 中格式为 `format!("{icon}  {text}")`） ———
pub mod icons {
    use egui_phosphor::regular as ph;
    pub const PLAY: &str = ph::PLAY;
    pub const PAUSE: &str = ph::PAUSE;
    pub const STOP: &str = ph::STOP;
    pub const SETTINGS: &str = ph::GEAR_SIX;
    pub const FOLDER_OPEN: &str = ph::FOLDER_OPEN;
    pub const FOLDER: &str = ph::FOLDER;
    pub const TRASH: &str = ph::TRASH;
    pub const PLUS: &str = ph::PLUS;
    pub const CLOSE: &str = ph::X;
    pub const TEST: &str = ph::FLASK;
    pub const RETEST: &str = ph::ARROW_CLOCKWISE;
    pub const AUDIO: &str = ph::SPEAKER_HIGH;
    pub const SUBTITLES: &str = ph::SUBTITLES;
    pub const FILM: &str = ph::FILM_STRIP;
    pub const QUEUE: &str = ph::QUEUE;
    pub const SKIP_BACK: &str = ph::SKIP_BACK;
    pub const SKIP_FWD: &str = ph::SKIP_FORWARD;
    pub const TIMER: &str = ph::TIMER;
    pub const HOURGLASS: &str = ph::HOURGLASS;
    pub const CANCELLED: &str = ph::PROHIBIT;
    pub const DONE: &str = ph::CHECK_CIRCLE;
    pub const FAILED: &str = ph::X_CIRCLE;
    pub const WARN: &str = ph::WARNING_CIRCLE;
    pub const FILE_VIDEO: &str = ph::FILE_VIDEO;
    pub const LAYOUT: &str = ph::ARROWS_VERTICAL;
    pub const LANGUAGE: &str = ph::TRANSLATE;
    pub const SAVING: &str = ph::CLOUD_ARROW_DOWN;
}

/// 图标+文字组合（图标着色与文字一致，间距一致）
pub fn icon_text(icon: &str, text: &str) -> String {
    format!("{icon}  {text}")
}
