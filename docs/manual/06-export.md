# 导出音频

作品写完后，从「文件」菜单导出。三种出口导出的是三种不同的东西，
不要混用。

## 导出音频（WAV / BW64 / FLAC / MP3 / OGG）

- 「文件 → 导出音频 (WAV)...」：把整首作品混成一份音频文件。对话框有五个显式格式按钮
  （WAV / BW64 / FLAC / MP3 / OGG），容器只由格式按钮决定：WAV 为无损 PCM，BW64 为
  BS.2088 容器（要求填写 ADM 数据目录，WAV 要求留空，矛盾组合会在写入任何字节前响亮拒绝），
  FLAC 为 16/24 位无损 PCM，MP3 为 MPEG-1/2 Layer III CBR 192 kbps，OGG 为 Ogg Vorbis
  quality 4.0。输出路径后缀必须与所选按钮一致（WAV 写 `.wav` / `.wave`，其余写各自的
  `.bw64` / `.flac` / `.mp3` / `.ogg`，大小写不敏感），不一致时在写入任何字节前响亮拒绝，
  程序不替你改名，也不把一种容器字节写进另一种后缀；只改后缀不会切换格式，要导出哪种
  格式就点对应按钮并让后缀与之相符。`.rf64` 没有对应按钮，写该后缀会被响亮拒绝（普通
  WAV 超过 4 GiB 时自动升级 RF64 头）。通过 Ctrl+O 浏览打开的是原生保存框，
  建议名取当前路径框里的值（空着时为 `ui-export.wav`）；挑中的名字没有后缀时，
  按所选格式补上规范后缀。
- 对话框里可以设：输出路径（Ctrl+O 浏览）、格式（WAV / BW64 / FLAC / MP3 / OGG 五个按钮）、位深、导出声道（立体声 2ch / 单声道 1ch）、导出时长（秒）、主总线限制器开关、导出范围（全曲 / 当前循环区间 / 当前选中片段）、导出前峰值预检（导出前测量本次范围真峰值，超过 -0.1 dBTP 时自动启用限制器）、打开输出目录（仅最近一次成功导出后可用），以及 ADM 数据目录；目标文件已存在时弹覆盖确认，确认后覆盖导出、取消则不写盘。采样率填 `auto`（跟随工程采样率）或固定档（44100/48000/88200/96000/192000 Hz）；固定档必须与工程采样率一致，选了不同的采样率会以 `SampleRateMismatch` 响亮拒绝且不写文件，绝不静默重采样。
- 默认值：采样率选择器默认 `auto`（跟随工程采样率，工程缺省 48 kHz），也可在同一选择器选 44100/48000/88200/96000/192000 Hz 固定档，非工程采样率以 `SampleRateMismatch` 拒绝；位深跟随工程（`auto` 态打开对话框时按工程位深重播，读不到工程时保持 `24`）；
  时长在打开弹窗时按工程可闻末端预填，空工程回退 8 秒；非空工程手动清空时长后按可闻末端回退。
- 路径第一次打开时预填**绝对路径**：已保存工程优先工程目录下按工程标题派生的文件名（标题为空或清洗后仍为通用名时回落 `ui-export.wav`）；未保存工程同样按工程标题派生文件名（标题为空或清洗后为通用名时回落 `ui-export.wav`），落点为文档目录 `Yeban/`。
  旧版遗留的裸 `ui-export.wav` 会被替换成绝对路径，绝不再落进程当前目录；
  之后重开保留你改过的值，用户自己填过的时长也按原字符保留。
- 导出范围选循环 / 选中片段 / 自定义起止 / 章节区段时为**区间样本精确导出**：
  区间末端不施加截断防咔嗒的 5 ms 尾帧淡出，产物与全程渲染同区间切片逐样本一致，
  可直接用作循环素材或精确切片；对话框范围读数与结果行会明示「区间样本精确导出
  （无尾部淡出）」。全曲导出若手动把时长截短到工程可闻末端之前，仍保留 5 ms
  尾帧淡出防咔嗒。
- 声道选择为「立体声 (2ch)」或「单声道 (1ch)」，点击切换；它落到与 CLI/MCP 同一个
  `channels` 字段，文件头声道数与所选一致。MONO 监听只影响监听通路，不改变导出声道。
- WAV / BW64 的 16 / 24-bit 导出走平直 TPDF 抖动，不噪声整形，`32f` 浮点原样透传；
  FLAC 只写 16 / 24-bit，16 位加一阶感知噪声整形、24 位平直 TPDF，选 `32f` 配 FLAC 会被
  响亮拒绝、不写文件，绝不静默降位深；噪声整形只在 16 位生效（FLAC 16 位与母带 16 位量化路径），
  GUI/CLI 的 WAV/BW64 两档都平直。位深 / 抖动选项适用于 WAV / BW64 / FLAC 三种无损容器，没有抖动开关。
- MP3 / OGG 是有损编码：不量化、不抖动；界面位深选择（16/24/32f）对它们没有位深语义，会被静默忽略
  且不报错，回执 `bitDepth` 报编码器输入精度 32、`headerBytes` 为 0。
  MP3 只接受九种 MPEG 采样率（8/11.025/12/16/22.05/24/32/44.1/48 kHz），88.2/96/192 kHz 会响亮拒绝且不重采样。
- TUI 导出格式负边界：终端界面只有 `:export wav <path>`（仅写 WAV，无容器、位深或采样率选择）；
  五容器格式面只在 GUI、CLI 与 MCP 提供。
- MCP 的 `yeban_render_master` `format` 白名单为 `wav` / `rf64` / `bw64` / `mp3` / `ogg` / `flac` 六种。
- 元数据不嵌入：GUI 与命令行导出不写标题/艺人等标签、不嵌入封面（MP3 无 ID3、OGG 评论为空、FLAC 无 Vorbis comment 与 PICTURE、WAV 无 LIST/INFO；MP3 文件头的 gapless Info 头帧只是编码参数）。唯一例外是 MCP Pcm24 母带在 wav/rf64/bw64 容器写 BEXT 块（Description 恒空、标题不入 BEXT）。字段去向与 BEXT 字段表的源声明见九语用户手册导出章「标签与封面：不嵌入」与「元数据、BEXT 与默认文件名」两节，本简版不重复登记。
- 导出保留主总线增益（含主总线自动化），但旁通主总线静音：主控条 M 只静音
  监听，不会让导出文件变静音。
- 限制器默认关；打开后只在主总线推子/自动化之后、量化之前工作，
  自带 33 帧前瞻并做等量补偿，所以导出长度不变。
- 限制器打开后，渲染会在总线上做峰值限制，防止削波；
  导出回执会报出帧数、真峰值与限制器的工作量——但只限 GUI 回执：
  GUI 结构化回执另有 `true_peak_dbtp`、`limiter_reductions`、`headroom_db`、
  `integrated_lufs`、`loudness_range_lu` 与音频片段渲染/跳过计数；
  CLI 的 `exported-wav:` 主行末尾带 `true_peak_dbtp`、`integrated_lufs`、`lra_lu`
  三项实测读数（测不出时写 `none`，不造零），但不含限制器读数。给了响度目标时
  CLI 另打一行 `loudness:`（含目标、达成值与 `truePeak=`）；削波时另打一行削波提示
  （含 `clippedSamples` / `suggestedTrimDb`）；`--debug` 时另打一行导出明细
  （含限制器压过的样本数等读数）。
- 导出响度归一化只有 CLI 与 MCP 两面，GUI 导出对话框没有响度目标/真峰值上限/
  母带削波控件（对话框只有上文的限制器与峰值预检），分轨也没有响度目标。
  CLI 给 `--export-wav` 配三个开关（响度开关无 `--export-wav` 是用法错误）：
  `--loudness-target <lufs>` 响度归一化目标，取值 -70..0，渲染后施加增益达到
  目标，不给就不归一化；`--true-peak-ceiling <dbtp>` 真峰值上限，必须 ≤0、
  无下界；`--mastering-clipper <spec>` 母带削波段，逗号分隔子键
  `driveDb`（0..24）、`ceilingDb`（-6..0）、`kneeDb`（0..6）、`mix`（0..1）、
  `oversample`（1/2/4/8），缺省子键取默认值（drive 6、ceiling -1、knee 3、
  mix 1、x4），且必须与 `--loudness-target` 同给（削波段排在响度增益之前；
  `mix` 低于 1 时干声绕过削波器，目标可能物理上到不了）。判定口径：0.5 LU
  容差只在增益由响度目标定下（`GainBound::LoudnessTarget`）时判，偏离超过
  容差响亮失败且不写文件；真峰值上限赢时减小增益、差多少都不判失败，回执
  如实报差距；只给上限不给目标时只做上限（超了衰减），不抬响度。MCP
  `yeban_render_master` 同口径另有 `normalize`（布尔，缺省 `false`）：为
  `true` 时先按样本峰值缩放至满量程，再测真峰值，超过 0.0 dBTP 时追加 trim
  压回该天花板（另留 0.01 dB 余量吸收舍入）；全零信号不改动；与
  `targetLufs` 同给时先归一化、后响度增益。真峰值天花板分路径：`normalize`
  路径 0.0 dBTP，`targetLufs`/`masteringClipper` 路径固定 -1.0 dBTP 且 MCP
  无单独上限参数（只有 CLI `--true-peak-ceiling` 可单独设）；MCP
  `masteringClipper` 单独给报 `INVALID_PARAMETER_RANGE`。母带硬拒四条件，
  命中即报错且不写文件：非立体声（不降混）、采样率无 K 计权系数、静音测不出
  响度、归一化后出现非有限样本。`reachableIntegratedLufs`（当前参数可达的
  响度上限）只在 MCP 响应里，CLI 回执没有这个字段。
- 回执字段（GUI 与 CLI 口径不同）：
  - GUI：`outcome`、`path`、`frames`、`sample_rate`、`channels`、`bits`、
    `bytes`、`source`、`digest`、`container`、`adm_chunks`、`adm_note`、
    `overwritten`、`audio_clips_rendered`、`audio_clips_skipped`、`limiter`、
    `limiter_reductions`、`true_peak_dbtp`、`headroom_db`、`integrated_lufs`、
    `loudness_range_lu`、`preflight_peak_dbfs`、`auto_limiter_on`；其中
    `preflight_peak_dbfs` 字段名虽带 dbfs，值是预检测到的真峰值（dBTP 口径，
    与自动启用限制器的 -0.1 dBTP 门槛同源），`auto_limiter_on` 报本次是否因预检
    自动打开了限制器；只有非全曲导出才追加 `range`、`range_start_seconds`、
    `range_seconds`（全曲回执不带这三项）。
  - CLI `exported-wav:`：`path`、`bytes`、`frames`、`sample_rate`、`channels`、
    `bits`、`digest`、`source`、`secondsSource`、`projectEndSeconds`、
    `overwritten`、`from`、`true_peak_dbtp`、`integrated_lufs`、`lra_lu`；
    按需追加 `sfz(...)`、fallback 与 silent 段，写盘持久化存疑时末尾再加一句
    durability 提示。主行不含限制器读数。
- ADM 数据目录：必须与格式选择器配对——选 BW64 必须填目录，选 WAV 必须留空；配错会在导出前响亮拒绝，不静默推断、不落半成品文件。填了目录时读该目录下已有的 `axml` / `bxml` / `sxml` / `chna`（文件名即块名；缺失的跳过，空文件会响亮拒绝）。

## 导出分轨（Stems）

- 「文件 → 导出分轨 (Stems)...」：每条能出信号的轨导一份 WAV，交给别的软件混音、
  或送去母带处理时用这个。**总线/分组（AuxReturn）轨缺省不导**：GUI 与 CLI 没有
  包含总线的开关，AuxReturn 轨不占序号、不出文件，在跳过清单里以 `auxReturnBus`
  点名；只有 MCP 传 `includeBuses: true` 时才把 AuxReturn 也当成一等分轨导出，
  内容是该轨在主总线上实际贡献的信号（入边求和经它自己的通路），不是未经处理的输入。
  跳过范围（主总线、空轨、非源节点、缺省的 AuxReturn）见下一条的回执口径。
- 产物是 32-bit Float、工程采样率的 WAV；文件名 `{序号}.{清洗后的轨名}.wav`，
  序号宽度为 max(4, 总轨数串长)（总轨数 10000 时 5 位），汉字保留，路径分隔符等
  非法字符换成 `_`；文件名总长封顶 255 字节（预算先扣序号宽度、两个点与扩展名，
  余量给轨名），清洗后为空回退 `track`。没有命名模板：命名规则固定、不可配置，
  没有 `{title}`、`{date}` 这类模板变量，批量交付需别的口径时导出后自行改名。
- GUI 默认落点按平台决定：Windows 上落在
  `%USERPROFILE%\Documents\Yeban\stems`（取不到 `USERPROFILE` 时退回临时目录）；
  macOS / Linux 一律落在系统临时目录的 `yeban-stems`（与是否设置
  `USERPROFILE` 无关）；目录不存在会创建。
- 分轨导出进度按真实渲染次数计：先做 1 次全工程基准渲染，再逐轨渲染，
  整批百分比的分母是「分轨数 + 1」；准备阶段状态行会点名基准渲染，进度行
  同时显示已用时间与粗估剩余时间（ETA），全部落盘前百分比封顶 99%。
- 主总线、空轨和无通路轨不出分轨文件。GUI 的结构化回执只报计数（`skipped=N`，有主总线
  跳过时再带 `skipped_master=N`），**不逐轨点名**；逐轨点名只在 CLI 回执（每条跳过轨
  一行 `stem-skipped:`）与 MCP 响应（`skippedTracks`：`masterBusTrack` / `emptyTrack` /
  `notASourceNode`）里，`stems-manifest.json` 记同一批轨的 `trackId` / 轨名 / 跳过原因；
  成功时还会在输出目录写 `stems-manifest.json`，记录每条分轨的
  `trackId`、轨名、文件名、`sha256` 与字节数。
- 目标文件已存在时整批在渲染前拒绝，不覆盖、不跳过、不改名。
- 导出在后台线程进行，完成后常驻回执写一条结构化行
  `module:action=export-stems:outcome=ok:dir=…:stems=…:skipped=…:bytes=…:renders=…:manifest=…:audio_clips_rendered=…:audio_clips_skipped=…:stem_index_rule=…`，
  并配一句人话提示「分轨导出完成 · N 条（跳过 M 条） → 目录 · 清单 stems-manifest.json 路径」；CLI 那一行 `exported-stems:`
  汇总只在 `--export-stems` 里出。

## 导出 MIDI 文件

- 「文件 → 导出 MIDI 文件...」：把工程的音符导成标准 MIDI 文件（SMF），
  给其他 DAW 或乐谱软件继续编辑。
- 这个入口先弹原生文件保存框（建议名为工程标题，可改名、可换目录；取消不写盘），也没有采样率、位深、时长这类选项；选定后按 SMF 写出。保存框里填的文件名没有扩展名时补 `.mid`。
- 落点由保存框里的用户选择决定；无头/装配期已定路径（`NoPicker`）时才回落到固定优先级：`YEBAN_UI_EXPORT_MIDI_PATH` > 工程目录下的 `ui-export.mid` >
  未保存工程写到 `Yeban` 文档目录下的 `ui-export.mid`。
- 完成后回执按出口分三路，字段各不相同；没有打开工程时如实报错，不生成文件。
  GUI 回执报 `outcome`、`path`、`bytes`、`ppq`、`format`、`tracks`、`notes`、
  `tempos`、`controlChanges`、`controlChangesByController`、
  `controlChangesSkipped`、`controlChangesSkippedByReason`、`overwritten`；
  有持久化警告时另报 `durability_warning`，有通道冲突时另报
  `cc_channel_conflicts`。CLI 回执是 `exported-midi:` 一行，报 `path`、
  `bytes`、`ppq`、`format`、`tracks`、`notes`、`tempos`、`channelsReused`、
  `maxTracksPerChannel`、`temp`、`overwritten`、`controlChanges`、
  `controlChangesByController`、`controlChangesSkipped`、
  `controlChangesSkippedByReason`、`ccChannelConflicts`、`from`；有持久化
  警告时另起一行 `committed=true durability=warning …`。MCP 回执是 JSON，
  报 `format`、`formatNumber`、`ppq`、`tracks`、`notes`、`tempos`、`lyrics`、
  `controlChanges`、`controlChangesByController`、`controlChangesSkipped`、
  `controlChangesSkippedByReason`、`bytes`、`encoding`、`content`（base64
  内联字节）、`sha256`、`source`、`encoder`、`readOnly`、`unsupported`、
  `unsupportedCounts`；落盘时另附 `path`，`inline` / `landed` / `readOnly`
  为 `false` / `true` / `false`，有鼓轨强制换道时另报 `drumChannelOverrides`
  与 `drumChannelWarning`。歌词条数（`lyrics`）与文件 SHA-256 只在 MCP
  回执里，GUI 与 CLI 回执不报这两项。`tempos` 是 conductor 轨上合并后的事件条数：
  tick 0 基准、`tempo_map` 的变速点和 `time_signature_map` 的拍号点同一 tick 合并；
  因此“只有拍号变化、速度不变”的工程也会让 `tempos > 1`，它不只计变速。
- MIDI 带音符、力度、速度、拍号、调号，另带可导出的 CC 与弯音、歌词、标题
  与版权；不带音频、插件、设备状态。音符的 `phonemes`（SVS 对齐数据）、
  `probability` / `ratchet`（触发概率与连击）、`loop_config`（循环重复）
  与内部 `id`（只用于错误上报）不导出、不写进 SMF。

- 本应用不打印、不导出 PDF，也没有系统打印对话框、不读取系统默认打印机与纸张设置；需要纸面/PDF 谱面请用 MusicXML 导出到外部制谱软件排版打印。

## MusicXML 导入与导出（谱面交换）

- 本应用没有内建五线谱视图；谱面只经 MusicXML 与外部制谱软件交换。
- 导入入口有三面：「文件 → 导入 MusicXML 文件...」菜单（须先在编曲区选中
  一个 MIDI 片段，音符并入该片段；没有选中时直接报错，不自动新建片段或
  音轨）、CLI `--import-musicxml <文件>`、MCP `yeban_import_musicxml`。
  谱面各声部的音符合并进单一目标片段，不按声部拆轨；谱号与调号被忽略，
  只计入跳过计数。
- 导出没有界面入口（有意：导出定为 CLI/离线语义，文件菜单里找不到导出
  MusicXML 属正常）：CLI `--export-musicxml <path>` 或 MCP
  `yeban_export_musicxml` 把当前工程写成 `.musicxml` 文本；MCP 不给
  `path` 时内联回传 XML 文本，给了就原子落盘。目标已存在时拒绝覆盖。
- `.mxl`（压缩 MusicXML）只进不出：导入按扩展名选路解析 zip 容器，导出
  恒写纯 XML 文本、只接受 `.musicxml` 后缀，其余后缀在写盘前响亮拒绝。

## Logic / ALS 交换（实验特性）与编组损失

- Logic 工程（`.logicx`）与 Ableton Live Set（`.als`）都是实验特性导出，前缀 CLI 开关 `--export-logic <dir>` / `--export-als <path>`，GUI 入口只在编译特性开启时出现；两者都把逐条映射损失打到 stdout，不要只看“导出完成”。
- **文件夹编组损失**：导出 Logic 与 ALS 时，轨道的 `folder_id` 折叠归属逐轨写入未映射损失表（界面折叠语义在对方格式无对应物）；`folder_collapsed` 折叠态不单独点名，随归属未导出一起视为丢失。对方 DAW 不会自动重建夜半的文件夹树。
- **导入边界**：ALS 只有导出、没有导入（`.als` 拿不回来）；Logic 导入只有实验 CLI `--import-logic <bundle> --save-as <out.yeban>`，没有 GUI 菜单与 MCP 工具，且导入不创建任何文件夹/编组，`folder_id` 与 `folder_collapsed` 均不还原（需要编组请在夜半里重建）。
- Logic 导出还有三项写死的时间码字段（帧率索引 1、非时间码基、无视频文件引用）；ALS 段落只有 Locator 起点，段落色、终点与播放标记逐条计损。详见九语用户手册 ch08。

## 诊断报告包（不是导出作品）

- 「诊断」菜单里有两条导出诊断包的入口：「导出工程诊断报告包（不含工程，默认）」与「导出工程诊断报告包（含工程文档 JSON）」，导出的是给排障用的诊断包，
  不是音频；作品有问题要找人看时附上它。
- 包写到系统临时目录（`std::env::temp_dir()`，Linux 通常是 `/tmp`，
  Windows 通常是 `%TEMP%`）；文件名
  `yeban-diagnostics-<unix 时间戳>-<sha256 前 7 位>.zip`。
- GUI 的 Toast **不再只说「已成功导出」**：它显示导出器的完整回执句子
  「诊断包已写出：<完整路径>（<字节数> 字节；包含工程文档 JSON / 不含工程文件（默认隐私口径））」，
  即路径、字节数与是否含工程 JSON 三样都在弹窗里（回执句子由
  `crates/yeban-app/src/undo.rs:974-984` 构造并 `eprintln!`，经
  `crates/yeban-app/src/host/roll_editing.rs:7-9` 的 `show_diagnostics_export_receipt`
  用 `report_notice` 原样显示到 Toast）；失败时改为
  「诊断包导出失败：<原因>」（`crates/yeban-app/src/undo.rs:994-995`），
  并同样进 Toast 与 stderr。
  记不住路径也没关系，仍可去临时目录取最新的 `yeban-diagnostics-*.zip`。
- GUI 默认包内是 `env.txt`、`git.txt`、`config.json`、`logs/`、`crashes/` 和 `MANIFEST.txt`，
  不含作品音频；只有工程内容默认不含，需要时用含工程文档的导出入口，包内为 `project/project.json`。
  某来源不可用时包内会写明 `unavailable`，不静默留空。
