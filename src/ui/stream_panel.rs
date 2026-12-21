//! 串流面板——顶部内嵌条（v1.0.18 取代浮动窗）
//! 三态：Hidden/Expanded/Collapsed。QR 只在建立相需要占面积，
//! 扫完后播放状态一行就够——展开/收起渐变是侧栏做不到的形态。
//! 纯渲染薄层：状态全在 AppState.lan_server（LanServer）与 Shared。
//! 文件列表不在这里——队列本身就是串流库（同序同名投影），
//! 行内徽标承载逐文件状态，消灭"两份清单"心智负担。

use crate::app::{AppState, StreamPanelMode};
use crate::lanserver::{self, qr};
use crate::t;
use crate::ui::theme::{colors, dim_text, icon_text, icons, metrics, section_label};

/// 展开态基础高度——QR 132 + header 行 + 边距的实测 fits
const EXPANDED_H: f32 = 184.0;
/// 收起态高度——单行条
const COLLAPSED_H: f32 = 34.0;
/// 诊断展开附加高度（最新 8 行 monospace 小字+标题行）
const DIAG_EXTRA_H: f32 = 150.0;
/// QR 边长——3DS 扫码实证尺寸，与白底衬逻辑沿用浮窗版
const QR_SIZE: f32 = 132.0;

/// 顶部条入口——mod.rs 在 topbar 之后调用（Panel::top 顺序=自上而下）
pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    if state.stream_panel == StreamPanelMode::Hidden {
        return;
    }
    let diag_open = ui.ctx().data_mut(|d| d.get_temp(egui::Id::unique("stream_diag_open"))).unwrap_or(false);
    let h = match state.stream_panel {
        StreamPanelMode::Expanded => if diag_open { EXPANDED_H + DIAG_EXTRA_H } else { EXPANDED_H },
        StreamPanelMode::Collapsed => COLLAPSED_H,
        StreamPanelMode::Hidden => unreachable!(),
    };
    egui::Panel::top("stream_panel")
        .exact_size(h)
        .frame(egui::Frame::NONE.fill(colors::bg_panel()).inner_margin(egui::Margin::symmetric(metrics::SPACE_LG as i8, metrics::SPACE_SM as i8)))
        .show(ui, |ui| {
            // 底缘发丝线——与队列的分层锚点（topbar 同款）
            let rect = ui.max_rect();
            ui.painter().rect_filled(
                egui::Rect::from_min_size(
                    egui::pos2(rect.left(), rect.bottom() - 1.0),
                    egui::vec2(rect.width(), 1.0),
                ),
                0.0,
                colors::border().gamma_multiply(0.55),
            );
            match state.stream_panel {
                StreamPanelMode::Expanded => expanded_ui(ui, state, diag_open),
                StreamPanelMode::Collapsed => collapsed_ui(ui, state),
                StreamPanelMode::Hidden => unreachable!(),
            }
        });
    // 播放状态/转码进度需要持续刷新——服务器活着就泵（不依赖面板开合：
    // 收起态的播放摘要同样是实时数据）
    if state.lan_server.as_ref().is_some_and(|s| s.is_running()) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }
}

// ———————————————————— 展开态 ————————————————————

fn expanded_ui(ui: &mut egui::Ui, state: &mut AppState, diag_open: bool) {
    let lang = state.lang();
    // header：标题+状态 … 折叠钮+启停钮
    ui.horizontal(|ui| {
        section_label(ui, t!(lang, "Server"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            server_toggle_button(ui, state, lang);
            if ui.small_button(icon_text(icons::COLLAPSE, t!(lang, "Collapse"))).clicked() {
                state.stream_panel = StreamPanelMode::Collapsed;
            }
        });
    });
    ui.add_space(metrics::SPACE_XS);

    let running = state.lan_server.as_ref().is_some_and(|s| s.is_running());
    if !running {
        dim_text(ui, t!(lang, "Server is stopped"));
        dim_text(ui, t!(lang, "Start the server to watch on your device"));
        return;
    }
    // 错误优先于 URL 缺失——bind 失败时用户要看到的是原因不是"无地址"
    if let Some(err) = state.lan_server.as_ref().and_then(|s| s.shared.status.read().unwrap().error.clone()) {
        ui.label(egui::RichText::new(err).color(colors::danger()).size(metrics::FONT_SMALL));
        return;
    }
    let Some(url) = state.lan_server.as_ref().and_then(|s| s.shared.status.read().unwrap().url()) else {
        dim_text(ui, t!(lang, "No LAN address"));
        return;
    };

    ui.horizontal(|ui| {
        // —— QR——
        qr_block(ui, state, &url);
        ui.add_space(metrics::SPACE_MD);
        // —— 地址+速查 ——
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&url).family(egui::FontFamily::Monospace).size(metrics::FONT_HEADING).color(colors::accent()).strong());
                if ui.button(icon_text(icons::COPY, t!(lang, "Copy"))).clicked() {
                    ui.ctx().copy_text(url.clone());
                }
            });
            ui.add_space(metrics::SPACE_SM);
            dim_text(ui, t!(lang, "3DS: scan QR (L+R on HOME menu)"));
            dim_text(ui, t!(lang, "Vita: enter in NetStream/browser"));
            dim_text(ui, t!(lang, "PSP: Tilefinch address bar"));
        });
        ui.add_space(metrics::SPACE_LG);
        // —— 播放状态+诊断（占剩余宽）——
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            now_playing_rows(ui, state, lang, 3);
            diag_block(ui, state, lang, diag_open);
        });
    });
}

fn qr_block(ui: &mut egui::Ui, state: &mut AppState, url: &str) {
    let fresh = state.stream_qr.as_ref().is_none_or(|(u, _)| u != url);
    if fresh
        && let Some(img) = qr::qr_image(url) {
            let tex = ui.ctx().load_texture("lan_qr", img, egui::TextureOptions::NEAREST);
            state.stream_qr = Some((url.to_string(), tex));
        }
    if let Some((_, tex)) = &state.stream_qr {
        // 白底衬——深色主题下 QR 扫不出是经典坑
        let (rect, _) = ui.allocate_exact_size(egui::vec2(QR_SIZE, QR_SIZE), egui::Sense::hover());
        ui.painter().rect_filled(rect, 6.0, egui::Color32::WHITE);
        let inner = rect.shrink(6.0);
        ui.painter().image(
            tex.id(),
            inner,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    }
}

/// 播放状态行——片名是 link：点击选中队列对应行（ServeItem.id==job id）。
/// 心智闭环：「3DS 在放什么」一键跳到「它的参数是什么」
fn now_playing_rows(ui: &mut egui::Ui, state: &mut AppState, lang: crate::i18n::Lang, max_rows: usize) {
    let Some(srv) = &state.lan_server else { return };
    let plays = lanserver::infer_playback(&srv.shared);
    section_label(ui, t!(lang, "Now playing"));
    if plays.is_empty() {
        dim_text(ui, t!(lang, "No active playback"));
        return;
    }
    let lib = srv.shared.library.read().unwrap().clone();
    let mut select_job = None;
    for p in plays.iter().take(max_rows) {
        let name = lib.iter().find(|i| i.id == p.item).map(|i| i.name.clone()).unwrap_or_else(|| "…".into());
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(p.device.label()).size(metrics::FONT_SMALL).color(colors::text_dim()));
            ui.label(egui::RichText::new(&p.client).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::text_faint()));
            if ui.link(egui::RichText::new(truncate(&name, 28)).size(metrics::FONT_SMALL)).clicked() {
                select_job = Some(p.item);
            }
            ui.label(egui::RichText::new(&p.position_desc).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::accent()));
        });
    }
    if plays.len() > max_rows {
        dim_text(ui, crate::i18n::trf(lang, "+{} more", &[&(plays.len() - max_rows).to_string()]));
    }
    if let Some(id) = select_job
        && state.queue.get(id).is_some() {
            state.selected = Some(id);
        }
}

/// 诊断信标——默认折叠（开发向内容不占日常高度），展开时面板动态加高。
/// 3DS 浏览器 /diag 实验回传逐条显示（最新在前）——v0.8.4 平台实证通道
fn diag_block(ui: &mut egui::Ui, state: &mut AppState, lang: crate::i18n::Lang, diag_open: bool) {
    let id = egui::Id::unique("stream_diag_open");
    let count = state.lan_server.as_ref().map(|s| {
        s.shared.access.lock().unwrap().iter()
            .filter(|a| matches!(a.kind, lanserver::AccessKind::Diag(_)))
            .count()
    }).unwrap_or(0);
    let title = if count > 0 {
        format!("{} ({})", t!(lang, "Diagnostics"), count)
    } else {
        t!(lang, "Diagnostics").to_string()
    };
    let icon = if diag_open { icons::COLLAPSE } else { icons::EXPAND };
    if ui.small_button(icon_text(icon, &title)).clicked() {
        ui.ctx().data_mut(|d| d.insert_temp(id, !diag_open));
    }
    if !diag_open {
        return;
    }
    let Some(srv) = &state.lan_server else { return };
    let msgs: Vec<String> = srv
        .shared
        .access
        .lock()
        .unwrap()
        .iter()
        .rev()
        .filter_map(|a| match &a.kind {
            lanserver::AccessKind::Diag(m) => Some(m.clone()),
            _ => None,
        })
        .take(8)
        .collect();
    if msgs.is_empty() {
        dim_text(ui, t!(lang, "3DS: open /diag to run tests"));
        return;
    }
    for m in msgs {
        ui.label(egui::RichText::new(m).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::text_dim()));
    }
}

// ———————————————————— 收起态 ————————————————————

fn collapsed_ui(ui: &mut egui::Ui, state: &mut AppState) {
    let lang = state.lang();
    ui.centered_and_justified(|ui| {
        ui.horizontal(|ui| {
            let running = state.lan_server.as_ref().is_some_and(|s| s.is_running());
            // 状态点——运行中 accent，停了 dim
            let dot_color = if running { colors::accent() } else { colors::text_faint() };
            ui.label(egui::RichText::new(icons::BROADCAST).size(metrics::FONT_BODY).color(dot_color));

            if running {
                if let Some(url) = state.lan_server.as_ref().and_then(|s| s.shared.status.read().unwrap().url()) {
                    ui.label(egui::RichText::new(&url).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::accent()));
                    if ui.small_button(icon_text(icons::COPY, t!(lang, "Copy"))).clicked() {
                        ui.ctx().copy_text(url);
                    }
                }
                ui.separator();
                // 播放摘要——最新一台+余数；片名 link 同样可选中行
                let plays = state.lan_server.as_ref().map(|s| lanserver::infer_playback(&s.shared)).unwrap_or_default();
                if let Some(first) = plays.first() {
                    let name = state.lan_server.as_ref().and_then(|s| {
                        let lib = s.shared.library.read().unwrap();
                        lib.iter().find(|i| i.id == first.item).map(|i| i.name.clone())
                    }).unwrap_or_else(|| "…".into());
                    ui.label(egui::RichText::new(icons::PLAY).size(metrics::FONT_SMALL).color(colors::accent()));
                    ui.label(egui::RichText::new(first.device.label()).size(metrics::FONT_SMALL).color(colors::text_dim()));
                    let mut select_job = None;
                    if ui.link(egui::RichText::new(truncate(&name, 24)).size(metrics::FONT_SMALL)).clicked() {
                        select_job = Some(first.item);
                    }
                    ui.label(egui::RichText::new(&first.position_desc).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::accent()));
                    if plays.len() > 1 {
                        dim_text(ui, crate::i18n::trf(lang, "+{} more", &[&(plays.len() - 1).to_string()]));
                    }
                    if let Some(id) = select_job
                        && state.queue.get(id).is_some() {
                            state.selected = Some(id);
                        }
                } else {
                    dim_text(ui, t!(lang, "No active playback"));
                }
            } else {
                dim_text(ui, t!(lang, "Server is stopped"));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                server_toggle_button(ui, state, lang);
                if ui.small_button(icon_text(icons::EXPAND, t!(lang, "Expand"))).clicked() {
                    state.stream_panel = StreamPanelMode::Expanded;
                }
            });
        });
    });
}

/// 启停按钮——两态共用（右端常驻，服务器生命周期控制在最浅处）
fn server_toggle_button(ui: &mut egui::Ui, state: &mut AppState, lang: crate::i18n::Lang) {
    let running = state.lan_server.as_ref().is_some_and(|s| s.is_running());
    let label = if running { t!(lang, "Stop") } else { t!(lang, "Start") };
    if ui.small_button(label).clicked() {
        state.toggle_lan_server();
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let out: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() { format!("{out}…") } else { out }
}
