#!/usr/bin/env python3
"""校验 `docs/ledger/feature-alignment.md`（四方对齐矩阵）本身没有腐烂。

## 为什么需要这条判据

项目的目标措辞是"系统已经实现/计划的功能，GUI 端 / MCP 端 / TUI 端都要暴露"。
在这张表之前，"某个能力在系统里有了、但界面上碰不到、也没有工具能调"这类**错位**
只散落在 42 份工作线台账的"未实现项 / 边界 / needs"小节里 —— 它**没有任何单一去处**，
于是同一件事会被三个人按三种口径判断（本仓库已实测多次：`DEVELOPMENT_LEDGER.md` 第 12 轮、
第 19 轮；`L12` 门禁空跑；`D25` 契约空转）。

本表是"四方暴露"的**唯一事实源**。它与另外三张表是**同一种做法的第四份实现**，但管的东西不同：

| 表 | 管什么 | 守卫 |
| :--- | :--- | :--- |
| 本表 `feature-alignment.md` | **四方暴露**（系统 / GUI / MCP / TUI） | 本脚本 |
| `gate-status.md` | 发布门禁过没过 | `check_gate_status.py` |
| `phase-status.md` | 阶段项做没做完 | `check_phase_status.py` |
| `human-decisions.md` | 待人类裁决 | `check_decisions.py` |

（上表的"守卫"列指**该表自身内容**的守卫。本脚本的判据 5 早已读**全部**活文档；
判据 7 自 2026-10-07 起也读本表 **+ `gate-status.md` + `phase-status.md`** 的源码行引用 ——
为什么扩在这里而不是那两张表各自的守卫里，见 `SOURCE_CITATION_DOCS` 的注释。）

## 八条机械判据（语义是否正确仍要人看）

1. **正向完整性**：`schemas/mcp-tools.schema.json` 里的**每一个** `yeban_*` 工具、
   `crates/yeban-ui-mcp/src/methods.rs` 里的**每一条** `ui/*` 方法，都必须在本表里
   **作为一行**或被某一行的 UI / MCP 列**点名**。漏一个 ⇒ 有人做了能力却没人管它暴露没有。
2. **反向硬规则**：本表里出现的**每一个**工具名 / 方法名，都必须真的在 `crates/` 里 grep 得到。
   凭空发明的名字直接红 —— 与 `scripts/gates/spec_id_audit.py` 的"不得发明 ID"同族
   （`AGENTS.md` §4.1 点名过 `MODEL-AST-006` 的先例）。
3. **结构**：每行的功能 / 系统 / GUI / MCP / TUI / 缺口六列非空；四侧标记只能是允许集合内的词；
   缺口列必须含 `状态：<状态词>`；**凡"无 / 部分"的行**必须把 `原因：…；计划：…；状态：…`
   三件事按序写全、各自非空。**这是本任务的核心要求**：一个"无"若没有原因与计划，
   下一个人只会把它重问一遍。
   **同一条能力不许有两个口径**：功能名逐字相同（`seen`）或**归一化后互为包含**
   （`capability_key()`，被包含的名字 ≥ `CAPABILITY_KEY_MIN` 字符，见该函数的注释）的两行，
   四侧标记必须一致。只认"逐字相同"是不够的 —— 实测：同一条撤销 / 重做被写成
   `**执行**撤销 / 重做（可逆能力对外可调用）`（旧读数：UI `部分` / MCP `无` / `PENDING`）与
   `撤销 / 重做（yeban_undo / yeban_redo + UI 入口）`（四方齐全）两行，守卫当时全绿。
   本判据**只在标记不一致时开火**，且实测活表上只有那 1 对候选、0 处假红
   （宽松到"最长公共子串 ≥ 5"会产出 30 对假红，故不采用模糊匹配）。
4. **汇总对账**：顶部的十类分类计数必须与表格逐行统计**逐一相等**。
   汇总数字是人最爱手抄的东西；口径漂移在本仓库已实测发生多次。改了行忘了改汇总 ⇒ 红。
5. **手抄副本对账**：本脚本 `[ok]` 行打印的三个数字（`N 行功能` / `N 个 MCP 工具` /
   `N 条 ui 方法`）与 §4 那句 `本表有 N 行是 未核查`，在这些**活文档**里被手抄了多处。
   凡是能被命令算出来的手抄数字，一律与逐行统计对账（与 `check_phase_status.py` 第 7 条同一手法）。

**为什么第 5 条也在守卫里**：第 4 条只钉住本表 §1 那一份汇总，而同一个"一共几行"在
**索引**（`docs/README.md` 的表格行）与本表**标题**里还被手抄了两次 —— 表从 66 行长到 73 行时
两份副本都没人改，文件自己跟自己矛盾而守卫一声不响（实测：标题写 70 行、索引写 `66 行功能`，
而表里是 73 行；`HD` 区间同理，见 `check_decisions.py`）。

**哪些文件参与对账（这是个判据，不是随手写的）**：只有**活文档** —— 索引 `docs/README.md`
与四张表（本表 / `gate-status.md` / `phase-status.md` / `human-decisions.md`）。
`docs/DEVELOPMENT_LEDGER.md` 与 `docs/ledger/*-notes.md` 是**带日期的测量记录**
（"当轮测得 66 行"是那一刻的真话），按纪律不得改写，因此**不参与**对账 —— 否则守卫会逼人篡改历史读数。

   **2026-10-22 本切片再加三类表内读数**（同一手法，射程收在本表的数据行）：
   `N 条方法`（机械值是 `METHOD_COUNT`）、`N 个 Op 变体`（`schemas/ops.schema.json` 的
   `properties.op.oneOf` 长度）、`` `grep -c "…" 路径` = N ``（按同一命令现数匹配行）。
   同一行后文若有更正读数（`实测 N 条` / `实测 N 个…变体` / 同一命令后 `实测 N`），以
   **最后一个更正读数**为现行、之前的只计数不判红 —— 本表 36 行"保留旧句 + 追加更正"的写法
   就是靠这条才不被误红。`命中 N` / `N 处` / `N 行` 等其余族**尚未纳入**（单位混杂：行 /
   文件 / 出现次数；实测 `grep -rn` 的 9 行与"6 处"口径不同，精确计数会造出新的假话）。

6. **行号交叉引用必须指向它点名的那一行**：本表里凡是 `` `其它活表:NN` `` 或
   `` `其它活表` 第 NN 行 `` 的写法，若同行**恰好点名了一个**属于那张表的 ID
   （`HD-nn` / `MUST-GATE-nnn`·`BASELINE-nnn` / `ROAD-*`），则该行号必须等于那个 ID 的行号。
   实测（本条要防的）：`feature-alignment.md:244` 写 `human-decisions.md:36` 指 `HD-12`，
   而 `HD-12` 在 `:38`；`:86`/`:219` 写 `gate-status.md:44` 指 `BASELINE-004`，而它在 `:41`。
   这类引用是**跨文档的活声明**：目标表一插行，引用就静默变假，而它此前**没有任何守卫**。

   **为什么把范围钉死成"同行唯一 ID"**：绑定必须**结构化**，不能靠词面猜。同行 0 个 ID
   （引用的是散文/源码行）或 ≥2 个不同 ID（绑不住是哪一个）一律**跳过**并如实登记为边界 ——
   不写一条会误判的规则去够它。**源码行引用（`foo.rs:NN`）由判据 7 单独管**：把散文里的
   符号名映射到某一行确实要猜，实测一条朴素的绑定器在活文档上产出 24/27 处**假红**，
   故判据 7 只认作者**主动**写出的紧邻代码括注。
   `feature-alignment.md` 自己的行首是功能名、没有编号 ⇒ 引用它的行号同样无法机械绑定。

   **为什么 dated records 与"故意提旧位置"的散文按构造安全**：
   ① 本条只读**本表**（citing doc）与三张**活表**（targets）；`docs/DEVELOPMENT_LEDGER.md`、
   `docs/ledger/*-notes.md` 与 `docs/adr/**` **从不被打开** ⇒ 写在那里的历史够不到本规则；
   ② 活文档里要**记录一次移动**，必然同时给出两端（`` 原 `…:36`，现 `…:38` ``）—— 同一行对
   同一目标出现**两个以上不同行号**时，这一行是在记录变更而不是主张现状，按构造整行豁免；
   ③ 只说"第 36 行"而不点目标路径的散文**不是本规则认得的引用形态**，永远不是候选。

7. **源码引用必须点名一个真的存在的构件**（**2026-10-08 改口径**：由"必须落在第 `NN` 行"
   改成"**按符号**"；改动的原规则、阻塞、授权与红线状态记录在
   `docs/DEVELOPMENT_LEDGER.md` 的当轮条目里）：本表里每一处 `` `源码.rs:NN` `` /
   `` `界面.slint:NN` ``，若**紧邻**它有一个**以代码片段开头**的括注
   （`` …`ids.rs:26`（`PPQ=960`）… ``），则该括注里的**第一个**反引号片段就是它点名的
   构件；守卫检查**该构件在目标文件里存在**（任意一行），**不再**要求它落在 `NN` 那一行：

   - **符号是判据**：构件被删除或被改名 ⇒ 红（"引用的对象没了"是真腐烂）；
   - **行号是提示**：符号对、行号漂了（含越过文件末尾）⇒ **不红**，只进 `[ok]` 行的
     "行号已漂移"计数。

   **为什么改**（旧口径实测的代价）：行号是**位置**，不是**身份**。任何在引用点之前插入
   代码的切片都会让一批行号静默变假，而修法（按新行号手改文档）与代码改动一一绑定，
   下一轮还会漂 —— 实测：本次在 `crates/yeban-app/src/host.rs` 里加一条能力之后，
   3 个锚点（`wire_input` / `Action::Undo` / `on_undo_step`）整体下移，5 条引用立刻变红；
   而按旧口径"修好"它们只能靠删既有注释来凑零行（净增量最小 +4 行）。改成按符号之后，
   **抓引用腐烂的能力保留**（删 / 改名仍然红），"代码长了就红"这条噪音消失。
   旧口径落规则那一刻的读数（12 处错、0 处假红）是历史真话，留在账本里不改。

   **为什么只认"紧邻的、以代码开头的括注"**：构件名与行号的绑定必须是**结构**的。
   本仓库试过"把同行散文里的符号名映射到行号"，在活文档上产出 24/27 处假红（见判据 6）；
   而紧邻括注里的第一个代码片段是作者**主动**给出的命名。拿它去目标文件里核对，落这条规则时
   实测：120 处引用里核对 33 处、其中 12 处为真错、**0 处假红**；其余 87 处按下列边界跳过。
   这 4 个数是**落规则那一刻**的读数，不是常数 —— `[ok]` 行每次打印**当前**的
   "已核对 / 跳过"两数（文档一改就会动）。

   **本条诚实的边界（判断不了的一律跳过并计数，不假装通过）**：
   ① 路径不能在工作树里**按仓库根**唯一定位的 —— 裸文件名（`commit.rs:342`）、crate 相对路径
      （`src/lib.rs:73`）、上游路径（`i-slint-core-*/item_tree.rs`）⇒ 跳过。判据**不做**
      "按 crate 猜"的解析：裸文件名与 crate 相对路径一律不绑，**哪怕该文件名在树里只出现一次**
      （实测：`phase-status.md` / `gate-status.md` 的 `host.rs:130-140` 就是这一类，工作树里只有
      `crates/yeban-app/src/host.rs` 一个候选，但本规则仍不认它 ⇒ **它挡不住这类引用的回归**，
      本切片只能手工核对后修正）。但 `` `crates/` `` / `` `docs/` `` / `` `schemas/` `` /
      `` `scripts/` `` / `` `spikes/` `` / `` `assets/` `` 开头的路径**必须**存在，
      不存在即红（文件被删/改名是真错误）；
   ② 引用旁边没有"以代码片段开头/结尾的括注"的 —— 纯 `foo.rs:NN`，或括注是散文
      （`` （4 个场景，投影自演示工程的 `scenes`） ``）⇒ 跳过。散文括注里的词是**描述**，
      不是命名；把它当构件名会误判（实测：`scene.rs:38,56` 的括注里 `scenes` 一词
      属于说明句，指错对象的是提取器而不是文档）；
   ③ 括注的第一个代码片段抽不出标识符（纯数字 / 标点）⇒ 跳过；
   ④ **射程 = 本表 + `gate-status.md` + `phase-status.md`**（本切片由"只读本表"扩到这两张
      兄弟活表，见 `SOURCE_CITATION_DOCS`；为什么扩在**本脚本**而不是那两张表各自的守卫里，
      见该常量的注释）。扩射程前实测：这两张表里的源码行引用**同样在烂** ——
      `phase-status.md` 的 `input.rs:219-225` 点名 `View::Session` / `View::Arrangement`
      （实际在 `528-532`）、`piano_roll.slint:68-70` 点名三个 `accessible-*`（实际在 `77-79`）、
      `host.rs:130-140` 点名"只注入可见窗口"（实际在 `157-184`）、`gate-status.md` 的
      `host.rs:130-140` 同理。其中 `input.rs` 那处正是②认的"紧邻括注"形态 ⇒ **规则一上就能抓**；
      `host.rs:130-140` 属边界①（裸文件名）⇒ **本规则够不到**，只能手工核对。够不到的一律
      计数、不假装通过：`[ok]` 行按表打印"核对 / 跳过"两个数。

   **为什么没有顺手把绑定器也放宽**（本切片实测，避免下一个人重做这个实验）：
   ① "同子句里引用前后第一个代码片段"这种松绑定 ⇒ 12 个候选里**手核出 7 个假红**
      （取到的是相邻散文里的别的片段，例如 `scene.rs:121`、`render.rs:6,10`），与判据 6
      记下的 24/27 假红同族；② 真正紧的"紧随其后、中间只有空白"一档，在三张活表上只多出
      **5** 处绑定、0 处假红 —— 样本太薄，不足以改判据定义。故本切片只放宽**射程**（同一手法）。

   **它能证明什么、不能证明什么**：它只能证明"作者点名的那个构件的标识符确实出现在被引行"，
   是**下界**。同一处引用点名多个构件时，只要有一个在，就算过 —— 它抓的是"整段漂走 / 指到
   无关行"这类腐烂，不保证每一行的语义都对。

8. **负存在断言必须真的不存在**（2026-10-22 新增；`:143` 的教训，也是本表**最危险**的一类错）：
   表里若用 `` `yeban-*` `` crate 断言"**没有任何工作区内消费者** / **无消费者**"，守卫**现算**
   `crates/*/Cargo.toml` 里依赖它的**别的** crate 数：> 0 且同一行后文没有
   `为假 / 过期 / 不成立` 的撤回（或该句写成"此前…"的历史句）⇒ 红。
   **只判 > 0，不做精确计数**：现有更正里的"实测 6 处"与 `grep -rn` 数出的 9 行口径本来就不同，
   精确计数会造出新的假话。第 324 条的原形就是这一族 —— "有依赖写成没依赖"会让人重写一个
   已经存在的东西。

9. **README 与九语 ch10 的工具数 / 索引集合须等于注册表**（T-FIX-2019466，审计 218 r2）：
   `README.md` / `README.zh-CN.md` 声明的 MCP 工具数、九语
   `ch10-entry-points.tex` 索引区声明数（小节标题 / 生成注释 / caption / 表头 /
   正文 `\\textbf{N}`）与索引表工具名集合（LaTeX `\\_` 转义形态），必须等于
   `tools.rs` 注册表（`TOOL_COUNT` 与 `spec_id`/`name` 名字集）。此前三处同错
   （README 与 ch10 停在 55、索引缺 `yeban_cleanup_unused_assets`）而守卫全绿，
   是因为判据 5 的射程只有活表、判据 8 只对注册表与 schema。解析不到声明数 /
   索引行一律响亮报红，不跳过。

## 为什么"分类"是机器算的而不是人填的

分类由 `classify()` 从四侧标记**唯一确定**，不写在表里（表列固定为六列）。
这样"分类"与"四侧标记"不可能互相矛盾 —— 也就没有第二个可漂移的口径。

用法:
    python3 scripts/gates/check_feature_alignment.py
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from check_docs_links import check_live_table_evidence  # noqa: E402

REPO = Path(__file__).resolve().parents[2]
TABLE = REPO / "docs/ledger/feature-alignment.md"
SCHEMA = REPO / "schemas/mcp-tools.schema.json"
OPS_SCHEMA = REPO / "schemas/ops.schema.json"
METHODS = REPO / "crates/yeban-ui-mcp/src/methods.rs"
#: 工具数的**注册表侧**读数：`TOOL_COUNT` / `DOCUMENTED_TOOL_COUNT` / `EXTENSION_TOOL_COUNT`
#: 三个常量在同一个文件里（`tools.rs`），schema 的 enum 是契约侧读数。两者必须相等 ——
#: 此前只有 cargo 判据（`TOOLS.len() == TOOL_COUNT`）守注册表内部，**没有任何纯 Python 守卫**
#: 把"注册表涨了、schema 没跟"或"文档手抄数没跟"这三方拉平（T-FIX-2083）。
TOOLS_RS = REPO / "crates/yeban-mcp/src/tools.rs"
CRATES = REPO / "crates"

#: 四侧标记的允许取值（首词）。
SYSTEM_MARKS = ("已实现", "部分", "计划", "无")
SIDE_MARKS = ("有", "部分", "无")
#: 单元格内部的**全角**分隔符（因此单元格里不会出现半角竖线，markdown 表格不会被切坏）。
CELL_SEP = "｜"
#: 缺口列的允许状态词。
ALLOWED_STATUS = (
    "四方齐全",
    "PENDING",
    "未到期",
    "有意不做",
    "人类决策中",
    "待接线",
    "未核查",
)
#: 十个对齐分类（顺序 = 汇总里的顺序）。
CATEGORIES = (
    "四方齐全",
    "系统+GUI+MCP（TUI无）",
    "系统+GUI+TUI（MCP无）",
    "系统+MCP+TUI（GUI无）",
    "系统+GUI（MCP、TUI无）",
    "系统+MCP（GUI、TUI无）",
    "系统+TUI（GUI、MCP无）",
    "仅系统",
    "仅计划（系统也未实现）",
    "前端独有（系统没有）",
)

#: 表里允许出现的名字形态：工具名与方法名。
#: ⭐ 规格名例外：`synthesize_singing` / `svs_job` 的名字由 SVS Phase 1
#: 规格定（跨线契约），不带 `yeban_` 前缀；`get_song_overview` 的名字由
#: 整曲总览设计稿 §8.1/§12 定（跨线契约名），同样不带前缀；
#: `compare_song_snapshots` 的名字由同一设计稿 §11 定，同样不带前缀。
#: 判据 1 要求 schema 里的每个工具名都在表里出现，因此正则必须认这四条，
#: 否则任何规格名的工具都过不了本守卫。例外只此四条（与
#: `crates/yeban-mcp/src/tools.rs` 注册判据同步）。
TABLE_TOOL_RE = re.compile(r"yeban_[a-z_]+|synthesize_singing|svs_job|get_song_overview|compare_song_snapshots|slice_audio|polish_vocal|audio_to_midi")
#: ⚠ 两侧的边界都是**承重**的：`crates/yeban-app/ui/dialogs/undo_tree_modal.slint` 与
#: `ui/transport.slint` 这类**文件路径**也含 `ui/<片段>`，朴素的 `ui/[a-z_]+` 会把
#: `ui/dialogs` / `ui/sidebar` / `ui/transport` 当成"方法名"，于是判据 2 会把真实存在的
#: 路径片段判成"真实名字"（假绿），而判据 1 又会把路径当成一条方法去要求点名（假红）。
#: `(?<![/\w-])` 让 `a/ui/b` 里的 `ui/b` 不参与匹配；`(?![.\w/])` 让 `ui/x.slint` 与
#: `ui/console/...` 不参与匹配。而 `` `ui/tree` `` / `"ui/tree"` / `ui/tree`（词尾）仍然匹配。
TABLE_METHOD_RE = re.compile(r"(?<![/\w-])ui/[a-z_]+(?![.\w/])")
#: 缺口列的三件套（**按序**，各自非空）。
#: ⚠ 状态词后面常常跟一句括注（`未到期（多实例是 v1.1+ 范围）`），因此字符类要把
#: 全角/半角括号也排除掉，否则 `状态` 会捕获成 `未到期（多实例是` 并被判为非法状态词。
STATUS_CHARS = r"[^\s；|（）()]+"
GAP_RE = re.compile(r"原因：(?P<reason>.+?)；计划：(?P<plan>.+?)；状态：(?P<status>" + STATUS_CHARS + r")")
STATUS_RE = re.compile(r"状态：(" + STATUS_CHARS + r")")
#: 汇总行：`- 四方齐全：15 行` 与 `- **合计：98 行**`。
TOTAL_RE = re.compile(r"^- \*\*合计：(\d+) 行\*\*$")

#: 索引：`docs/README.md` 的文档目录表。
INDEX = REPO / "docs/README.md"
#: **活文档**（数字是当下的声明）：索引 + 四张表。
#: `docs/DEVELOPMENT_LEDGER.md` 与 `docs/ledger/*-notes.md` 是**带日期的测量记录**
#: （"当轮测得 66 行"是那一刻的真话），按纪律不得改写，故不参与第 5 条对账。
LIVE_DOCS = (
    INDEX,
    TABLE,
    REPO / "docs/ledger/gate-status.md",
    REPO / "docs/ledger/phase-status.md",
    REPO / "docs/ledger/human-decisions.md",
)

#: 第 5 条：手抄副本的形态（各实测出现过一次）。
#: ⚠ 只认这五种**精确**形态，不做泛化的"任意 `N 行`"匹配 —— 表格里 `STYLE_PRESETS` 4 项 /
#: `MODES` 12 项 这类**别的**计数若被顺手当成行数，守卫会静默地判错对象。
#: 标题 `（系统 / UI / MCP，70 行）`（本表）、索引 `66 行功能`（`docs/README.md`）。
DECLARED_TITLE_ROWS_RE = re.compile(r"，\s*(\d+)\s*行）")
DECLARED_FEATURE_ROWS_RE = re.compile(r"(\d+)\s*行功能")
#: §4 的纪律句 `本表有 1 行是 未核查`（见 §16）。
DECLARED_UNCHECKED_RE = re.compile(r"本表有\s*(\d+)\s*行是")
#: 本脚本 `[ok]` 行打印的另外两个数字。当前活文档里没人手抄它们（实测 0 处），
#: 但它们是同一台机器算出来的同一族数字 —— 一旦有人手抄，就必须对得上。
DECLARED_TOOLS_RE = re.compile(r"(\d+)\s*个 MCP 工具")
DECLARED_METHODS_RE = re.compile(r"(\d+)\s*条 ui 方法")

#: 判据 9（T-FIX-2019466）：README 双语与九语 ch10 的工具数 / 索引集合对账。
#: README 只认**粗体总数声明**形态（`**55 MCP tools**` / `**55 个 MCP 工具**`）——
#: 正文里的子集计数（`4 个 MCP 工具（yeban_list_presets…）`）不是总数声明，
#: 朴素形态会把它误判成总数（实测假红）。
README_TOOLS_RE = re.compile(r"\*\*(\d+)\s+MCP tools\*\*")
README_ZH_TOOLS_RE = re.compile(r"\*\*(\d+)\s*个 MCP 工具\*\*")
README_FILES = (REPO / "README.md", REPO / "README.zh-CN.md")
MANUAL_LANGS = ("zh", "en", "de", "es", "fr", "ja", "ko", "pt-BR", "ru")
CH10_FILES = tuple(
    REPO / f"docs/manual-latex/user-guide/{lang}/chapters/ch10-entry-points.tex"
    for lang in MANUAL_LANGS
)
#: ch10 正文声明数形态：`\textbf{56}` / `\textbf{56 个}`（表头同形态一并命中）。
CH10_TEXTBF_COUNT_RE = re.compile(r"\\textbf\{(\d+)")
#: ch10 索引表行：`\texttt{yeban\_open\_project}`（下划线 LaTeX 转义）。
CH10_INDEX_NAME_RE = re.compile(r"\\texttt\{([a-z]+(?:\\_[a-z]+)+)\}")
CH10_INDEX_LABEL = "tab:ch10-tool-index"

#: 判据 5（2026-10-22 扩展）：本表数据行里的三类手抄读数。
#: ⚠ 只认这三种**带单位**的形态；`命中 N` / `N 处` / `N 行` 单位混杂（行 / 文件 / 出现次数），
#: 先不纳入 —— 实测同一条 `grep -rn` 的 9 行与文献里的"6 处"口径不同，精确计数会造出新的假话。
METHOD_CLAIM_RE = re.compile(r"(\d+)\s*\**\s*条\s*方法")
#: 更正文里的现行读数（`今天实测 **17** 条`）。旧句里的 `当轮实测为 16 条` 不算（有"为"）。
METHOD_READING_RE = re.compile(r"实测\s*\**\s*(\d+)\s*\**\s*条")
VARIANT_CLAIM_RE = re.compile(r"(\d+)\s*\**\s*个\s*(?:`Op`\s*)?变体")
VARIANT_READING_RE = re.compile(r"实测\s*\**\s*(\d+)\s*\**\s*个\s*(?:顶层\s*)?(?:`Op`\s*)?变体")
#: `` `grep -c "pat" path` = **8** ``：只认**带路径**的 `-c` 形态（不带路径的半条命令不猜）。
GREP_COUNT_CLAIM_RE = re.compile(
    r'grep -c\s+"(?P<pattern>[^"]+)"\s+(?P<path>[A-Za-z0-9_./-]+)`?\s*=\s*\**\s*(?P<count>\d+)'
)

#: 判据 7 的历史更正标记（出现在引用**之后** ⇒ 这一行在记录一次移动，不是主张现状）。
CITATION_HISTORY_RE = re.compile(r"旧记|更正|更正为|现位于|为假|过期|不成立")

#: 判据 8：负存在断言的形态（`yeban-*` crate + "没有任何工作区内消费者 / 无消费者"）。
#: 这是 `:143` 的教科书例，也是第 324 条的原形：把"有依赖"写成"没依赖"。
NEGATIVE_CLAIM_RE = re.compile(
    r"`(?P<crate>yeban-[a-z0-9-]+)`[^。；\n]{0,12}?(?P<claim>没有任何工作区内消费者|无消费者)"
)
#: 同一行后文的**撤回**（"为假 / 过期 / 不成立"）⇒ 旧句是历史记录，不判红。
RETRACTION_RE = re.compile(r"为假|过期|不成立")

#: 行数区间（任务书建议 40–70；给"加一行不用同时改守卫"留出空间）。
# 上限从 70 放宽到 80（负责人授权的自主决策，第 164 轮）: 工具集从 15 增到 16（D56 诊断导出），
# 新工具**必须**在矩阵里点名（否则判据自己会报"有工具却没人管它"），所以行数会持续增长。
# 这个区间的作用是抓"误删/误增整块"，不是精确值，故放宽不削弱它。
MIN_ROWS, MAX_ROWS = 40, 140  # 表随落地功能自然增长；四方改造后上调上限留余量

#: 判据 3 的"同一能力"归一化名的**最小长度**。比它短的名字（实测活表里只有 `走带` 一个，
#: 归一化后 2 字符）太容易"被别的名字包含" ⇒ 按构造跳过，不拿它去制造假红。
CAPABILITY_KEY_MIN = 4

#: ⚠ 表格单元格里用 `\|` 转义竖线时不能切错（照 `check_phase_status.py` 的口径）。
CELL_SPLIT_RE = re.compile(r"(?<!\\)\|")

#: 只扫这些后缀的源文件（`crates/` 下没有别的文本形态承载工具名/方法名）。
SOURCE_SUFFIXES = (".rs", ".toml", ".slint")

#: 第 6 条：本表里"指向另一张**活表**的行号引用"的靶子。只有**行能被机械定位**的表在射程内 ——
#: 三张表的表行首列都有一个稳定 ID：`HD-nn` / `MUST-GATE-nnn`·`BASELINE-nnn` / `ROAD-*`。
#: ⚠ `feature-alignment.md` 的行首是功能名、没有编号 ⇒ 引用它的行号绑不到某一行，按构造排除。
#: 元组 = （目标表, 表行正则, 该表的 ID 正则）。
CITED_TABLES = (
    (
        REPO / "docs/ledger/human-decisions.md",
        re.compile(r"^\| `(HD-\d+)`"),
        re.compile(r"HD-\d+"),
    ),
    (
        REPO / "docs/ledger/gate-status.md",
        re.compile(r"^\| `((?:MUST-GATE|BASELINE)-\d+)`"),
        re.compile(r"(?:MUST-GATE|BASELINE)-\d+"),
    ),
    (
        REPO / "docs/ledger/phase-status.md",
        re.compile(r"^\| `(ROAD-[\w-]+)`"),
        re.compile(r"ROAD-[\w-]+"),
    ),
)

#: 判据 7：本表里的源码行号引用（只认这两种承载代码的后缀）。
SOURCE_CITATION_RE = re.compile(
    r"(?P<path>[A-Za-z0-9_][A-Za-z0-9_./-]*\.(?:rs|slint))"
    r":(?P<lines>\d+(?:\s*[-–]\s*\d+)?(?:\s*,\s*\d+(?:\s*[-–]\s*\d+)?)*)"
)
#: 括注里的反引号代码片段（`PPQ=960` / `View::Session` / `track-{i}-…-lane`）。
CODE_SPAN_RE = re.compile(r"`([^`]+)`")
#: 代码片段里的标识符（`PPQ=960` ⇒ `PPQ`；`CommitGraph::undo` ⇒ 两个）。
SYMBOL_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
#: 规范 ID 形态（`UI-MCP-002`）不是代码符号，不参与判据 7 的行内匹配。
SPEC_ID_RE = re.compile(r"[A-Z]+-[A-Z0-9-]+")
#: 数字字面量的下划线后缀（`10_000` ⇒ `_000`）不是符号名，同上。
NUMERIC_TAIL_RE = re.compile(r"_?\d[\d_]*")
#: 判据 7 的边界 ④：只有这些**仓库根**前缀下的路径必须存在，不存在即红。
REPO_ROOT_PREFIXES = ("crates/", "docs/", "schemas/", "scripts/", "spikes/", "assets/")

#: 判据 7 的**射程**：本表 + 两张同族活表（2026-10-07 由"只读本表"扩到这里）。
#:
#: **为什么扩在 `check_feature_alignment.py`，而不是 `check_phase_status.py` /
#: `check_gate_status.py`**：判据 7 的**实现**（`SOURCE_CITATION_RE` 提取器 +
#: `named_construct` 绑定器 + 跳过分类 + 计数）**就是这条规则本身**；把射程从本表扩到两张
#: 兄弟表是**数据**变化，不是新规则。落到那两张表各自的守卫里，都要把这套机器**再抄一遍**
#: —— 而本仓库的纪律是"同一事实出现两处，必然有一处是错的"（`check_gate_status.py` 模块
#: 文档原话）。那两张表**各自只有一个表主**，所以无论选哪一张，它都要去读**另一张**表：
#: "脚本名与表的对应"这个看似最强的理由，在需要覆盖**两张**表时对其中一张必然失效。
#: 而本脚本早已为判据 5 读**全部**活文档（`LIVE_DOCS`），跨表读文档在这里不是新事；
#: 判据 7 的"已核对 / 跳过"报数格式也因此保持一致。
#:
#: **没把绑定器一起放宽**的理由（本切片实测）见模块文档判据 7 的边界 ④ 之后那段。
SOURCE_CITATION_DOCS = (
    TABLE,
    REPO / "docs/ledger/gate-status.md",
    REPO / "docs/ledger/phase-status.md",
)


def cells_of(line: str) -> list[str]:
    """把一行 markdown 表格拆成单元格（正确处理 `\\|` 转义）。"""
    body = line.strip()
    if body.startswith("|"):
        body = body[1:]
    if body.endswith("|") and not body.endswith("\\|"):
        body = body[:-1]
    return [cell.strip().replace("\\|", "|") for cell in CELL_SPLIT_RE.split(body)]


def marker_of(cell: str, marks: tuple[str, ...]) -> str | None:
    """取单元格的四侧标记（`<标记>｜...`）；不合形状返回 `None`。"""
    for mark in marks:
        if cell == mark or cell.startswith(mark + CELL_SEP):
            return mark
    return None


class Row:
    """表格里的一行。"""

    def __init__(self, line_no: int, feature: str, system: str, ui: str, mcp: str, tui: str, gap: str) -> None:
        self.line_no = line_no
        self.feature = feature
        self.system = system
        self.ui = ui
        self.mcp = mcp
        self.tui = tui
        self.gap = gap

    @staticmethod
    def _exposed(mark: str) -> bool:
        """该侧标为"有 / 部分"即算暴露。"""
        return mark in ("有", "部分")

    def classify(self) -> str:
        """由四侧标记**唯一确定**分类（不依赖表里任何人写的文字）。"""
        exposed = self._exposed
        system_has = self.system in ("已实现", "部分")
        gui, mcp, tui = self.ui, self.mcp, self.tui
        if self.system == "计划" or (self.system == "无" and not exposed(gui) and not exposed(mcp) and not exposed(tui)):
            return "仅计划（系统也未实现）"
        if self.system == "无":
            return "前端独有（系统没有）"
        if exposed(gui) and exposed(mcp) and exposed(tui):
            return "四方齐全"
        if exposed(gui) and exposed(mcp):
            return "系统+GUI+MCP（TUI无）"
        if exposed(gui) and exposed(tui):
            return "系统+GUI+TUI（MCP无）"
        if exposed(mcp) and exposed(tui):
            return "系统+MCP+TUI（GUI无）"
        if exposed(gui):
            return "系统+GUI（MCP、TUI无）"
        if exposed(mcp):
            return "系统+MCP（GUI、TUI无）"
        if exposed(tui):
            return "系统+TUI（GUI、MCP无）"
        if system_has:
            return "仅系统"
        return "仅计划（系统也未实现）"

    def has_gap(self) -> bool:
        """任一侧标为"无 / 部分"（或系统只到"计划"）⇒ 这一行必须写清三件事。"""
        return (
            self.system != "已实现"
            or self.ui != "有"
            or self.mcp != "有"
            or self.tui != "有"
        )


def capability_key(feature: str) -> str:
    """功能名的**归一化**形态：去掉括注与一切非词符（markdown 星号 / 反引号 / 空白 / 标点）。

    这是判据 3 里"一行一个功能"的推广。逐字相同的检查**只认字面**，于是同一条能力被
    两种写法各写一行时守卫一声不响 —— 实测（本规则落地的这一轮）：本表有
    `**执行**撤销 / 重做（可逆能力对外可调用）`（第 86 行，当时记 UI `部分` / MCP `无` / `PENDING`）
    与 `撤销 / 重做（yeban_undo / yeban_redo + UI 入口）`（第 107 行，记四方齐全）两行，
    指的是**同一条能力**（`ADR-0001 D45` 的同一次落地），四侧标记却相反。
    归一化后 `撤销重做` 被 `执行撤销重做` 包含 ⇒ 认作同一能力，标记必须一致。

    **为什么不做模糊匹配**：本切片实测过"最长公共子串"这一档 —— 阈值放到 5 个字符就
    产出 **30 对**候选（`yeban_*` 工具名共享前缀、`.yeban` 族共享字面），阈值放到 6 仍有 9 对，
    全是假红。故本规则只认**包含**（比公共子串严格得多），并要求被包含的那个名字
    ≥ `CAPABILITY_KEY_MIN` 个字符。
    """
    without_notes = re.sub(r"（[^）]*）|\([^)]*\)", "", feature)
    return re.sub(r"[^0-9A-Za-z\u4e00-\u9fff]+", "", without_notes)


def parse_rows(text: str) -> tuple[list[Row], list[str]]:
    """抽出数据行。判据：第 2 列（系统列）以某个系统标记 + 全角分隔符开头。"""
    rows: list[Row] = []
    problems: list[str] = []
    for index, line in enumerate(text.splitlines(), start=1):
        if not line.startswith("|"):
            continue
        cells = cells_of(line)
        if len(cells) < 6:
            continue
        system = marker_of(cells[1], SYSTEM_MARKS)
        if system is None or CELL_SEP not in cells[1]:
            continue
        rows.append(Row(index, cells[0], system, marker_of(cells[2], SIDE_MARKS) or "", marker_of(cells[3], SIDE_MARKS) or "", marker_of(cells[4], SIDE_MARKS) or "", cells[5]))
    return rows, problems


def schema_tools() -> list[str]:
    """`schemas/mcp-tools.schema.json` 里 `ToolCall.name` 的 enum —— 10 个工具的唯一权威定义。"""
    document = json.loads(SCHEMA.read_text(encoding="utf-8"))
    enum = (
        document["definitions"]["ToolCall"]["properties"]["name"]["enum"]
    )
    return [name for name in enum if isinstance(name, str)]


#: 注册表侧三个计数常量（`tools.rs`）。只认 `pub const X: usize = N;` 这一种写法。
TOOL_COUNT_CONST_RE = re.compile(r"pub const TOOL_COUNT: usize = (\d+);")
DOCUMENTED_TOOL_COUNT_CONST_RE = re.compile(r"pub const DOCUMENTED_TOOL_COUNT: usize = (\d+);")
EXTENSION_TOOL_COUNT_CONST_RE = re.compile(r"pub const EXTENSION_TOOL_COUNT: usize = (\d+);")


def registry_tool_counts() -> tuple[int, int, int] | None:
    """`crates/yeban-mcp/src/tools.rs` 的三个常量：(总数, 规范十工具, 扩展)。

    抽不到任何一个就返回 `None`（口径过期由调用方报红，不在这里 `SystemExit` ——
    本守卫的主职不是解析 Rust）。"""
    text = TOOLS_RS.read_text(encoding="utf-8")
    counts = []
    for pattern in (
        TOOL_COUNT_CONST_RE,
        DOCUMENTED_TOOL_COUNT_CONST_RE,
        EXTENSION_TOOL_COUNT_CONST_RE,
    ):
        matched = pattern.search(text)
        if matched is None:
            return None
        counts.append(int(matched.group(1)))
    return counts[0], counts[1], counts[2]


def tool_count_problems(schema_count: int) -> tuple[list[str], tuple[int, int, int] | None]:
    """判据 8（T-FIX-2083）：工具数的三方读数必须相等且自洽。

    三方：`tools.rs` 的 `TOOL_COUNT` / schema 的 `ToolCall.name.enum` 长度 / 活文档里
    手抄的 `N 个 MCP 工具`（后者沿用判据 5 的 `DECLARED_TOOLS_RE` 对账）。
    自洽：`DOCUMENTED_TOOL_COUNT + EXTENSION_TOOL_COUNT == TOOL_COUNT`。
    任一方涨了而另一方没跟 ⇒ 本守卫变红（这正是"改工具数时守卫变红"的落点）。
    """
    problems: list[str] = []
    counts = registry_tool_counts()
    if counts is None:
        problems.append(
            "`crates/yeban-mcp/src/tools.rs` 里抽不到 `TOOL_COUNT` / `DOCUMENTED_TOOL_COUNT` / "
            "`EXTENSION_TOOL_COUNT` 三个 `pub const … : usize = N;` —— 工具数守卫的解析口径已过期"
        )
        return problems, None
    total, documented, extension = counts
    if documented + extension != total:
        problems.append(
            f"`tools.rs` 的 `DOCUMENTED_TOOL_COUNT`({documented}) + `EXTENSION_TOOL_COUNT`"
            f"({extension}) = {documented + extension}，与 `TOOL_COUNT`({total}) 不等"
        )
    if total != schema_count:
        problems.append(
            f"`tools.rs` 的 `TOOL_COUNT` 是 {total} 个工具，"
            f"`schemas/mcp-tools.schema.json` 的 `ToolCall.name.enum` 是 {schema_count} 个 —— "
            "注册表与契约不同步（涨工具数时必须同时改 schema，否则本守卫变红）"
        )
    return problems, counts


def registry_tool_names() -> list[str]:
    """`tools.rs` 注册表名字集：`TOOLS` 里每条 `spec_id: "…", name: "…"` 的 name。

    与 ch10 索引表上方源码注释里登记的生成命令同一提取口径。抽不到就返回空表，
    由调用方响亮报红（解析口径过期），不在这里跳过。
    """
    text = TOOLS_RS.read_text(encoding="utf-8")
    return re.findall(r'spec_id:\s*"[^"]+",\s*\n\s*name:\s*"([^"]+)"', text)


def declared_tool_surface_problems(
    counts: tuple[int, int, int] | None,
) -> tuple[list[str], int]:
    """判据 9（T-FIX-2019466）：README 与九语 ch10 声明须等于注册表。

    返回 (problems, 已核对声明处数)。`counts` 为 None 时判据 8 已报红，这里不重复。
    解析不到声明数 / 索引行一律报红 —— 静默跳过正是本条要堵的盲区。
    """
    problems: list[str] = []
    checked = 0
    if counts is None:
        return problems, checked
    total, documented, extension = counts
    allowed = {total, documented, extension}

    registry_names = registry_tool_names()
    if len(registry_names) != total or len(set(registry_names)) != total:
        problems.append(
            f"`tools.rs` 注册表名字集抽到 {len(registry_names)} 条"
            f"（去重 {len(set(registry_names))}），与 `TOOL_COUNT`({total}) 不等 —— "
            "注册表解析口径已过期"
        )
        return problems, checked
    registry_set = set(registry_names)

    # ---- README 双语声明数 -------------------------------------------------
    for path, pattern in (
        (README_FILES[0], README_TOOLS_RE),
        (README_FILES[1], README_ZH_TOOLS_RE),
    ):
        rel = path.relative_to(REPO)
        if not path.exists():
            problems.append(f"`{rel}` 不存在 —— README 工具数无从对账")
            continue
        found = 0
        for line_no, line in enumerate(
            path.read_text(encoding="utf-8").splitlines(), start=1
        ):
            for matched in pattern.finditer(line):
                found += 1
                checked += 1
                declared = int(matched.group(1))
                if declared != total:
                    problems.append(
                        f"`{rel}:{line_no}` 声明 MCP 工具数 {declared}，"
                        f"与注册表 `TOOL_COUNT` 期望 {total} 不等"
                    )
        if found == 0:
            problems.append(
                f"`{rel}` 里抽不到 MCP 工具数声明（形态 `{pattern.pattern}`）—— "
                "解析口径已过期，不得跳过"
            )

    # ---- 九语 ch10 声明数 + 索引集合 ---------------------------------------
    for path in CH10_FILES:
        rel = path.relative_to(REPO)
        if not path.exists():
            problems.append(f"`{rel}` 不存在 —— ch10 工具索引无从对账")
            continue
        lines = path.read_text(encoding="utf-8").splitlines()

        # 正文 / 表头 `\textbf{N}` 声明数：实测九语均为总数形态。
        textbf_found = 0
        for line_no, line in enumerate(lines, start=1):
            for matched in CH10_TEXTBF_COUNT_RE.finditer(line):
                textbf_found += 1
                checked += 1
                declared = int(matched.group(1))
                if declared != total:
                    problems.append(
                        f"`{rel}:{line_no}` 声明 MCP 工具数 {declared}，"
                        f"与注册表 `TOOL_COUNT` 期望 {total} 不等"
                    )
        if textbf_found == 0:
            problems.append(
                f"`{rel}` 里抽不到 `\\textbf{{N}}` 工具数声明 —— 解析口径已过期"
            )

        # 索引区：label 所在 caption 行、其前最近的 subsection、其后 longtable 结束。
        label_at = next(
            (i for i, line in enumerate(lines) if CH10_INDEX_LABEL in line), None
        )
        if label_at is None:
            problems.append(
                f"`{rel}` 里找不到索引表 label `{CH10_INDEX_LABEL}` —— 索引区无从对账"
            )
            continue
        subsection_at = next(
            (
                i
                for i in range(label_at, -1, -1)
                if lines[i].lstrip().startswith("\\subsection{")
            ),
            None,
        )
        end_at = next(
            (
                i
                for i in range(label_at, len(lines))
                if "\\end{longtable}" in lines[i]
            ),
            None,
        )
        if subsection_at is None or end_at is None:
            problems.append(
                f"`{rel}` 索引区结构不完整（subsection={subsection_at}，"
                f"end{{longtable}}={end_at}）—— 解析口径已过期"
            )
            continue

        # 声明数行：小节标题 / 生成注释 / caption / 表头 multicolumn。
        # 其中的每个整数只能是总数 / 核心数 / 扩展数，且总数至少出现四处
        # （标题、注释、caption、表头各一）—— 少于四处说明某一处声明被删或改形。
        total_mentions = 0
        for i in range(subsection_at, end_at):
            line = lines[i]
            if not (
                i == subsection_at
                or line.lstrip().startswith("% (")
                or "\\caption{" in line
                or "\\multicolumn" in line
            ):
                continue
            # 剥离结构数字：`\multicolumn{2}` 的列数、`\label{tab:ch10-…}` 的章号
            # 不是声明数（朴素全行取数实测九语各 3 处假红）。
            scrubbed = re.sub(r"\\multicolumn\{\d+\}|\\label\{[^}]*\}", "", line)
            numbers = [int(n) for n in re.findall(r"\d+", scrubbed)]
            if not numbers:
                problems.append(
                    f"`{rel}:{i + 1}` 索引声明行抽不到数字：{line.strip()[:60]}"
                )
                continue
            checked += 1
            total_mentions += numbers.count(total)
            for declared in numbers:
                if declared not in allowed:
                    problems.append(
                        f"`{rel}:{i + 1}` 索引区声明数 {declared}，不在注册表"
                        f"总数/核心/扩展 {sorted(allowed)} 之内（期望总数 {total}）"
                    )
        if total_mentions < 4:
            problems.append(
                f"`{rel}` 索引区总数 {total} 只出现 {total_mentions} 处"
                "（标题/注释/caption/表头应各一处）—— 声明缺失或改形"
            )

        # 索引表工具名集合（`\texttt{yeban\_…}` 还原下划线后与注册表比对）。
        index_names: list[str] = []
        for i in range(label_at, end_at):
            for matched in CH10_INDEX_NAME_RE.finditer(lines[i]):
                index_names.append(matched.group(1).replace("\\_", "_"))
        checked += 1
        if not index_names:
            problems.append(f"`{rel}` 索引表里抽不到工具名行 —— 解析口径已过期")
            continue
        if len(index_names) != len(set(index_names)):
            problems.append(
                f"`{rel}` 索引表有重复工具名"
                f"（{len(index_names)} 行、去重 {len(set(index_names))}）"
            )
        for name in sorted(registry_set - set(index_names)):
            problems.append(
                f"`{rel}` 索引表缺注册表工具 `{name}`"
                f"（期望 {total} 个、实际 {len(set(index_names))} 个）"
            )
        for name in sorted(set(index_names) - registry_set):
            problems.append(
                f"`{rel}` 索引表有注册表外工具名 `{name}`"
                f"（期望 {total} 个、实际 {len(set(index_names))} 个）"
            )

    return problems, checked


def method_names() -> list[str]:
    """`crates/yeban-ui-mcp/src/methods.rs` 里 `MethodSpec.name` 引用的常量值 —— 14 条方法。"""
    text = METHODS.read_text(encoding="utf-8")
    constants = dict(re.findall(r'pub const (METHOD_[A-Z_]+): &str = "(ui/[a-z_]+)";', text))
    if not constants:
        raise SystemExit("methods.rs 里一条 `pub const METHOD_* = \"ui/...\"` 都没抽到 —— 解析口径已过期")
    used = re.findall(r"name: (METHOD_[A-Z_]+),", text)
    return [constants[name] for name in used if name in constants]


def crate_tokens() -> tuple[set[str], set[str]]:
    """把 `crates/` 下全部源码里出现的 `yeban_*` 与 `ui/*` 名字收集起来（判据 2 的"真实存在"）。"""
    tools: set[str] = set()
    methods: set[str] = set()
    for path in CRATES.rglob("*"):
        if not path.is_file() or path.suffix not in SOURCE_SUFFIXES:
            continue
        try:
            text = path.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        tools.update(TABLE_TOOL_RE.findall(text))
        methods.update(TABLE_METHOD_RE.findall(text))
    return tools, methods


def parse_summary(text: str) -> tuple[dict[str, int], int | None]:
    """解析 §1 的十类计数与合计。"""
    summary: dict[str, int] = {}
    for category in CATEGORIES:
        pattern = re.compile(r"^- " + re.escape(category) + r"：(\d+) 行$")
        for line in text.splitlines():
            matched = pattern.match(line)
            if matched:
                summary[category] = int(matched.group(1))
    total = None
    for line in text.splitlines():
        matched = TOTAL_RE.match(line)
        if matched:
            total = int(matched.group(1))
    return summary, total


def table_row_lines(path: Path, row_re: re.Pattern[str]) -> dict[str, int]:
    """表里每个 ID 的**行号**（`ID -> 行号`）。表行 = 以 `|` 开头且首列就是那个 ID。"""
    return {
        matched.group(1): lineno
        for lineno, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1)
        if (matched := row_re.match(line))
    }


def cited_line_numbers(spec: str) -> set[int]:
    """把 `NN` / `NN-MM` / `NN,MM` 解析成行号集合（半角 `-` 与全角 `–` 都算区间）。"""
    numbers: set[int] = set()
    for part in spec.split(","):
        part = part.strip()
        span = re.match(r"^(\d+)\s*[-–]\s*(\d+)$", part)
        if span:
            numbers.update(range(int(span.group(1)), int(span.group(2)) + 1))
        elif part.isdigit():
            numbers.add(int(part))
    return numbers


def cross_reference_problems(text: str, citing: Path) -> tuple[list[str], int]:
    """第 6 条：本表的行号交叉引用必须指向它**点名的那一行**。

    认的形态是 `` `目标:NN` `` 与 `` `目标` 第 NN 行 ``。绑定**只认结构**：同行必须**恰好**
    出现一个属于目标表的 ID；0 个（引用散文/源码行）或 ≥2 个（绑不住是哪一个）⇒ 跳过，不猜。
    同行对同一目标给出**两个以上不同行号** ⇒ 那是在记录"移动"，按构造整行豁免（见模块文档）。
    """
    problems: list[str] = []
    checked = 0
    lines = text.splitlines()
    for target, row_re, id_re in CITED_TABLES:
        rows = table_row_lines(target, row_re)
        relative = target.relative_to(REPO)
        citation_re = re.compile(
            r"`?(?:[\w./-]*/)?" + re.escape(target.name)
            + r"`?\s*(?::\s*(\d+(?:\s*[-–]\s*\d+)?(?:\s*,\s*\d+(?:\s*[-–]\s*\d+)?)*)"
            + r"|第\s*(\d+)\s*行)"
        )
        for lineno, line in enumerate(lines, 1):
            matches = list(citation_re.finditer(line))
            if not matches:
                continue
            identifiers = sorted(set(id_re.findall(line)))
            if len(identifiers) != 1:
                continue
            ident = identifiers[0]
            actual = rows.get(ident)
            if actual is None:
                continue
            stated_lines: set[int] = set()
            for matched in matches:
                stated_lines |= cited_line_numbers(matched.group(1) or matched.group(2))
            if len(stated_lines) != 1:
                continue
            stated = stated_lines.pop()
            checked += 1
            if stated != actual:
                problems.append(
                    f"{citing.relative_to(REPO)}:{lineno} 的行号引用 `{relative}:{stated}` "
                    f"指向 `{ident}`，但 `{ident}` 实际在第 {actual} 行"
                )
    return problems, checked


def _parenthetical_after(text: str, end: int) -> str | None:
    """引用结束处之后**紧邻**的括注内容（跳过引用自身的收尾反引号与空白）。"""
    cursor = end
    if cursor < len(text) and text[cursor] == "`":
        cursor += 1
    while cursor < len(text) and text[cursor] in " \t":
        cursor += 1
    if cursor >= len(text) or text[cursor] not in "（(":
        return None
    opener = text[cursor]
    closer = "）" if opener == "（" else ")"
    depth = 0
    for scan in range(cursor, len(text)):
        if text[scan] == opener:
            depth += 1
        elif text[scan] == closer:
            depth -= 1
            if depth == 0:
                return text[cursor + 1 : scan]
    return None


def _parenthetical_before(text: str, start: int) -> str | None:
    """引用开始处之前**紧邻**的括注内容（跳过引用自身的起始反引号与空白）。"""
    cursor = start
    if cursor > 0 and text[cursor - 1] == "`":
        cursor -= 1
    while cursor > 0 and text[cursor - 1] in " \t":
        cursor -= 1
    if cursor == 0 or text[cursor - 1] not in "）)":
        return None
    closer = text[cursor - 1]
    opener = "（" if closer == "）" else "("
    depth = 0
    for scan in range(cursor - 1, -1, -1):
        if text[scan] == closer:
            depth += 1
        elif text[scan] == opener:
            depth -= 1
            if depth == 0:
                return text[scan + 1 : cursor - 1]
    return None


def named_construct(text: str, start: int, end: int) -> str | None:
    """引用 `[start, end)` 紧邻括注里点名的构件（第一个代码片段）；认不出返回 `None`。

    只认**以代码片段开头**（后置括注）或**以代码片段结尾**（前置括注）的括注：
    散文括注（`` （4 个场景，投影自演示工程的 `scenes`） ``）不构成命名，按构造跳过 ——
    那是**描述**而不是构件名，拿它去核对被引行只会误判。
    """
    after = _parenthetical_after(text, end)
    if after is not None and after.lstrip().startswith("`"):
        spans = CODE_SPAN_RE.findall(after)
        return spans[0] if spans else None
    before = _parenthetical_before(text, start)
    if before is not None and before.rstrip().endswith("`"):
        spans = CODE_SPAN_RE.findall(before)
        return spans[-1] if spans else None
    return None


def source_line_problems(path: Path) -> tuple[list[str], int, int, int, int]:
    """判据 7：射程内**每一张**活表的源码引用必须点名一个**真的存在**的构件。

    返回 `(问题列表, 已核对处数, 按构造跳过处数, 历史更正的行号漂移数, 附录未判数)`。
    跳过的一律**不假装通过**：路径不能唯一定位、旁边没有代码括注、括注抽不出标识符 ——
    三类都计入跳过并在 `[ok]` 行报数。

    **符号是判据**：构件在目标文件里**任意一行**存在即算存在（删 / 改名 ⇒ 红）。
    **行号对非历史引用也是判据**（2026-10-22 升级）：数据行里没有历史更正标记
    （`旧记 / 更正 / 现位于 / 为假 / 过期 / 不成立`）、且同一路径只出现一个行号时，
    行号与符号不重合 ⇒ 红。附录 / 散文是带日期的记录（`AGENTS.md` §6），行号不判红，
    但**每次都计数并打印**（`[ok]` 行的"附录 X 处未判"）—— 不让它变成"附录可以永久腐烂
    而没人知道"。
    """
    problems: list[str] = []
    checked = 0
    skipped = 0
    hints = 0
    appendix_unjudged = 0
    text = path.read_text(encoding="utf-8")
    citing = path.relative_to(REPO)
    for matched in SOURCE_CITATION_RE.finditer(text):
        lineno = text[: matched.start()].count("\n") + 1
        path = matched.group("path")
        spec = matched.group("lines")
        target = REPO / path
        if not target.is_file():
            # 只有仓库根前缀下的路径必须存在；裸文件名 / crate 相对路径（`src/lib.rs`）
            # 在工作树里有多个同名文件，绑到哪一个都是猜 ⇒ 跳过。
            if path.startswith(REPO_ROOT_PREFIXES):
                checked += 1
                problems.append(
                    f"{citing}:{lineno} 的源码行引用 `{path}:{spec}` 找不到文件"
                    f"（`{path}` 不在工作树里）"
                )
            else:
                skipped += 1
            continue
        construct = named_construct(text, matched.start(), matched.end())
        if construct is None:
            skipped += 1
            continue
        symbols = [
            symbol
            for symbol in SYMBOL_RE.findall(construct)
            if not SPEC_ID_RE.fullmatch(symbol) and not NUMERIC_TAIL_RE.fullmatch(symbol)
        ]
        if not symbols:
            skipped += 1
            continue
        checked += 1
        source = target.read_text(encoding="utf-8", errors="ignore").splitlines()
        cited = cited_line_numbers(spec)
        named = " / ".join(f"`{symbol}`" for symbol in symbols)

        def mentioned(symbol: str, line_text: str) -> bool:
            """该行里是否出现这个标识符（按**词边界**，免得 `undo` 命中 `undoable`）。"""
            return re.search(r"\b" + re.escape(symbol) + r"\b", line_text) is not None

        # **符号是判据**：构件必须在文件里存在（哪一行都行）。
        present = {
            index
            for index, line_text in enumerate(source, 1)
            if any(mentioned(symbol, line_text) for symbol in symbols)
        }
        if not present:
            problems.append(
                f"{citing}:{lineno} 的源码引用 `{path}:{spec}` 点名 {named}，"
                f"但 `{path}` 里没有它（构件被删除或被改名）"
            )
            continue
        if cited & present:
            continue
        # 行号与符号不重合：先把"历史记录"与"附录"分出来，剩下的才是活声明。
        line_start = text.rfind("\n", 0, matched.start()) + 1
        line_end = text.find("\n", matched.end())
        if line_end == -1:
            line_end = len(text)
        line_text = text[line_start:line_end]
        if not line_text.lstrip().startswith("|"):
            # 附录 / 散文：带日期的记录，行号不判红；但计数，防止永久腐烂。
            appendix_unjudged += 1
            continue
        tail = text[matched.end():line_end]
        same_path_specs = {
            other.group("lines")
            for other in SOURCE_CITATION_RE.finditer(line_text)
            if other.group("path") == path
        }
        if CITATION_HISTORY_RE.search(tail) or len(same_path_specs) >= 2:
            # 同一行给出旧号与现号（或带"旧记/更正"）⇒ 这一行在记录一次移动，整行豁免。
            hints += 1
            continue
        nearest = min(present, key=lambda n: min(abs(n - c) for c in cited)) if cited else min(present)
        problems.append(
            f"{citing}:{lineno} 的**非历史**源码引用 `{path}:{spec}` 点名 {named}，"
            f"但第 {spec} 行没有它（与所引行号最接近的 token 出现处在第 {nearest} 行，"
            "模糊匹配、仅供定位，不是构件所在行；请逐行直读核实）—— "
            "旧位置请写成 `旧记 :N` 或 `⚠ …就地更正：…现位于 :M`，别把旧行号留在活声明里"
        )
    return problems, checked, skipped, hints, appendix_unjudged


def variant_count() -> int:
    """`schemas/ops.schema.json` 的 `properties.op.oneOf` 条数（`Op` 变体的机械读数）。"""
    document = json.loads(OPS_SCHEMA.read_text(encoding="utf-8"))
    return len(document["properties"]["op"]["oneOf"])


def hand_copied_number_problems(
    lines: list[str], rows: list[Row], expected_methods: int, expected_variants: int
) -> tuple[list[str], int, int]:
    """判据 5（2026-10-22 扩展）：本表数据行里的三类手抄读数必须与机械值相等。

    认三种形态：`N 条方法`、`N 个 Op 变体`、`` `grep -c "…" 路径` = N ``。
    同一行里**位置最后**的那个读数 / 更正读数为现行；之前的只计数不判红（本表 36 行
    "保留旧句 + 追加更正"的写法）。实测路径标定不了、或 `grep -c` 的路径不存在 ⇒ 跳过。
    """
    problems: list[str] = []
    checked = 0
    historical = 0
    for row in rows:
        line = lines[row.line_no - 1]
        # A: N 条方法
        candidates = [
            (matched.start(), int(matched.group(1)))
            for matched in METHOD_CLAIM_RE.finditer(line)
        ] + [
            (matched.start(), int(matched.group(1)))
            for matched in METHOD_READING_RE.finditer(line)
        ]
        if candidates:
            _, stated = max(candidates)
            historical += len(candidates) - 1
            checked += 1
            if stated != expected_methods:
                problems.append(
                    f"表第 {row.line_no} 行的『N 条方法』读数是 {stated} 条，"
                    f"`crates/yeban-ui-mcp/src/methods.rs` 的机械读数是 {expected_methods} 条"
                )
        # B: N 个 Op 变体
        candidates = [
            (matched.start(), int(matched.group(1)))
            for matched in VARIANT_CLAIM_RE.finditer(line)
        ] + [
            (matched.start(), int(matched.group(1)))
            for matched in VARIANT_READING_RE.finditer(line)
        ]
        if candidates:
            _, stated = max(candidates)
            historical += len(candidates) - 1
            checked += 1
            if stated != expected_variants:
                problems.append(
                    f"表第 {row.line_no} 行的『N 个 Op 变体』读数是 {stated} 个，"
                    f"`schemas/ops.schema.json` 的 `properties.op.oneOf` 是 {expected_variants} 个"
                )
        # C: grep -c "…" path = N（按同一命令的现行读数对账；用 Python 数匹配行）
        for matched in GREP_COUNT_CLAIM_RE.finditer(line):
            pattern = matched.group("pattern")
            target_rel = matched.group("path")
            stated = int(matched.group("count"))
            reading_re = re.compile(
                r'grep -c\s+"' + re.escape(pattern) + r'"\s+' + re.escape(target_rel)
                + r'`?\s*实测\s*\**\s*(\d+)'
            )
            later = list(reading_re.finditer(line, matched.end()))
            if later:
                stated = int(later[-1].group(1))
                historical += 1
            target = REPO / target_rel
            if not target.is_file():
                continue
            actual = sum(
                1
                for text_line in target.read_text(encoding="utf-8", errors="ignore").splitlines()
                if re.search(pattern, text_line)
            )
            checked += 1
            if stated != actual:
                problems.append(
                    f"表第 {row.line_no} 行的 `grep -c \"{pattern}\" {target_rel}` "
                    f"写的是 {stated}，现数是 {actual}"
                )
    return problems, checked, historical


def crate_dependents(crate: str) -> list[str]:
    """`crates/*/Cargo.toml` 里**别的** crate 对这个 crate 的依赖行（不含自身）。"""
    dependents: list[str] = []
    for manifest in sorted(CRATES.glob("*/Cargo.toml")):
        if manifest.parent.name == crate:
            continue
        for text_line in manifest.read_text(encoding="utf-8", errors="ignore").splitlines():
            stripped = text_line.strip()
            if stripped.startswith("#"):
                continue
            if re.match(r"^" + re.escape(crate) + r"\s*(?:\.workspace\s*=|=)", stripped):
                dependents.append(str(manifest.relative_to(REPO)))
                break
    return dependents


def negative_claim_problems(lines: list[str], rows: list[Row]) -> tuple[list[str], int, int]:
    """判据 8：`yeban-*` crate 的"没有任何工作区内消费者 / 无消费者"必须为真。

    只判 `> 0`：只要 `crates/*/Cargo.toml` 里有**别的** crate 依赖它，断言就是假的。
    同一行后文有 `为假 / 过期 / 不成立` 的撤回、或句子写成"此前…" ⇒ 历史记录，只计数。
    """
    problems: list[str] = []
    checked = 0
    historical = 0
    for row in rows:
        line = lines[row.line_no - 1]
        for matched in NEGATIVE_CLAIM_RE.finditer(line):
            crate = matched.group("crate")
            gap = line[matched.start("crate") + len(crate) : matched.start("claim")]
            if "此前" in gap:
                historical += 1
                continue
            if RETRACTION_RE.search(line[matched.end() :]):
                historical += 1
                continue
            dependents = crate_dependents(crate)
            checked += 1
            if dependents:
                problems.append(
                    f"表第 {row.line_no} 行断言 `{crate}` **没有任何工作区内消费者**，"
                    f"但 `crates/*/Cargo.toml` 里有 {len(dependents)} 个别的 crate 依赖它"
                    f"（{', '.join(dependents)}）—— 第 324 条那类『有依赖写成没依赖』"
                )
    return problems, checked, historical


def main() -> int:
    for required in (TABLE, SCHEMA, OPS_SCHEMA, METHODS):
        if not required.exists():
            print(f"缺少权威来源: {required}", file=sys.stderr)
            return 1

    text = TABLE.read_text(encoding="utf-8")
    table_lines = text.splitlines()
    problems: list[str] = []

    rows, _ = parse_rows(text)
    if not rows:
        print("表里一行数据都没解析到 —— 列形状（系统列 `标记｜证据`）被破坏了", file=sys.stderr)
        return 1
    if not (MIN_ROWS <= len(rows) <= MAX_ROWS):
        problems.append(f"数据行数 {len(rows)} 落在 [{MIN_ROWS}, {MAX_ROWS}] 之外")

    # ---- 判据 3：结构 + 三件套 -------------------------------------------------
    seen: dict[str, int] = {}
    for row in rows:
        where = f"第 {row.line_no} 行（{row.feature[:28]}）"
        if not row.feature:
            problems.append(f"{where}: 功能列为空")
        if seen.setdefault(row.feature, row.line_no) != row.line_no:
            problems.append(f"{where}: 功能名与第 {seen[row.feature]} 行重复（一行一个功能）")
        for label, cell, marks in (("系统", row.system, SYSTEM_MARKS), ("GUI", row.ui, SIDE_MARKS), ("MCP", row.mcp, SIDE_MARKS), ("TUI", row.tui, SIDE_MARKS)):
            if not cell:
                problems.append(f"{where}: {label}列的标记不在 {marks} 里（写成 `{label}标记{CELL_SEP}载体`）")
        if not row.gap:
            problems.append(f"{where}: 缺口列为空")
            continue
        status = STATUS_RE.search(row.gap)
        if status is None:
            problems.append(f"{where}: 缺口列没有 `状态：<状态词>`")
        elif status.group(1) not in ALLOWED_STATUS:
            problems.append(f"{where}: 状态 `{status.group(1)}` 不在 {ALLOWED_STATUS} 里")
        elif status.group(1) == "四方齐全" and row.classify() != "四方齐全":
            problems.append(f"{where}: 写了 `状态：四方齐全`，但四侧标记算出来是 `{row.classify()}`")
        if row.has_gap():
            matched = GAP_RE.search(row.gap)
            if matched is None:
                problems.append(
                    f"{where}: 有 `无/部分/计划`，缺口列必须按序写全 `原因：…；计划：…；状态：…`"
                )
            else:
                if not matched.group("reason").strip("。， "):
                    problems.append(f"{where}: 有缺口但 `原因：` 是空的")
                if not matched.group("plan").strip("。， "):
                    problems.append(f"{where}: 有缺口但 `计划：` 是空的")

    # ---- 判据 3（续）：同一条能力的两行不许给出互相矛盾的标记 -------------------
    #
    # "一行一个功能"此前只由逐字相同的功能名把守。实测它挡不住这一种腐烂：同一条能力
    # 用两种写法各写一行（第 86 行 vs 第 107 行的撤销 / 重做），一行已按落地改完、
    # 另一行停在旧读数，于是本表自己跟自己矛盾而守卫全绿。
    # 只认**包含**这一种结构关系 + 只在标记**不一致**时开火 ⇒ 实测活表上只有 1 对候选
    # （就是那对撤销 / 重做），0 处假红；修好之后两行标记一致，本判据保持沉默。
    ability_rows = [
        (row.line_no, capability_key(row.feature), row.system, row.ui, row.mcp, row.tui)
        for row in rows
        if len(capability_key(row.feature)) >= CAPABILITY_KEY_MIN
    ]
    for index, (line_a, key_a, system_a, ui_a, mcp_a, tui_a) in enumerate(ability_rows):
        for line_b, key_b, system_b, ui_b, mcp_b, tui_b in ability_rows[index + 1 :]:
            if key_a == key_b:
                shorter, longer = key_a, key_b
            elif key_a in key_b:
                shorter, longer = key_a, key_b
            elif key_b in key_a:
                shorter, longer = key_b, key_a
            else:
                continue
            if (system_a, ui_a, mcp_a, tui_a) == (system_b, ui_b, mcp_b, tui_b):
                continue
            problems.append(
                f"第 {line_a} 行与第 {line_b} 行像是**同一条能力**（归一化功能名 `{shorter}` "
                f"⊆ `{longer}`），四侧标记却相反："
                f"({system_a} / {ui_a} / {mcp_a} / {tui_a}) vs ({system_b} / {ui_b} / {mcp_b} / {tui_b}) —— "
                "同一条能力的两行必须给出同一套标记；若确是两件事，请把功能名改到不互相包含"
            )

    # ---- 判据 1：正向完整性 ---------------------------------------------------
    table_tools = set(TABLE_TOOL_RE.findall(text))
    table_methods = set(TABLE_METHOD_RE.findall(text))

    expected_tools = schema_tools()
    expected_methods = method_names()
    # ---- 判据 8：工具数三方读数（T-FIX-2083）----------------------------------
    tool_problems, registry_counts = tool_count_problems(len(expected_tools))
    problems.extend(tool_problems)
    # ---- 判据 9：README 与九语 ch10 工具数 / 索引集合（T-FIX-2019466）-------
    surface_problems, surface_checked = declared_tool_surface_problems(registry_counts)
    problems.extend(surface_problems)
    for name in sorted(expected_tools):
        if name not in table_tools:
            problems.append(
                f"`{name}` 在 `schemas/mcp-tools.schema.json` 里但**表里没有点名** —— "
                "有工具却没人管它暴露没有"
            )
    for name in sorted(expected_methods):
        if name not in table_methods:
            problems.append(
                f"`{name}` 在 `crates/yeban-ui-mcp/src/methods.rs` 里但**表里没有点名** —— "
                "有方法却没人管它暴露没有"
            )

    # ---- 判据 2：反向硬规则（不许发明名字） ------------------------------------
    crate_tools, crate_methods = crate_tokens()
    for name in sorted(table_tools - crate_tools):
        problems.append(
            f"`{name}` 在表里但 **`crates/` 里 grep 不到** —— 凭空发明的工具名是硬错误"
            "（同 `spec_id_audit.py` 的『不得发明 ID』，`AGENTS.md` §4.1）"
        )
    for name in sorted(table_methods - crate_methods):
        problems.append(
            f"`{name}` 在表里但 **`crates/` 里 grep 不到** —— 凭空发明的方法名是硬错误"
        )

    # ---- 判据 4：汇总对账 -----------------------------------------------------
    derived = dict.fromkeys(CATEGORIES, 0)
    for row in rows:
        derived[row.classify()] += 1
    summary, stated_total = parse_summary(text)
    for category in CATEGORIES:
        if category not in summary:
            problems.append(f"§1 汇总缺少 `{category}` 一行（逐行统计 {derived[category]} 行）")
        elif summary[category] != derived[category]:
            problems.append(
                f"§1 汇总的 `{category}` 写的是 {summary[category]} 行，逐行统计是 {derived[category]} 行"
            )
    if stated_total is None:
        problems.append("§1 汇总缺少 `- **合计：N 行**` 一行")
    elif stated_total != len(rows):
        problems.append(f"§1 合计写的是 {stated_total} 行，实际数据行是 {len(rows)} 行")

    # ---- 判据 5：手抄副本对账 -------------------------------------------------
    #
    # 判据 4 只钉住本表 §1 那一份汇总。同一个"一共几行"在索引与本表标题里还被手抄了两次，
    # 改行数时没人会记得去改它们 —— 所以凡是能被算出来的手抄数字，一律对账。
    unchecked_rows = 0
    for row in rows:
        matched = STATUS_RE.search(row.gap)
        if matched is not None and matched.group(1) == "未核查":
            unchecked_rows += 1

    declared_forms = (
        (DECLARED_TITLE_ROWS_RE, len(rows), "行", "标题声明的行数"),
        (DECLARED_FEATURE_ROWS_RE, len(rows), "行", "手抄的功能行数"),
        (DECLARED_UNCHECKED_RE, unchecked_rows, "行", "手抄的『未核查』行数"),
        (DECLARED_TOOLS_RE, len(expected_tools), "个", "手抄的 MCP 工具数"),
        (DECLARED_METHODS_RE, len(expected_methods), "条", "手抄的 ui 方法数"),
    )
    for path in LIVE_DOCS:
        if not path.is_file():
            problems.append(f"缺少活文档 {path.relative_to(REPO)}（判据 5 无法对账）")
            continue
        document = path.read_text(encoding="utf-8")
        for pattern, computed, unit, label in declared_forms:
            for matched in pattern.finditer(document):
                lineno = document[: matched.start()].count("\n") + 1
                stated = int(matched.group(1))
                if stated != computed:
                    problems.append(
                        f"{path.relative_to(REPO)}:{lineno} 的『{label}』写的是 "
                        f"{stated}{unit}，守卫算出来是 {computed}{unit}"
                    )

    # ---- 判据 5（续）：三类表内手抄读数 -----------------------------------------
    #
    # 2026-10-22：`N 条方法` / `N 个 Op 变体` / `grep -c … = N` 这类读数此前不在任何判据的
    # 射程内（判据 5 只认 `N 条 ui 方法` 那种带 `ui` 的形态）。这里只读本表数据行；同一行后文
    # 的更正读数为现行，之前的只计数 —— 见 `hand_copied_number_problems()` 的注释。
    expected_variants = variant_count()
    number_problems, numbers_checked, numbers_historical = hand_copied_number_problems(
        table_lines, rows, len(expected_methods), expected_variants
    )
    problems.extend(number_problems)

    # ---- 判据 6：行号交叉引用必须指向它点名的那一行 -----------------------------
    #
    # 判据 4/5 管的是**手抄的数字**；本表里还有一类跨文档的活声明：`` `其它活表:NN` ``。
    # 目标表一插行，这种引用就静默变假（实测：指 `HD-12` 的引用停在 `:36`、指 `BASELINE-004`
    # 的引用停在 `:44`，而它们其实在 `:38` / `:41`），此前没有任何守卫复核。
    # 只绑"同行恰好一个 ID"的结构；绑不住的（散文/源码行、多个 ID）按构造跳过。
    citation_problems, citations_checked = cross_reference_problems(text, TABLE)
    problems.extend(citation_problems)

    # ---- 判据 7：射程内活表的源码行号引用必须指向它点名的构件 -------------------
    #
    # 判据 6 只绑"本表 → 其它活表"的 ID 行号；`` `inspect.rs:71` `` 这类**源码文件**的
    # 行号此前一条守卫都没有 —— 上次切片手工修掉三处漂移，只因判据 6 的射程够不到源码。
    # 只认"紧邻的、以代码片段开头/结尾的括注"这一种结构化命名；绑不住的按构造跳过并计数。
    # 本切片把射程由"只读本表"扩到 `SOURCE_CITATION_DOCS`（本表 + `gate-status.md` +
    # `phase-status.md`）—— 后两张表实测也在烂（`input.rs:219-225` 应为 `528-532`、
    # `piano_roll.slint:68-70` 应为 `77-79`、`host.rs:130-140` 应为 `157-184`），
    # 而此前没有任何守卫读它们的源码行引用。
    source_problems: list[str] = []
    source_per_doc: list[tuple[Path, int, int, int, int]] = []
    for citing_doc in SOURCE_CITATION_DOCS:
        if not citing_doc.is_file():
            problems.append(f"缺少活表 {citing_doc.relative_to(REPO)}（判据 7 无法复核其源码行引用）")
            continue
        doc_problems, doc_checked, doc_skipped, doc_hints, doc_appendix = source_line_problems(citing_doc)
        source_problems.extend(doc_problems)
        source_per_doc.append((citing_doc, doc_checked, doc_skipped, doc_hints, doc_appendix))
    problems.extend(source_problems)

    # ---- 判据 8：负存在断言必须真的不存在 ---------------------------------------
    #
    # 这是 `:143` 的教科书例，也是第 324 条的原形：把"有依赖"写成"没依赖"会让人重写一个
    # 已经存在的东西。只判 > 0（有别的 crate 依赖它），不做精确计数 —— 现有更正里的
    # "6 处"与 `grep -rn` 的 9 行口径不同，精确计数会造出新的假话。
    negative_problems, negative_checked, negative_historical = negative_claim_problems(table_lines, rows)
    problems.extend(negative_problems)

    # 证据列被引路径必须存在（T-FIX-2019692）：口径见 check_docs_links.py。
    evidence_problems, evidence_counts = check_live_table_evidence(
        "docs/ledger/feature-alignment.md"
    )
    problems.extend(evidence_problems)

    if problems:
        print("四方对齐矩阵校验未通过:", file=sys.stderr)
        for item in problems:
            print(f"  - {item}", file=sys.stderr)
        return 1

    source_checked = sum(checked for _, checked, _, _, _ in source_per_doc)
    source_skipped = sum(skipped for _, _, skipped, _, _ in source_per_doc)
    source_hints = sum(hints for _, _, _, hints, _ in source_per_doc)
    source_appendix = sum(appendix for *_, appendix in source_per_doc)
    source_breakdown = " / ".join(
        f"{doc.name} 核对 {checked} 跳过 {skipped} 历史漂移 {hints} 附录未判 {appendix}"
        for doc, checked, skipped, hints, appendix in source_per_doc
    )
    print(
        f"[ok] feature-alignment.md: {len(rows)} 行功能 / "
        f"{len(expected_tools)} 个 MCP 工具 / {len(expected_methods)} 条 ui 方法全部点名，"
        + "，".join(f"{category} {derived[category]}" for category in CATEGORIES)
        + f"；{citations_checked} 处行号交叉引用全部落在目标行"
        + f"；{source_checked} 处源码引用点名了**存在**的构件"
        + f"；射程仅 {len(SOURCE_CITATION_DOCS)} 个活表（仓库 docs/** 共 {len(list((Path(__file__).resolve().parents[2] / 'docs').rglob('*.md')))} 个 .md，其余按构造未纳入、未假装通过）"
        + f"（另有 {source_skipped} 处路径歧义 / 未点名构件，按构造跳过、未假装通过；"
        + f"{source_hints} 处历史更正的行号已漂移，不判红；"
        + f"附录 {source_appendix} 处行号未判（不参与成败）；"
        + f"分表：{source_breakdown}）"
        + f"；手抄数字 {numbers_checked} 处现行读数对上（{numbers_historical} 处更正前的旧读数不判）"
        + (
            ""
            if registry_counts is None
            else f"；tool_count 三方对上（tools.rs {registry_counts[0]} = "
            f"{registry_counts[1]}+{registry_counts[2]} = schema {len(expected_tools)}）"
        )
        + f"；README 与九语 ch10 工具数/索引集合 {surface_checked} 处对上注册表"
        + f"；负存在断言命中 {negative_checked + negative_historical} 处"
        + f"（{negative_checked} 处现算，{negative_historical} 处历史/已更正不判）"
        + f"；证据列路径 {evidence_counts['refs']} 处"
        + f"（判据已删标注 {evidence_counts['dead_annotated']} 处、"
        + f"allowlist {evidence_counts['allowlisted']} 处）"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
