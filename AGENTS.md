# RetroVid 项目记忆（Agent 用）

## 构建/测试/验证命令

```bash
cargo build --all-targets        # 编译（应零警告）
cargo test --all-targets         # 全套测试（当前 170+）
cargo test --test e2e            # 真实ffmpeg端到端（合成片源→转换→像素反验）
cargo llvm-cov --all-features --workspace --summary-only   # 覆盖率
bash scripts/package_macos.sh    # macOS .app+.dmg 打包
open target/release/RetroVid.app # 实机验证打包品
```

## 关键架构约束（改动前必读）

1. **bin/ffmpeg 是开发/测试/发布的唯一正确 ffmpeg**——martin-riedl 静态构建（arm64, 含 libass）。brew 的 ffmpeg 无 libass，subtitles 滤镜不存在，混入会导致字幕烧录谜之失败。`locate()` 有 libass 检测。
2. **egui 命中测试平局时后注册者优先**——容器整体 `interact()` 会吞掉内部所有按钮点击（queue_panel 已踩坑修复）。选中交互必须 union 被动元素的 response，不能整卡 interact。
3. **`-ss` 输入 seek 会重置输出时间戳**——生成的 ASS 字幕事件必须按 seek_secs 平移，否则试转/测试弹窗里字幕永不出现。
4. **`-map` 一旦使用，ffmpeg 自动流选择全部失效**——视频+音频必须成对显式映射。
5. **crop 滤镜 x/y 表达式中输出宽度是 `ow` 不是 `w`**。
6. **`-stereo_mode` 不是 matroska muxer 选项**——不要用；但 **`-metadata:s:v:0 stereo_mode=left_right` 是 3D 输出的必需标注**：matroska muxer 会把它转成原生 StereoMode 元素（Video player for 3DS 靠 AV_PKT_DATA_STEREO3D side data 检测 3D 并切眼，缺则永远平面播放）；mp4 容器保不住此元数据——3D 输出必须用 mkv。build_args 已按 output3d 自动注入。
7. UI 必须是纯渲染薄层，状态机/逻辑全在 `app.rs` 无头模块（覆盖率门禁前提）。
8. SBS 拆分链末尾必须 `pad=400:240`——窄幅内容不补黑边 topos 不认。

## egui 0.38 macOS 视口陷阱（v0.8 实证）

1. **原生子视口在 macOS 渲染空白**——`show_viewport_immediate` 的窗口 wgpu/glow 双后端均只有标题栏无内容（上游 bug 家族，egui#8280 修复仍 draft）。**禁用原生视口**，所有浮窗走 `floating_window()` 内嵌助手（mod.rs）。上游修复后若要回归原生，需真机视觉验证三窗（设置/测试转换/串流）。
2. **harness 测试看不见原生 OS 窗口内容**——视口分支执行≠内容渲染。该 bug 自 v0.6.0 潜伏到 v0.8 才因串流窗开发暴露。内嵌浮动窗内容进根 pass，harness 全可测——这是额外的可测性红利。
3. **`screencapture` 全黑先查锁屏**——`CGSessionCopyCurrentDictionary` 的 `CGSSessionScreenIsLocked`。锁屏时 capture 全黑/报 could not create image，不是 app bug。视觉验证必须在屏幕解锁态做。
4. **egui 0.38 `Id::new` 弃用**——窗口 id 用 `Id::unique`（egui 自身 viewport 窗同款）。

## 测试基建要点

- **egui_kittest**：`Harness::builder().allow_missing_glyphs().with_accessibility_check(false)`；ComboBox 选中文字不作为节点 label 暴露；`get_all_by_label_contains` 无匹配会 panic，断言不存在用 `query_all_*`；点击要点 role=Button 的节点（文本节点点击无效）；弹窗状态必须在闭包外持久（每帧重建会丢）。
- **e2e 资产**：`/tmp/retrovid-e2e-assets/` 一次性合成（gen_once 见文件存在即跳过——坏资产要手动删）。
- **预览管线**：视频管道 sync_channel 背压保同步，send 必须 stop-aware 否则 shutdown 死锁。
- **settings 测试**：用 `load_from/save_to` 路径参数化版本——不要改 HOME env（并行测试竞争）。

## 三语规则（硬性要求）

**所有提交到 git 的文档、所有发布（release notes/资产说明）必须英·中·日三语齐备。**

- English 是第一语言：UI 字符串的 canonical key、代码内机器稳定哨兵、错误诊断均为英文
- README 三文件：`README.md`（英·主）/ `README.zh-CN.md` / `README.ja.md`，结构平行、顶部分叉链接
- UI 翻译在 `src/i18n.rs`：gettext 风格英文 key → `tr(lang, key)` 查表，缺译回退英文；`{}` 占位符三语顺序一致，格式化用 `trf()`
- 新增 UI 字符串=必须同 PR 补齐 zh/ja 翻译，否则测试门禁不放行
- 枚举/机器标签（Input3DFormat/SubtitleMode/BinSource）的 canonical 是英文，显示层经 `tr()` 翻译——不要直接改枚举 label 的中文
- 测试固定 `settings.language = "en"` 保证跨机器确定性

## 永远不要

- **使用 subagent**——账户并发上限为 1，超过会导致账户禁用 1 小时（用户硬性纪律）
- 提交 `docs/`、`bin/`、`*.mp4/*.mkv`、Avatar 测试目录（.gitignore 已配）
- 盲目 `cargo fix`——会删测试专用 import，必须全目标重编译验证
- 用 brew ffmpeg 调试字幕问题

## 发布检查单

- [ ] `cargo test --all-targets` 全绿
- [ ] 覆盖率整体+关键模块达标
- [ ] `bash scripts/package_macos.sh` 成功
- [ ] `open` 实机启动 + `--version` 报告捆绑 ffmpeg
