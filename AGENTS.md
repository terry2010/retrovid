# RetroVid 项目记忆（Agent 用）

## 构建/测试/验证命令

```bash
cargo build --all-targets        # 编译（应零警告）
cargo test --all-targets         # 全套测试（当前 530+）
cargo test --test e2e            # 真实ffmpeg端到端（合成片源→转换→像素反验）
cargo llvm-cov --all-features --workspace --summary-only   # 覆盖率
bash scripts/package_macos.sh    # macOS .app+.dmg 打包
open target/release/RetroVid.app # 实机验证打包品
```

## 更新检查管道速查（v1.0.1）

- 客户端 `src/updatecheck.rs`；服务端 zhuikan-api `/retrovid/v1/`（独立仓）；报表 `zhuikan.net/server/report_stats.py` 同 cron 便车。架构全貌见 `docs/DEV.md` §17
- **跨栈联调**：`RETROVID_UPDATE_ENDPOINT=http://127.0.0.1:PORT/retrovid/v1/check cargo test --test updatecheck_live -- --ignored --nocapture`（需先起 zhuikan-api 本地实例+publish 一个版本）
- 协议改动红线：canon `rv1|iid|day|pkg|version|os|arch` 与签名 key 必须两端（Rust/Python）逐字节一致——`sig_known_answer_cross_language` KAT 是唯一硬锁

## 自升级管道实证（v1.0.4——发现新版→问询→自动走完）

- 全链：updatecheck 发现新版→`maybe_autoprompt` 弹窗（skip 版本抑制；**主界面无升级入口**——用户裁决，顶栏徽标已移除；手动"检查更新"=显式意图绕过一次性门闩直弹）→`begin_selfupdate` worker（`src/selfupdate.rs`）→流式下载+sha256 核验（哈希由 HTTPS 更新 API 提供（TLS 服务端是信任根，不是 detached signature））→hdiutil 挂载+预检可写→写安装脚本→spawn+关 app→脚本等 pid 死透→恢复中断残留→最终路径外预拷贝新版→rename 入位→新版稳定 GUI 握手（失败回滚）→open 重启。**平台范围=macOS+Windows**（Windows v1.0.12 扩展，见下条），linux 回退浏览器下载
- **GitHub 资产 URL 契约**：`releases/download/<tag>/<asset>`——**tag 是路径必经组件**。`download_url` 曾漏 tag 必然 404，单测把错误形状编码成预期（编写单测时实现即真相的陷阱）——真机 e2e 预备复盘抓获。任何 URL 构造逻辑的正确性锚=对真实资产 HEAD/GET 实证而非文档记忆
- **更新信任与资源边界**：API 的 release URL 必须是 `terry2010/retrovid` 官方路径且 tag 与 `latest` 一致；TLS 认证 API 是 hash 信任根，不能称作独立签名。客户端下载与 ZIP 展开上限各 1 GiB、ZIP 条目上限 10,000。Windows FFmpeg 固定 dated autobuild 资产+仓库内 SHA-256，任何上游漂移/替换均 fail closed，人工审核后才能更新 URL 与摘要。
- **下载断点续传（v1.2.3 后对齐 Android）**：`download_streaming` 已有 `.part` 时发 `Range: bytes=N-`；206 校验 Content-Range 起点后 append；200 重置从头；416 交由 sha256 核验；网络/取消保留非空 `.part`（sha 不符/超限才删）。未完成文件在独立 `caches/retrovid-update-partial/<latest>/`（staging 仍每次清空、只放验证通过的完整文件），成功后搬入 staging 并清 partial；`tests/selfupdate_it.rs::interrupted_download_resumes_with_range` 是回归锁。
- **僵尸 pid 陷阱**：`kill -0` 对**僵尸子进程仍返回成功**——安装脚本等待循环对未 reap 的 pid 永不退出（集成测试首轮真实挂死实证）。生产无害（app 非脚本子进程，死后 launchd 即收）但测试 spawn 的占位进程必须立即后台 wait
- **`latest` 版本字符串是安全边界**——进 staging 路径拼接+`remove_dir_all` 清理，`1/../../x` 穿越=任意目录删除面。sanitize 必须严格字符集 `[0-9a-zA-Z.-]`+数字开头+限长（服务器 hijack 场景正是 sanitize 存在意义）
- **并行测试 settings 污染**：`isolate_config` 是**进程级单目录**——skip 持久化用例写盘后经 `AppState::new()` load 泄漏到他例（门禁真实抓获）。修法=构造后显式清零内存态字段，与磁盘态解耦。同类：env var 在并行同进程只能 OnceLock 设一次。**二案实证（v1.2.2 release 门禁）**：污染字段会**增员**——`update_skip_version` 经 skip 用例写盘泄漏，抑制链 `update_available()` 静默全灭致 CI 红/本地绿分裂；`fresh_app()`/helper 是统一防线，新增持久化字段时同步审计清零清单
- **门禁阈值改动=高危操作（v1.2.2 实证）**：check_coverage.py 阈值升位时漏同步 `tests/coverage_gate.rs` 健康 fixture（88.69% 在 90 门禁下不健康），且升位提交落在终局回归之后——release 流水线才炸。纪律：①阈值改动必须全库 grep 引用点（fixture/注释/步骤名/文档）②**任何门禁改动后必须重跑全量回归**，门禁脚本自检通过≠测试套件通过
- **e2e 实证架构**（可复用）：mock 端点（任意路径回固定 JSON）+`RETROVID_UPDATE_ENDPOINT` 指向+`RETROVID_CONFIG_DIR` 隔离 fresh 配置绕日检闸+`RETROVID_DEV_AUTO_UPGRADE=1` 自动裁决升级+沙盒 .app 副本作目标——全程免手点，字节级验证=替换后二进制与官方 dmg 内二进制 shasum 一致。**ureq+rustls 对 GitHub TLS/302→CDN 链已实证**（一次性探针测试法：写完跑完即删，不落库）
- hdiutil 全链集成测试在 `tests/selfupdate_it.rs`（macOS 限定）：真 dmg 现场造+脚本实执行替换/回滚双路径。**挂载/staging 所有权在 ReadyToRelaunch 后移交安装脚本**——不写脚本执行的测试必须代行 detach+rm 否则泄漏挂载污染 hdiutil info（实证抓获）；断言挂载不泄漏必须按版本字符串收窄，泛匹配被他例合法在途挂载污染
- **mac 安装脚本恢复/健康握手（2026-12-20 审计根修）**：脚本若死于替换事务，`.upd-backup` 可能是唯一完整旧版；恢复必须先于本轮替换，且 backup 必须具备 `.app` 最小结构（Info.plist+Contents/MacOS）——普通文件/残缺残骸不可证完整，fail closed 保现场，绝不为"恢复"它删除当前完好 dst。新版先在 `.upd-new` 最终路径外完整拷贝，ditto 失败/中断时旧安装树未被触碰；交换窗口只剩 rename。`.upd-state` journal 只在 aside 成功后创建。dst+backup 同在时按 journal 裁决：`healthy` 或同 token `stable`=上一轮已提交，清 backup 而非降级；无证据才恢复 backup；回滚前先写 `rolling-back`，迟到 stable 不得反转为提交证据。`open` 返回不代表 GUI 健康：脚本用 `open -n … --args --update-health-token` 只给本次新进程传 token，app 再与 journal token 交叉一致后写 `.upd-health`/2s UI frame 后写 `.upd-stable`——**绝不允许仅凭 journal 自证**（同安装目录第二旧实例会替未验证新版伪造健康）。stable 落盘后 `report_update_health` 返回 false 停止保活重绘。健康超时回滚还要先 `pkill -f -- "--update-health-token $token"` 杀死超时实例再 restore_backup——否则新版作为幽灵进程继续运行而安装已回滚（argv token 唯一精确匹配，异 token 进程本机实证不误伤；launchable 假 bundle 集成测试是回归锁）。测试 watcher/集成残骸状态锁脚本因果；真实 debug `.app` 已本机实证 argv token→health/stable 一致，且无 token 普通启动不写 marker
- **Windows 自升级（v1.0.12；2026-12-20 二轮根修）**：zip 资产→sha256→zip crate 解压（`enclosed_name` 防穿越）→payload 契约验证（retrovid.exe+bin/ffmpeg+ffprobe）→**父目录可写预检**（rename 权限在父级）→复制已验 payload exe 到 `%TEMP%\retrovid-updater\retrovid-updater.exe` 后 spawn `--apply-update`（**绝不从将被 rename 的 payload 树内运行 updater**；main.rs 只认第一个参数是 `--apply-update`，参数全显式传递：--pid/--dst/--payload/--staging/--log）→`wait_pid_exit`（OpenProcess+WaitForSingleObject 分片，**每 2s 复核镜像名防 pid 复用误判**）→journal 化 `swap_install_dirs`（dst→`.upd-old` aside+payload 入位，失败/中断按 `.upd-state` 恢复）→拉起新版→**首帧+2s UI frame+1s 存活健康握手**→提交清场。staging=`.retrovid-update-<ver>` 与安装目录同级保同卷。**实证真相**：①同卷 rename 含运行中 exe 的目录曾实证成功，但 updater 从 payload 内运行会让替换语义依赖镜像锁/工作目录细节——独立 helper 是确定性边界；②跨卷 payload 移动必败走回滚（Z: 网络盘注入实证，旧版完好零残留）；③诊断日志=`%LOCALAPPDATA%\RetroVid\update-install.log`（`RETROVID_UPDATE_LOG` 可重定向）——GUI 无控制台这是唯一观测通道；④`running_from_temp_archive` 是 zip 直跑门禁，temp 里跑的副本弹 Download 不弹 Upgrade；⑤**egui 空闲时可能不再产生 frame**——健康上报存在期间 UI 必须 `request_repaint_after` 保活，否则稳定信号永远写不出、每次升级都误判不健康回滚。Windows 下 `cargo test` **本就非全绿**（预存在：python3 不在 PATH 炸 coverage_gate/release_notes、chocolatey ffprobe 抢占 locate 夹具）——常规 CI 与 release workflow 都运行 Windows selfupdate 单测及 windows_hooks apply_update 专项用例；其余 Windows 测试（尤其 GPU probe）不跑
- **updater 参数、健康确认与恢复**：`--apply-update` 必须首参、拒绝重复参数；dst/staging 必须是无 `..` 的绝对同级路径，payload 必须正好是 `staging/payload`，staging 名带合法版本。updater 二次验证 payload；目录交换前写追加式 `.upd-state` 阶段日志，新版首个 GUI frame 写 token 化 `.upd-health`，连续运行 UI frame 2 秒后写 `.upd-stable`，updater 再观察进程存活 1 秒才提交并清旧版。Windows token 只能来自 updater 给新进程注入的 env；macOS 只能来自 `open --args` argv，再与 journal 交叉一致——**journal fallback 已废除**：同安装目录第二个旧实例否则能为未验证新版伪造健康。无 ready/stable 信号、启动退出或确认窗口内崩溃会终止新版并回滚；进程中断后，下次 updater 按 journal、稳定标记与目录形态恢复。目录 rename 仍非原子；强制断电时的目录项持久化依赖文件系统，不能宣称绝对事务保证。
- **Windows 代码面审计+补测（v1.0.12 二轮）**：`procx::pid_alive` 统一原语实装（OpenProcess+WaitForSingleObject(0)，EPERM/ACCESS_DENIED 保守判活）——替换 tempclean/transcode 两处恒 true stub（v0.5.2 清扫修复此前在 Windows 完全失效=真泄漏）；`ui::kill_pid_gracefully` Windows=TerminateProcess（on_exit 直杀通道此前 no-op）；`run_apply_update` 每步失败补步骤级日志（裸 `?` 上抛曾让日志停在步骤名后无错误原文——无控制台 updater 唯一诊断通道）；`update_log_path` 拆 `update_log_path_from` 纯函数。**测试**：`tests/windows_hooks.rs` 真实 exe e2e（`CARGO_BIN_EXE_retrovid`：--apply-update exit 0/1/2 三态+目录交换实证、--gpu-probe 裁决链——崩溃码=合法判决只断言终止+至少一路 0）；selfupdate windows 单测补 12 例（extract 消毒逐条钉死 enclosed_name 语义：绝对路径剥离落 dest 内/ADS/设备名/反斜杠穿越拒收；wait_pid_exit 外来镜像早退=pending-reuse 防御首个实证）。**headless 闸**：`isolate_config` 注入 `RETROVID_HEADLESS=1`，`open_in_file_manager` 见 env/cfg(test) 直接 Ok(())——测试点"打开文件夹"曾弹真实 explorer，目标目录被 tempclean 按死 PID 清扫后 Explorer 解析=用户屏幕"位置不可用"弹窗实证。`reprioritize_suspend_resume` 改 `#[cfg(unix)]`（ps T 态不可观测），Windows 等价物 `reprioritize_kill_suspend_windows` 锁 kill-suspend 契约（suspended 旗+child 真死+remux 豁免）

## 调研存档索引（docs/ 本地文档，未立项≠已否决）

- **`docs/MOBIPEG.md`**（v1.0, 2026-12-15）：mobipeg/Mobiclip 3DS 原生格式 spike 全记录——裸 ffmpeg 直转已实测打通（moflex3d 单/双文件两路径）、3DS 解码硬件格局（moflex=老 3DS 唯一硬解路径）、encode.py 缺陷清单、集成成本（二进制 +64.7MB 或自编译合并，mobipeg ffmpeg 无 libass 不能替换现有捆绑）。若做"拷 SD 卡原生播放"产品线从这里读起
- `docs/LAN_STREAMING.md`：LAN 串流方案规格
- **`docs/URL_RELAY.md`**（v1.0, 2026-12-22）：YouTube/Bilibili→掌机纯中转（不下载）设计全录——四实证事实（ffmpeg 无 HTTPS 代理/gir 闭合小窗 range 硬约束/ip 出口绑定/B 站直连零校验）、法律推理（浏览器类比+四道防线+蒸发 TTL 是合规参数）、产品形态（三入口一出口/站点卡/快捷词）、PR-1 B站→PR-2 YouTube 分期。若做"在线观看"产品线从这里读起

## 关键架构约束（改动前必读）

1. **bin/ffmpeg 是开发/测试/发布的唯一正确 ffmpeg**——martin-riedl 静态构建（arm64, 含 libass）。brew 的 ffmpeg 无 libass，subtitles 滤镜不存在，混入会导致字幕烧录谜之失败。`locate()` 有 libass 检测。
2. **egui 命中测试平局时后注册者优先**——容器整体 `interact()` 会吞掉内部所有按钮点击（queue_panel 已踩坑修复）。选中交互必须 union 被动元素的 response，不能整卡 interact。**hit_test.rs 源码实证补充（v1.0.18 审计）**：click 候选先按 `sense.senses_click()` 过滤——**hover 级组件永远不可能是遮挡物**（"hover 标签挡住下层 interact"理论已被证伪，勿再采信）；距离决胜，包含点=距离 0，平局时列表末位（后注册）胜。另有层级覆盖逻辑：组件完全覆盖下层区域时其身后层级的组件全部被剔除。
2b. **egui 0.38 `Panel` 默认 `show_separator_line: true`**——top/bottom 面板在邻接缘画 1px 分割线（颜色=`noninteractive.bg_stroke`≈border）。紧贴的另一面板内容在 1x 下会与该线视觉融合（串流条"删除线"事故实证——品红标记线标定法破案：在内容区上下缘画品红线再截图像素对账）。需要时用 `.show_separator_line(false)` 关闭。**面板内嵌锚底模式**：`egui::Panel::bottom(id).show(ui, ...)` 可嵌在 CentralPanel 闭包内部，先渲染它从底部预切固定高度，后续内容流再伸缩都不会让操作栏浮离底缘（queue_panel 操作栏实证）；`show_inside` 在 0.38 已弃用改名 `show`。面板嵌套时 ScrollArea `auto_shrink` 默认 TRUE——内容少即收缩，这是"按钮悬浮中部"类布局 bug 的总根。
2c. **macOS 点击穿透假象**——未聚焦窗口的首击只聚焦不投递（click-through 默认禁用），用户会报"点 X 无反应"而点别处"有反应"（首击聚焦后第二击生效）。多实例叠放调试期此假象高发——诊断 UI 点击类投诉先排除窗口聚焦态，且**必须 pkill 全部实例保单一**再实证（像素分析与点击诊断双适用）。
3. **`-ss` 输入 seek 会重置输出时间戳**——生成的 ASS 字幕事件必须按 seek_secs 平移，否则试转/测试弹窗里字幕永不出现。
4. **`-map` 一旦使用，ffmpeg 自动流选择全部失效**——视频+音频必须成对显式映射。
5. **crop 滤镜 x/y 表达式中输出宽度是 `ow` 不是 `w`**。
6. **`-stereo_mode` 不是 matroska muxer 选项**——不要用；但 **`-metadata:s:v:0 stereo_mode=left_right` 是 3D 输出的必需标注**：matroska muxer 会把它转成原生 StereoMode 元素（Video player for 3DS 靠 AV_PKT_DATA_STEREO3D side data 检测 3D 并切眼，缺则永远平面播放）；mp4 容器保不住此元数据——3D 输出必须用 mkv。build_args 已按 output3d 自动注入。
7. UI 必须是纯渲染薄层，状态机/逻辑全在 `app.rs` 无头模块（覆盖率门禁前提）。
8. SBS 拆分链末尾必须 `pad=400:240`——窄幅内容不补黑边 topos 不认。
9. **zimg 缩放链四铁律**（v0.9.21+ topos 配方移植，实证踩坑全录）：①`min=bt709:m=bt709` 不是画质调优是**存在必需**——输出色彩标注（`-colorspace bt709`）向后传播到滤镜协商，unknown 输入矩阵让 zimg 拒绝服务（`code 3074 no path between colorspaces`——无 bt709 标注的测试全部跑通、带标注的全灭，A/B 对照实证）；②**zimg 输入和输出维度都必须偶数**（`code 1027 image dimensions must be divisible by subsampling factor`——运行时 crop 表达式 `min(iw,ih*ar)` 舍入出奇数宽度即全链崩溃，矩阵测试实证）；③zscale 不支持表达式——**全部几何 Rust 侧整数预算**（`zimg_eye_geometry`：crop 宽高+缩放宽度字面量化，消灭运行时舍入轮盘），几何不变式：AR-conform crop 只裁宽 → decrease fit 高度恒撑满。**输入尺寸必须经旋转修正**（autorotate transpose 先于一切用户滤镜，90/270 互换宽高）；④**`eye_frame_dims` 必须是 unsquish/解交织之后的尺寸**——half 家族 scale 还原后是全帧不是半帧（误用半幅尺寸会把眼睛压成一半宽度——e2e_hsbs_aspect_restored 的横向跨度像素断言是回归锁，阴性对照实证咬人）
10. **ffmpeg `stereo3d` 解交织实测几何**：`irl→sbsl` 输出 2W×H/2（眼纵向压扁）、`icl→sbsl` 输出 W×H（眼横向压扁）——crop 取眼后必须 unsquish 还原否则输出变形
10b. **2D 检测必须落定 Flat2D（v1.2.3 后对齐 Android）**：`StereoVote::detected_format()` 在 Mono 多数（`mono()`）时返回 `Flat2D`；本地 probe 回填、`build_task` 同步兜底、远程 detect worker（解析失败/过短/无结论）统一写 `Some(Flat2D)` 而不是留 `None`（否则 UI 停在模糊 Auto，且无法明确降级 3DS SBS→2D）。`result()` 仍只返回立体格式保持旧语义。
11. **用户预设路径成分字段必须 parse 期验证（2026-12-20 审计根修）**——用户预设是**可共享文件**（论坛分发 .toml 丢进 config/presets 即生效）：meta.id 经 preset_name_tag 进输出文件名、output.subdir 直接 join 输出目录、container.extension 拼文件名尾——三者原文进路径=malicious 预设 `..`/绝对路径/反斜杠穿越=转码输出写出输出目录外。`Preset::validate_path_fields` 在 parse 期 fail-closed（病理预设整体拒载，load 链 warning 跳过）。**消毒必须匹配真实威胁**：id 嵌在文件名字符串内部不构成独立路径成分——denylist（拒 `/`/`\\`/控制字符）即够，charset 白名单会误伤空格/CJK 合法 id；extension 严格 `[0-9a-zA-Z]`；subdir denylist+纯点成分拒收保 CJK/尾斜杠惯例。回归锁 `validate_rejects_pathological_preset_fields`（9 病理拒收+5 合法放行防误伤——replace 空转风险靠负例先红证伪）。**filter_complex/vf/x264_params 是有意能力面**——用户自定义过滤是预设特性本体无法消毒，信任边界=安装动作（与 vimrc 同构）
12. **macOS `std::env::temp_dir()` ≠ /tmp**——是 `$TMPDIR`（`/var/folders/...` per-user）。e2e 资产在 `$TMPDIR/retrovid-e2e-assets/`，手工验证资产去错目录会怀疑人生；**linux `/tmp` 全用户共享是 CWE-377 真面（2026-12-20 审计根修）**——可预测临时目录名（retrovid-subs/retrovid_test 按 pid）可被本地攻击者抢先创建占位：受害者 create_dir_all 对存在目录静默成功，写 ASS 时攻击者在自家目录 symlink 换位=任意文件被覆盖。解法是**所有权验证而非改名**（`secure_temp_subdir`——我有目录即无预创建，失败退化进程级随机盐 OnceLock 目录）。**禁用随机改名替代**——tempclean 靠末段 pid 做活性判定，随机后缀会打破清扫协议（盐中段+pid 末段是兼容形状）；调用点一致性要求盐进程级稳定，per-use 随机会让 ass 写入/引用目录分叉
13. **串流面板=顶部内嵌条三态机，队列即片库**（v1.0.18 取代浮动窗）：`stream_panel: StreamPanelMode`（Hidden/Expanded/Collapsed）——Stream 钮管显隐、条内折叠钮管展开⇄收起。铁律：**串流 UI 里禁止出现第二份文件清单**——`sync_stream_library` 本来就是队列投影（ServeItem.id==job.id 同序同名），逐文件状态走队列行内徽标（播放中>转码中>Direct play>Live transcode，仅服务器运行时渲染），设备参数真相走详情面板 Streaming 节；Now Playing 片名是 link 点击即选中行。面板内容在 harness 根 pass 直接可测——新增串流 UI 测试无视口盲区借口。拖放零特殊处理：主窗全局拖放统一入队

## egui 0.38 macOS 视口真相（v0.8.1 对照实验实证）

1. **原生视口运行期开窗渲染正常**——immediate/deferred 双路径实证（v0.8 曾误判"必坏"改内嵌，v0.8.1 纠正回独立 OS 窗口）。真正的 bug 是**首帧开窗**：应用启动第一帧创建视口 surface 失败→永久空白。dev 钩子必须延迟 2s 开窗（`dev_open_*_at` 模式）。
2. **immediate 子视口渲染委托父 pass**——父窗口休眠则子窗内容冻结。任一浮窗开着时必须保活重绘根视口（mod.rs 250ms 节拍）。deferred 视口自驱动无此问题，但闭包要 'static——需要 &mut AppState 的窗只能用 immediate。
3. **harness 测试看不见原生 OS 窗口内容**——视口分支执行≠内容渲染。视觉验证只能靠真机 screencapture（先查锁屏！`CGSSessionScreenIsLocked`——锁屏 capture 全黑/could not create image，不是 app bug）。
4. **诊断方法论教训**：v0.8 的"白屏"证据全部来自首帧 dev hook 人工路径——**用非典型触发路径诊断会得出错误普遍性结论**。对照实验（deferred vs immediate × 首帧 vs 延迟）一次到位，省去两天误判。
5. **`Layout::centered_and_justified` 会双向拉伸**——cross_justify=true，按钮在垂直方向被撑满全部剩余空间（v0.9.21 精炼事故：英雄按钮 93px 高、次要动作排挤出面板底缘整排消失）。全宽按钮正确姿势=`.min_size(vec2(available_width, h))`（`primary_button_full_width`），回归锁 `detail_action_row_not_clipped`
7. **egui 0.38 ComboBox 弹层内置 200px 高度帽**——`combo_box.rs` 弹层是 `ScrollArea::vertical().max_height(spacing().combo_height)`，默认 `combo_height=200`：选项内容超高即入滚动，末项"被裁"不是 bug 是默认帽。全显修复=`.height()` 按选项数动态估算覆盖（`ui::preset_combo_height`，视口 60% 上限兜底）。验证方法论教训：**accesskit 布局位置不随滚动裁剪变化**（裁剪只影响 paint 不影响 layout 坐标）——几何断言测不了滚动态，有效锁=实测内容几何对账估算器输出+源码接线扫描双锁；另注意选中项文案会以 Label 节点暴露在面板他处+`"3DS (2D)"⊂"Old 3DS (2D)"` 子串碰撞——弹层几何测量必须 role==Button 过滤
6. **egui 0.38 `Id::new` 弃用**——需要稳定 id 用 `Id::unique`（egui 自身 viewport 窗同款）。

## 测试基建要点

- **egui_kittest**：`Harness::builder().allow_missing_glyphs().with_accessibility_check(false)`；ComboBox 选中文字不作为节点 label 暴露；`get_all_by_label_contains` 无匹配会 panic，断言不存在用 `query_all_*`；点击要点 role=Button 的节点（文本节点点击无效）；弹窗状态必须在闭包外持久（每帧重建会丢）。**静态文本在 accesskit 走 value() 通道而非 label()**（label 全空实证——v1.0.1 DEMO 徽章回归锁）；几何断言用节点 bounds 的 x/y 区间不相交，比文本匹配更抗脆
- **e2e 资产**（v1.0.12 重构）：标准资产集由 `test_support::ensure_e2e_assets()` 统一幂等生成（ffmpeg 缺失→eprintln skip；OnceLock 每进程一次）——**任何测试文件需要资产直接调它，禁止再写 `asset.exists()` 静默门**（旧模式在全新机器上造成 coverage_* 批量假绿，已根治）。e2e.rs 私有资产（legacy/rot/vert/interlaced/long60/long120s/race.sbs 等）仍归各文件自生成。坏资产手动删 `$TMPDIR/retrovid-e2e-assets/` 即可重建。测试质量分级台账见 `tests/QUALITY.md`。
- **测试文件布局**（v1.0.12 重组）：`tests/` 按功能域命名——UI 面板一域一文件（`detail_panel`/`queue_panel`/`topbar`/`settings`/`test_dialog_ui`/`stream_panel`/`shell_viewports`），无头域同理（`app_state`/`worker_paths`/`ffmpeg_bins`/`ffmpeg_probe`/`subtitle_pipeline`/`input3d_detect`/`presets`/`lanserver_it`）。**共享 helper 在 `tests/common/mod.rs`**——新 UI/状态测试先 `#[macro_use] mod common; use common::*;` 取 `app_with_real_job`/`app_with_job`/`ui_harness`/`new_harness!`/`new_harness_sized!`/`assert_exists!`/`click_label!`/`click_if_exists`/`ffmpeg_bins`/`unique_dir`，禁止再私造变体（原 coverage_boost*/ui_*_interactions 脚手架文件已全部归位删除）。
- **预览管线**：视频管道 sync_channel 背压保同步，send 必须 stop-aware 否则 shutdown 死锁。
- **settings 测试**：用 `load_from/save_to` 路径参数化版本——不要改 HOME env（并行测试竞争）
- **egui accesskit 树实证真相（v1.0.1 覆盖率攻坚破获）**：harness 节点树**只暴露 Button 类交互节点**——`Label::new().sense(click)` 类可点标签不进树（expand/collapse 摘要行、文件名编辑行全部不可达）；ComboBox 进树但**选中文字不作为 label 暴露**（按 role 查不按文本查）。**展开态/编辑态可播种绕过**——状态存于 egui temp data（`Id::unique` 是确定性哈希不是随机盐）：`harness.ctx.data_mut(|d| d.insert_temp(egui::Id::unique(("detail_expand", id, "input")), true))` 注入后 UI 每帧读取保活，展开详情全部渲染。这是覆盖 click-不可达交互块的唯一 harness 路径
- **覆盖率攻坚方法论**：`cargo llvm-cov --all-targets --lcov`+python 按 SF/DA 解析聚类未覆盖区段——先列区段内容再定补测策略（状态变体渲染确定性最高＞播种＞按钮点击＞直测方法）；容错点击（query_all+存在即点）必须用覆盖率实证仲裁——**测试绿≠覆盖着陆**
- **并行测试二进制的进程计数归因纪律（v1.0.18 审计根修）**——同二进制内测试并行跑，任何"数本进程子进程"的断言（pgrep -P/ps ppid 匹配）天然被兄弟测试的子进程污染，负载下永不收敛=系统性 flaky（preview_player fd 泄漏测试干净串行两轮实测 left=2）。**正确姿势=命令行标记归因**：本测试用独占硬链输入文件，ps 扫描按 ppid==self+args 含唯一路径双条件计数——兄弟活动不可见、真泄漏仍必捕获。泛化：凡进程/资源计数类断言必须设计归因通道，不能数裸总数
- **v1.2.2 覆盖率战役实证增补**：①egui ComboBox 弹层交互链在 kittest 真实可行——主钮按 `role=ComboBox`+`node.value()` 文本双过滤定位（显示文本走 value 域不走 name，label 查询对 combo 主钮结构性失明），点击后**弹层 selectable_label 项是普通 label 节点可按文本查询点击**；②私有 poll 状态机链（poll_selfupdate/poll_update_check 等）的集成测试通道=**channel 注入+公开 `handle_events()` 泵**——rx 字段注入预制事件后 handle_events 驱动全部私有 poll，无需把 poll 本身公开；③**ffmpeg `-headers` 对 file:// 输入是硬错误**（"Option headers not found"本机实证）——headers 装甲只能配 http(s) 输入，远程检测链的生产不变量即"headers 恒配远程 URL"，测试复现远程形态必须起本地 HTTP 服务喂片不能直接喂文件路径；④安装器 macOS 经 `/bin/sh` 间接 spawn——sh 自身恒在故 spawn 不暴露脚本缺失（失败在 shell 退出码域），测试 ReadyToRelaunch 用 /dev/null 伪脚本走 Ok 分支
- **v1.2.2 覆盖率战役第二轮增补**：①**转换类测试必须隔离 output_dir**——`test_support::isolate_config` 只隔离配置目录，settings 默认 output_dir 仍指真实用户 `~/Videos/RetroVid`——任何跑真转换的测试不设 `app.settings.output_dir`=用户目录污染（远程下载 e2e 实证抓获）；②**llvm-cov 测量前必须 `cargo test --all-targets` 全绿**——20 分钟测量周期跑在带败测试的树上=纯浪费（EXIT=101 无 summary 实证），且**测量输出必须落文件**——`2>/dev/null` 吞 stderr 会让失败原因完全不可诊断；③**RETROVID_YTDLP_PATH env override 是 yt-dlp 全链测试注入面**（与 RETROVID_UPDATE_ENDPOINT 同哲学）——配双模态桩脚本（flat-playlist 行 JSON 形态+全量解析单条 JSON 形态按参数分流）+本地 mock CDN（Range 应答真测试片字节）可零外网驱动 resolve→窗口化下载→转码全链；④**在线 handler 集成测试基建**：`LanServer::start`+`srv.shared.online` 直注（ytdlp 路径/registry/library 全 pub）+裸 TCP HTTP——站点页行源是**库内远程条目非注册表**（推送区真相源迁移语义），搜索 spawn_blocking 链走桩即全覆盖；⑤共享配置污染的 update 变体——Skip 点击持久化 `update_skip_version` 经并行他例 `new()` restore 后 `update_available()` 抑制命中同版本=弹窗整体不渲染（failed_stage_error_matrix 连锁失败实证），helper 构造必须显式 clear
- **超时装甲面复扫纪律**：`.output()` 裸调用会随新代码回潮（v1.0.1 在 test_dialog 内嵌字幕抽取+remux_vod 各捕获一起漏网）——审计时全库扫 `\.output()` 逐点核对。

## 三语规则（硬性要求）

**所有提交到 git 的文档、所有发布（release notes/资产说明）必须英·中·日三语齐备。**

- English 是第一语言：UI 字符串的 canonical key、代码内机器稳定哨兵、错误诊断均为英文
- README 三文件：`README.md`（英·主）/ `README.zh-CN.md` / `README.ja.md`，结构平行、顶部分叉链接
- UI 翻译在 `src/i18n.rs`：gettext 风格英文 key → `tr(lang, key)` 查表，缺译回退英文；`{}` 占位符三语顺序一致，格式化用 `trf()`
- 新增 UI 字符串=必须同 PR 补齐 zh/ja 翻译，否则测试门禁不放行
- 枚举/机器标签（Input3DFormat/SubtitleMode/BinSource）的 canonical 是英文，显示层经 `tr()` 翻译——不要直接改枚举 label 的中文
- 测试固定 `settings.language = "en"` 保证跨机器确定性

## Windows 平台真相（v0.9.21 实证链）

1. **`windows_subsystem=windows` 下启动失败完全无声**——panic/loader 崩溃用户端零痕迹。崩溃日志（`retrovid-crash.log` 写 exe 旁）是唯一诊断通道；但**段错误不是 Rust panic，panic 钩子接不住**——只有探针子进程架构能探测。
2. **GPU 驱动会段错误**——Intel Boot Camp（Iris Plus 655 实证）的 Vulkan ICD 残缺（适配器列表同一设备重复枚举 3 次、`driver_info` 空字符串是特征），wgpu 设备创建直接段错误。**自探针机制**（`--gpu-probe` 子进程逐个后端重演初始化，第一个存活者胜）是对付崩溃型驱动唯一正确姿势——崩溃进程不可捕捉，主进程靠子进程生死判路。
3. **crt-static 必须开**——msvc 默认动态链接 VCRUNTIME140.dll（非 Windows 原生组件），缺 redist 的机器进程在 main 前就死。`RUSTFLAGS="-C target-feature=+crt-static"` 消灭整类失败。
4. **exe 图标要 embed-resource**——`with_icon` 只管运行时窗口；资源管理器/任务栏的 exe 文件图标靠 PE 资源嵌入（build.rs + .rc + 多尺寸 ico）。
5. **CI 冒烟门禁**：windows job 的 8 秒 GUI 存活探针——确定性启动崩溃在出仓前爆炸而非发货后。PE 静态解剖（python 解析 machine/subsystem/DLL 导入/资源节）可以不用 Windows 机器验证 exe 正确性。
6. **控制台黑窗根因与纪律（v1.0.7 用户实证）**：`windows_subsystem=windows` 只保证 exe 自身无控制台——**spawn 控制台子系统子进程（ffmpeg.exe/ffprobe.exe 全是）不带 CREATE_NO_WINDOW 时 Windows 会为子进程分配可见黑窗**：启动探测=闪窗、转码/预览/串流=黑窗常驻。纪律：**一切 spawn 点必须 `.hide_console()`**（`src/procx.rs` 链式扩展，非 windows no-op——禁止平台分支散落）；审计面覆盖 run_capture_timeout/worker/preview/transcode/diag/detect_libass，GUI 型子进程（explorer/open/xdg-open/自身 gpu-probe）豁免但无害
7. **egui 浮窗 `clamp_size_to_monitor_size` 默认仅 linux=true**——windows/macOS 浮窗可物理溢出显示器（竖屏视频 fit_window_size 估算 1100px > 768 逻辑高笔记本屏，实证"按钮永不可达"：内容=窗高→滚动无行程）。三件套根修：ViewportBuilder 开 OS 钳制 + fit 估算按 `viewport().monitor_size` 逻辑钳 + 操作排钉出 ScrollArea（max_height 预留法，detail.rs 同款）
8. **路径比较必须双端同归一化**——canonicalize 只成功一侧时混用 canon/raw 在 macOS 必假阴性（temp_dir=/var/folders 但 canon 解符号链接成 /private/var）。is_within_temp 契约：双 canon 比较，任一失败退化**双原值**

## 用户验证纪律（硬性）

**任何需要用户手动验证的改动完成后，必须先本地编译打包最新版**：
`bash scripts/package_macos.sh` 生成 `target/release/RetroVid.app`——用户只测这个路径的包。
提醒用户 ⌘Q 完全退出旧实例再重开（egui 进程不退出会跑到旧二进制）。

## 子进程执行纪律（v1.0.1 审计实证）

1. **一切"短任务型"ffmpeg/ffprobe 调用必须走 `run_capture_timeout`**——`.output()` 无限阻塞的病理输入（畸形文件挂死 demuxer）会钉死所在线程：probe 线程是串行队列，一挂=后续所有文件位深门/3D 识别/字幕枚举静默全灭；字幕抽取在 cancel 检查之前，挂死=转换永卡+取消无响应+退出孤儿三连
2. **pipe 必须配排空线程**——子进程写满 pipe 缓冲即阻塞，轮询 try_wait 永不见退出=假超时。read_to_end 排空线程是正确性的命根不是优化
3. **kill 语义只对单进程目标精确**——ffmpeg/ffprobe 不 fork 孙进程，目标死亡内核收 fd、pipe 关闭、reader 退出。测试夹具不得用 shell 脚本模拟挂死（sh 的 sleep 是孙进程继承 pipe，read_to_end 阻塞全程——测试曾因此误判实现缺陷，实证 30.06s 全程阻塞）。直驱 `/bin/sleep` 才是 ffmpeg 真实形态
4. 合成输入一次性启动路径（diag 资产）无用户输入挂死面——直调 `.output()` 合法。**反例：detect_libass 已装甲**（2026-12 审计根修）——它探测的 ffmpeg 路径可以是用户设置里的自定义二进制，挂死二进制=locate 链钉死，必须走 `run_capture_timeout`（15s）；此条目曾把它列入豁免清单=文档腐败实例

- **ffmpeg 远程取流三件套（v1.2 实证——同一坑两次踩）**：任何新链 spawn ffmpeg 拉远程流（CDN/HTTP），`-headers`反爬头+`-reconnect`弹性装甲+`SSL_CERT_FILE`证书束 env 缺一不可。静态 ffmpeg openssl 默认证书路径在 macOS 不存在，漏 env 则 TLS verify failed 零字节无报错原文级线索（relay 链三小时误诊+detect 链 live 首战连败两课）。权威实现 `ffmpeg::ssl_cert_file_env()`+`run_capture_timeout_env`，禁止另起副本

## ffmpeg 流选择实证（v1.0.1）

1. **小写 `v` 枚举含封面图**——`-map 0:v` 对带 attached_pic 的 mkv 计数 2 流（正片+mjpeg 封面），`-map 0:V` 只数正片（covtest2.mkv 合成实证）。封面前置的 mkv 用 `0:v:0` 会把 JPEG 封面当正片转码=全程幻灯片。一切视频流选择必须大写 V——`-map 0:V:0`、filter_complex 标签 `[0:V]`（两种语境均实证可解析）
2. **ffmpeg 9 写旋转元数据的唯一正确姿势**：`-display_rotation 90 -i in -c copy out`——输入侧注入的 displaymatrix 会随 copy 带进输出。`-metadata:s:v rotate=90` 已彻底移除（静默忽略零报错）
3. **mkv 封面合成**：`-attach cover.jpg -metadata:s:t mimetype=image/jpeg`（缺 mimetype 报"cannot be deduced"）；但 disposition 在重排序 remux 中保不住——封面前置样本无法端到端合成，map 修复只能靠 args 级回归锁+选择计数实证

## 转换生命周期纪律（v1.0.1 审计实证）

1. **shutdown 杀 ffmpeg 不得依赖 worker 读循环观察 cancel**——`-progress` 输出间隔可达秒级，固定宽限 sleep 必然存在观察不到的窗口=ffmpeg 孤儿化烧 CPU 到完成。正解=pid 注册表直杀：convert spawn 即登记 `worker_pid`、wait 后清零，on_exit `libc::kill(SIGKILL)` 直读直杀零延迟。windows 无 libc::kill 退化保留宽限（平台退化清单一致）
2. **cancel flag 是单次消费语义——派发侧永不重置**——`start_job`/`start_all` 重置 cancel 会把"已发出但 worker 尚未观察"的取消抹掉（取消后立刻启动新任务=旧转换僵尸化）。正解=worker 在任务起点消费清零：stale cancel 不污染后继，运行中新取消在清零之后置位必被观察——时序无洞。回归锁 `cancel_survives_immediate_redispatch`
3. **取消分类必须类型化**——error 字符串包含检查（"conversion cancelled"）是 stringly-typed 隐式契约，重构/改文案 silent 破坏。正解=`ConversionCancelled` 错误类型+downcast+`JobEvent::Cancelled` 专用变体
4. **test_dialog 的每转换新建 Arc<AtomicBool> 是更优模式**——取消作用域绑定单次转换对象，天然免疫 reset 竞态
5. **用户主动取消同样不得依赖 read 循环观察（2026-12-20 审计根修）**——纪律 1 只为 shutdown 闭环了 pid 直杀，但 ffmpeg 挂死零输出（病理输入 demuxer 循环、FIFO/无响应介质）时 `read()` 永久阻塞=用户取消完全失效。正解=`spawn_cancel_watchdog`：convert spawn 即启 100ms 轮询看门狗直杀 pid，与 read 循环内检查互为冗余——挂死场景它是唯一通道。**无竞态论据=僵尸 pid 不可复用**：EOF 后必须先置位 done+join 看门狗、再 wait() 回收——任何已发出的 kill 都作用于未回收本体，绝无"回收后 pid 复用+迟到误杀无辜"窗口。回归锁：`worker_cancel_hung_conversion_without_any_output`（fifo 输出制造确定性挂死，阴性对照实证：拆掉看门狗测试挂死>100s）、`cancel_watchdog_kills_hung_process_and_never_misfires`（机制锁：未置位不误杀+置位 2s 内必杀）

## v1.0.1 实证层审计教训（运行时验证轮）

1. **ffprobe 对垃圾输入的 exit code 不可信作唯一判据**——部分损毁容器 exit 0+空 json。probe 边界拒绝的正确不变量是**无视频流即 Err**（codec_type=video 一个都没有）。semantic gate 必须有，不能只靠 exit status
2. **流说明符大小写语义在 pad 级同样生效**——filter_complex 模板里的 `[0:v]` 与 `-map 0:v` 一样含封面 attached_pic。修模板类资产后**用户拷贝的旧模板**需取用点规范化（老配置免手工迁移）
3. **隔行输入反交错插入点是链首垫改写**——yadif 必须在 split/crop/zscale 全部几何操作之前的完整帧上执行；`fc.starts_with("[0:V]")` 统一变换覆盖模板/合成/单声道全部链形状。检测=ffprobe field_order ∈ {tt,bb,tb,bt}（progressive/unknown 保守不插——yadif 白插入渐进源是画质净损失）
4. **资源泄漏的实证方法**：/dev/fd 计数（macOS 可用）+pgrep 子进程残留——N 轮开合循环后增量必须收敛零。preview 的 kill+wait+join 链已实证无泄漏
5. **fuzz 夹具自身也会 panic**——u32 乘法溢出在 debug 构建爆炸（`i*2654435761`）——生成器必须 wrapping_mul
6. **Rust 打印宏是 panic 源——`app | head` 即可崩掉全 app**（v1.0.1 真实崩溃报告实证链）：println!/eprintln! 遇 EPIPE panic；**tracing_subscriber fmt 层内部也走 std eprint 机器**——stderr 断裂时每个 tracing::info! 都是 panic 点（panic 位置落在业务代码里极度误导）。三层装甲：①CLI 打印 writeln!+let _ 容错 ②tracing with_writer 自定义吞错写者（日志丢失优于崩溃）③panic 钩子绝不链 default_hook（其打印同款 panic=double-panic abort）——write_crash 文件+容错 stderr 双通道自足。回归锁 tests/broken_pipe.rs（spawn 即关双管断言退出 0）
7. **meta-test 自解析必须字节忠实**——逐字节 push(char) 会把多字节 UTF-8 拆成乱码造成两侧提取语义 mismatch=假阳性；且假阳性报警诱发的"修复"会引入重复 key（unreachable pattern 警告是唯一能抓住它的网）

## 永远不要

- **python 锚点字符串编辑大文件后不审计函数清单**——v1.0.1 实证事故：探针删除逻辑锚点误算，把 5819694 已提交的 `lru_evict_partial_dirs_use_dir_mtime` 测试整块吞掉，diff 抽查才发现。**批量 python 编辑后必须做函数级对账**：`git show HEAD:file | grep -oE "fn \w+" | sort` vs 当前——丢失为零才准提交

- **使用 subagent**——账户并发上限为 1，超过会导致账户禁用 1 小时（用户硬性纪律）
- **实现入库即预转/后台自动转码**——用户明确禁止（硬性禁令）：转码只能由显式用户动作触发（3DS 点击播放/拖入转换队列），任何"丢进来就自动转"的设计都不行
- **拆开 ffmpeg 选项-值对**——`-hls_segment_filename` 与它的值必须相邻。v0.9.7 曾把 `-start_number` 插在中间，ffmpeg 把它吞为文件名模板导致命令全乱：断点续转从未真正工作而测试误报通过两个版本（v0.9.9 日志实证破案）。教训：参数构造类逻辑必须有**端到端产物断言**（分片文件真实存在+序号正确），仅验证退出码/清单文本的测试会给出虚假信心
- **跨层投影裸读 `input3d`/`Auto` 枚举而不做 resolve**——probe 异步检测写在 `detected3d`，生效值必须经 `resolved_input3d()` 解析。v0.9.11 事故：sync_stream_library 裸读 input3d（Auto 永不命中任何族）→stereo 永远 None→frame-packing SEI 从未注入→自动 3D 全灭且单测全绿（e2e 直接构造 stereo 参数绕过了投影层）。教训：**多层链路的功能，测试必须覆盖投影层**——只测底层参数构造+上层手工传参会漏掉中间断链
- 提交 `docs/`、`bin/`、`*.mp4/*.mkv`、Avatar 测试目录（.gitignore 已配）
- 盲目 `cargo fix`——会删测试专用 import，必须全目标重编译验证
- 用 brew ffmpeg 调试字幕问题

## CI 平台真相（2026-12-16 实证）

- **GitHub 会退役 runner 标签且故障签名极具迷惑性**：`macos-14` 于 2026-11-05 退役后，pin 它的 job 在**创建 1 秒内被取消、runner 字段为空、零步骤执行**，注解 `The configuration 'macos-14-arm64-us-default' is not supported`——表象酷似"被人为取消/并发链吃掉"，本仓曾误判两周。识别签名=**同 run 内 windows/linux 正常而 mac 腿秒死无 runner**。正解=迁移受支持标签（本仓已迁 macos-15）。排查第一动作：`gh api repos/{o}/{r}/actions/runs/{id}/attempts/{n}/jobs` 看 runner_name 空+started==completed
- 标签纪律：ci/release 两 workflow 保持同代际——release.yml 用 macos-latest 成功而 ci.yml 用 macos-14 全灭的同仓对照曾天然存在却被忽视
- **gyan.dev 封锁 GitHub Actions runner IP**（2026-12-17 v1.0.17 实证）：数据中心 IP 硬返 503 秒拒，本机同时同 URL 200 正常——表象酷似网络抽风实为源站封锁，重试/续传类修复全部无效。windows ffmpeg 已换源 FFmpeg-Builds org（原 BtbN 仓库已迁移；GitHub releases 自家 CDN，24MB/s vs gyan 378KB/s；n9.1 分支 gpl 静态版=x264 必需）。**判断下载类 CI 失败第一动作：区分 503 秒拒（源站封锁=换源）vs 超时慢死（吞吐=续传）**——两者修复路径互不相通
- **FFmpeg 供应链必须钉版本化 URL+仓库内 sha256**（2026-12-20 审计根修）：`latest` 类滚动 URL 即使配同源 sha256 侧车也会静默换入未审查二进制；FFmpeg-Builds 的 zip 还非可复现构建（同 ffmpeg revision 不同日 zip hash 也变），`latest+固定hash` 会在 24h 内误炸。`fetch_ffmpeg_win.sh` 固定 dated autobuild 资产；`fetch_ffmpeg.sh` 固定 martin-riedl 版本化路径和四平台摘要。升版必须人工下载核验、检查 libass/zscale/x264 后同步改 URL+hash；CI 不得 inline curl 绕过脚本
- **Rust 依赖供应链审计已入 CI**（2026-12-20 首轮）：`cargo audit` 560 依赖零漏洞；ci.yml audit job 用 SHA 钉版 `rustsec/audit-check`（action 自身也是供应链）。首轮基线警告=ttf-parser/zbus 家族 unmaintained+owned_ttf_parser yanked——zbus/ttf-parser 无上游修复路径（egui/accesskit 传递依赖，解析面非攻击面）接受风险；yanked 必须即时 `cargo update -p` 脱离（已修）。informational 级不影响检查状态，漏洞级即败
- **平台限定依赖子树=本地构建盲区**（2026-12-21 实证）：`cargo update -p` 改动 lockfile 后本地全量构建+测试全绿**不等于安全**——ab_glyph 仅经 sctk-adwaita→winit 存在于 linux 限定子树，mac/Windows 树中根本没有它；owned_ttf_parser 0.25.3 私有化字段炸碎 ab_glyph 0.2.32 编译，本地 mac 零感知，推送后 linux CI 全灭才暴露。**lockfile 变更验证纪律**：先 `cargo tree -i <crate> --target x86_64-unknown-linux-gnu`（及 windows-msvc）确认受影响 crate 在哪些平台子树；本地永不编译的，用独立沙箱 crate 直接依赖该版本做 `cargo check` 实证（ab_glyph 纯 Rust 跨平台可验），或接受"推送即验证"并准备快速修复轮
- **curl --retry 无续传=死亡螺旋**：吞吐不足时单次 max-time 内下不完大包，从零重启的重试数学上永远不可能完成。下载封装必须 `download_resumable`（-C - 断点续传+stall 检测，两 fetch 脚本已实装+本地断点续传 sha256 对账实证）
- **macOS arm64 runner 高峰容量抽签无备选池**：macos-13=intel 错架构、macos-14 已退役——15 分钟 acquisition 窗口连死六轮（美东正午峰值）后第七轮中签是正常形态，`gh run rerun --failed` 持续重抽是唯一路径（已绿腿保留不重跑）

## 发布流程（v0.9.19 起——CI 接管三平台）

**发版不再是本地打包**——GitHub Actions（`.github/workflows/release.yml`）tag `v*` 触发三平台并行构建：

- macos-latest（arm64）：**全套测试门禁**+dmg——开发主机平台，测试最完整
- windows-latest：构建+zip（FFmpeg-Builds n9.1 GPL static ffmpeg 钉版；含 Windows updater 专项测试）；linux ubuntu-latest：构建+tar.gz（martin-riedl ffmpeg 钉版）
- **release notes = 入库文件 `release-notes/vX.Y.Z.md`**（三语纪律——入库可考可审）。tag annotation 作为退化fallback（v0.9.19 实证 checkout 后 tag object 传递不可靠）
- ffmpeg 不进 git——CI 用 `scripts/fetch_ffmpeg*.sh` 现场下载，**libass 验证门缺失即构建失败**
- 汇总 job 用 `gh release create --notes-file`，重跑自动 `upload --clobber` 覆盖资产
- **启动说明纪律（硬性，v0.9.19 用户裁决）**：每版 release notes 必须告诉 mac/win 用户如何启动无证书应用——macOS 15+ 系统设置→隐私与安全性"仍要打开"（≤14 右键打开）、brew 安装零操作、Windows SmartScreen"更多信息→仍要运行"。CI 有兜底闸：notes 缺 "First launch" 字串自动追加 `release-notes/first-launch-appendix.md`——但正解是在 notes 文件里按 v0.9.19 格式分语种内嵌
- **homebrew-tap 自动同步**：macOS job 末尾 `scripts/update_homebrew_tap.sh` 条件执行（var `HOMEBREW_TAP_SYNC=1`+secret `HOMEBREW_TAP_TOKEN` 均已配，token=gh CLI OAuth token 带 repo scope）——发版即更新 `terry2010/homebrew-tap` 的 cask version+sha256，`brew upgrade --cask retrovid` 用户即刻可升。cask 关键点：`depends_on arch: :arm64`（CI 产物 arm64-only）；`postflight_steps` 声明式 DSL 用 `run`+`{{appdir}}` 模板 token 清 quarantine——**旧 `postflight`/system_command 写法在新 DSL 上下文不存在会报 unreadable**（v0.9.19 实证踩坑）

**windows v1 平台退化（诚实清单）**：观看门控无 SIGSTOP 等价物——**v1.0.x 起改 kill+resume 语义**（2026-12-15 审计根修：杀掉 ffmpeg 保磁盘分片资产，唤醒时从 frontier 续转——seek_restart 同套代际基建；remux 豁免因 copy 轻载且自收敛）。残余退化：冻结不再瞬时（wake 需 respawn  warmup）+respawn 重复解码已产前沿小尾巴；pid 存活探测退化给 mtime<120s 代理；hwaccel=auto（mac 保持显式 videotoolbox）。unix（mac/linux）行为无损——SIGSTOP 瞬时冻结恢复保持。
**ffmpeg 按扩展名推断输出格式**——原子写改造把输出重定向到无后缀 tmp 时，muxer 推断失败（"Unable to find a suitable output format"）提取全灭（v1.0.1 vtt 原子化实证，lanserver_it 集成测试抓获）。输出到 tmp 必须显式 `-f <muxer>`
**heredoc/模板写脚本吞变量陷阱**：`cat > script.sh << EOF`（无引号）或 python/模板替换写 shell 脚本时，`$VAR` 会在写入时被展开成空串——产出脚本字面上变成 `""` 空调用，`bash -n` 查不出（语法合法），只有真跑才爆（v0.9.20 windows 打包首轮实证）。纪律：写脚本一律 quoted heredoc `<< 'EOF'` 或 python 写文件，**写后必查** `grep '\$' script.sh` 确认变量引用存活；新打包逻辑先在本地用 macOS bsdtar 等价验证再推
**pipefail+grep -q 陷阱**：`cmd | grep -q` 在 pipefail 下因 SIGPIPE 必假——验证门必须先收集输出再 grep（fetch_ffmpeg.sh 实证）。

## 发布检查单

- [ ] **发版确认闸（硬性，v1.0.6 起用户裁决）**：一切准备就绪后（门禁全绿、版本号 bump、release notes 写好），必须先把发布内容呈给用户过目，**用户明确确认无误后才允许 commit release/打 tag/推送**。不得擅自发版
  - **一次性呈批纪律（v1.0.7 用户追加裁决）**：呈批必须**一条消息说全**，不得让用户挤牙膏式追问。固定清单：①发布版本号（含与线上最新版的对比）②三语公告全文（弹窗部分，三语并列）③GitHub 发布页内容构成说明 ④本版变更摘要（修了/加了什么+为什么）⑤门禁验证状态表 ⑥确认后将执行的动作序列 ⑦已知限制/风险/未覆盖验证面
- [ ] release notes 固定两段式结构（v1.0.6 起用户裁决）：①升级公告（三语，包在 `<!-- announcement:xx:start/end -->` 标记内——publish 机械提取进接口 notes_i18n，弹窗按 UI 语言显示）②安装指南（三语启动方法，不进弹窗）。机械门禁 `tests/release_notes_structure.rs` 在 macOS CI 测试阶段执法，缺标记=发版失败
- [ ] **公告 markdown→纯文本规范化（v1.0.10 彻底方案，用户裁决）**：公告按 markdown 撰写（GitHub 页面需要），弹窗是纯文本渲染——`extract_announcement.py::md_to_plain` 在提取时剥除全部语法（粗体/链接→text (url)/反引号/标题/引用/HTML注释，行内代码占位保护，underscore 词边界防 snake_case 误伤）。**不写 new 语法绕过纪律**——门禁含无残留断言+重型夹具端到端对照，漏网=测试爆炸
- [ ] release notes 含三语启动说明（mac/win 无证书启动方法）——按 v0.9.19 格式
- [ ] **发版前必须本地 `bash scripts/package_macos.sh` 编译 macOS 最新版一次**（用户硬性规则 v1.0.1 起——CI 接管后本地验证不能省，tag 推送前跑通才算过闸）。**必须在主仓工作树跑**——产物落在 `target/release/`（用户实机验证的唯一入口），worktree/旁路构建不算数（v1.0.2 实证：worktree 构建后主仓 release 目录仍是旧版被用户抓包）
- [ ] `cargo test --all-targets` 全绿
- [ ] 覆盖率：**已机械化**（2026-12-15 审计修复）——`scripts/check_coverage.py` 在 ci.yml 执行：总体行覆盖 ≥90%+关键模块白名单 ≥90%（v1.2.2 升位）（阈值依据/实测基线见 docs/AUDIT_LEDGER.md §5.1b）。此前 CI 步骤名为"≥90% 门禁"实则只 echo 无 enforcement 且 90% 从未成立
- [ ] `open` 实机启动 + `--version` 报告捆绑 ffmpeg

## 在途请求重建存活纪律（v1.2 发版关门实证）

- **换代间隙是真实存在的并发窗口**——失配重建 victim remove→kill→spawn→insert 非同锁原子,期间 map 无会话。任何 `state_of/dir_of` 缺席解包成死亡/404 的代码=在途请求瞬杀。等待循环内 None=瞬态必须续等,真消亡由 90s deadline 兜底
- **并发 bug「本地绿 CI 红」=概率密度差异非 flaky**——快机毫秒级间隙常被轮询跳过,慢机必中。判别实验须拉长间隙或锁序论证,概率复现不可定罪也不可豁免
- **测试输入构造注意 remux 偷渡**——h264 小尺寸输入满足 remux_ok 时 ensure 走 copy 秒完,依赖转码时耗的测试时序假设全部失效（空转假通过实证）。需转码路径的测试用 mpeg4 等 remux 门外编码

## LAN 串流缓存架构事实（v0.9.2 起）

- **HLS 转码产物持久缓存在 `~/Library/Caches/retrovid-hls/`**——key=输入路径 canonical+size+mtime+设备+**Input3DFormat 判别式**+remux 的 hash（v1.0.2 起布局到变体级——Ou/OuReversed/OuHalf 重排结果不同，不能只哈希 SEI 值）。**改任何影响输出的参数必须 bump cache_key 里的版本号字符串**（当前 "v9"——v1.2 out_mono 进 key），否则旧缓存错配。
- **串流 3D 转码布局语义（v1.0.2 实证修复）**：`StereoKind`（Sbs/Ou/None 三态混淆投影）已被 `Input3DFormat` 取代——tc_input 可能是原始输入或转换产物，http.rs 按 `tc_input==input_path` 选 `item.input3d`/`item.output3d.as_input3d()`。**Ou 家族 vf 必须 `stereo3d=abl|abr:sbsl` 先重排再 scale**——直接 scale 上下堆叠帧=左右半幅各吞半幅上下眼=横向腰斩变形（bbb_sunflower OU 实测 L/R 差 78.7→4.3）；OuHalf 另加 `scale=iw:ih*2` unsquish（与 split_filter_chain 同纪律）。**输出恒规范化为 SBS**——frame-packing SEI 恒 3，Ou 不再是 4；ab2l/ab2r 与 abl/abr 像素路径全同（vf_stereo3d.c 源码实证，差异仅 SAR 元数据——不用以防 SAR 污染）。**立体强拉末尾必须 `setsar=1/2`（v1.0.3 实证两段曲折——先误修 setsar=1 后反转更正于 182fb5e）**：`scale=W:H` 强拉会按"保输入 DAR"自动补 SAR 伪影须压制（bbb OU→SBS 实测 SAR 16:15、Avatar 1437:2695、LionKing 32:45——全是 scale 的 DAR 保护伪影非源值）。**但正确值是 1/2 不是 1**——3DS 浏览器立体模式按**整帧 DAR** 决定每眼显示比例（非每眼 SAR 模型——v1.0.0 阿凡达 SAR 1437:2695→帧 DAR 1.78 无黑边的对照证伪了每眼模型）；SBS 帧横向挤两眼，像素比恒 2×每眼宽高比，要帧 DAR=屏比例 5:3 撑满，SAR 必须恒 1/2（与分辨率无关，homebrew 播放器对 800x240 SBS 的通行信令）。setsar=1 反致 DAR 3.33=半高黑边——**本条上半部分曾被误记为"必须 setsar=1"，2026-12-15 审计轮按代码实证更正**；平面等比 scale 禁加（须随源保 DAR）
- **3DS 浏览器视口实测 320×240 CSS px（v1.0.2 viddim 信标实证）**——远小于物理屏 400×240/眼。`<video style="width:100%">` 把 800×240 SBS 帧压到 320 宽→高仅 96px=上下大黑边（bbb/LionKing/Avatar 全 cw=320×96，与内容无关——SAR 修复是误诊，元素盒才是元凶）。**立体内容必须高度优先尺寸**（`pages.rs` vstyle：N3ds+stereo 时 height:240px/100vh+width:auto+max-width:none，SBS 帧宽溢出视口是必然）；PLAY 按钮同步 position:fixed 浮层否则被挤出视口。信标 `/diag/log` 已持久化 server.log（`[3DS-DIAG] viddim`）——排查播放器渲染问题的唯一真机数据通道，iw/sw/bsw 字段可判定视口/溢出行为
- **完成品证据=done.flag+ENDLIST 双条件**；in-progress.flag 是抢占协议（mtime<120s=他方活跃）。
- **并发生产者上限=4（2026-12-20 审计根修）**——观看门控只能冻结"无人看"的会话，恶意/失控 LAN 客户端持续 touch 可让 片库×设备数 路 ffmpeg 全部保持活跃（每路 130-200%+ CPU=主机熔毁）。`producer_admission_check` 闸口在 spawn 前拒绝超限新建（transcode+remux 双路径同闸）；**check+预订必须在 sessions map 锁内原子完成**——无计数预订则 N 并行 ensure 在彼此插入前全体过闸=上限形同虚设（`pending_producers` 原子计数+`ProducerAdmission` RAII guard 持到 map 入册后，预订与在册 child 计数无缝交接不重不漏）。seek/回填的 respawn 不走闸口（同会话续持既有槽位——唤醒不同，走下方专门拒醒闸）。拒绝消息**必须纯 ASCII**（em-dash 曾被测试抓获——3DS 豆腐纪律同样约束错误文本）。**唤醒链必须同闸**——touch/reprioritize 的 wake 不受准入则攻击者轮换预置 N 挂起会话再并发 touch 全部=N 路 ffmpeg 满载绕过上限（分片请求即 touch=攻击面）：满员拒醒零代价留挂起下碰重试。**计数纪律：严禁持会话锁调 active_producer_count**（内部逐会话加锁，重入=self-deadlock）——touch 在锁会话前计数；reprioritize 循环外播种+循环内 freeze/wake 增量记账（map 锁全程在持故精确）。回归锁 `producer_admission_cap_counts_and_rejects`/`wake_denied_when_cap_full_then_wakes_after_free`
- **冻结生产者内存上限=8+remux 两平台豁免冻结（2026-12-20 审计闭环）**——unix SIGSTOP 进程仍持 RSS（1080p 软解+x264 每路 50-150MB），轮换 touch 攻击可积累 片库×设备数 路冻结 ffmpeg=内存 exhaustion：准入上限只闸 CPU 不闸内存。`enforce_frozen_cap_locked` 在 reprioritize 尾部把超限最老冻结会话转 kill-suspend（child=None=Windows 同款形态，wake-respawn/frontier 续转全部既有机制）。**remux 两平台豁免冻结**（unix 对齐 Windows 裁决）——copy 路径 CPU 轻载非讨伐对象+分钟级自收敛；冻结的 remux 永不完成=内存常驻+done.flag 永不落盘，且 kill-convert 对 remux 不安全（wake-respawn 走 xcode_args 重编码命令会污染 copy 会话性质）。回归锁 `frozen_cap_kill_converts_oldest_beyond_limit`（上限+2 路冻结，最老 2 路 child=None+挂起旗保留、余量保留、计数精确收敛）
- **孤儿转码 ffmpeg 启动清扫（v1.0.18 审计实证）**——正常退出路径 `LanServer::drop→stop→kill_all` 无泄漏；但 SIGKILL/崩溃/pkill 绕过 Drop 链，转码 ffmpeg reparent 到 init 空转烧 CPU（实证观察孤儿转满片源）。`tempclean::sweep_orphan_stream_procs` 在启动时按判别式收割：**ppid==1 + 命令行同含 ffmpeg 与 retrovid-hls**——存活实例的子进程 ppid=实例 pid 绝不误伤，多实例互不误伤。用 SIGTERM 非 SIGKILL 保住分片收尾+index 尾=续转资产完整。回归锁 `tests/tempclean_orphan.rs` 真孤儿端到端——**测试陷阱：静态色 `-t 300` 输入 50ms 转完干净退出，"孤儿"从未存活**——必须用无限输入+`-re` pacing
- **观看门控（v0.9.15 用户裁决，推翻 v0.9.2"转码一旦开始不杀"铁律）**：用户原话"硬盘空间宝贵，不要偷偷占用，实时转码就够用了。用户想转换的话，让他去主界面转换"。规则：**观看才转，不看就停**——无观看活动的转码 SIGSTOP 挂起（零 CPU 零写盘进度不丢），挂起永不自动恢复，唯一唤醒通道是被再次观看（touch 即醒）；app 退出 kill_all 兜底。**严禁恢复任何形式的"空闲资产建设/睡前挂机转完"设计**——完整转换是主界面转换队列的职责，串流链不做
- **demo/试转产物跳过 dedupe 直接覆盖**——试转是一次性预览非资产，同片重试增殖 _1/_2/_3 编号副本是纯磁盘浪费（实证 Avatar 试转 3 份 3.4MB 副本）；完整转换保留 dedupe 防误覆盖用户资产。字体名等用户可编辑样式字段必须 sanitize（逗号/换行破坏 ASS Style 行与 force_style 串的逗号分隔结构）
- **Mono2D 输出偏好贯通串流（v1.2）**：output3d==Mono2D 且输入立体时串流 vf 单眼提取（crop 左眼+half 家族按封装方向解挤压+平面装盒，无 setsar/SEI——信令必须随像素一起干净）；remux 被其否决（copy 无 vf 可挂）。失配判据=layout+out_mono 双维；relay 目录名带 `-mono` 标记。**红利**：Vita/PSP 无 3D 屏档立体片串流自动正确单眼平面化
- **位置保留重建（v1.2）**：播放中改格式不再从零重转——分片处理器 note_seg_req 回写 session.last_req，失配弃旧前捕获，K=seq-2 缓冲前探回缩且钳制片内（防越界序号巨洞）。三态播种：全新目录洞[0,K)；部分目录前沿F<K 则保留已有分片+洞[F,K)+跳启（断供分片留清单是回拖自愈触发器——播放器按 URI 顺序播放不计算序号，拼接手术语义复核实证）；前沿>=K 续转原样。**fps 封顶按输出几何裁决**——mono 提取输出是平面吃平面顶（吃立体顶=30fps 源冤杀 24）。**位置跨重建链必须携带原始请求序号**——携带回缩 K=复利回缩（每翻折损 2 片,rapid_double_flip 实证）。**在途分片请求等待循环严禁静态绑定会话目录**——失配重建换代后目录必变（layout/mono 双维在 key），静态绑定=旧路径永假 90s 死等（播放管线恒有在途请求，翻转几乎必触发）；每圈重解析 dir_of 是重建透明性的必需件，判别金标准=修复版 200 秒回 vs 回退版 done 态 404 快败（inflight_segment_request_survives_rebuild 双证在库）。验证锁 `flip_layout_rebuild_preserves_position`/`flip_back_rebuild_jumps_past_partial_frontier`/`rapid_double_flip_carries_position`/`inflight_segment_request_survives_rebuild`/`xcode_mono_vf_args`/`xcode_args_fps_cap_mono_output_is_flat`/`cache_key_mono_dimension_splits`
- **remux/直发门必须判 pix_fmt 而非 codec 名**——hi10p（10-bit，动漫圈常见）codec_name 同样报 "h264" 但 3DS 硬解/浏览器软解全灭；实证链：yuv420p10le 合成片 ffprobe 报 codec=h264+profile="High 10"。门规：仅放行 yuv420p/yuvj420p，空值保守拒（转码链解码重编码 8-bit 是正确兜底）
- **fps 封顶是设备解码生死线不是画质调优（2026-12-16 审计实证修复）**——宏块率（mbw×mbh×fps）超设备实证顶=032-2902 解码死亡（v0.9.4：38448 死/≤18750 活）。`DeviceProfile.max_mb_rate/fps_cap_stereo/fps_cap_flat` 三字段承载：xcode_args 条件 `-r` 封顶（**仅源超顶时启用**——`-r` 强制 CFR，低帧率源上拉=复制帧画质净损）；direct_play/remux 门控同判据（比特流原样投递无重编码兜底更紧要）。封顶值对齐转换侧预设同几何裁决（3ds-sbs=24/3ds-2d=30）——改任一侧必须双侧同步。fps 未知（probe=0）放行=漏报优于误杀
- **跨世代拼接清单无 PTS 不连续问题——copyts 已根治**（v1.0.1 审计实证复核）：裸 `-ss` 的确重置 PTS 到 133500 原点（无 copyts 探针实测），但生产链 `-copyts` 保留输入时间戳——`-ss 12` 世代首片 PTS=1206000≈13.4s 与时间轴连续。审计教训：**验证转码行为必须用生产同款参数**——简化探针测量的是生产从不使用的配置。无需也不应加 EXT-X-DISCONTINUITY
- **HLS 分片必须 `independent_segments+temp_file` 原子写**——v1.0.1 审计实证：无 temp_file 时写入中半成品对客户端可见，挂起等待循环的完成判据是 existence=文件创建即"就绪"，seek 前沿交汇处必发截断 TS（ffmpeg 官方文档为此发明 temp_file）。实证细节：ffmpeg 内存缓冲+毫秒 flush 下 `.tmp` 可全程不可见而保护依然有效——回归锁断言尺寸稳定+188 对齐不变量而非 .tmp 存在性。另：**`in-progress.flag` 心跳由 monitor 线程 30s 节流刷新**（v1.0.1 前注释声称存在实际从未实现——长转码>120s 无心跳=他实例误判孤儿双 ffmpeg 互踩；测试设计教训：Apple Silicon 转码 testsrc ~46x 实时，"片长不可能转完"的假设必须用 SIGSTOP 冻结转码才能确定性成立）
- **merged_playlist 的 MEDIA-SEQUENCE 必须重写为首条目序号**——照抄当前世代头=续转场景序号声明与实际错位（RFC8216 违规，v1.0.1 审计实证修复，回归锁 `merged_playlist_sequence_matches_first_segment`）
- **HLS 清单中部缺片=时间轴整体漂移，seek 必错位**（v1.0.1 Lion King 事故实证：跳转空洞 [972,1125) 未回填时清单只剩 ~17min 条目，1:05:00 点击落在错误分片）——`fullwindow` 必须补**全时间轴**（中洞+尾部统一占位），只补尾巴是旧 bug 根源；占位分片请求走既有挂起/seek_restart 回填链自愈，回填后真实 EXTINF 替换占位、漂移消失
- **绝对不要"按规则重建"会话目录路径**——hash 不可重建，只能 `transcoder.dir_of()` 查询（分片 404 事故的教训）。
- **VideoToolbox 的 level 全集是 1.3/3.0/3.1/3.2/4.x/5.x——没有 1.x/2.x**（Invalid argument）。PSP 必须留在 libx264。
- ~~vt 编码尊重 force_key_frames~~ **v0.9.11 起 vt 编码器全平台退役，统一 libx264**：实测 CPU 真凶是 1080p 软解+缩放而非编码（换 vt 编码 CPU 仍 700%）；`-hwaccel videotoolbox` 解码卸载后 x264≈130% CPU 与 vt 全硬管线打平，而 **frame-packing SEI 只有 x264 能写**（h264_metadata bsf 不支持，vt 无此能力）——该 SEI 是 3DS 浏览器自动切换 3D 的唯一码流级开关（任天堂官方文档+社区实证+本地比特级扫描 payload type 45 三链互证）。vt 代码保留作死开关（use_vt 全 false）防未来翻转。use_vt 翻转历史教训：每次翻转都必须重测 CPU/速度/分片精度三指标
- **播放中动态字幕轨=平台死路**（v0.9.17 调查实证）：`addTextTrack` API 2012-01-31 才进 WebKit（r106361）——晚于 3DS 冻结内核；DOM 动态插入 track 元素即使触发加载，原生字幕菜单也不会动态刷新。唯一可用路径=重新加载播放器页（track 静态注入）——subwatch 轮询+手动重载提示是体验上限。**严禁在播放中注入字幕轨的方向上浪费时间**
- **3DS 浏览器字体=日系，字形覆盖是雷区**（v0.9.16 用户实证豆腐块"口"）：①▶(U+25B6)/⌛/✓ 等 dingbat/几何符号**全灭**——页面图标一律用 CSS border 三角等 2012 时代技术绘制（`PLAY_TRI` 常量），禁止 HTML 数字实体符号；②**简体汉字大量缺失**（日系字体只有繁体/日文汉字形——"诊"简体会豆腐而"診"正常）——页面 UI 文本必须 ASCII/英文，禁用中文；③用户内容（中文文件名/字幕文本）豆腐是平台本质无解——字幕要可读只能走主界面烧录进视频
- **测试基建**：lanserver_it 的输入必须 `test_video_isolated`（pid+counter 唯一目录——跨轮缓存误命中与并行互删的解法）；http_get 有 20s 读超时；禁止 purge_cache_for 之类的跨测试核武。
- diag 资产目录借用 retrovid-live 名字是历史残留，与缓存无关。
- **缓存目录必须包含全部影响内容的输入参数**（v1.1.x 真机事故实证）：relay ephemeral 目录原为 `{item}-{dev}` 不含布局——用户改输入 3D 格式后布局失配弃旧重建正确触发，但旧 done.flag 让 cache_complete 冷命中，新会话静默指向字节级同一份错布局分片（无 spawn 无报错，用户"还是变形的版本"因为它真是同一版本）。本地文件链 cache_dir 一直含 layout 所以无病——ephemeral 路径是复制时丢的。修复后 `{item}-{dev}-{layout:?}`。教训推广：**任何派生缓存的 key 必须覆盖全部输入维度**，新增影响内容的参数时同步审查全部缓存 key 构造点

