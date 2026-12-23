//! 字幕样式编辑器+组合框交互覆盖（v1.2.2 覆盖率战役）——
//! detail.rs 778-909 区（样式 combobox 选择/新建/编辑/删除/取消全链）。
//! 编辑器打开态采用首帧播种 egui temp data 构造（key 与 detail.rs 逐字一致），
//! 弹层 combobox 项点击链由独立用例覆盖。
#[macro_use]
mod common;
use common::*;
use egui_kittest::kittest::Queryable;
use retrovid::app::AppState;
use retrovid::subtitles::{SubtitleMode, SubtitleSource};
use retrovid::ui::test_dialog::TestDialogState;

type Pair = (AppState, Option<TestDialogState>, bool);

fn mk_harness() -> Option<egui_kittest::Harness<'static, Pair>> {
    let app = app_with_real_job()?;
    let pair: Pair = (app, None, false);
    let mut h = new_harness!(
        |ui: &mut egui::Ui, (app, td, seeded): &mut Pair| {
            // 首帧播种：编辑器打开+空 target=新建态
            if !*seeded {
                if let Some(job) = app.queue.jobs.first() {
                    let id = job.id;
                    let ctx = ui.ctx().clone();
                    ctx.data_mut(|d| {
                        d.insert_temp(egui::Id::unique(("style_editor_open", id)), true);
                        d.insert_temp(egui::Id::unique(("style_editor_target", id)), String::new());
                        d.insert_temp(egui::Id::unique(("style_editor_name", id)), String::new());
                    });
                }
                *seeded = true;
            }
            retrovid::ui::detail::show(ui, app, td);
        },
        pair
    );
    h.set_size(egui::vec2(1000.0, 1150.0));
    Some(h)
}

fn prep(id_h: &mut egui_kittest::Harness<'static, Pair>) -> u64 {
    let id = id_h.state().0.queue.jobs[0].id;
    if let Some(j) = id_h.state_mut().0.queue.get_mut(id) {
        j.subtitles.mode = SubtitleMode::Burn;
        j.subtitles.source = SubtitleSource::External(std::path::PathBuf::from("/tmp/x.srt"));
    }
    id_h.run_steps(3);
    id
}

#[test]
fn style_editor_renders_when_seeded_open() {
    let Some(mut h) = mk_harness() else { return };
    prep(&mut h);
    // 编辑器区渲染证据：Name/Text color/Outline color/Save/Cancel 控件群
    let names = h.query_all_by_label_contains("Name:").count();
    let saves = h.query_all_by_label_contains("Save").count();
    let cancels = h.query_all_by_label_contains("Cancel").count();
    assert!(names > 0, "Name 字段应渲染 (names={names})");
    assert!(saves > 0, "Save 按钮应渲染");
    assert!(cancels > 0, "Cancel 按钮应渲染");
}

#[test]
fn style_editor_save_persists_custom_style() {
    let Some(mut h) = mk_harness() else { return };
    let id = prep(&mut h);
    // 名字直接经 temp data 注入（type_text 逐键对单行编辑可用但焦点链脆弱——
    // 覆盖目标是 Save  handler 逻辑非 egui 文本输入本身）
    let name_key = egui::Id::unique(("style_editor_name", id));
    h.ctx.data_mut(|d| d.insert_temp(name_key, "covstyle".to_string()));
    h.run_steps(2);
    // 点 Save
    if let Some(save) = h.get_all_by_label_contains("Save").next() {
        save.click();
    }
    h.run_steps(3);
    let st = &h.state().0.settings.custom_subtitle_styles;
    assert!(st.iter().any(|s| s.name == "covstyle"), "保存后自定义样式应入库: {st:?}");
    // 闭环：激活样式应用到当前任务
    let job = h.state().0.queue.get(id).unwrap();
    assert!(job.subtitles.primary_color.is_some(), "保存后颜色应用到任务");
}

#[test]
fn style_editor_cancel_closes_without_save() {
    let Some(mut h) = mk_harness() else { return };
    let id = prep(&mut h);
    let before = h.state().0.settings.custom_subtitle_styles.len();
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::unique(("style_editor_name", id)), "nope".to_string()));
    h.run_steps(2);
    if let Some(c) = h.get_all_by_label_contains("Cancel").next() {
        c.click();
    }
    h.run_steps(2);
    assert_eq!(h.state().0.settings.custom_subtitle_styles.len(), before, "取消不得入库");
}

#[test]
fn style_editor_delete_removes_style() {
    let Some(mut h) = mk_harness() else { return };
    let id = prep(&mut h);
    // 先种一个已有样式+target 指向它=编辑态（删除按钮仅编辑态渲染）
    h.state_mut().0.settings.custom_subtitle_styles.push(retrovid::settings::SubtitleStylePreset {
        name: "victim".into(), primary_color: "FFFFFF".into(), outline_color: "000000".into(),
    });
    h.ctx.data_mut(|d| {
        d.insert_temp(egui::Id::unique(("style_editor_open", id)), true);
        d.insert_temp(egui::Id::unique(("style_editor_target", id)), "victim".to_string());
        d.insert_temp(egui::Id::unique(("style_editor_name", id)), "victim".to_string());
    });
    h.run_steps(3);
    if let Some(del) = h.get_all_by_label_contains("Delete").next() {
        del.click();
    }
    h.run_steps(2);
    assert!(!h.state().0.settings.custom_subtitle_styles.iter().any(|s| s.name == "victim"), "删除后样式移除");
}

// ————— combobox 弹层真实交互（detail.rs 778-819 点击链覆盖） —————


/// combobox 按 value 域文本定位（accesskit 实证：下拉显示文本在 value 非 name——
/// label 查询对 combo 失明，v1.2.2 战役诊断定论）
fn find_combo<'a>(h: &'a egui_kittest::Harness<'static, Pair>, text: &str) -> Option<egui_kittest::Node<'a>> {
    h.query_all_by_role(egui::accesskit::Role::ComboBox)
        .find(|n| n.value().map(|v| v.contains(text)).unwrap_or(false))
}

fn mk_plain() -> Option<egui_kittest::Harness<'static, Pair>> {
    let app = app_with_real_job()?;
    let pair: Pair = (app, None, true); // seeded=true——不种编辑器
    let mut h = new_harness!(
        |ui: &mut egui::Ui, (app, td, _s): &mut Pair| {
            retrovid::ui::detail::show(ui, app, td);
        },
        pair
    );
    h.set_size(egui::vec2(1000.0, 1150.0));
    Some(h)
}

#[test]
fn style_combobox_selects_builtin_item() {
    let Some(mut h) = mk_plain() else { return };
    let id = prep(&mut h);
    // 样式下拉初始 selected_text="Select…"——唯一定位
    let has = find_combo(&h, "Select…").is_some();
    assert!(has, "样式下拉渲染（value 域）");
    if let Some(c) = find_combo(&h, "Select…") { c.click(); }
    h.run_steps(3);
    // 弹层内点第一个内置样式（builtin_subtitle_styles 首项名查库）
    let first = retrovid::ui::detail::builtin_subtitle_styles()[0].name.clone();
    let item = h.get_all_by_label_contains(&first).next();
    match item {
        Some(it) => { it.click(); }
        None => panic!("弹层内置样式项未渲染——combobox 弹层交互链断裂"),
    }
    h.run_steps(3);
    let job = h.state().0.queue.get(id).unwrap();
    assert!(job.subtitles.primary_color.is_some(), "内置样式点击后颜色应用: {:?}", job.subtitles.primary_color);
}

#[test]
fn style_combobox_selects_custom_item() {
    let Some(mut h) = mk_plain() else { return };
    let id = prep(&mut h);
    h.state_mut().0.settings.custom_subtitle_styles.push(retrovid::settings::SubtitleStylePreset {
        name: "mycustom".into(), primary_color: "FFEEAA".into(), outline_color: "112233".into(),
    });
    h.run_steps(2);
    let has = find_combo(&h, "Select…").is_some();
    assert!(has, "样式下拉渲染（value 域）");
    if let Some(c) = find_combo(&h, "Select…") { c.click(); }
    h.run_steps(3);
    let found = h.get_all_by_label_contains("mycustom").next().is_some();
    assert!(found, "弹层自定义样式项未渲染");
    if found {
        h.get_all_by_label_contains("mycustom").next().unwrap().click();
    }
    h.run_steps(3);
    let job = h.state().0.queue.get(id).unwrap();
    assert_eq!(job.subtitles.primary_color.as_deref(), Some("FFEEAA"), "自定义样式点击应用");
}

#[test]
fn style_combobox_new_style_item_opens_editor() {
    let Some(mut h) = mk_plain() else { return };
    prep(&mut h);
    let has = find_combo(&h, "Select…").is_some();
    assert!(has, "样式下拉渲染（value 域）");
    if let Some(c) = find_combo(&h, "Select…") { c.click(); }
    h.run_steps(3);
    let found = h.get_all_by_label_contains("New style").next().is_some();
    assert!(found, "弹层新建项未渲染");
    if found {
        h.get_all_by_label_contains("New style").next().unwrap().click();
    }
    h.run_steps(3);
    // 编辑器打开=Name/Save 控件群出现
    assert!(h.query_all_by_label_contains("Save").count() > 0, "新建项点击后编辑器打开");
}
