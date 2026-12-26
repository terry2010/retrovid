//! RetroVid 设计系统——语义色板/间距/圆角/字体/图标/组件助手
//!
//! 参考 rerun（商业 egui 产品）路线：不用第三方主题库，
//! 在 stock egui 上以设计令牌 + 组件助手实现商业级观感。
//! 视频工具惯例深色优先。

use egui::{Color32, CornerRadius, Stroke, Visuals};

// ——— 语义色板——明暗双主题 ———

/// 主题
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThemeMode {
    Dark,
    Light,
    /// 跟随系统（v0.7）——解析为 Dark/Light 后应用，系统切换时帧 watcher 自动跟随
    Auto,
}

impl ThemeMode {
    pub fn parse(s: &str) -> Self {
        match s {
            "light" => Self::Light,
            "auto" => Self::Auto,
            _ => Self::Dark,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Auto => "auto",
        }
    }
    /// 解析为具体明暗——Auto 读 egui 的 system_theme（eframe 在 macOS 上实时回填），
    /// 未知/不支持平台回退 Dark
    pub fn resolve(self, ctx: &egui::Context) -> Self {
        match self {
            Self::Auto => match ctx.system_theme() {
                Some(egui::Theme::Light) => Self::Light,
                _ => Self::Dark,
            },
            m => m,
        }
    }
    pub fn egui_theme(self) -> egui::Theme {
        match self {
            Self::Light => egui::Theme::Light,
            _ => egui::Theme::Dark,
        }
    }
}

/// 调色板实例（Copy——每帧读取零成本）
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub bg_deep: Color32,
    pub bg_panel: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub surface_active: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub on_accent: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub progress: Color32,
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            // v0.6 视觉重构：分层 delta 拉开——原 delta 9/16 几乎不可辨
            bg_deep: Color32::from_rgb(11, 12, 15),
            bg_panel: Color32::from_rgb(23, 25, 30),
            surface: Color32::from_rgb(46, 51, 60),
            surface_hover: Color32::from_rgb(58, 64, 75),
            surface_active: Color32::from_rgb(66, 73, 85),
            border: Color32::from_rgb(58, 63, 73),
            text: Color32::from_rgb(232, 233, 236),
            text_dim: Color32::from_rgb(176, 180, 189),
            text_faint: Color32::from_rgb(130, 135, 144),
            accent: Color32::from_rgb(79, 140, 255),
            accent_hover: Color32::from_rgb(105, 158, 255),
            on_accent: Color32::WHITE,
            success: Color32::from_rgb(63, 185, 80),
            warning: Color32::from_rgb(210, 153, 34),
            danger: Color32::from_rgb(248, 81, 73),
            progress: Color32::from_rgb(79, 140, 255),
        }
    }

    /// 浅色主题——专业工具风（参考 Linear/Xcode 浅色：近白底+深字+降饱和强调色保证对比度）
    pub fn light() -> Self {
        Self {
            // v0.9.21 浅色重做：大面积 bg_deep 用中灰必"灰不溜秋"——专业浅色
            // （Linear/Apple/VS Code Light+）范式是近白底+白卡片+发丝描边，
            // 层次靠极浅冷灰分离而非中灰压实。亮色系约束：bg_deep 通道和须 >500
            // （theme_auto 测试门禁）
            bg_deep: Color32::from_rgb(237, 240, 244),
            bg_panel: Color32::from_rgb(248, 249, 251),
            surface: Color32::from_rgb(255, 255, 255),
            surface_hover: Color32::from_rgb(242, 245, 249),
            surface_active: Color32::from_rgb(231, 236, 242),
            border: Color32::from_rgb(211, 217, 226),
            text: Color32::from_rgb(27, 29, 33),
            text_dim: Color32::from_rgb(90, 97, 108),
            text_faint: Color32::from_rgb(146, 153, 162),
            accent: Color32::from_rgb(37, 99, 235),
            accent_hover: Color32::from_rgb(59, 118, 245),
            on_accent: Color32::WHITE,
            success: Color32::from_rgb(22, 132, 62),
            warning: Color32::from_rgb(182, 86, 10),
            danger: Color32::from_rgb(208, 41, 41),
            progress: Color32::from_rgb(37, 99, 235),
        }
    }

    pub fn of(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::light(),
            _ => Self::dark(),
        }
    }
}

use std::sync::{OnceLock, RwLock};

fn palette_holder() -> &'static RwLock<Palette> {
    static PALETTE: OnceLock<RwLock<Palette>> = OnceLock::new();
    PALETTE.get_or_init(|| RwLock::new(Palette::dark()))
}

/// 当前生效调色板（UI 单线程读，成本可忽略）
pub fn palette() -> Palette {
    *palette_holder().read().unwrap()
}

/// 切换调色板（改主题时调用——install_theme 内部已调，外部一般不用直接调）
pub fn set_palette(p: Palette) {
    *palette_holder().write().unwrap() = p;
}

/// 语义色访问——全代码库统一入口，主题切换即时生效
pub mod colors {
    use egui::Color32;
    pub fn bg_deep() -> Color32 { super::palette().bg_deep }
    pub fn bg_panel() -> Color32 { super::palette().bg_panel }
    pub fn surface() -> Color32 { super::palette().surface }
    pub fn surface_hover() -> Color32 { super::palette().surface_hover }
    pub fn surface_active() -> Color32 { super::palette().surface_active }
    pub fn border() -> Color32 { super::palette().border }
    pub fn text() -> Color32 { super::palette().text }
    pub fn text_dim() -> Color32 { super::palette().text_dim }
    pub fn text_faint() -> Color32 { super::palette().text_faint }
    pub fn accent() -> Color32 { super::palette().accent }
    /// 进度条轨道色——两主题下都与背景有足够对比（浅色模式滑条隐形问题修复）
    pub fn progress_track() -> Color32 {
        let p = super::palette();
        // 轨道= border 提亮一档：深主题偏亮灰、浅主题偏中灰——填充 accent 在上对比清晰
        if p.bg_panel.r() > 200 {
            Color32::from_rgb(188, 195, 205) // 浅色：明确可见的中性灰
        } else {
            Color32::from_rgb(62, 68, 78) // 深色：比面板亮但凹陷感
        }
    }
    pub fn accent_hover() -> Color32 { super::palette().accent_hover }
    pub fn on_accent() -> Color32 { super::palette().on_accent }
    pub fn success() -> Color32 { super::palette().success }
    pub fn warning() -> Color32 { super::palette().warning }
    pub fn danger() -> Color32 { super::palette().danger }
    pub fn progress() -> Color32 { super::palette().progress }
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
    pub const FONT_MICRO: f32 = 11.5;
    pub const FONT_SMALL: f32 = 13.0;
    pub const FONT_BODY: f32 = 15.0;
    pub const FONT_HEADING: f32 = 17.5;
    pub const FONT_TITLE: f32 = 19.5;
}

/// 把设计系统应用到 egui 上下文。`mode` 指定明暗——两套 style 都按对应调色板写死，
/// 规避 egui 0.38 系统主题激活机制导致半明半暗的坑。
pub fn install(ctx: &egui::Context) {
    install_theme(ctx, ThemeMode::Dark);
}

/// 帧 watcher（v0.7 跟随系统）——每帧在中心面板调用：
/// settings 为 auto 时跟踪 system_theme 变化即时换肤；手动模式下此函数恒为 no-op。
pub fn sync_system_theme(ctx: &egui::Context, theme_setting: &str) {
    let want = ThemeMode::parse(theme_setting);
    let resolved = want.resolve(ctx);
    let cur = APPLIED_MODE.load(std::sync::atomic::Ordering::Relaxed);
    let want_idx = match resolved { ThemeMode::Light => 1, _ => 0 };
    if cur != want_idx {
        install_theme(ctx, resolved);
    }
}

/// 当前已应用的解析后模式（watcher 比对用）——0=Dark 1=Light
static APPLIED_MODE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 主题感知的完整安装/切换——可在运行期重复调用实现即时换肤。
/// Auto 在此解析为具体明暗后应用。
pub fn install_theme(ctx: &egui::Context, mode: ThemeMode) {
    let mode = mode.resolve(ctx);
    APPLIED_MODE.store(match mode { ThemeMode::Light => 1, _ => 0 }, std::sync::atomic::Ordering::Relaxed);
    ctx.set_theme(mode.egui_theme());
    set_palette(Palette::of(mode));
    let p = palette();
    let base_visuals = match mode {
        ThemeMode::Light => Visuals::light(),
        _ => Visuals::dark(),
    };

    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        let mut style = (*ctx.style_of(theme)).clone();

        use egui::{FontFamily, FontId, TextStyle};
        style.text_styles.insert(TextStyle::Small, FontId::new(metrics::FONT_SMALL, FontFamily::Proportional));
        style.text_styles.insert(TextStyle::Body, FontId::new(metrics::FONT_BODY, FontFamily::Proportional));
        style.text_styles.insert(TextStyle::Button, FontId::new(metrics::FONT_BODY, FontFamily::Proportional));
        style.text_styles.insert(TextStyle::Heading, FontId::new(metrics::FONT_TITLE, FontFamily::Name("semibold".into())));
        style.text_styles.insert(TextStyle::Monospace, FontId::new(metrics::FONT_SMALL, FontFamily::Monospace));

        style.spacing.item_spacing = egui::vec2(metrics::SPACE_SM, metrics::SPACE_SM);
        style.spacing.button_padding = egui::vec2(metrics::SPACE_MD + 2.0, metrics::SPACE_XS + 2.0);
        style.spacing.menu_margin = egui::Margin::same(metrics::ROUNDING_BTN as i8);
        style.spacing.window_margin = egui::Margin::same(metrics::SPACE_LG as i8);
        style.spacing.indent = metrics::SPACE_LG;
        style.spacing.interact_size = egui::vec2(44.0, 26.0);

        let v = &mut style.visuals;
        *v = base_visuals.clone();
        v.panel_fill = p.bg_panel;
        v.window_fill = p.bg_panel;
        v.extreme_bg_color = p.bg_deep;
        v.faint_bg_color = p.surface;
        v.override_text_color = Some(p.text);

        v.widgets.noninteractive.bg_fill = p.surface;
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.noninteractive.corner_radius = CornerRadius::same(metrics::ROUNDING_BTN);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);

        v.widgets.inactive.bg_fill = p.surface;
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.inactive.corner_radius = CornerRadius::same(metrics::ROUNDING_BTN);
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border.gamma_multiply(0.6));

        v.widgets.hovered.bg_fill = p.surface_hover;
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.hovered.corner_radius = CornerRadius::same(metrics::ROUNDING_BTN);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);

        v.widgets.active.bg_fill = p.surface_active;
        v.widgets.active.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.active.corner_radius = CornerRadius::same(metrics::ROUNDING_BTN);
        v.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);

        v.selection.bg_fill = p.accent.gamma_multiply(0.35);
        v.selection.stroke = Stroke::new(1.0, p.accent);

        v.hyperlink_color = p.accent;
        v.slider_trailing_fill = true;
        v.widgets.open.bg_fill = p.surface_active;
        v.widgets.open.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.open.corner_radius = CornerRadius::same(metrics::ROUNDING_BTN);
        v.widgets.open.bg_stroke = Stroke::new(1.0, p.accent.gamma_multiply(0.7));

        v.window_corner_radius = CornerRadius::same(metrics::ROUNDING_CARD);
        v.window_stroke = Stroke::new(1.0, p.border);
        let shadow_color = match mode {
            ThemeMode::Light => Color32::from_black_alpha(40),
            _ => Color32::from_black_alpha(90),
        };
        v.window_shadow = egui::epaint::Shadow {
            offset: [0, 4],
            blur: 16,
            spread: 0,
            color: shadow_color,
        };
        v.popup_shadow = egui::epaint::Shadow {
            offset: [0, 2],
            blur: 10,
            spread: 0,
            color: shadow_color,
        };

        ctx.set_style_of(theme, style);
    }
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
        egui::Button::new(egui::RichText::new(text).color(colors::on_accent()))
            .fill(colors::accent())
            .corner_radius(metrics::ROUNDING_BTN)
            .stroke(Stroke::NONE),
    )
}

pub fn primary_button_enabled(ui: &mut egui::Ui, enabled: bool, text: impl Into<String>) -> egui::Response {
    let text = text.into();
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(text).color(colors::on_accent()))
            .fill(colors::accent())
            .corner_radius(metrics::ROUNDING_BTN)
            .stroke(Stroke::NONE),
    )
}

/// 全宽英雄按钮——详情面板主角专用。固定高度 deliberate hero（34px），
/// **严禁用 centered_and_justified 实现全宽**——egui 该布局 cross_justify=true
/// 会把按钮在交叉轴（垂直）拉伸吃掉全部剩余空间，其后的行被挤出面板底缘剪裁
/// （v0.9.21 精炼事故：主角 93px 高、次要动作排整排消失的实证）。
pub fn primary_button_full_width(ui: &mut egui::Ui, enabled: bool, text: impl Into<String>) -> egui::Response {
    let text = text.into();
    let w = ui.available_width();
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(text).color(colors::on_accent()))
            .fill(colors::accent())
            .corner_radius(metrics::ROUNDING_BTN)
            .stroke(Stroke::NONE)
            .min_size(egui::vec2(w, 34.0)),
    )
}

/// 危险按钮
pub fn danger_button(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    let text = text.into();
    ui.add(
        egui::Button::new(egui::RichText::new(text).color(colors::on_accent()))
            .fill(colors::danger().gamma_multiply(0.85))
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
        semibold(&label, metrics::FONT_MICRO).color(colors::text_faint()),
    );
    ui.add_space(metrics::SPACE_XS / 2.0);
}

/// 细发丝分隔线（比 egui 默认 separator 克制）
pub fn hairline(ui: &mut egui::Ui) {
    ui.add_space(metrics::SPACE_XS);
    let rect = ui.available_rect_before_wrap();
    let h = rect.height().min(1.0);
    let line = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width().min(ui.available_width()), h));
    ui.painter().rect_filled(line, 0.0, colors::border().gamma_multiply(0.5));
    ui.add_space(metrics::SPACE_XS);
}

/// 说明性弱文字
/// accent 淡色底（v0.6）——选中态/强调 badge 的柔和 accent 存在
pub fn accent_dim() -> Color32 {
    colors::accent().gamma_multiply(0.16)
}

/// 数字等宽文本（v0.6）——尺寸/时长/分辨率等关键数据的视觉分量
pub fn mono_text(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    ui.label(
        egui::RichText::new(text.into())
            .family(egui::FontFamily::Monospace)
            .size(metrics::FONT_SMALL + 0.5)
            .color(colors::text()),
    )
}

pub fn dim_text(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(egui::RichText::new(text.into()).size(metrics::FONT_SMALL).color(colors::text_dim()));
}


/// 信息行（正文亮度、小字号——比 dim_text 更强调）
pub fn info_text(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(egui::RichText::new(text.into()).size(metrics::FONT_SMALL + 0.5).color(colors::text()));
}

/// 卡片容器帧
pub fn card_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::group(ui.style())
        .fill(colors::surface())
        .corner_radius(metrics::ROUNDING_CARD)
        .inner_margin(egui::Margin::symmetric(metrics::SPACE_LG as i8, metrics::SPACE_MD as i8))
        .stroke(Stroke::new(1.0, colors::border()))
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

/// 文字徽章图标（#1——队列 DEMO 同款：边框+文字，非图像 logo）。
/// 详情面板区块行首用，固定宽保证下拉框左对齐节奏。
pub fn text_badge(ui: &mut egui::Ui, text: &str) {
    egui::Frame::NONE
        .stroke(egui::Stroke::new(1.0, colors::border()))
        .corner_radius(3)
        .inner_margin(egui::Margin::symmetric(3, 1))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(text)
                    .size(metrics::FONT_SMALL)
                    .color(colors::text_dim())
                    .strong(),
            );
        });
}

// ——— 分段选择控件（toggle group）———
/// 分段选择器：单强调色商业控件。options = (值, 标签) 列表，返回是否变更。
/// 选中段=填充 hover 表面+强调色细边，未选=半透底弱字，段间无缝拼合。
pub fn segmented<T: PartialEq + Clone>(
    ui: &mut egui::Ui,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let n = options.len();
        for (i, (val, label)) in options.iter().enumerate() {
            let selected = *current == *val;
            let r = metrics::ROUNDING_BTN;
            let rounding = egui::CornerRadius {
                nw: if i == 0 { r } else { 0 },
                sw: if i == 0 { r } else { 0 },
                ne: if i == n - 1 { r } else { 0 },
                se: if i == n - 1 { r } else { 0 },
            };
            let (fill, stroke, text_color) = if selected {
                (colors::surface_hover(), Stroke::new(1.0, colors::accent()), colors::text())
            } else {
                (colors::surface().gamma_multiply(0.6), Stroke::new(1.0, colors::border()), colors::text_dim())
            };
            let btn = egui::Button::new(egui::RichText::new(*label).size(metrics::FONT_SMALL).color(text_color))
                .fill(fill)
                .stroke(stroke)
                .corner_radius(rounding);
            if ui.add(btn).clicked() && !selected {
                *current = val.clone();
                changed = true;
            }
        }
    });
    changed
}

// ——— phosphor 图标（与文字分离，UI 中格式为 `format!("{icon}  {text}")`） ———
pub mod icons {
    use egui_phosphor::regular as ph;
    pub const PLAY: &str = ph::PLAY;
    pub const PAUSE: &str = ph::PAUSE;
    pub const STOP: &str = ph::STOP;
    pub const SETTINGS: &str = ph::GEAR_SIX;
    pub const UPDATE: &str = ph::ARROW_LINE_UP;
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
    pub const BROADCAST: &str = ph::BROADCAST;
    pub const COPY: &str = ph::COPY;
    pub const DEVICES: &str = ph::DEVICES;
    pub const LAYOUT: &str = ph::ARROWS_VERTICAL;
    pub const LANGUAGE: &str = ph::TRANSLATE;
    pub const SAVING: &str = ph::CLOUD_ARROW_DOWN;
    pub const EXPORT: &str = ph::EXPORT;
    pub const FLAME: &str = ph::FIRE;
    pub const CUBE: &str = ph::CUBE;
    pub const EXPAND: &str = ph::CARET_DOWN;
    pub const COLLAPSE: &str = ph::CARET_UP;
    pub const PROXY: &str = ph::GLOBE;
}

/// 图标+文字组合（图标着色与文字一致，间距一致）
pub fn icon_text(icon: &str, text: &str) -> String {
    format!("{icon}  {text}")
}
