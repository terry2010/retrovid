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

/// 展开态基础高度——QR 132 + 纵向边距 18 的实测 fits（无专用 header 行——
/// 折叠/启停钮栖身 Now playing 列首行右端，v1.0.18 高度浪费投诉修复）
const EXPANDED_H: f32 = 152.0;
/// 收起态高度——单行条
const COLLAPSED_H: f32 = 36.0;
/// 诊断展开附加高度（最新 8 行 monospace 小字+标题行）
const DIAG_EXTRA_H: f32 = 150.0;
/// QR 边长——3DS 扫码实证尺寸，与白底衬逻辑沿用浮窗版
const QR_SIZE: f32 = 132.0;
/// 在线推送行高（URL Relay）——输入行+推送 chips 行紧凑两行合一
const ONLINE_H: f32 = 34.0;

/// 顶部条入口——mod.rs 在 topbar 之后调用（Panel::top 顺序=自上而下）
pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    // 播放状态/转码进度需要持续刷新——服务器活着就泵（不依赖面板开合：
    // 收起态播放摘要与队列行徽标同是实时数据）。必须在 Hidden 早退之前——
    // 用户隐藏面板继续串流时队列徽标全靠它保鲜（审计实证：泵曾在早退
    // 之后形同虚设，与下行注释原意脱节）
    if state.lan_server.as_ref().is_some_and(|s| s.is_running()) {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }
    if state.stream_panel == StreamPanelMode::Hidden {
        return;
    }
    let diag_open = diag_enabled()
        && ui.ctx().data_mut(|d| d.get_temp(egui::Id::unique("stream_diag_open"))).unwrap_or(false);
    let running = state.lan_server.as_ref().is_some_and(|s| s.is_running());
    let h = match state.stream_panel {
        // 高度按态收缩——停止态只一行说明，不留大白空（用户实测浪费投诉）
        StreamPanelMode::Expanded => {
            if !running {
                56.0
            } else if diag_open {
                EXPANDED_H + ONLINE_H + DIAG_EXTRA_H
            } else {
                EXPANDED_H + ONLINE_H
            }
        }
        StreamPanelMode::Collapsed => COLLAPSED_H,
        StreamPanelMode::Hidden => unreachable!(),
    };
    egui::Panel::top("stream_panel")
        .exact_size(h)
        .frame(egui::Frame::NONE.fill(colors::bg_panel()).inner_margin(egui::Margin::symmetric(metrics::SPACE_LG as i8, metrics::SPACE_SM as i8)))
        .show(ui, |ui| {
            state.poll_online_push();
            match state.stream_panel {
                StreamPanelMode::Expanded => expanded_ui(ui, state, diag_open),
                StreamPanelMode::Collapsed => collapsed_ui(ui, state),
                StreamPanelMode::Hidden => unreachable!(),
            }
        });
}

// ———————————————————— 展开态 ————————————————————

fn expanded_ui(ui: &mut egui::Ui, state: &mut AppState, diag_open: bool) {
    let lang = state.lang();
    let running = state.lan_server.as_ref().is_some_and(|s| s.is_running());
    // 错误必须最先查——bind 失败时 running=false，若落在停止态分支之后
    // 用户只看到「服务器未启动」反复点启动零反馈（审计实证：原错误展示
    // 在 !running 早退之后是死代码）。行内带启停钮=重试通道
    if let Some(err) = state.lan_server.as_ref().and_then(|s| s.shared.status.read().unwrap().error.clone()) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&err).color(colors::danger()).size(metrics::FONT_SMALL));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                server_toggle_button(ui, state, lang);
                if ui.small_button(icon_text(icons::COLLAPSE, t!(lang, "Collapse"))).clicked() {
                    state.stream_panel = StreamPanelMode::Collapsed;
                }
            });
        });
        return;
    }
    if !running {
        // 停止态紧凑布局：说明+启停/折叠同一行，零专用 header
        ui.horizontal(|ui| {
            dim_text(ui, t!(lang, "Server is stopped"));
            dim_text(ui, t!(lang, "Start the server to watch on your device"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                server_toggle_button(ui, state, lang);
                if ui.small_button(icon_text(icons::COLLAPSE, t!(lang, "Collapse"))).clicked() {
                    state.stream_panel = StreamPanelMode::Collapsed;
                }
            });
        });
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
        // 列首行右侧承载折叠/启停钮——不专设 header 行（曾整行浪费
        // 高度只剩一个"服务器"标签，用户实测红框投诉）
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                section_label(ui, t!(lang, "Now playing"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    server_toggle_button(ui, state, lang);
                    if ui.small_button(icon_text(icons::COLLAPSE, t!(lang, "Collapse"))).clicked() {
                        state.stream_panel = StreamPanelMode::Collapsed;
                    }
                });
            });
            now_playing_rows(ui, state, lang, 3);
            if diag_enabled() {
                diag_block(ui, state, lang, diag_open);
            }
            // —— 在线推送行（URL Relay）——栖身播放列尾部零新增布局层：
            // 输入+按钮一行，chips 溢出由面板加高吸收
            online_push_row(ui, state, lang);
        });
    });
}

/// 在线推送行（URL Relay——docs/URL_RELAY.md）——
/// 输入框+推送钮+状态反馈单行紧凑态；推送 chips 带 ✕ 删除
fn online_push_row(ui: &mut egui::Ui, state: &mut AppState, lang: crate::i18n::Lang) {
    ui.add_space(metrics::SPACE_SM);
    ui.horizontal(|ui| {
        section_label(ui, t!(lang, "Online"));
        let width = 200.0;
        let resp = ui.add(
            egui::TextEdit::singleline(&mut state.online_push_input)
                .desired_width(width)
                .hint_text(t!(lang, "Paste YouTube/bilibili URL"))
                .font(egui::FontId::new(metrics::FONT_SMALL, egui::FontFamily::Proportional))
        );
        // 回车即推送——输入框内快捷键语义
        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            state.start_online_push();
        }
        if state.online_push_busy {
            ui.add(egui::Spinner::new().size(14.0));
        } else if ui.small_button(t!(lang, "Push")).clicked() {
            state.start_online_push();
        }
        if let Some(err) = &state.online_push_error {
            ui.label(egui::RichText::new(truncate(err, 40)).size(metrics::FONT_SMALL).color(colors::danger()));
        }
    });
    // 推送 chips——紧凑横排 ✕ 删除（注册表读，pin 序）
    let Some(srv) = &state.lan_server else { return };
    let pinned = srv.shared.online.pinned_entries();
    if pinned.is_empty() {
        return;
    }
    let mut unpin_id = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for e in pinned.iter().take(8) {
            let badge = e.meta.site.badge();
            let label = format!("[{}] {}", badge, truncate(&e.meta.title, 18));
            if ui.small_button(egui::RichText::new(&label).size(metrics::FONT_SMALL)).clicked() {
                unpin_id = Some(e.id);
            }
        }
        if pinned.len() > 8 {
            dim_text(ui, crate::i18n::trf(lang, "+{} more", &[&(pinned.len() - 8).to_string()]));
        }
    });
    if let Some(id) = unpin_id {
        state.unpin_online(id);
    }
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

/// 诊断信标 dev 闸门——3DS 平台逆向工具的信标出口是开发器材，
/// 不进终用户界面（用户裁决 2026-12-21）；本地调试 RETROVID_STREAM_DIAG=1
/// 开启。/diag 服务端点保留——售后支持仍可让用户跑实验，信标走 server 日志
fn diag_enabled() -> bool {
    std::env::var("RETROVID_STREAM_DIAG").as_deref() == Ok("1")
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
                // 错误优先于停止文案——bind 失败用户在收起条也要看到原因
                let err = state.lan_server.as_ref().and_then(|s| s.shared.status.read().unwrap().error.clone());
                if let Some(e) = err {
                    ui.label(egui::RichText::new(e).color(colors::danger()).size(metrics::FONT_SMALL));
                } else {
                    dim_text(ui, t!(lang, "Server is stopped"));
                }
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

/// 启停按钮——两态共用（右端常驻，服务器生命周期控制在最浅处）。
/// 停止=收工：面板一并隐藏（用户裁决——停止后「服务器未启动」占位行
/// 没有意义，与再点一次顶栏「串流」等效；再用点「串流」重开自动起服）
fn server_toggle_button(ui: &mut egui::Ui, state: &mut AppState, lang: crate::i18n::Lang) {
    let running = state.lan_server.as_ref().is_some_and(|s| s.is_running());
    let label = if running { t!(lang, "Stop") } else { t!(lang, "Start") };
    if ui.small_button(label).clicked() {
        state.toggle_lan_server();
        if running {
            state.stream_panel = StreamPanelMode::Hidden;
        }
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let out: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() { format!("{out}…") } else { out }
}
