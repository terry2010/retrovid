//! 自升级弹窗（v1.0.4）——主窗口内居中 egui::Window（非原生视口：
//! 模态语义紧贴主窗，免浮动窗 surface/保活复杂度；harness 树可见可测）。
//! 纯渲染薄层——状态机全在 app.rs（§13.0 架构约束）

use crate::app::{AppState, SelfUpdateStage};
use crate::i18n::{Lang, tr, trf};
use crate::t;
use crate::ui::theme::{colors, dim_text, metrics};

/// 错误枚举→三语用户文案——技术 detail 原文附后（诊断价值高于翻译价值）
fn error_text(lang: Lang, err: &crate::selfupdate::SelfUpdateError) -> (String, Option<String>) {
    use crate::selfupdate::SelfUpdateError as E;
    let tkey = match err {
        E::NoAsset => "No update package is available for this platform",
        E::NoDownloadUrl => "The update download address is unavailable",
        E::Download(_) => "Download failed",
        E::HashMismatch => "The update file is corrupted (checksum mismatch) — refusing to install",
        E::MountFailed(_) => "The update image could not be opened",
        E::AppMissingInImage => "The update image does not contain the app",
        E::NotInAppBundle => "RetroVid is not running from an app bundle and cannot update itself",
        E::Translocated => "RetroVid is running translocated — move it to Applications first",
        E::TargetNotWritable(_) => "The app location is not writable",
        E::SpawnFailed(_) => "The installer could not be launched",
        E::ExtractFailed(_) => "The update package could not be unpacked",
        E::PayloadInvalid => "The update package is incomplete or invalid",
        E::TempArchiveRun => "This copy is running from a temporary archive and cannot update itself",
        E::Cancelled => "Cancelled",
    };
    let detail = match err {
        E::Download(d) | E::MountFailed(d) | E::TargetNotWritable(d) | E::SpawnFailed(d) | E::ExtractFailed(d) if !d.is_empty() => Some(d.clone()),
        _ => None,
    };
    (tr(lang, tkey).to_string(), detail)
}

/// 弹窗渲染——返回前消费全部按钮语义。stage 驱动四形态：
/// Prompt 问询 / Downloading 进度 / Preparing 转圈 / Failed 错误+手动兜底
pub fn ui(ui: &mut egui::Ui, state: &mut AppState) {
    let lang = state.lang();
    let Some(stage) = state.selfupdate_stage.clone() else {
        state.selfupdate_open = false;
        return;
    };
    let Some(info) = state.update_available().cloned() else {
        state.selfupdate_open = false;
        return;
    };

    let mut open = true;
    egui::Window::new(t!(lang, "Update available"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.set_min_width(380.0);
            match &stage {
                SelfUpdateStage::Prompt => {
                    ui.label(egui::RichText::new(trf(lang, "A new version of RetroVid is available: {}", &[&info.latest])).size(metrics::FONT_HEADING));
                    ui.add_space(metrics::SPACE_XS);
                    dim_text(ui, trf(lang, "Current version: {}", &[&env!("CARGO_PKG_VERSION").to_string()]));
                    // 升级公告（v1.0.6）——按 UI 语言选段；滚动区限高防长公告撑爆弹窗
                    if let Some(body) = crate::updatecheck::pick_announcement(&info, lang.code()) {
                        ui.add_space(metrics::SPACE_XS);
                        egui::Frame::default()
                            .inner_margin(egui::Margin::same(6))
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .max_height(140.0)
                                    .auto_shrink([false, true])
                                    .show(ui, |ui| {
                                        ui.set_max_width(360.0);
                                        ui.label(&body);
                                    });
                            });
                    }
                    // windows 压缩包直跑警示（v1.0.7 用户裁决：升级时机精准提示，
                    // 不做启动打扰）——此副本无法升级，引导解压后升级或直接下新版
                    if state.update_archive_warning {
                        ui.add_space(metrics::SPACE_XS);
                        let warn = egui::RichText::new(t!(lang, "This copy is running straight from the zip archive and cannot be updated — it disappears when closed. Extract RetroVid to a permanent folder first, or download the new version below and extract it before running."))
                            .size(metrics::FONT_SMALL)
                            .color(egui::Color32::from_rgb(0xB4, 0x5F, 0x06));
                        ui.label(warn);
                    }
                    ui.add_space(metrics::SPACE_SM);
                    ui.horizontal(|ui| {
                        // update_archive_warning 叠加门禁（v1.0.12 windows）：
                        // zip 直跑副本升级无意义——auto_upgrade_possible 只判
                        // 构建能力，运行时副本形态由此旗标拦截回退 Download
                        if crate::selfupdate::auto_upgrade_possible(&info) && !state.update_archive_warning {
                            if ui.button(t!(lang, "Upgrade now")).clicked() {
                                state.begin_selfupdate();
                            }
                        } else if let Some(url) = &info.url && ui.button(t!(lang, "Download")).clicked() {
                            // 非 macOS/资产缺失平台兜底——浏览器手动装（v1.0.4 平台范围裁决）
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        }
                        if ui.button(t!(lang, "Later")).clicked() {
                            state.dismiss_selfupdate();
                        }
                        if ui.button(t!(lang, "Skip this version")).clicked() {
                            state.skip_selfupdate_version();
                        }
                    });
                }
                SelfUpdateStage::Downloading { downloaded, total, bps, elapsed_secs } => {
                    let (frac, text) = if *total > 0 {
                        let f = (*downloaded as f32 / *total as f32).clamp(0.0, 1.0);
                        let done_mb = format!("{:.1}", *downloaded as f64 / 1_048_576.0);
                        let total_mb = format!("{:.1}", *total as f64 / 1_048_576.0);
                        (f, trf(lang, "Downloading update… {}/{} MB", &[&done_mb, &total_mb]))
                    } else {
                        let done_mb = format!("{:.1}", *downloaded as f64 / 1_048_576.0);
                        // total 未知——不确定态进度条呈脉冲
                        (0.0, trf(lang, "Downloading update… {} MB", &[&done_mb]))
                    };
                    ui.label(text);
                    // 速度+ETA 行（v1.0.9 用户裁决）——bps 是全程平均，前几百毫秒
                    // 未稳定时不显示；ETA 需 total 已知
                    if *bps > 0.0 {
                        let speed_mb = format!("{:.1}", bps / 1_048_576.0);
                        let line = if *total > 0 && *bps > 1.0 {
                            // 显式夹紧——服务端声明 total 可能小于实读字节
                            //（Content-Length 撒谎/截断），裸减法 debug 会 panic
                            let remain = (total.saturating_sub(*downloaded) as f64 / bps).max(0.0);
                            let eta = if remain >= 90.0 {
                                trf(lang, "{} min", &[&format!("{:.0}", (remain / 60.0).ceil())])
                            } else {
                                trf(lang, "{} s", &[&format!("{:.0}", remain.ceil())])
                            };
                            trf(lang, "{} MB/s — about {} left", &[&speed_mb, &eta])
                        } else {
                            trf(lang, "{} MB/s", &[&speed_mb])
                        };
                        dim_text(ui, line);
                        // 慢速提示（用户裁决：持续 <1MB/s 提示手动下载路）——
                        // 5s 宽限防启动爬坡误报；浏览器通道与取消并存由用户自选
                        if *bps < 1_048_576.0 && *elapsed_secs >= 5.0 {
                            ui.add_space(metrics::SPACE_XS);
                            dim_text(ui, t!(lang, "Too slow? You can download it in your browser instead"));
                            if let Some(url) = &info.url
                                && ui.small_button(t!(lang, "Download")).clicked() {
                                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                                }
                        }
                    }
                    ui.add_space(metrics::SPACE_XS);
                    let bar = egui::ProgressBar::new(frac).desired_width(360.0);
                    if *total > 0 {
                        ui.add(bar);
                    } else {
                        ui.add(bar.show_percentage());
                        // 未知总长——spinner 补活性反馈
                        ui.add(egui::Spinner::new());
                    }
                    ui.add_space(metrics::SPACE_SM);
                    if ui.button(t!(lang, "Cancel")).clicked() {
                        state.cancel_selfupdate();
                    }
                }
                SelfUpdateStage::Preparing => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new());
                        ui.label(t!(lang, "Preparing update…"));
                    });
                    ui.add_space(metrics::SPACE_XS);
                    dim_text(ui, t!(lang, "Restarting to complete the update…"));
                }
                SelfUpdateStage::Failed(err) => {
                    ui.label(egui::RichText::new(t!(lang, "Update failed")).size(metrics::FONT_HEADING).color(colors::danger()));
                    ui.add_space(metrics::SPACE_XS);
                    let (msg, detail) = error_text(lang, err);
                    ui.label(msg);
                    if let Some(d) = detail {
                        dim_text(ui, d);
                    }
                    ui.add_space(metrics::SPACE_SM);
                    ui.horizontal(|ui| {
                        // 失败兜底=手动下载通道永远在场（用户裁决语义：失败不死路）
                        if let Some(url) = &info.url && ui.button(t!(lang, "Download manually")).clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        }
                        if ui.button(t!(lang, "Close")).clicked() {
                            state.dismiss_selfupdate();
                        }
                    });
                }
            }
        });
    if !open {
        state.dismiss_selfupdate();
    }
}
