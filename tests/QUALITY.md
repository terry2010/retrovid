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

### B 级（有断言的交互覆盖）

- `tests/ui_interactions.rs` / `tests/ui_deep_interactions.rs` / `tests/shell_viewports.rs`
- `tests/locate_matrix.rs` / `tests/i18n_ui.rs` / `tests/integration.rs`
- `tests/test_dialog_units.rs` —— test_dialog 纯逻辑单测

### C 级（覆盖率脚手架——头部已自我标注）

- `tests/coverage_boost.rs` / `coverage_boost2.rs` ~ `coverage_boost7.rs` / `coverage_wave.rs`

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
