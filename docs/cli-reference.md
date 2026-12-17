# CLI 参考：非导出族开关（`yeban-app`）

> 为什么单独一份：这些开关在 `yeban-app --help` 里存在，但在 190 份文档里**一次都没写过**
> （2026-11-19 审计发现 15 个）。本文件只补**没有文档面的族**；导出 / 保存 / MCP 那几族
> 见 `docs/tool-availability.md` 与 `--help` 本身。
>
> ⚠ 口径：本文件的开关清单来自 `yeban-app --help` 的**现读**；⛔ 不要在这里抄行号。
> 用法错误的统一退出码：**2**（`--help` 末段逐条列了组合规则）。

## 1. 采样切片（`--slice-audio` 族）

把一段音频切成采样器 region：onset 检测切到字 → 变形 → 4/10 ms 淡入淡出。
产物 = `<stem>_<nnn>.wav`（32 位浮点，与输入同采样率同声道）＋ `<stem>.sfz`（每片一个 `<region>`，
根音从 `--slice-base-key` 起逐片 +1）。

| 开关 | 作用 | 缺省 / 域 |
| :--- | :--- | :--- |
| `--slice-audio <input.wav>` | 主开关（必填输入） | — |
| `--slice-out <dir>` | 输出目录（**必填**；单独给 = 用法错误） | — |
| `--slice-transform <spec>` | 变形：`none` / `tape:<0.25..=4>`（变速变调）/ `shift:<±1200 音分>`（移调，时长不变）/ `stretch:<0.25..=4>`（拉伸，音高不变） | `none` |
| `--slice-base-key <0..127>` | 第 0 片根音；第 i 片 = base + i，超出 127 ⇒ 失败 | `60`（C4） |
| `--slice-cuts <csv 秒>` | 显式切点（覆盖 onset 检测；第 0 帧起切，什么都不丢） | onset 检测 |
| `--slice-min-gap-ms <ms>` | onset 检测的最小切点间隔 | `80` |
| `--slice-threshold-db <db>` | onset 检测的绝对底线（dBFS） | `-50` |

## 2. 样本编辑（`--edit-samples` 族）

对样本做**层合成 + 归一 + 可选音准校正**，产出报告与编辑后的样本。

产物命名固定：`<stem>_tuned.wav`、`<stem>_mf.wav`、`<stem>_f.wav`；输入是 `.sfz` 时另出 `<stem>_edited.sfz`。`--edit-samples` 落单（不配 `--sample-edit-out`）按用法错误处理，退出码非 0。

| 开关 | 作用 | 缺省 / 域 |
| :--- | :--- | :--- |
| `--edit-samples <input>` | 输入采样目录（递归取 `.wav` / `.wave` / `.flac` / `.ogg`）或 `.sfz`（按 region 的 `sample` 与 `pitch_keycenter` 定目标音高） | 必填，且**必须配 `--sample-edit-out`** |
| `--sample-edit-out <dir>` | 报告与编辑后样本的落点（不存在即创建） | 必填 |
| `--sample-edit-rms <dbfs>` | 目标 RMS | `-18`（域 `-60..=0`） |
| `--sample-edit-layers <list>` | 合成哪些伪造力度层：`none` / `mf` / `f` / `mf,f` | `mf,f` |
| `--sample-edit-no-tune` | 跳过音准校正（只做层合成与归一） | 关 |
| `--sample-edit-report-only` | 只测算、只写报告，**不写音频**（预览口径） | 关 |

## 3. 旧工程迁移（`--migrate-groove`）

把旧 Groove Web 的 **JSON** 工程包（`.groove`，`format=groove-project` v1/v2）迁移成 `.yeban` 容器。

- 必须与 `--save-as <new.yeban>` **成对**给出（⛔ 不默认落点）；
- **只读**旧文件（迁移前后逐字节比对）；输出行：`migrated-groove:` / `migrated-groove-counts:` /
  `migrated-groove-loss:`（有损字段逐条）/ `migrated:`；
- `format=groove-package` 或坏 JSON ⇒ **响亮报错（退出码 3）**，⛔ 不产半成品；
- 不与别的动作组合（组合 = 用法错误）。

## 4. 整曲概览的口径修饰（`--overview-score-only`）

`--export-song-overview` / `--export-song-overview-html` 的修饰：**跳过整曲渲染，只出谱面分析**
（回执 `render=score-only`，JSON 多一个 `renderMode` 字段）。
⚠ 单独给 = 用法错误（它只改那一份产物的口径，没有东西可修饰）。

## 5. 渲染线程（`--render-threads`）

`--export-wav` 的显式渲染线程数，与 MCP `render_master.threads` 同量纲：

- 缺省 = 多线程默认路径（可用并行度）；
- 给了就透传给渲染器，**输出逐字节相同**（并行不改结果）；
- 必须是**正**整数（0 线程没有语义 ⇒ 用法错误）。

## 6. 分轨选轨（`--stems-track-ids`）

`--export-stems` 的选轨修饰：逗号分隔的 ULID 清单，只导这些轨（与 MCP `trackIds` 同义，顺序无关）。

- 缺省 = 全部非 master 源节点轨；
- 空清单 / 空条目 ⇒ 用法错误（退出码 **2**）；
- 非法 ULID、工程中不存在的身份 ⇒ 后端**响亮拒绝**（退出码 **5**），⛔ 不静默丢轨。
- 文件名序号按**工程非 master 轨序**占位（`0001` 起）；被本开关过滤或最终跳过的轨
  不重排，所以只导 3 条可能得到 `0005/0006/0009`。有可见缺号时回执打
  `stem-index-gaps:` 行点名空档，汇总行用 `stemIndexRule=globalTrackOrder` 声明规则；
  文件名不是稳定 ID，脚本请用 `stems-manifest.json` 的 `trackId`。

## 7. 采样器装载（`--track-sampler` / `--sampler-track` 族）

把一份 SFZ **装到一条轨**（`TrackV3::sampler`），走既有的 `Op::SetTrackSampler` ⇒
一次提交、可撤销。语义来源：`crates/yeban-app/src/cli.rs`（`Options::sampler_installs`、
`resolve_sampler_track`、`apply_track_samplers`）与 `yeban-app --help` 的现读；
⛔ 不要在这里抄行号。样本路径本身怎么解析（`sample=` 相对 SFZ 目录、`default_path`、
沙箱）见 `docs/asset-resolution.md`，本节只讲「装到哪条轨」。

| 开关 | 作用 | 缺省 / 域 |
| :--- | :--- | :--- |
| `--track-sampler <path>` | 主开关：装一份 SFZ 乐器（**可重复**） | — |
| `--sampler-track <trackId>` | 目标轨：这份乐器装到**哪条**轨（**可重复**） | 身份序第一条非主总线轨 |

**配对口径（只有一种，不猜）：按出现位置一一配对**——第 i 个 `--sampler-track`
配第 i 个 `--track-sampler`。配对**不看**路径、⛔ 不排序：

```sh
yeban-app --track-sampler a.sfz --track-sampler b.sfz \
          --sampler-track <idX> --sampler-track <idY>
# ⇒ a.sfz → <idX>、b.sfz → <idY>；交换其中任意一对的顺序就是换配对
```

- **条数必须相等**，否则用法错误（退出码 **2**）。唯一例外：一个 `--sampler-track`
  都不给、且只有 **1** 份乐器时，装到缺省轨（见下）。
- **同一个目标轨指定两次 = 用法错误**（退出码 **2**）：两份乐器装到同一条轨 ⇒ 后者
  覆盖前者，前一份**静默不生效**——本仓对「看起来成功、其实没生效」一律响亮拒绝。
- `--sampler-track` **单独给 = 用法错误**（退出码 **2**）：它只选目标轨，`--track-sampler`
  一份都没给时它没有东西可指。逐字文案：
  `` `--sampler-track` 必须与 `--track-sampler` 一起给 (它只选目标轨; 单独给会被静默忽略) ``。
- **目标轨身份**：工程里的音轨身份（26 字符 ULID，大小写不敏感）——即 `project.json`
  `tracks` 的键 / `yeban_query_project` 的 `tracks[].id`。身份形状不对 / 工程里
  没有该身份 / 该身份是**主总线** ⇒ 应用期**响亮报错**（退出码 **3**，⛔ 不回落到
  第一条轨），报文列出可用身份（`id=名字` 清单；工程里没有非主总线轨时明说）。
  主总线被拒的理由：它是整份工程的唯一混音出口，渲染的 `renderable` 明确把它排除
  在外 ⇒ 装上去的 `TrackV3.sampler` 永远不会有消费点。
- **缺省目标轨**（一个 `--sampler-track` 都不给时）：身份序第一条**非主总线**轨
  （`device_rack_track` 口径）。这是 `#210`/`#287` 的旧行为，逐字节不变；CLI 没有
  选中态。工程里没有展示轨 ⇒ 应用期响亮拒绝。
- **为什么是独立开关**，而不是把身份塞进 `--track-sampler <id>:<path>`：路径里允许
  出现 `:`（POSIX 文件名的合法字符；Windows 盘符是第二个例子）⇒ 那种形状会把一个
  **合法**的旧调用重新解释成 `id:path`，破坏「旧用法逐字节不变」。独立开关也与既有
  的 `--midi-in-track`（同样是独立的目标选择器）同形。
- **提交与撤销**：多份乐器是**同一次提交**里的多条 `Op::SetTrackSampler` ⇒ 一次撤销
  把这一批全部撤回（⛔ 不是 N 次独立提交：那会让撤销栈只剩最后一份）。已经装有这份
  乐器 ⇒ 0 次提交（工程未改）。
- **报告行**：每份一行 `track-sampler: track=… path=… ops=…`（`ops=0` = 已经是这份
  乐器，工程未改；`ops=1` 另带 `commit_count=… undoable=…`）。1 份 ⇒ 与接线前逐字节
  相同。
- **样本字节缺失 ⇒ 响亮拒绝**（退出码 **3**）：不把一条有声的轨装成静音。路径不是
  UTF-8 / 提交被拒同样响亮拒绝。
- **与别的开关组合**：与 `--export-wav` / `--save-as` 同给 ⇒ 它们看到的是**装好之后**
  的工程；与 `--record-wav` 同给 ⇒ 录音块在**副本**上先跑一次绑定再录，录到的是
  绑定后的音色（⛔ 不是绑定前的旧音源）。

三种形状（`--help` 末段同款示例）：

```sh
yeban-app --track-sampler p.sfz
# 旧口径：装到身份序第一条非主总线轨

yeban-app --sampler-track <trackId> --track-sampler p.sfz
# 只装到这一条

yeban-app --sampler-track <idA> --track-sampler a.sfz \
          --sampler-track <idB> --track-sampler b.sfz
# 一次装两份（一次提交、一次撤销全撤）
```

## 8. 硬件 MIDI 输入（`--midi-in` 族）

一次采集会话：打开一个物理 MIDI 输入端口，采固定时长，然后落**谱面**（工程音符）或
**声音**（离线渲染 WAV）——两者可以同给，报告行分别说明各自结果。

前提是 `midi-input` 构建特性。`yeban-app` 的默认构建**已包含**它；只有自建时用
`--no-default-features` 去掉默认特性，带 `--midi-in` 才会得到结构化错误 ＋ 逐字提示
``本构建未启用 `midi-input` feature ⇒ `--midi-in` 不可用。重新构建时加上它:
`cargo build -p yeban-app --features midi-input```（退出码 **3**）。要显式确认构建含它，
可在构建命令追加 `--features midi-input`。

- `--midi-in <port>`：端口**序号**（全十进制）或端口名**子串**（大小写敏感）。子串命中
  多于一个 ⇒ 报错并列出候选（⛔ 不猜）；枚举不到 / 打不开 ⇒ 退出码 **3**（与
  `--import-midi` 同一个桶）。
- `--midi-in-seconds <n>`：采集时长，默认 **3** 秒，上限 **600** 秒（`MAX_SECONDS`）；
  非法数字 ⇒ 用法错误（退出码 2）；超上限或 ≤ 0 ⇒ 退出码 3（MidiInError::InvalidSeconds，与端口失败同一桶）。到点**必然退出**，不会挂住。
- `--midi-in-write-notes`：把采到的音符写进工程，每个音符一条 `Op::AddNote`（来源
  `OpOrigin::MidiInput`），**一次提交** ⇒ 可撤销、进提交史；同一命令里的导出与
  `--save-as` 看得到它们。
- `--midi-in-render <path>`：把**同一批事件**推进 `EngineEvent` 环，经与设备回调**同一个**
  `process_quantum` 离线渲染成 **24-bit WAV**；帧数 / 采样率 / 声道 / 种子取 `--export-wav`
  的默认（8 秒 48 kHz 立体声，与 `--export-wav` 共用同一量化实现 ⇒ 产物可比）；
  **不需要**先写工程。报告行的 `poly-notes-triggered=` 是"事件到了器件"的见证。
  ⚠ 执行顺序：**先在未写入这批音符的工程上渲染，再写谱面** —— 否则同一批音符会被
  环里的 `NoteOn` 与快照排程各触发一次（双触发）。
- `--midi-in-track <序号|名字子串>`：音符写进哪条 / 事件发往哪条音轨。规则与
  `--midi-in` 的**端口**选择同一套：全十进制 ⇒ 非主总线音轨的身份序序号（从 0 起），否则名字
  子串（大小写敏感）；命中 0 条 ⇒ 列出可用音轨；命中 >1 条 ⇒ 列出候选（⛔ 不猜）。
  **缺省按落地路径分两路，各不相同**（与 `yeban-app --help` 分写一致）：
  - 写音符（`--midi-in-write-notes`）缺省 = 第一条**带 MIDI 片段**的非主总线轨，
    写进它的第一个 MIDI 摆放；没有这样的轨 ⇒ **响亮拒绝**（⛔ 不临时建片段）；
  - 仅渲染（`--midi-in-render`）缺省 = 第一条非 master 音轨，**不要求**有 MIDI 片段。

**报告行口径**（两个**累计条数**，单位都是**条**）：

- `unsupported=`：收到的消息里**不承载**的条数（系统专用 / 可变长 / 长度不符；⛔ 不是环满）。
- `dropped-events=`：环满而**被丢弃**的事件条数（从建环累计到采集结束时那一次读）。

⇒ 采了 3 秒却少听到几条时，`dropped-events` 会**明说丢了几条**，而不是悄悄少几条。

**时间口径**：采集时间戳是**微秒**，按 `[MODEL-AST-001]` 的 960 PPQ 与**工程当前速度**
（`TempoMap`，含变速映射）换算成 tick —— ⛔ 不是写死 60 BPM（审计 #17 的旧缺陷）。

**它不是走带同步录制**：采集由开关起停（`--midi-in-seconds` 到点退出），`midi_in` 模块
里 `transport` 命中 **0** ⇒ 不读走带位置、不走预备拍、不产生音频片段。已知边界：没有
持久会话与连续泵，事件先缓存、到采集结束才处理（「采一段、处理一次」）。

## 9. 调试输出、外观与插件编辑器（`--log-file` / `--texture` / `--open-plugin-editor`）

三个开关此前在本文件与其它文档里都没有落点，定义与缺省逐项取 `yeban-app --help` 与
`crates/yeban-app/src/cli.rs` 的实现，⛔ 不抄行号。

| 开关 | 作用 | 缺省 / 域 |
| :--- | :--- | :--- |
| `--log-file <path>` | 把调试行**另写一份**到该文件（便于回传诊断）；**给出即视为开启调试输出**，与主菜单「设置 → 调试输出」的已存开关、`--debug` 任一开启即生效 | 启动时创建 / 截断该文件；打不开 ⇒ **响亮的启动错误**（退出码 **2**），⛔ 不静默继续 |
| `--texture <flat\|physical>` | 界面质感，与 `--theme` 正交 | `flat`（**默认**，现行扁平观感）；`physical` = 实体质感，**只对深色配色**（`brand` / `default`＝`yeban`）生效，其余配色自动回落 `flat`；重复给以**最后一个**为准；非法值 ⇒ 用法错误（退出码 **2**） |
| `--open-plugin-editor <path>` | 打开指定 VST3 插件（`.vst3` 路径）的原生 GUI 编辑器（**macOS 一期**）；VST3 宿主随常规构建无条件编译，**无需**任何 Cargo 特性开关 | 非 macOS 平台给此开关 ⇒ **响亮报错**（逐字：``VST3 插件 GUI 编辑器一期只实现 macOS；本平台未实现（不静默）``，退出码 **1**），⛔ 不降级成无窗口启动 |

补充边界：

- `--log-file` 只影响调试行的**去向**，不改变任何产物；重复给 ⇒ 用法错误（退出码 **2**）。
- `--texture` 的生效范围与 `--theme` 相同：只有**真的构造窗口**的路径（GUI / `--headless-idle`）；
  `--headless` 一个 Slint 对象都不构造 ⇒ 接受本开关但**不生效**（与 `--theme` 同款，不静默报成功）。
- `--open-plugin-editor` 走的是 GUI 路径，**不**打印无窗口握手行；重复给 ⇒ 用法错误（退出码 **2**）。

## 10. 乐器库探针与离线录音（`--probe-instruments` / `--record-wav` 族）

### `--probe-instruments`

**只读**诊断读数：把乐器库内 `manifest.json × 库根` 的每一条 SFZ 逐条跑**字节探针**
（与点击装乐器**同一条**判据，⛔ 不是内存正弦探测），逐条打印可装 / 缺样本（逐字原因）/
SFZ 读不出来，最后一行给 `total=… installable=… missing=…` 汇总。**不写**库根与工程，
不开窗口。⚠ 慢：真库全量一次约 10 分钟。

- **组合禁令**：不与别的参数组合——多给任何参数（或写成 `--probe-instruments=<值>`）
  都是用法错误，退出码 **2**。`--help` / `--version` 在场时按帮助 / 版本处理，不跑探针。

### `--record-wav <path>` / `--record-seconds <n>` / `--record-source <s>`

把一段声音录成 24-bit WAV 落到 `<path>`（⛔ 不是声卡采集；音源是工程离线渲染或内存
正弦）。报告行：`recorded-wav: path=… frames=… dropped=… bytes=… source=…`，另带
`secondsSource=… projectEndSeconds=…` 说明时长口径。录音失败（落盘等）退出码 **5**。

| 开关 | 作用 | 缺省 / 域 |
| :--- | :--- | :--- |
| `--record-wav <path>` | 录音落点；重复给 ⇒ 用法错误（退出码 **2**） | 必给（本族主开关） |
| `--record-seconds <n>` | 录制秒数 | 不给时取工程可闻末端；空工程（无可闻末端）取 **2.0** 秒；非数字 ⇒ 用法错误（退出码 **2**）；单独给（不带 `--record-wav`）⇒ 用法错误（退出码 **2**） |
| `--record-source <s>` | 音源 | `project`（**默认**）= 工程离线渲染的声音（与 `--export-wav` 同一条核心与同一种子，逐位一致）；`tone` = 内存正弦 440 Hz 测试音；其余值 ⇒ 用法错误（退出码 **2**） |

组合语义：

- 与 `--sfz <path>` 同给（`project` 音源）⇒ 录的就是**该 SFZ 音色**的声音；
  `tone` 音源则录内存正弦，不受 `--sfz` 影响。
- 与 `--track-sampler` 同给（`project` 音源、未给 `--sfz`）⇒ 录音在**副本**上先跑一次
  采样器绑定再录，录到的是绑定后的音色（见 §7）。
- `--record-source` / `--record-seconds` 重复给以**最后一个**为准（与 `--record-wav`
  的重复即用法错误不同）。

## 11. 组合规则速查


单独给即用法错误的修饰（`--help` 末段逐条列出）：`--slice-out` / `--slice-transform` /
`--slice-base-key` / `--slice-cuts` / `--slice-min-gap-ms` / `--slice-threshold-db`（都要跟 `--slice-audio`）、
`--sample-edit-*`（都要跟 `--edit-samples`）、`--overview-score-only`（要跟 `--export-song-overview*`）、
`--stems-track-ids`（要跟 `--export-stems`）、`--render-threads`（要跟 `--export-wav`）、
`--sampler-track`（要跟 `--track-sampler`；两个开关的条数对不上 / 同一个目标轨指定两次
= 用法错误，退出码 **2**）。
`--record-seconds`（要跟 `--record-wav`，单独给 = 用法错误，退出码 **2**）。
`--probe-instruments` 不与任何别的参数组合（组合 = 用法错误，退出码 **2**，见 §10）。
`--midi-in-seconds` / `--midi-in-write-notes` / `--midi-in-render` / `--midi-in-track`
（都要跟 `--midi-in`；逐字文案 ``必须与 `--midi-in` 一起给（⛔ 单独给会被静默忽略）``，
退出码 **2**）。

## 12. 无窗口与自动化开关（`--headless-idle` / `--idle-seconds` / `--ui-test-mode` / `--export-elements`）

这一族只服务诊断与本机自动化验收。九语用户手册**有意不逐条展开**，只在 ch10「内部与自动化开关
的登记取舍」一段里点名并指到本节——登记面就是这里，口径以 `yeban-app --help` 现读为准。

| 开关 | 作用 | 约束 |
| --- | --- | --- |
| `--headless-idle` | 无窗口模式下**真的**构造 Slint 控件树（`MinimalSoftwareWindow` + `SoftwareRenderer`，不需要显示器），逐行光栅化一帧当见证，空闲 N 秒后退出 | 与 `--headless` 同给 ⇒ 只走本形态（它更强），握手行换成 idle 形态 |
| `--idle-seconds <N>` | 空闲秒数 / UI 控制面的服务秒数（整数 `1..=N_max`） | 只对 `--headless-idle` 或 `--enable-ui-mcp-http` 有意义；单独给 = 用法错误（退出码 **2**）；重复给以**最后一个**为准 |
| `--ui-test-mode` | 把 UI 控制面从**生产模式**切成**测试模式**，从而开放 `ui:inject` 族（指针 / 键盘注入） | **必须**与 `--enable-ui-mcp-http` 同给，且**必须**置 `YEBAN_ALLOW_UI_INJECT=1`；两把锁少一把 = 用法错误（退出码 **2**），不静默降级 |
| `--export-elements <path>` | 把 UI 语义元素注册表**原子**写到文件（与 `--dump-elements` 同给 = 既打印又落盘） | 无组合限制；文件写入走同目录临时文件 → rename |

`--probe-instruments`（只读字节探针）与 `--record-wav` / `--record-seconds` / `--record-source`
（离线录音族）在 §10，不在此重复；两个族同属「有文档面、但没有 GUI 入口」的开关。

登记约定：**本文件是内部与自动化开关的唯一权威面**（不逐语复制进九语手册），
九语手册只保留上面那句取舍与指路，避免同一份口径维护十遍。

## 13. 自动化泳道：只有未落地提示，没有编辑面

CLI **没有**自动化泳道的编辑开关：不能建泳道、写点、改曲线或改读写模式，
这些只在 GUI（曲线泳道）、TUI（`:auto` 命令族，点列表只读显示曲线名、无改曲线入口）
与 MCP（`yeban_edit_automation`）三面。CLI 对自动化泳道的全部登记面是批处理报告里
的一句只读提示（`crates/yeban-app/src/cli.rs` 的 `run_batch`）：

- 工程里有读启用但实时引擎没有执行落点的泳道时，默认档打印
  `automation: N 条自动化泳道在当前监听中不生效；加 --debug 查看明细`
  （N 为未落地总数，逐条判定口径见架构文档 ARCH-AUTO-002）。
- `--debug` 档（或 `--log-file` 等调试汇点）改给完整 `automation-engine:` 明细行
  （`crates/yeban-app/src/engine_host.rs` 的 `automation_unapplied_line`），
  分发送增益 / 设备参数 / 宏三类计数并写明各自落点；默认档不给这行。
- 没有未落地泳道时两行都不出现，不打印零计数行。

提示只告知「监听里没落地、离线导出与 MCP 渲染仍求值」，不提供任何修复或编辑动作；
要改泳道请走 GUI / TUI / MCP 三面。

## 14. 自动保存：没有 CLI 开关，只有间隔环境变量

CLI **没有**自动保存的开关：不能禁用 GUI 自动保存，也没有手动触发
草稿、列恢复候选或恢复草稿的命令行入口（恢复只在 GUI 恢复面板；
TUI 有独立的 `:autosave` 会话命令，见简版手册）。CLI 面对自动保存的
全部登记是两个间隔环境变量（GUI 启动时读一次，改后须重启）：

- `YEBAN_AUTOSAVE_INTERVAL_SECS`（主名）与 `YEBAN_AUTOSAVE_INTERVAL`
  （别名）：草稿间隔秒数，缺省 60，合法域 5--3600，越界钳到端点、
  不可解析回落 60；两名同时设置且不一致时主名胜出并告警。设 `0`
  只钳到 5 秒，不能禁用自动保存。
- 系统不自动生成 `.bak` 备份；唯一自动救援副本是工程同目录的
  `<name>.yeban.autosave` 草稿（单份覆盖）。

## 15. 录音打点（Punch）：没有 CLI 写面，只有 GUI 与工程文件

CLI **没有**录音打点（Punch）的写面：不能设 Punch-in / Punch-out、不能清除、也没有任何打印或修改打点的开关。打点区间持久化在工程文件 `TransportConfig` 的 `punch_in_tick` / `punch_out_tick`，只能由 GUI 走带栏溢出菜单的三个动作（设 Punch-in、设 Punch-out、清除 Punch 打点）或手工编辑工程文件产生。

- **MCP 也无写面（负边界）**：`setTransportConfig` 只认 `kind` / `metronomeEnabled` / `countInBars` / `launchQuantization` 四个键，punch 区间只继承工程现值不可写；`yeban_record_wav` 是内存测试音，没有 loop / count-in / punch 参数。
- **TUI 只读不改**：`:record` 不执行 punch-in 门控、也没有 punch-out 自动收尾，但停录落盘经 `land_recording_at` 仍受工程既有 punch 区间约束。TUI 没有门控与自动收尾，若工程带合法 punch 区间，必须手动录到实际录音区间覆盖完整 `[IN, OUT)` 再停；停早整段以 `PunchNotCovered` 被拒绝，WAV 留在盘上但不进工程，不会只落一部分。
- **非法手改值不会静默放行**：载入/同步时只设 OUT 或 IN 不早于 OUT 的区间不投影到界面并按坏值去重报一次错误（`PUNCH_SPAN_REJECTED_NOTICE`），IN 不早于 OUT 直接拒绝起录；落盘层另以 `PunchMissingIn` / `PunchInvalidRange` 拒绝。只设 IN 是界面允许的合法半态（不告警，起点门控生效）。
- **与循环的互斥**：Punch-out 到达即结束整次录音会话（`take_ended`），OUT 落在循环内时恒为单遍，与多遍 take 互斥；CLI 也无循环区间写面。

## 节拍器与预备拍（无 CLI 写面，负边界）

CLI **没有**节拍器开关、节拍器音量或预备拍（count-in）的参数与写面：不能从命令行读取或修改 `transport.metronome_enabled` / `transport.metronome_volume` / `transport.count_in_bars`。这些字段只由 GUI 走带栏/主菜单/快捷键、命令面板 `transport-metronome`、TUI `:metronome` / `:count-in`、MCP `setTransportConfig`（`metronomeEnabled` / `countInBars`，不含音量）或手工编辑工程文件产生。`--midi-in` 批采也不走预备拍。

## PDC（无 CLI 面，负边界）

CLI 没有 PDC 查询、开关或补偿参数；PDC 登记只在 `docs/manual/05-mixer-effects.md`（帮助锚点 `mixer-pdc`）与 MCP 引擎状态读数（`pdcSource` 仅为 `hostPerformanceLedger` / `unavailable`，以及六个 `pdc*`/`lanePdc*` 累计计数）。实时 VST3 的 128 帧固定延迟追加与离线渲染不包含这 128 帧属实时/离线实现口径，不对 CLI 暴露。

## 16. 采样率转换（无 CLI 写入面，负边界）

CLI 没有工程采样率切换、实时设备率转换开关或导入重采样开关：工程率只在新建时定档（44.1/48/88.2/96/192 kHz），导出 `--wav-sample-rate` 与工程率不一致时以 `SampleRateMismatch` 响亮拒绝且不写文件。CLI 批处理没有设备实时腿，录音输入腿的设备率→工程率转换与监听探针转换只在 app 实时路径；离线素材重采样走同一 rubato 导入档（OTCP 源准备对异率单声道素材复用该档并丢弃重采样器延迟与尾部填充）。TUI 无设备率选择面，`:device on` 仅如实显示协商两侧。登记落点：`docs/manual/02-projects.md` 的「工程采样率」与帮助锚点 `audio-sample-rate-conversion`。
