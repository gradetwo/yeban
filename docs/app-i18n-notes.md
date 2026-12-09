# 夜半桌面 UI 九语 i18n 设计与实施记录（line/ui-i18n）

负责人定案（Wang 2026-11-17）：夜半开分支完成九语 i18n。语言 = zh-CN（默认）
＋ en-US、fr-FR、es-ES、pt-BR、ja-JP、ko-KR、ru-RU、de-DE；运行时可切换、
不重启生效；选择持久化、启动按优先级自动选语言。产品口径对齐偃师 web 端
i18n：单一词表按中文原文精确匹配、默认中文、其余八语显式切换、入口在系统主菜单「设置 → 语言」、
日志与诊断不翻译、覆盖判据守漏词条。

## 1. 普查（基线 c6729977d，词法级提取，已剔注释）

### 1.1 .slint 侧（crates/yeban-app/ui/**/*.slint，26 个文件）

硬编码中文字符串字面量：**719 处出现 / 585 条唯一**。tokens.slint 为 0（纯样式令牌）。

| 文件 | 出现 | 唯一 | 文件 | 出现 | 唯一 |
|---|---:|---:|---|---:|---:|
| ui/app.slint | 80 | 80 | ui/dialogs/musical_pr_drawer.slint | 14 | 14 |
| ui/arrangement.slint | 76 | 57 | ui/dialogs/undo_tree_modal.slint | 25 | 23 |
| ui/clip_matrix.slint | 15 | 9 | ui/left_panel.slint | 47 | 46 |
| ui/console/asset_pool_panel.slint | 10 | 6 | ui/lower_dock.slint | 58 | 56 |
| ui/console/console_tabs.slint | 7 | 7 | ui/modals.slint | 22 | 22 |
| ui/console/device_rack.slint | 85 | 65 | ui/module_actions.slint | 16 | 16 |
| ui/console/mixer_console.slint | 36 | 28 | ui/sidebar.slint（已不在活树，见下注） | 13 | 10 |
| ui/console/piano_roll.slint | 25 | 22 | ui/status_bar.slint | 10 | 9 |
| ui/control_room.slint | 9 | 9 | ui/transport.slint | 18 | 18 |
| ui/dialogs/export_wav_dialog.slint | 20 | 17 | ui/transport_bar.slint | 33 | 30 |
| ui/dialogs/humanize_dialog.slint | 23 | 18 | ui/workspace/arrangement_view.slint | 25 | 22 |
| ui/dialogs/macro_panel.slint | 7 | 6 | ui/workspace/session_view.slint | 15 | 11 |
|  |  |  | ui/workspace/song_overview_panel.slint | 30 | 28 |

> ⚠ 死文件提示（T-FIX-230，2026-12-06 复核订正）：上表中的 `ui/module_actions.slint`（16）、`ui/sidebar.slint`（13）、
> `ui/transport.slint`（18）、`ui/workspace/arrangement_view.slint`（25）**均已不在活树中**（从未被 `app.slint` import），
> 这些 `@tr` 串不进入任何活界面。清单与替换表见 `docs/DEAD-SLINT-FILES.md`（死文件 4 个，与该清单一致）。
> 注意：`ui/workspace/song_overview_panel.slint`（30）**不是**死文件——`app.slint:17` 已 import 并在 `:3944` 实例化
> `SongOverviewPanel`，属活树。其余未 import 文件的 `@tr` msgid 仍在八份 `.po` 内，bundled 词表按 `.po` 全量编译，
> 故死文件 `@tr` 串仍在运行时语言包里（只是永不渲染），不得再断言死文件 @tr 不进运行时语言包。`ui/sidebar.slint` 已删除（T-FIX-218）。

形态分类（按唯一串计）：

- 纯标签/提示串（直接 `@tr()` 包裹即可）：约 500 条；
- 拼接片段：82 条带首尾空格的片段（如 `"声像: "`、`" (左右拖拽调节，双击归中)"`），
  改造时合并为带 `{}` 占位符的整句 `@tr("声像: {} (…)", value)`，译文按整句写；
- Slint 插值串：3 条（`"更换轨道 #\{…} 音色 / 插入"` 类），改 `@tr("… #{} …", id)`；
- 复数形（`|` 分隔）：0 条，本期不需要 plural 词条；
- 与逻辑耦合的展示串：属性值保持中文原文作规范值，只在显示点做 `@tr` 映射，逻辑比较不动（详见 §5）。
  【历史注（2026-12-07，T-FIX-2012549）】旧例「走带栏调式名 `"C Minor (自然小调)"` 被 `==` 比较并参与循环切换」
  已成历史：活尖端（7068f180）已无该三连候选硬编码，界面不再由 `"C Minor → D Dorian → F Major"` 写死循环
  （`startup_chooser.rs:2262`）；调号显示现为九语闭集投影 `key_signature_label(key, lang)`
  （`startup_chooser.rs:2281`，根音查表 + 大/小调词逐语），循环改走 `next_key_choice` 步进表。

### 1.2 Rust 侧（crates/yeban-app/src/**/*.rs）

中文字符串字面量共 4481 处 / 3613 条唯一，绝大多数是 CLI 输出、MCP 工具说明与结果、
错误与诊断文本、测试数据——按口径**全部排除**（日志与诊断不翻译）。
直接面向 UI 的部分只有经属性喂给界面的动态状态串（host.rs 的 toast/状态提示类），
其内容多为带数值的诊断与结果汇报，同属诊断类，本期排除并在此明写；
（例外：状态栏选区 / 音频配置两格是**常驻显示**而非瞬时提示，收尾复核时
改判须译，见 §9 补记。）
界面静态文案主要住在 .slint 侧，本期范围即 §1.1 的 585 条；例外是宿主闭集显示标签（§9 与 §13–§20 的十二处），其文案由 Rust 侧按当前语言渲染，不走 `.slint`。

## 2. 机制选型

### 候选 A：Slint 内置 `@tr()` ＋ bundled translation（选定）

- build.rs：`CompilerConfiguration::with_bundled_translations("translations")`
  ＋ `with_default_translation_context(DefaultTranslationContext::None)`（关掉默认的
  组件名上下文 ⇒ 词表按中文原文单一键，与偃师口径一致）；
- 词表文件：`crates/yeban-app/translations/<locale>/LC_MESSAGES/yeban-app.po`
  （域名 = CARGO_PKG_NAME = `yeban-app`，编译期由 rspolib 解析、逐串编进二进制），
  九语共八份目标词表（zh-CN 是源语言，无词表目录）；
- 运行时：`slint::select_bundled_translation("en-US")` 切英文，
  `select_bundled_translation("")` 回源语言（中文）；缺词条时自动回退原文，不会显示空白。

**实测证据（2026-11-17，本机最小探针，Slint 1.18.1 与主仓同版本同配置）**：
独立探针窗（软件渲染）里同一组件实例先渲染中文帧 → 调
`select_bundled_translation("en-US")` 后回读绑定属性：`播放 → Play`、
tooltip 串同步变英文；像素差 zh→en = 2764 px；切回 `""` 后属性回 `播放`，
且往返后的中文帧与初始帧**逐像素一致**。即：已渲染界面即时全量生效，不需重建组件。
源码侧佐证：`i-slint-core-1.18.1/translations.rs` 的 `select_bundled_translation`
写 `translations_dirty` 索引属性，`translate_from_bundle` 在绑定求值时读该属性 ⇒
依赖登记成立，切换即标脏全部 `@tr` 绑定。

代价/注意：

- 构建期多一步 .po 解析（毫秒级）；二进制体积增加约等于译文总量（数十 KB）；
- `set_bundled_languages` 会在首个组件创建时按**系统 locale 自动选语言**——
  本应用默认必须是中文，所以宿主在建窗后必须显式应用一次语言选择（见 §3），
  把自动选择覆盖掉；不显式调用时英文系统上会首帧英文，与定案不符；
- 选中 en-US 时小数分隔符随 locale 变（`.`），与源语言同为 `.`，无影响；
- `@tr` 只接受字面量 msgid：动态拼装的串要在字面量产生点翻译（§1.1 的分类处理）。

### 候选 B：自建全局词表单例（仿偃师按中文原文键）＋绑定函数（未选）

- 形态：全局单例 `I18n { lang }` ＋ Rust 回调 `tr(原文, lang)` 查表，或生成的纯 Slint
  字典函数。切换靠绑定显式读 `lang` 属性触发重求值。
- 不选的原因：① 每处调用都要把 `lang` 喂进表达式才有依赖登记，漏一处即静默不刷新，
  而 A 的依赖登记由编译器统一生成、无漏点；② 词表完整性、缺词回退、格式化占位
  都要自研一遍，A 是现成且已在本仓 Slint 版本里验证过的同一套；③ 守卫判据两者
  都要扫源码，成本相同。B 的唯一优势是不动 build.rs，影响面小于 A 的收益。

### 第三语言成本（A）

新增 `translations/<lang>/LC_MESSAGES/yeban-app.po` 一份文件＋切换入口加一个取值，
零代码结构改动。词条以中文原文为键，天然与偃师词表口径互通。
2026-11-17 已按此成本一次扩七语（见 §10），无结构改动。

### 与 UiText/Tokens 体系的冲突面

`@tr()` 返回 `string`，与现有 `text:`/`title:` 等属性类型完全兼容，UiText 只是样式
组件、不经手文案，零冲突。Tokens 全局不新增语言状态（语言状态归宿主 Rust 持有，
经 MainWindow 属性下发给走带栏开关），tokens.slint 一行不改——theme_selection 判据
⑤ 对 tokens.slint 的字面量钉不受影响。

## 3. 切换入口与持久化

> 【历史说明（2026-12-06 复核）】以下双入口描述为 2026-11-17 日间定案，当晚 Wang
> 口径变更已撤销走带栏入口；**当前入口只剩系统主菜单「设置 → 语言」一处**
> （见本节末追加段，锚点 `transport_bar.slint:3250-3253` 与 `app.slint`「设置」菜单）。
> 以下「入口有两处」「双入口」等现在时表述均为该日间定案的历史记录。

- 入口曾有两处（2026-11-17 日间定案），同调一个 `MainWindow.select-language(string)` 回调（入参为
  语言规范名，宿主接管：`host::apply_language_and_save` 应用＋写回设置）：
  ① 走带栏右岛 Group L：按钮显示当前语言**自称名**
  （`MainWindow.language-name`，宿主持有），点击弹出九语菜单
  （`PopupWindow`，9 项 × 32px，当前项名前打勾；先例见
  `ui/console/piano_roll.slint` 的右键菜单）；② 主菜单新增「设置」菜单，
  内列九语自称名（当前项标题前缀 `✓`；不用 `MenuItem.checked`——它在
  激活时自翻，与 `language-code` 绑定冲突，故拼标题前缀）。
  选走带栏＋主菜单双入口的理由：走带栏是找语言开关的心智位置（与质感
  开关同区），主菜单是 Wang 05:57 令明确要求的"菜单里能改"；两处都只
  发同一个回调，不各立接线。
  **2026-11-17 晚追加（Wang 口径变更）**：语言与质感两个切换入口统一进
  系统主菜单、不要走带栏按钮/chip——走带栏 Group L 语言 chip 与质感
  开关已同批撤销，「设置」菜单改为「语言」/「质感」两个子菜单（质感
  经新增 `MainWindow.select-texture` 回调 → `host::apply_texture`，
  会话内生效、不写设置文件，与质感既有口径一致）。本节上文的双入口
  描述自此失效，入口只剩主菜单一处；回调与持久化语义不变。
- 宿主侧语言状态：`MainWindow.language-code`（规范名）与 `language-name`
  （自称名）两个属性，`host::apply_language` 是唯一写入口；闭集显示标签
  （总览曲风档名、状态栏选区/音频配置两格）按 `host::current_language()`
  取词，切换时重标（见 §9）。
- CLI `--lang <语言>`（照 `--theme` 的解析与拒绝形态）：九语规范名与
  语言段简写（`fr`/`es`/`pt`/`ja`/`ko`/`ru`/`de`/`en`/`zh`）都接受；
  未知取值报 `UnknownLanguage`，绝不静默回退。
- 持久化（2026-11-17 05:57 Wang 令新增；此前"仓内无设置持久化路径"，
  本线新建）：设置文件 `yeban/settings.json`，放平台配置目录
  （Linux `$XDG_CONFIG_HOME/yeban/`，未设则 `$HOME/.config/yeban/`；
  macOS `$HOME/Library/Application Support/yeban/`；
  Windows `%APPDATA%/yeban/`；仓内此前无设置路径先例，全仓 grep
  `config_dir` / `settings.json` 零命中，故新建；目录名全平台统一小写
  `yeban`）。格式 `{"version": 1, "language": "fr-FR"}`，`version` 是给
  后续线的演进位；读不到 / 读坏 / 取值不在九语里 ⇒ 当作没有已存选择，
  不报错。实现见 `crates/yeban-app/src/settings.rs`（`serde_json::Value`
  手工读写，不引新依赖；写临时文件再 rename；`YEBAN_SETTINGS_PATH`
  环境变量可覆盖路径，仅供单测与取证工具隔离用，生产不设）。
- 启动优先级（定案，纯函数 `settings::resolve_startup_language`，单测钉死）：
  `--lang` 参数（显式给过才算，`Options.lang_given` 标记；临时覆盖、**不写回**）
  ＞ 已存选择 ＞ 系统 locale 自动检测 ＞ zh-CN。系统检测在 Windows
  走当前用户的首选 UI 语言（`GetUserPreferredUILanguages`，与 Slint 的
  `sys-locale` 自动选择同源；该 API 不可用时退
  `GetUserDefaultLocaleName`），其它平台/Windows API 失败时读进程环境
  `LC_ALL` ＞ `LC_MESSAGES` ＞ `LANG`（POSIX 优先级），映射到九语
  （`pt-PT` 落到 pt-BR——本线只有巴西葡语一支；`zh-TW` 落到 zh-CN——
  只有简体中文一支；认不出 / `C` / 空 ⇒ zh-CN）。检测复述 Slint 首帧
  自动选择（`set_bundled_languages` 按系统 locale 选词表），不是第二套
  检测。自动检测赢下启动（没有 `--lang` 且没有已存选择）时，启动路径
  把结果写一次 `language` 到设置文件；`--lang` 与已有选择不会被检测
  覆盖。T-FIX-813 已关闭此前的 Windows 落回 zh-CN 缺口。

## 4. 范围与排除项

范围：全部 .slint 静态界面文案——标签、按钮、tooltip、面板标题、菜单、对话框、
状态栏静态文案（§1.1 的 585 条唯一串）。

排除（判据里以白名单＋理由登记）：

- 用户内容：轨道名、片段名、工程数据（本来就不是字面量）；
- 日志与诊断输出（Rust 侧全部，见 §1.2）；
- 专有名词与品牌名（如「夜半」产品名本体、Persona 名）；
- 纯符号与快捷键标注（`[F4]`、`Ctrl+K` 等 ASCII 内容本来就不含中文；
  混合串里的快捷键部分在译文中原样保留）；
- 语言开关自身的「中文」字样（语言自称名，不翻译）；
- 与逻辑耦合串的**属性值**本身（只译显示点，见 §1.1）。

## 5. 覆盖判据

新增 `crates/yeban-app/tests/i18n_coverage.rs`（仿 theme_selection.rs 的源码文本判据形态）：

1. 扫 `ui/**/*.slint`（词法级，剔注释）：任何含中文的字符串字面量若不是 `@tr(...)`
   的直接实参（或在白名单内），判红并列出文件:行与原文；
2. 词表完整性：源码中 `@tr` 与 Rust 侧 `tr!` / `trf!` / `etr!` 的全部 msgid
   集合必须与**八个目标语言**词表的 msgid 集合逐一**相等**（漏译、孤儿词条、
   空译都红；Rust 侧两条兜底常量 `i18n::MODULE_ERROR_FALLBACK_MSGID` /
   `MODULE_ERROR_NEXT_FALLBACK_MSGID` 按值登记，见 `i18n_coverage.rs`）；
   另逐语做删词条变异：每语删 `选区 无` 一条，判据必须当场点名该条
   （变异可抽样，全量对账在判据本体）；
3. 变异验证：随手加一条假硬编码中文串 ⇒ ① 红；删掉 ⇒ 绿（实施时实测并记回执）。

宿主闭集显示标签（十二处：本节原列四处——总览曲风档名、状态栏选区/音频配置两格、
模板选择器来源分组标题——加 §13–§20 新增八处：设置警告、引导/课程落盘失败提示、
SFZ Doctor 体检读数、SFZ Doctor 拒绝回调与记录损坏提示、音源库状态行、缺声救援面板
状态行与通知、缺声救援面板内正文、帮助锚点提示；见各节「宿主闭集第 N 处」）
不在本判据的 .slint 观测面内，各自由九语单测看守
（`src/song_overview.rs` / `src/host.rs` 内：九语档名表、空选区常量与
各语 `.po` 的 `选区 无` msgstr 逐字符对账、设备格后缀九语重标拿全部
采样率 × 位深组合验；`src/templates.rs` 内：九语分组标题逐条钉死）。

## 6. 实施批次

1. 调研文档（本文件）＋ build.rs 接 bundled translations ＋ 空词表骨架；
2. 探针结论落仓：host.rs 语言应用函数＋`--lang`＋走带栏 Group L 开关（先通链路；
  该开关当晚即随口径变更撤销，见 §3）；
3. .slint 全量改造（按文件分批提交）＋ en-US.po 全量译文；
4. 覆盖判据＋变异验证；
5. 渲染证据：headless 出主窗口 zh/en 全帧图存 `~/workspace/i18n-shots/`，逐区自查。

## 7. 与 line/ui-skeuo-theme 的预期冲突面（将来 rebase 时）

> 【历史注（2026-12-06 复核）】line/ui-skeuo-theme 已合入主线
> （`1e8448e2f Merge branch 'line/ui-skeuo-palette' into main`）；走带栏 Group L
> 已整段撤销（`transport_bar.slint:3250-3253`）。本节的将来 rebase 预测已成历史，不再适用；
> 预测原文保留作记录。

- `ui/transport_bar.slint`：skeuo 在右岛末尾加了 Group L 质感开关；本线在其前/后加
  Group L 语言开关——同一区域两处插入，rebase 时需手工排序（预计小冲突）；
- `ui/app.slint`：两边都加 MainWindow 属性/回调（质感 vs 语言），相邻行冲突概率中；
- 其余 .slint 文件：skeuo 改材质令牌引用、本线改文案字面量，多数可自动合并，
  同一行同时被改的点（既有材质又有文案的 Text）会零星冲突；
- `crates/yeban-app/translations/` 与 `tests/i18n_coverage.rs` 为本线独有，无冲突。

## 8. 编号说明（2026-12-07，T-FIX-2012549）

- 此前本文件无 §8：节号自 §7 直接跳至 §9，属历史缺号，非有意留空；本节为
  2026-12-07 登记缺号而补，本单不重排后续节号（§9–§24 均已被正文多处引用），
  以免后人误以为 §8 内容丢失。

## 9. 完工状态（2026-11-17，实施后补记）

- 路由结果：666 处 `@tr` 调用点（去注释后计数）、565 条唯一 msgid；八份目标词表的 msgid
  集合与源码精确相等且无空译（判据 ② 机械保证）。**当前计数（2026-12-07，pack83
  组装树实测）：八份目标词表各 1384 条非头 msgid（grep `^msgid ` 含头 1385 条），
  八份 msgid 集合逐一相等、零空译。本节及 §1.1/§10/§12/§21/§22 的 585/565/593/842/878
  条均为各自补记时点的历史快照。**计数沿革：原 571 条；
  2026-11-17 rebase 到 main c58c70369 时，ui-header-cleanup 删除的六条
  冗余标题随删除成为孤儿词条，已从 .po 移除（→565）；九语扩展时 Group L
  两态提示合并为一条菜单提示（删 2 增 1，→564）；主菜单「设置」新增
  `设置` 一条 msgid（→565）。「素材池」因 accessible-label
  仍在而保留。
- 普查修正一处：钢琴卷帘的工具名（选择/铅笔/剪刀/力度/橡皮）是
  piano_roll.slint 内的 .slint 侧模型默认值，已随机械包裹覆盖；
  `"{}工具"` 的参数在英文态下读到的就是译后的工具名。
- Rust 侧闭集显示标签已覆盖：总览面板曲风档名
  （`song_overview::profile_display_name_for` 按 `host::current_language()`
  取名；`host::apply_language` 记录当前语言并在切换时用
  `relabel_profile_display` 重标已显示的那一个）。其余 Rust 侧文案仍按
  §4 排除（状态/诊断类），`.slint` 侧只译其框架词（如
  `@tr("音频引擎提示: {}", root.engine-error)`，参数原文不译）。
- 收尾补记（2026-11-17）：证据帧复核发现英文态状态栏残留两处中文——
  选区格（`选区 无` / `选区 … – …`）与音频配置格（`… · 目标 120 FPS`），
  都是 `host::publish_status_bar` 写出的**常驻读数**。裁定：状态栏是常驻
  UI 显示、不是日志，须译（§1.2 的诊断类归类只适用于瞬时提示）。修法照
  档名先例走宿主闭集：写点按 `host::current_language()` 取词（空选区英文
  常量 `STATUS_SELECTION_EMPTY_EN` 与 .po 中 `选区 无` 的 msgstr 逐字符
  对齐，单测对账；设备格整串仍由 bridge 投影期拼一次，写点只换
  `目标 / Target` 目标标签后缀，单测拿全部采样率 × 位深组合的真实投影
  串验漂移），`apply_language` 切换时用 `relabel_status_selection` /
  `relabel_status_device` 重标已显示的两格（认不出的形态保持原值）。
- 覆盖判据落地为 `crates/yeban-app/tests/i18n_coverage.rs`（三层：未路由
  硬编码红 / 词表集合精确相等且无空译 / 合成变异自检）。外部变异实测：
  往 status_bar.slint 加一条假硬编码中文 ⇒ 判据红并点名
  `ui/status_bar.slint:278`；删一条 .po 词条 ⇒ 判据红并点名缺条；两者
  恢复后全绿。
- 与 line/ui-skeuo-theme 的预期 rebase 冲突面：transport_bar.slint 右侧
  开关岛（拟物线在同区加质感开关，本线加 Group L 语言开关，同区两开关
  需人工排序）、app.slint 的 MainWindow 属性/回调区（两线各加属性与回调，
  文本相邻）、host.rs 的 apply_* 与回调接线区（两线各加接线）。其余文件
  两线基本不相交；translations/ 与 tests/i18n_coverage.rs 为本线独有。
  （2026-12-06 复核：skeuo 线已合入，Group L 已撤销，本条预测已成历史，见 §7。）

## 10. 九语扩展与持久化补记（2026-11-17，Wang 05:31 / 05:57 两令）

- 语言：zh-CN（源）＋ en-US、fr-FR、es-ES、pt-BR（巴西变体）、ja-JP、
  ko-KR、ru-RU、de-DE，共九语八份目标词表，各 565 条、零空译（判据 ②
  八语对账＋逐语删 `选区 无` 变异点名）。
- 词表翻译：七份新词表各由一轮翻译写成（msgid 集与 en-US 逐条对齐、
  占位符 `{}`/`%s` 两侧一致；与英文相同者逐语 8–49 条（2026-12-07，
  活尖端 7068f180、1380 条基数实测：fr-FR 41、es-ES 36、pt-BR 36、
  ja-JP 8、ko-KR 11、ru-RU 10、de-DE 49；测法：逐条比对各语 msgstr 与
  en-US 同 msgid 的 msgstr 是否逐字符相等；其中 3 条为全语一致的技术
  标识符 apply / maxLagMs / OTCP keyRoot——mode / scale / tuningHz
  从未进词表（八份 `.po` 内零命中），不计入；其余均为行业借词或同形词，
  如 Piano Roll / Reverb / Preset / Clip / Transport，无懒复制；旧文
  17–21 条为 565 条基数时的快照，39/35/35/7/10/9/48 为 1318 条基数时的快照）。
- 宿主闭集九语化：`Language` 九变体（规范名、别名、自称名、bundled
  selector）；状态栏选区格（空选区九串、前缀九串、重标九语互认）与
  音频配置格（后缀九串，含日语 `目標` 与中文 `目标` 简繁同义不同形）；
  总览曲风档名九语表与重标。九语单测看守（2026-12-07，活尖端 7068f180
  实测：host.rs 十五条、song_overview.rs 两条）。
- 切换入口（2026-11-17 日间状态，已成历史：当晚 Group L 已撤销，当前入口只剩主菜单
  「设置 → 语言」，见 §3 追加段）：Group L 两态开关改为九语弹出菜单（按钮显示自称名，菜单
  9 项 × 32px，当前项打勾）；主菜单新增「设置」菜单列九语（当前项标
  题前缀 `✓`）；两处同调 `select-language(string)`，宿主
  `apply_language_and_save` 应用＋写回。
- 持久化与启动：新建 `src/settings.rs`，设置文件 `yeban/settings.json`
  （平台配置目录，见 §3；格式 `{"version": 1, "language": "fr-FR"}`）。
  启动优先级 `--lang` ＞ 已存选择 ＞ 系统检测 ＞ zh-CN（纯函数
  `resolve_startup_language` 单测钉死；Windows 检测走
  `GetUserPreferredUILanguages`，失败退 `GetUserDefaultLocaleName`，
  其它平台读 `LC_ALL` / `LC_MESSAGES` / `LANG`，自动检测赢下时写一次
  `language`，见 §3）。
- 证据帧：`crates/yeban-app/examples/i18n_shots.rs` 出六帧（zh / en / fr / ja / ru /
  zh-back，1600×900），fr/ja/ru 三帧须全对应语言无中文残留（含状态
  栏两格），往返切回 zh 逐像素无损；取证运行的设置写回指到输出目录
  临时文件。
- 后续线：窗口布局持久化**不在本线**。合入后父 agent 另开
  line/ui-window-state，用同一设置存储做窗口几何＋面板布局持久化、
  主菜单「设置」加「恢复默认布局」。（已落地，见 §11。）
- 已登记未修：① 「均分高度」按钮英文只显 'Even'（布局裁切，译文完整）；
  ② ~~Windows 首次启动语言检测落回 zh-CN~~（T-FIX-813 已修，见 §3）。

## 11. 窗口布局持久化补记（line/ui-window-state，2026-11-17）

- 存储演进：仍是同一个 `yeban/settings.json`、同一个 `src/settings.rs`。
  格式在 `version: 1` 内加键扩展 —— 新增可选键 `layout`（对象），
  `version` 不变。读者忽略未知键：旧构建读新文件 ⇒ 语言照读、布局
  忽略；新构建读旧文件 ⇒ `layout` 缺失即"没有已存布局"。保存走结构
  化重建（`Settings` 同时持有 `language` 与 `layout`），两条写回路径
  （`save_language` / `store_layout`）都是读-改-写，互不连坐。
- 纳入的布局量（普查自 `ui/app.slint`，只纳真实存在、可往返的）：
  窗口几何（x / y / width / height，物理像素，＋最大化标记）；
  五条可拖拽尺寸（左栏宽、片段矩阵宽、控制室宽、底部坞高、轨道头宽，
  钳位界与 .slint 拖拽界同一组数）；四个面板显隐（左检查器、片段
  矩阵、底部坞、控制室）；左栏标签页（inspector / browser）；底部坞
  控制台标签页（0–3）与全高开关；侧栏折叠。
- 未纳入（附理由）：轨道/片段/自动化泳道高度（随工程的数组状态）；
  自动化泳道显隐（编排视图选项）；全曲总览折叠（由窗口尺寸派生）；
  总览全屏、命令面板、热键浮层、和弦轨、瞬时提示（瞬时模式）；
  控制台高度读数（读数不是用户拖拽量）；侧栏分类/选中项/搜索词
  （内容选择状态）；左栏总线条显隐（静态装饰开关）。
- 坏数据降级（逐字段，`settings.rs` 单测钉住）：尺寸缺失/类型错 ⇒
  默认值，有数字 ⇒ 钳回拖拽界；标签页只认闭集、控制台标签只认
  0–3，界外落回默认；窗口几何四数全有且在理智界内才整份采纳
  （半份几何可能把窗口丢到屏幕外）；`layout` 不是对象 ⇒ 当作没有
  已存布局。语言字段在任何布局损坏下不受影响。
- 恢复与写回：`main.rs` 在 `apply_language` 之后、事件循环之前经
  `host::apply_window_layout` 恢复（没有已存布局则不调用，.slint
  初值含 persona 派生的显隐初值不被覆盖）；事件循环正常返回后经
  `host::save_window_layout` 快照写回（崩溃退出不写回，下次用上上次
  布局）。`--headless-idle` 见证路径不经恢复/写回（固定尺寸测量）。
  最大化时 Slint 不暴露还原几何，快照里 size 是最大化尺寸，恢复以
  `maximized` 标记为准。
- 恢复默认布局：主菜单「设置」菜单末尾（语言九项之后）加
  「恢复默认布局」（`@tr` 新条，八份目标词表已补译，覆盖判据对账
  566 条）。宿主 `host::reset_window_layout`：面板回 .slint 初值、
  窗口取消最大化并回 preferred 1600×920（位置不动）、已存布局清掉
  （`store_layout(None)`），语言选择不经此路、不受影响。
- 判据：`tests/window_layout_state.rs` 三条（应用↔快照往返、恢复
  默认全链路含语言保留、.slint 初值↔settings 默认值/钳位界对账）
  ＋ `settings.rs` 单测五条（布局往返、旧文件兼容、逐字段降级、
  几何好值保留、读-改-写互不连坐）；窗口位置在软件测试端口无位置
  概念，只由 settings 存取往返钉住，桌面端由 winit 承载。

## 12. 工程模板 i18n 补记（line/project-templates，2026-11-17）

- 模板线（基线 c58c70369，早于 i18n 落地）rebase 到 main d10ab3867 后
  补齐：文件菜单两项（`从模板新建...` / `另存为模板...`）与两个对话框
  （`dialogs/template_chooser.slint` / `dialogs/save_as_template.slint`）
  的全部静态文案改走 `@tr`，新增 msgid 27 条，八份目标词表逐条补译
  （覆盖判据对账 566 → 593 条，零空译）。截断提示行的拼接字面量改
  `@tr("还有 {} 行未画出（列表一次最多画 64 行）", …)` 占位符形态。
- 宿主闭集第四处：选择器来源分组标题（工厂模板 / 我的模板）走
  `templates::TemplateSource::group_label_for` 按语言取名（九语单测在
  `src/templates.rs` 内逐条钉死）；行模型在打开选择器时按
  `host::current_language()` 构建，曲风 / 子曲风 / 模板名是用户内容、
  不译。
- 仍按 §4 排除（本期不译）：宿主写入的瞬时提示与诊断——另存为模板的
  分类提示行（`已有分类：…`，内容是用户分类名）与失败原因行
  （`templates.rs` 的校验 / 落盘错误串）。对话框内的静态框架词已全走
  `@tr`（含失败行的 accessible-label `另存为模板失败的原因`）。

## 13. 设置警告 i18n 补记（T-FIX-432，2026-11-25）

- 宿主闭集第五处：设置警告（T-FIX-299 的三处文案：写回失败 /
  文件无法读取 / 文件损坏，另 `load` 的加锁失败同属一类，一并改）。
  三处文案经 `take_pending_warnings` → `host::report_notice` 同时写进
  常驻模块状态条与浮动 toast：toast 部分属瞬时提示可排除，状态条部分
  是常驻显示，按 §4 收尾补记裁定须译。
- 修法：警告改为结构化记账（`settings::SettingsWarning` 枚举：写回失败
  十种事项闭集 `SaveFailureSubject`（Language / Theme / RecentProjects /
  DebugOutput / AudioDevices / FollowMode / SmartDownload / WindowLayout /
  HelpStateFold / PluginStatus）/ 无法读取 / 损坏 / 加锁失败），
  展示时 `host::report_pending_settings_warnings` 按
  `host::current_language()` 渲染（`message_in`）；记录时语言未知
  （启动期 `load_from` 在 `apply_language` 之前跑），记录时拼串是错的。
  九语模板表住在 `src/settings.rs` 内，由该文件单测逐语看守（中文态与
  299 原文逐字相同、英文态三场景逐条钉死、九语全覆盖无中文模板残片）。
- 不走 `@tr`/`.po` 的理由（2026-12-07 订正）：旧理由「Rust 代码调不了
  `@tr`」已过期——`crates/yeban-app/src/i18n.rs` 已有 Rust 侧 `tr!` /
  `trf!` / `etr!`（T-FIX-2003067），读同一份 `.po` 词表；`i18n_coverage`
  判据 ② 也已把 Rust 侧 msgid 纳入对账（见 §5）。本节仍用九语模板表，是
  既有实现形态（结构化变体闭集 + 逐语单测看守），并非 Rust 侧无词表可用。
  形态与 §9 的状态栏两格先例完全一致。
- stderr 行仍是日志/诊断，按 §1.2 不译，固定中文渲染。
- 仍按 §4 排除（本期不译）：语言切换后、下一条提示到来之前，已显示在
  状态条里的旧警告不重标（带路径/错误原文的自由形态无法可靠反解析回
  结构化数据；警告总是在触发动作后立即以当时语言展示）。

## 14. 引导 / 课程落盘失败提示 i18n 补记（T-FIX-447，2026-11-25）

- 宿主闭集第六处：引导 / 课程落盘失败提示（T-FIX-432 的范围外剩余部分，
  ISS-MWW41277-F92358）。`help.rs` 的 `save_failure_message` 原拼一条硬
  编码中文串，三处调用点（`update_state` 经 `report_notice` 的错误级常驻
  提示、开课与完成一步的课程反馈区）英文态下照样显示中文。
- 修法：与 §13 同款——事项改为结构化记账（`help::HelpSaveFailureSubject`
  两变体：新手引导设置 / 学习进度），展示时按 `host::current_language()`
  渲染（`save_failure_message_in`）；九语模板表住在 `src/help.rs` 内，
  由该文件单测逐语看守（中文态与 T-FIX-311 原文逐字相同、英文态两事项
  逐条钉死、九语全覆盖无中文模板残片）。错误原文（`HelpStateError`
  的 Display，本身含中文前缀）按 §4 口径不译，原样进占位。
- 不走 `@tr`/`.po` 的理由与 §13 相同。
- stderr 行仍是日志/诊断，按 §1.2 不译，固定中文渲染。
- 仍按 §4 排除（本期不译）：语言切换后、下一条提示到来之前，已显示的
  旧提示不重标（文案在触发动作时已按当时语言拼好；与 §13 的旧警告同理）。
- 顺带发现（不在本单范围）：`src/sfz_doctor.rs:275` 另有硬编码中文
  「检查完成，但记录未能保存，下次可能再次提示」，是否用户可见未核实，
  供管理侧另行判断。
- **已修补记（2026-12-06，T-FIX-2006683）**：上条已由 §15（T-FIX-454）修入九语模板表——
  `src/sfz_doctor.rs:622` `format_doctor_readout_in` 按当前语言渲染，记录落盘失败尾巴
  「检查完成，但记录未能保存，下次可能再次提示」住在该文件九语模板表内（中文模板 `:812`），
  由单测逐语看守；本节“顺带发现”登记就此关闭。

## 15. SFZ Doctor 体检读数 i18n 补记（T-FIX-454，2026-11-26）

- 宿主闭集第七处：SFZ Doctor 体检读数（§14 的范围外剩余部分，
  ISS-MWWCRZDD-355045）。`sfz_doctor.rs` 的 `format_doctor_readout` 原拼
  三条硬编码中文模板（全好 / 仍有装不上 / 记录落盘失败尾巴），体检结局
  经跨线程槽排空进音源库状态行，英文态下照样显示中文；同回调的体检
  流程状态行三处（库找不到 / 已有检查在跑 / 正在检查）亦为同一缺口，
  一并改。
- 修法：与 §13/§14 同款——模板按 `host::current_language()` 渲染
  （`format_doctor_readout_in`；`current_language` 读原子变量，体检
  工人线程里调用亦安全）；九语模板表住在 `src/sfz_doctor.rs` 内，由该
  文件单测逐语看守（中文态与旧实现逐字相同、英文态三场景逐条钉死、九语
  全覆盖无中文模板残片）。流程状态行三处改为 `host::DoctorRunStatus`
  三变体闭集 + 九语模板表，调用点改传变体。库名与引擎报错原文按 §4
  口径不译，原样进占位。
- 不走 `@tr`/`.po` 的理由与 §13 相同。
- 仍按 §4 排除（本期不译）：语言切换后、下一条提示到来之前，已显示在
  状态行里的旧读数不重标（读数在触发动作时已按当时语言拼好；与 §13
  的旧警告同理）。
- 顺带发现（不在本单范围）：同一状态行的另两处同族文案仍为硬编码中文——
  拒绝体检回调的「已跳过……的 SFZ Doctor 检查（不再提示）」/
  「无法保存……的跳过状态（……），下次仍会提示」，以及新鲜扫描警告
  `announce_sound_installed_warnings` 的两条记录损坏提示；供管理侧另行
  判断。
- **补记（2026-12-06，T-FIX-2006683）**：`host::DoctorRunStatus` 已由本节的三变体扩至五变体——
  新增 `Cancelling`（用户点了取消、正在等下一个检查点停下，T-FIX-628）与
  `Refused`（执行层守卫拒绝，T-FIX-618），锚点 `src/host.rs:29359-29371`；九语模板表随之扩充，
  由单测逐语看守。

## 16. SFZ Doctor 拒绝回调与记录损坏提示 i18n 补记（T-FIX-455，2026-11-26）

- 宿主闭集第八处：SFZ Doctor 拒绝体检回调与记录损坏提示（§15 的范围外
  剩余部分，ISS-MWWFAAFR-19545E）。拒绝回调三处硬编码中文（已跳过 /
  无法保存跳过状态 / 按快照找不到库）与新鲜扫描警告
  `announce_sound_installed_warnings` 的两条记录损坏提示（隔离备份失败 /
  记录已损坏已备份），均经音源库状态行用户可见，英文态下照样显示中文。
- 修法：与 §13/§14/§15 同款——事项改为结构化记账，展示时按
  `host::current_language()` 渲染；九语模板表住在 `src/host.rs` 内，由该
  文件单测逐语看守（中文态与旧实现逐字相同、英文态逐条钉死、九语全覆盖
  无中文模板残片）。拒绝回调改两变体闭集 `DoctorDeclineStatus`（已跳过 /
  保存失败，错误原文按 §4 口径不译，原样进占位）；找不到库那句与
  `DoctorRunStatus::LibraryNotFound` 的中文模板逐字相同，不另立表，调用点
  直接复用那一支。损坏提示改两变体闭集 `SoundInstalledWarning`（隔离备份
  失败 / 记录已损坏已备份）；多件库名按语言惯用分隔符连接（中/日用「、」，
  其余用 ", "）。
- 不走 `@tr`/`.po` 的理由与 §13 相同。
- 仍按 §4 排除（本期不译）：语言切换后、下一条提示到来之前，已显示在
  状态行里的旧提示不重标（文案在触发动作时已按当时语言拼好；与 §13
  的旧警告同理）。

## 17. 音源库状态行其余硬编码中文 i18n 补记（T-FIX-458，2026-11-26）

- 宿主闭集第九处：音源库状态行其余硬编码中文（§16 的范围外剩余部分，
  ISS-MWWJLVHL-9E0AC7）。下载回调两处（包找不到 / 已有下载在跑）、一键
  下载全部回调五处（清单还在加载 / 清单已装完 / 已有下载在跑 / 开始下
  载提示 / 进度 tick 读数）、下载结局三处（单包已安装 / 全部安装完成 /
  有失败汇总）、删除回调两处（已删除 / 删了正在用的库）、「用到当前轨」
  回调四处（没有撤销会话 / 混音台没有可用的轨 / 包里没找到能直接用的
  .sfz / 已用到某条轨）、扫描两处（正在扫描 / 扫描失败），以及下载读数
  `format_download_readout` 的超宣称总量一节，均经音源库状态行用户可
  见，英文态下照样显示中文。
- 修法：与 §13/§14/§15/§16 同款——事项改为结构化记账，展示时按
  `host::current_language()` 渲染；九语模板表住在 `src/host.rs` 内，由该
  文件单测逐语看守（中文态与旧实现逐字相同、英文态逐条钉死、九语全覆盖
  无中文模板残片）。新增五变体闭集：`SoundLibraryDownloadStatus`（包找
  不到 / 已有下载在跑 / 清单还在加载 / 清单已装完 / 开始下载）、
  `SoundLibraryDownloadOutcome`（已安装 / 全部安装完成 / 有失败汇总 /
  进度 tick）、`SoundLibraryDeleteStatus`（已删除 / 删了正在用的库）、
  `SoundLibraryUsePackStatus`（没有撤销会话 / 没有可用的轨 / 装得不完整 /
  已用到某条轨）、`SoundLibraryScanStatus`（正在扫描 / 扫描失败）。包名、
  库名、轨名与首个失败的错误原文按 §4 口径不译，原样进占位；多件轨名按
  语言惯用分隔符连接（中/日用「、」，其余用 ", "，与 §16 同款）；计数口
  径与 §15 同款（英/法/西/葡/俄/德用「标签：数量」形态避单复数错）。
  下载读数改 `format_download_readout_in`（旧 `format_download_readout`
  改按当前语言调它，与 454 的 `format_doctor_readout` 同款）；工人线程
  里的渲染点读原子变量，线程安全。
- 同族一并修（简报 16 处之外）：一键下载全部的「开始下载」提示（同回
  调、同状态行）与「正在扫描音源库…」（同状态行；排空处清状态行的比对
  改按九语全量比，语言中途切换也不留一条僵死的旧提示）。
- 不走 `@tr`/`.po` 的理由与 §13 相同。
- 仍按 §4 排除（本期不译）：语言切换后、下一条提示到来之前，已显示在
  状态行里的旧提示不重标（文案在触发动作时已按当时语言拼好；与 §13
  的旧警告同理）。
- 顺带发现（不在本单范围）：缺声救援面板经 `open_library_for` 写进同一
  状态行的两处文案——「「{pack}」还没下载。点右边的「下载」，装好之后
  我会自动把它换到「{track}」上。」与「这是工程原本用的「{name}」。点
  右边的「下载」，装好之后我会自动把它换回「{track}」。」（host.rs
  `on_missing_open_pack` / `on_missing_download_original`）；供管理侧另
  行判断。

## 18. 缺声救援面板状态行与通知 i18n 补记（T-FIX-463，2026-11-26）

- 宿主闭集第十处：缺声救援面板状态行与通知（§17 的范围外剩余部分，
  ISS-MWWMRF6J-5C9DA1）。经 `open_library_for` 写进音源库状态行的两处
  （还没下载 / 工程原本用的）与救援流程里的五处通知（不在内置清单 /
  音源都换好了 / 包里没找到能直接用的 .sfz / 已自动换上多件 / 已换上
  一件）均经同一面板、同一用户动作用户可见，英文态下照样显示中文。
- 修法：与 §13/§14/§15/§16/§17 同款——事项改为结构化记账，展示时按
  `host::current_language()` 渲染；九语模板表住在 `src/host.rs` 内，由该
  文件单测逐语看守（中文态与旧实现逐字相同、英文态逐条钉死、九语全覆盖
  无中文模板残片）。新增两变体闭集：`MissingSoundsOpenStatus`（还没下载 /
  工程原本用的，包名与轨名按 §4 口径不译，原样进占位）与
  `MissingSoundsNotice` 七变体（NotInCatalog 不在内置清单 / AllSwapped
  都换好了 / NoUsableSfz 包里没找到能直接用的 .sfz / Swapped 已自动换上
  多件 / SwappedOne 已换上一件 / ReasonsCopied 复制原因成功 /
  ReasonsCopyFailed 复制原因失败；多件换上名单按语言惯用分隔符连接，
  中/日用「、」，其余用 ", "，与 §16 同款）。五处通知均走 `report_notice`
  （提示条 + 模块回执行），调用点只换文案来源，不动通道与错误级。
- 不走 `@tr`/`.po` 的理由与 §13 相同（issue 正文建议的「新增 msgid 同步
  进八份词表」不适用：本节沿用九语模板表既有形态；旧理由「Rust 侧调不了
  Slint 编译期宏 `@tr`」已过期，见 §13）。
- 仍按 §4 排除（本期不译）：语言切换后、下一条提示到来之前，已显示在
  状态行 / 提示条里的旧文案不重标（文案在触发动作时已按当时语言拼好；
  与 §13 的旧警告同理）。
- 顺带发现（不在本单范围）：同一面板的面板内正文仍为硬编码中文——摘要
  行三档（`publish_missing_rows`：全可换 / 部分可换 / 都没装，经
  `set_missing_sounds_summary` 写面板）与每行提示三档
  （`missing_row_hint`：没有可替换同类 / 同类本机没装 / 同类候选已装几
  件，经 `set_missing_hints` 写面板）；既非状态行也非通知，是另一表面，
  供管理侧另行判断。另：`missing_row_hint` 用到的乐器类型标签
  （`MissingSoundKind::label()`）本身亦为中文常量，若修提示须一并裁定
  标签口径。
## 19. 缺声救援面板内正文 i18n 补记（T-FIX-471，2026-11-26）

- 宿主闭集第十一处：缺声救援面板的**面板内正文**（§18 的范围外剩余部分，
  ISS-MWWR2RW7-D4D55F）。摘要行三档（`publish_missing_rows` 经
  `set_missing_sounds_summary`：全部已装好 / 部分已装好 / 全都没装好）与
  每行提示三档（`missing_row_hint` 经 `set_missing_hints`：没有可替换同类 /
  同类本机没装 / 同类候选里有已装的），英文态下照样显示中文；提示里嵌的
  乐器名（`MissingSoundKind::label()` 九个中文常量）亦然。
- 修法：与 §13–§18 同款——事项改为结构化记账，展示时按
  `host::current_language()` 渲染。落地形态：`src/host.rs` 的
  `missing_sounds_summary_in(items, ready, browse_only, lang)` 与
  `missing_row_hint_in(item, installed, lang)`（`missing_row_hint` 只是按
  当前语言委托的薄壳），`src/missing_sounds.rs` 的 `Kind::label_in(lang)`；
  `Kind::label()` 仍在，改按中文态委托 `label_in`，其唯一调用点就是三档
  提示，分类筛选仍走 `Kind::category`，不受语言影响。中文态与旧实现逐字
  相同、英文态逐条钉死、九语全覆盖无中文残片，由 `host.rs` 的
  `missing_row_hint_and_summary_have_nine_language_paths` 逐语看守。
- 计数口径与 §15 同款（英/法/西/葡/俄/德用「标签：数量」形态避单复数错）；
  轨名、文件名主干、候选名/路径属用户内容与路径原文，按 §4 口径不译。
- 不走 `@tr`/`.po` 的理由与 §13 相同：九语模板表即全部词表，由单测逐语看守
  （旧理由「Rust 侧调不了 Slint 编译期宏 `@tr`」已过期，见 §13）。
- 仍按 §4 排除（本期不译）：语言切换后、下一条提示到来之前，已显示在面板
  里的旧摘要与旧提示不重标（文案在上一次重播动作时已按当时语言拼好）。
- 如实登记的残余（不在本单范围）：逐条缺样本理由列
  （`missing_reason_detail` 拼的中文前缀「缺 N 件样本：」与
  `MissingSample::reason_label()` 的中文常量）仍为中文；它与摘要/提示是
  另一表面，未在本单处理，供管理侧另立票。

## 20. 帮助锚点注册表与按锚点打不开的提示 i18n 补记（T-FIX-487，2026-11-26）

- 本单新增的用户可见文案只有一条：按锚点打不开时的提示
  （`help.rs` `HelpTopicNotice` 三档：Missing 还没有正文 / External 在
  应用外 / Unknown 注册表里没有）。锚点名是命令参数，原样进占位、不译。
- 修法：与 §13/§14/§15/§16/§17 同款——事项改为结构化记账，展示时按
  `host::current_language()` 渲染；九语模板表住在 `src/help.rs` 内，由该
  文件单测逐语看守（中文态逐字钉死、英文态逐条钉死、九语全覆盖无中文
  模板残片）。不走 `@tr`/`.po` 的理由与 §13 相同。
- 八语译文由本单新写，未经母语者审校。
- 编号说明：本单按派单顺序占 §20；§18（T-FIX-463）与 §19（T-FIX-471）
  已各自补记，合入时不许改本节编号。
## 21. 循环区间入口文案 i18n 补记（T-FIX-889，2026-11-27）

- 本单新增的用户可见文案只有三条（都在 `transport_bar.slint`，走 `@tr`）：
  「按选区设循环」（按钮文案兼 accessible-label）、「把选中片段的范围设为循环区间」
  （悬停提示）、「循环区间」（区间读数的 accessible-label）。
- 修法：与 §13/§14 同款的 `.slint @tr` + 八份 `.po` 同步 —— 每份 839 → 842
  条 msgid（快照基线 32e499a0，见编号说明；`i18n_coverage` 判据 ②：@tr 集合与每份 .po 的 msgid 集合逐字相等、
  msgstr 非空、无重复）。读数本身（`"{start} - {end}"` 纯数字 tick、未设时 `"—"`）
  语言无关，不进词表。
- Rust 侧三档通知文案（`host::apply_loop_range_from_selection` 经 `report_notice`
  写提示条与模块回执：无选区 / 区间非法 / 成功）**不走** `@tr`/`.po`：旧理由「Rust
  侧调不了 Slint 编译期宏 `@tr`」已过期（见 §13：`i18n.rs` 已有 Rust 侧 `tr!` /
  `trf!` / `etr!`，以 msgid 为键查同一份 `.po` 词表，未命中回退 msgid 原文；判据 ②
  已把 Rust 侧 msgid 纳入对账）。本节仍不走 `@tr`/`.po`，是既有实现形态：三档文案
  在触发时由 Rust 侧拼好后经 `report_notice` 以整串传入，无 msgid 调用点，入词表
  会被判据 ② 当孤儿条打红；且文件头 §4 已排除 Rust 侧诊断文案（本期不译）。
- 八语译文由本单新写，未经母语者审校。
- 编号说明：本基线（32e499a0）本文止于 §20，本单占 §21；T-FIX-529 与 T-FIX-675
  当时在各自未合入分支上也占 §21，现均已合入（529 为 §23、675 为 §22），本节编号不变。
## 22. 量化清微时值与微时值标记 i18n 补记（T-FIX-675，2026-11-26）

- 本单新增的用户可见文案只有两条 `.slint` 字符串，都在人性化对话框：
  「清除微时值」（按钮文本）与「清除选中范围内的微时值」（无障碍标签），
  均走 `@tr`，已同步进全部八份 `.po` 词表（各 +2；绝对数 876 → 878 系任务分支基线快照，不可与 §21 的 842 直接比较，当前计数见 §9）。
  微时值标记本身是纯视觉竖条（`Tokens.warn-amber`），没有文案。
- 宿主侧「作用范围内没有带微时值的音符」等失败行沿用 `wire_humanize_dialog`
  邻行的硬编码中文形态（与「没有需要改动的音符」等同款），不在本单另起
  九语表 —— 旧理由「Rust 侧调不了 `@tr`」已过期（见 §13：`i18n.rs` 已有 Rust
  侧 `tr!` / `trf!` / `etr!`，以 msgid 为键查同一份 `.po` 词表，未命中回退
  msgid 原文；判据 ② 已把 Rust 侧 msgid 纳入对账）。本节仍不另起九语表，是既有
  实现形态：失败行沿用邻行硬编码中文，无 msgid 调用点，入词表会被判据 ② 当孤儿
  条打红；该表面若要补译，另单按 §13 口径做。
- 八语译文由本单新写，未经母语者审校。
- 编号说明：本节为 §22（T-FIX-675）。原注「§19 由未合入的 T-FIX-340 占用、本单占 §21」
  已过期：T-FIX-340 未合入主线，§19 现为 T-FIX-471；本节编号为 §22，不改。

## 23. 未落地自动化泳道角标 i18n 补记（T-FIX-529 返工，2026-12-02）

- 本单新增一条界面字符串，走 `@tr` 并补齐八份词表（与 §13–§17 的 Rust
  侧闭集不同：角标文本在 `.slint` 里合成，`@tr` 可达）。msgid「未落地
  （仅导出）」：en-US "Not applied (export only)"、fr-FR "Non appliqué
  (export uniquement)"、es-ES "No aplicado (solo exportación)"、pt-BR
  "Não aplicado (somente exportação)"、ja-JP "未適用（書き出しのみ）"、
  ko-KR "미적용(내보내기만 해당)"、ru-RU "Не применено (только экспорт)"、
  de-DE "Nicht angewendet (nur Export)"。八语译文由本单新写，未经母语者
  审校；`i18n_coverage` 逐语看守（缺条 / 孤儿条 / 空译当场红）。
- 角标合成口径：已有的读关 / 录制臂角标不动；未落地泳道在角标后追加
  「 · 未落地（仅导出）」（角标原为空串时只画标记本身）。标记文本只在
  `.slint` 里出现一次（`lane-badge-text` 属性，`Text.text` 与
  `accessible-value` 共用同一表达式，D-UI-9 同款）。
- DeviceParam 的口径：简报验收只点名 SendGain / Macro / MidiCc 三类，
  但「计数与 breakdown 一致」要求**每条被计数的泳道都带标记**——
  `device_param` 列非零时若不标，角标数就与 breakdown 总数对不上。
  因此 DeviceParam 未落地泳道同样带标记（同一谓词、无例外分支），
  三类是下限不是上限；供管理侧复核。
- 与 T-FIX-537 的协调：两单同属未落地读数区。537 的实质已在尖端：
  `TrackPan` 由任务单 `#257` 发布进 `publish_automation`，主总线声相
  实时落点由 T-FIX-559（`629562c9b`）落地；`TrackPan` 本来就不计入未落
  地读数 ⇒ 本单的 breakdown 形状与 537 无冲突。两单都从 b4a20fd6 分支，
  补丁各自独立。
- 语言切换：本单标记是 `.slint` 侧 `@tr` 实时合成的，语言切换即重算，
  不适用 §13 的"已显示旧提示不重标"口径（那条只针对 Rust 侧触发时拼好
  的旧提示）。角标里原有的读关 / 录制臂部分是 Rust 投影拼好的旧文案，
  不在本单范围。
- 编号说明：原单（2026-11-26）在未合入分支上占 §21；尖端 §21 已被
  T-FIX-889（循环区间入口文案）占用，本节按合入顺序改占 §23（与尖端 §21 编号说明中
  "529 合入时 renumber"一致）。原注「§19 留给未合入的 T-FIX-340」已过期：T-FIX-340
  未合入主线，§19 现为 T-FIX-471。

## 24. 下坞打开工程加载行 i18n 补记（T-FIX-566 返工，2026-12-03）

后台打开工程时，加载行此前只住在 `console/mixer_console.slint` 的死树里
（`app.slint` 的 `if false` 兼容控制台），活帧没有进度也没有取消入口。
本单把加载行搬到活帧的下坞（`lower_dock.slint`，标签栏正下方，行高 28px），
新增两处面向用户的文案：

| 位置 | 中文原文（msgid） | 说明 |
| --- | --- | --- |
| 行的无障碍名称 | `正在打开工程` | 本轮新增，8 语同步 |
| 取消按钮 | `取消打开工程（当前工程一位不动）` | 词表已有（死树同款），沿用 |
| 按钮可见文字 | `取消` | 词表已有，沿用 |

读数是宿主注入的 `open-project-status`（`accessible-value` 与可见文本同源），
不新增可翻译的进度模板；取消只上抛 `cancel-open-project`，不新增第二份实现。

## 25. 删除按钮与视觉差异图例的「删除」语境拆分（T-FIX-2016040，2026-12-09）

- 问题：`msgid "删除"` 被动作按钮与状态图例共用。Sound Library Manager 已装音源行的删除按钮（`ui/dialogs/sound_library_dialog.slint:327`，点击进入删除确认）英文显示过去式 `Removed`，像已完成的状态标签；同词还出现在预制库删除按钮（`preset_library.slint:572/580`）与模板删除按钮（`template_chooser.slint:354`）。图例处（`musical_pr_drawer.slint:136`，与 `+ 新增` / `↑ 微调` 并列、颜色 `diff-removed`）用 `Removed` 是正确的。
- 拆分：词表是单键表、无 msgctxt（见本文件 §1 与各 `.po` 头注），同一中文源串无法承载两种英文语义，故按钮侧改用新源串 `移除`，图例侧保留 `删除`。三处按钮的中文显示由 `删除` 变为 `移除`（源语言显示即 msgid）；图例中文不变。
- 新 `msgid "移除"` 八语译文：en `Remove`、de `Löschen`、es `Eliminar`、fr `Supprimer`、ja `削除`、ko `삭제`、pt `Excluir`、ru `Удалить`。译法取仓内既有动作词（`删除音源库` 的 de `löschen` / es `Eliminar` / fr `Supprimer` / pt `Excluir` / ru `Удалить`；`Remove Device {}` 等的 en `Remove`）。
- 旧 `msgid "删除"` 八语译文原样保留（en `Removed`、de `Entfernt`、es `Eliminado`、fr `Supprimé`、ja `削除`、ko `삭제`、pt `Removido`、ru `Удалено`），现仅图例一处使用。
- 校验：`.po` 解析 + 八份 msgid 集相等 + 零空译 + 源码 `@tr`/`tr!` 集对账（`deliver-T-FIX-2016040/verify-i18n.py`，日志 `verify-i18n.log`）。对账发现与本单无关的既有缺口：`ddae6934a`（T-FIX-2014247 自动化泳道折叠）新增的 7 条 `@tr`（`展开/折叠泳道` 等）未同步进 `.po`，另有 39 条 `.po` 词条在 `yeban-app/ui|src` 的提取范围内无对应源码调用点——两项均为活尖端既有状态，本单未动相关文件，未改动；另行立单处理。
- 编号说明：本节按活尖端 `f38749a79` 的 §24 之后占 §25；T-FIX-2015985 交付物中亦有一份 §25（未合入），若其先合入，本节按合入顺序 renumber。
