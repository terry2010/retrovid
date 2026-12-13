//! 串流服务器窗口——服务器信息/QR/文件列表/播放状态
//! 纯渲染薄层：状态全在 AppState.lan_server（LanServer）与 Shared

use crate::app::AppState;
use crate::lanserver::{self, qr};
use crate::t;
use crate::ui::theme::{colors, icon_text, icons, metrics, section_label};

/// 窗口内容——在独立 viewport 中渲染（mod.rs 接线）
pub fn ui_content(ui: &mut egui::Ui, state: &mut AppState) {
    let lang = state.lang();

    // —— 拖入文件 → 转换队列 ——
    // 原生视口（当前）：本窗有独立 input，拖入即入队；
    // 若未来回退内嵌模式，拖放由主窗口统一处理——此处必须跳过防双重入队
    if !ui.ctx().embed_viewports() {
        let dropped = ui.input(|i| i.raw.dropped_files.clone());
        if !dropped.is_empty() {
            let paths: Vec<std::path::PathBuf> = dropped.iter().map(|f| f.path().to_path_buf()).collect();
            if !paths.is_empty() {
                state.add_files_with_subtitle_routing(paths);
            }
        }
    }

    egui::ScrollArea::vertical().show(ui, |ui| {
        // ——— 服务器状态区 ———
        server_section(ui, state, lang);
        ui.add_space(metrics::SPACE_MD);
        ui.separator();

        // ——— 播放状态区 ———
        playback_section(ui, state, lang);
        ui.add_space(metrics::SPACE_MD);
        ui.separator();
        // ——— 诊断信标区（3DS /diag 实验回传——v0.8.4 平台实证）———
        diag_section(ui, state, lang);
        ui.add_space(metrics::SPACE_MD);
        ui.separator();

        // ——— 文件列表 ———
        files_section(ui, state, lang);
    });
}

fn server_section(ui: &mut egui::Ui, state: &mut AppState, lang: crate::i18n::Lang) {
    ui.horizontal(|ui| {
        section_label(ui, t!(lang, "Server"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let running = state.lan_server.as_ref().is_some_and(|s| s.is_running());
            let label = if running { t!(lang, "Stop") } else { t!(lang, "Start") };
            if ui.button(label).clicked() {
                state.toggle_lan_server();
            }
        });
    });

    let Some(srv) = &state.lan_server else {
        crate::ui::theme::dim_text(ui, t!(lang, "Server is stopped"));
        return;
    };
    let status = srv.shared.status.read().unwrap().clone();
    if let Some(err) = &status.error {
        ui.label(egui::RichText::new(err).color(colors::danger()).size(metrics::FONT_SMALL));
        return;
    }
    if !status.running {
        crate::ui::theme::dim_text(ui, t!(lang, "Server is stopped"));
        return;
    }
    let Some(url) = status.url() else {
        crate::ui::theme::dim_text(ui, t!(lang, "No LAN address"));
        return;
    };

    ui.horizontal(|ui| {
        // QR——纹理缓存随 URL 失效重建
        ensure_qr_texture(ui, state, &url);
        if let Some((_, tex)) = &state.stream_qr {
            // 白底衬——深色主题下 QR 扫不出是经典坑
            let size = 132.0;
            let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
            ui.painter().rect_filled(rect, 6.0, egui::Color32::WHITE);
            let inner = rect.shrink(6.0);
            ui.painter().image(
                tex.id(),
                inner,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }

        ui.vertical(|ui| {
            // 地址——等宽大号；复制按钮在最右（外层 right_to_left 承载）
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&url).family(egui::FontFamily::Monospace).size(metrics::FONT_HEADING).color(colors::accent()).strong());
            });
            ui.add_space(metrics::SPACE_SM);
            // 设备速查——三语
            crate::ui::theme::dim_text(ui, t!(lang, "3DS: scan QR (L+R on HOME menu)"));
            crate::ui::theme::dim_text(ui, t!(lang, "Vita: enter in NetStream/browser"));
            crate::ui::theme::dim_text(ui, t!(lang, "PSP: Tilefinch address bar"));
        });

        // 复制按钮——right_to_left 顶到行右缘=窗口最右（用户明确要求）。
        // TOP 对齐与 URL 行平齐（horizontal 整行高 132=QR 高度，CENTER 会垂偏）
        ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
            if ui.button(icon_text(icons::COPY, t!(lang, "Copy"))).clicked() {
                ui.ctx().copy_text(url.clone());
            }
        });
    });
}

fn ensure_qr_texture(ui: &egui::Ui, state: &mut AppState, url: &str) {
    let fresh = state.stream_qr.as_ref().is_none_or(|(u, _)| u != url);
    if fresh
        && let Some(img) = qr::qr_image(url) {
            let tex = ui.ctx().load_texture("lan_qr", img, egui::TextureOptions::NEAREST);
            state.stream_qr = Some((url.to_string(), tex));
        }
}

fn playback_section(ui: &mut egui::Ui, state: &mut AppState, lang: crate::i18n::Lang) {
    section_label(ui, t!(lang, "Now playing"));
    let Some(srv) = &state.lan_server else {
        crate::ui::theme::dim_text(ui, t!(lang, "Server is stopped"));
        return;
    };
    let plays = lanserver::infer_playback(&srv.shared);
    if plays.is_empty() {
        crate::ui::theme::dim_text(ui, t!(lang, "No active playback"));
        return;
    }
    let lib = srv.shared.library.read().unwrap().clone();
    for p in plays {
        let name = lib.iter().find(|i| i.id == p.item).map(|i| i.name.clone()).unwrap_or_else(|| "…".into());
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(p.device.label()).size(metrics::FONT_SMALL).color(colors::text_dim()));
            ui.label(egui::RichText::new(&p.client).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::text_faint()));
            ui.label(egui::RichText::new(name).size(metrics::FONT_SMALL));
            ui.label(egui::RichText::new(p.position_desc).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::accent()));
        });
    }
}

/// 诊断信标区——3DS 浏览器 /diag 实验回传逐条显示（最新 12 条，新的在前）
/// 用户在 Mac 上实时看到 3DS 的每个实验结果——截图或抄录发回即可定位平台真相
fn diag_section(ui: &mut egui::Ui, state: &mut AppState, lang: crate::i18n::Lang) {
    section_label(ui, t!(lang, "Diagnostics"));
    let Some(srv) = &state.lan_server else {
        crate::ui::theme::dim_text(ui, t!(lang, "Server is stopped"));
        return;
    };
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
        .take(50)
        .collect();
    if msgs.is_empty() {
        crate::ui::theme::dim_text(ui, t!(lang, "3DS: open /diag to run tests"));
        return;
    }
    for m in msgs {
        ui.label(egui::RichText::new(m).family(egui::FontFamily::Monospace).size(metrics::FONT_SMALL).color(colors::text_dim()));
    }
}

fn files_section(ui: &mut egui::Ui, state: &mut AppState, lang: crate::i18n::Lang) {
    ui.horizontal(|ui| {
        section_label(ui, t!(lang, "Files"));
        crate::ui::theme::dim_text(ui, t!(lang, "drop to add"));
    });
    let items = state
        .lan_server
        .as_ref()
        .map(|s| s.shared.library.read().unwrap().clone())
        .unwrap_or_default();
    if items.is_empty() {
        crate::ui::theme::dim_text(ui, t!(lang, "No files — drag videos into this window"));
        return;
    }
    let sessions = state.lan_server.as_ref().map(|s| s.shared.transcoder.snapshot()).unwrap_or_default();
    for it in items {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(icon_text(icons::FILE_VIDEO, "")).size(metrics::FONT_BODY));
            ui.label(egui::RichText::new(&it.name).size(metrics::FONT_BODY));
            // 转码会话状态标记
            let live = sessions.iter().find(|((id, _), _, _, _, _)| *id == it.id);
            if let Some((_, done, failed, _elapsed, _pct)) = live {
                let (txt, col) = if *failed {
                    (t!(lang, "live failed"), colors::danger())
                } else if *done {
                    (t!(lang, "live ready"), colors::success())
                } else {
                    (t!(lang, "transcoding"), colors::warning())
                };
                ui.label(egui::RichText::new(txt).size(metrics::FONT_SMALL).color(col));
            }
            if it.output_path.is_some() {
                ui.label(egui::RichText::new(t!(lang, "converted")).size(metrics::FONT_SMALL).color(colors::text_faint()));
            }
        });
    }
}
