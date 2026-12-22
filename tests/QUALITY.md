# RetroVid 测试质量台账

> 本文件是各测试文件头部 "质量分级" 标注的权威依据。原 `docs/TEST_QUALITY_LEDGER.md`
> 未入版本控制导致引用悬空——v1.0.12 测试治理时迁至本路径并重建内容。

## 质量分级定义（2026-12-15 审计口径）

| 级 | 含义 | 可信度 |
|----|------|--------|
| **A** | 行为回归锁——断言钉死契约（状态/输出/像素/协议） | 绿 = 行为正确 |
| **B** | 有断言的交互/集成覆盖——验证渲染节点存在、状态迁移、边界分支 | 绿 = 主要路径不错 |
| **C** | 覆盖率脚手架——执行分支产生行覆盖与崩溃冒烟价值，**不提供行为回归保护**（断言缺失或近永真） | 绿 ≠ 行为正确 |

C 级套件存在的原因：`tests/coverage_gate.rs` 门禁卡 TOTAL≥85% + worker.rs≥88%
行覆盖——脚手架是门禁承重墙，**不可删除**，只能升级断言或如实标注。

## 分级清单

### A 级（行为回归锁——改代码先看这里）

- `tests/e2e.rs` —— 真实 ffmpeg 合成片源→转换→像素反验全链
- `tests/lanserver_it.rs` —— LAN 串流端到端（HLS/Range/设备判定）
- `tests/selfupdate_it.rs` / `tests/windows_hooks.rs` —— 自升级全链（macOS dmg / Windows zip）
- `src/` 各模块 `#[cfg(test)]` 单测（lib 241+ 例）——状态机/协议/几何纯逻辑
- `tests/app_state.rs` / `tests/worker_paths.rs` / `tests/test_dialog_lifecycle.rs` —— 队列/worker/生命周期断言测试
- `tests/tempclean_orphan.rs` —— 孤儿转码 ffmpeg 启动清扫端到端（真孤儿制造→sweep→死亡断言，v1.0.18）

### B 级（有断言的交互覆盖）

- `tests/detail_panel.rs` / `tests/queue_panel.rs` / `tests/topbar.rs` /
  `tests/settings.rs` / `tests/test_dialog_ui.rs` / `tests/stream_panel.rs` /
  `tests/shell_viewports.rs` —— 各 UI 面板交互/状态变体（自 coverage_boost*/
  coverage_wave/ui_*_interactions 归位，测试体按 `// ——— 自 X 归位 ———` 分节）
- `tests/ffmpeg_bins.rs` / `tests/ffmpeg_probe.rs` / `tests/subtitle_pipeline.rs` /
  `tests/input3d_detect.rs` / `tests/presets.rs` —— ffmpeg locate/probe/字幕/3D 检测/
  预设注册表（自 coverage_boost*/ui_deep_interactions 归位）
- `tests/i18n_ui.rs` / `tests/integration.rs`
- `tests/test_dialog_units.rs` —— test_dialog 纯逻辑单测

### C 级（覆盖率脚手架——头部已自我标注）

- 原 `coverage_boost*.rs`/`coverage_wave.rs`/`ui_*_interactions.rs` 11 个脚手架文件
  已于 v1.0.12 全部按语义归位并删除——C 级内容现分布于上述 B 级文件内
  （面板交互矩阵/状态变体渲染类），共享 helper 下沉 `tests/common/mod.rs`。

## v1.0.12 测试治理记录

- **P0 假绿根修**：e2e 资产生成下沉 `src/test_support::ensure_e2e_assets()`——
  此前资产仅由 `tests/e2e.rs` 私有生成，cargo 按名字序跑二进制，
  coverage_*/app_state 等先于 e2e 执行时 `asset.exists()` 静默 return 全部假绿；
  `standard.mkv`/`2d.mp4` 更是从未被任何代码生成=永久死测试。现语义：
  ffmpeg 可用→幂等自生成全套（OnceLock 每进程一次）；不可用→eprintln 显式 skip。
- **P1 去重**：`detect_libass_on_bundled`（boost3 删，boost2 函数级+boost7 字段级互补保留）、
  `locate_custom_valid`/`locate_custom_invalid_falls_through`（coverage_boost+locate_matrix 删，
  boost7 强断言版保留并并入 ffprobe 兄弟解析断言）、`test_dialog_layout_toggle`
  （boost5 删，ui_interactions 版保留并并入 "30s" 时长档交互）。
  `prepare_subtitles_embedded_extraction` 非重复——Mux（boost2，改名 `..._mux`）
  与 Burn（boost7）覆盖不同模式分支，均保留。
- **P2 零断言补强**：21 个零断言测试补最小断言（UI 渲染类钉 `assert_exists!`/
  query 计数，逻辑类钉状态契约），见各文件 `v1.0.12 P2` 注释。
- **P4 脚手架归位（v1.0.12）**：11 个无语义文件名测试文件（`coverage_boost.rs`/
  `coverage_boost2-8.rs`/`coverage_wave.rs`/`ui_interactions.rs`/
  `ui_deep_interactions.rs`，共 132 例）全部迁入语义文件——128 例按功能域归位
  （detail_panel/queue_panel/topbar/settings/test_dialog_ui/ffmpeg_bins/
  ffmpeg_probe/subtitle_pipeline/input3d_detect/presets/app_state/worker_paths/
  lanserver_it/stream_panel/shell_viewports），4 例真重复丢弃
  （locate 三例=boost7/ffmpeg_bins 更强版、binary_version_smoke=binary_version.rs
  更强版）。私有 helper 去重下沉 `tests/common/mod.rs`（app_with_real_job/
  app_with_job/sample_probe/ui_harness/new_harness!/assert_exists!/click_label!/
  click_if_exists/ffmpeg_bins/unique_dir）；`new_harness!` 宏分 plain/sized
  两变体保持原视口行为。归位时顺带修正：boost4/5/6 定尺寸宏统一走
  `new_harness_sized!`（1000x950）。
