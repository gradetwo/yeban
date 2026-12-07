# `sidebar-library` 工作线台账 —— 左侧资源栏条目接**真实投影**

- **台账类型**：报告条目 ↔ 代码落点 ↔ 判据 ↔ 未决项（**不是规范**）
- **工作线**：`line/sidebar-library`（worktree `.worktrees/sidebar-library`）
- **规范来源**：`UI-GRID-001`（视口/断点下的内容真实性）、`UI-TEST-001`（语义 ID 寻址）、
  `UI-A11Y-004`（色盲友好与高对比度支持）、`UI-A11Y-003`（屏读文案与点击源同落点）、`MODEL-ISO-001`（视图态与工程内容隔离）、
  `UI-MCP-003`（分平台基准）
- **2026-12-07 刷新（审计 392 → T-FIX-2014208）**：`ui/sidebar.slint` 已由 T-FIX-218 删除，侧栏注册表族随之删除；§1/§3 中因此过期的表述已按活尖端 `18378f50` 订正，历史经过（§2）保持原样。

---

## 1. 这一片修的是什么

`ui/sidebar.slint` 此前是**内联演示数据**：`for item_index in 8`（文件头注释自己写着
"真实资源索引要等扫描器落地"）。⇒ 界面上那 8 条与工程/库里真实存在的东西**无关**，
点哪一条都只写一个下标。（以上是历史陈述；该文件已由 T-FIX-218 删除，见下表
`ui/sidebar.slint` 行。）

| 落点 | 改动 | 判据 |
| :--- | :--- | :--- |
| `src/bridge.rs` | `SidebarCategoryContent` ＋ `sidebar_category_content(view, category)`：分类 0 = 内置乐器库扫描、1 = 素材池（工程音频素材）、2 = 空态理由（模型/扫描缺号，⛔ 不发明条目） | 现行判据：注册表里一个 `sidebar-*` 都不剩（`elements.rs:7583/:7587` 断言，T-FIX-218）；投影链路（`sidebar_category_content` → `inject_sidebar` → `MainWindow.sidebar-items`）由 `tests/sidebar_*.rs` 的契约面判据钉住。原派生断言（条数与投影同源）已随旧面板删除，见 `elements.rs:7573-7581` 注释 |
| `src/host.rs` | 新 `wire_sidebar_contents(ui, Rc<RefCell<ViewState>>)`：分类点击 ⇒ 写 `sidebar-category` ＋ **重注入** `sidebar-items` / `sidebar-empty-reason` ＋ 把 `sidebar-item` 钳到**新集合**；条目点击 ⇒ 按**当次投影条数**钳位后写 `sidebar-item`；搜索框每敲一个字 ⇒ 经 `filter_sidebar_content` 重算投影并重注入（`on_sidebar_search_changed`，`host.rs:16090`）。⇒ 这三条回调从 `wire_view_callbacks` 搬出（同一回调只有一个注册者）；旧常量 `SIDEBAR_ITEM_COUNT = 8` **删除** | 判据名仍在（`tests/sidebar_category.rs::clicking_a_sidebar_category_switches_the_view_state_and_the_highlight`、`tests/sidebar_item.rs::sidebar_items_are_the_projection_and_clicking_one_moves_only_the_view_state`），但 T-FIX-218 已把两者重写为声明＋注册字符串检查（读 `ui/app.slint` 含 `callback select-sidebar-*`、读 `src/host.rs` 含 `select_sidebar_*`）；点击切换视图态/高亮的行为级覆盖改由 aether_* 判据承担（`tests/sidebar_category.rs:41` 注释） |
| `ui/sidebar.slint` | **已删除（T-FIX-218，`9da071451`）**：尖端没有任何 `.slint` 渲染 `sidebar-items` 或 `sidebar-empty-reason`（仅 `app.slint:1324/:1326` 两处属性声明）；可见的左栏浏览器页（`left_panel.slint:335-342` 的 `browser-items`）画的是 5 条静态演示数据，无 Rust 写者 | 见上（`tests/sidebar_*.rs` 契约面判据；旧面板的视觉判据已随删除失效） |
| `src/main.rs` / `src/live_surface.rs` | 产品进程与无头装配调**同一个** `wire_sidebar_contents`，且拿的是**同一格**活投影（`D-UI-31`；`live_surface.rs:2584-2585`） | 判据里注入的点击与真实点击同落点 |
| `src/elements.rs` | 模板例外 `("sidebar-item-", "")` 已随 `ui/sidebar.slint` 删除（T-FIX-218；`elements.rs:7117-7120` 注释写明留着会触发机械检查） | 该例外已删；现行清单见 `elements.rs:7121` 起 |

⚠ **为什么这条曾经是登记而非放行（历史）**：CI / 无头机器的采样库根没有下载
⇒ 分类 0 今天**确实** 0 条（`bridge.rs:6310` 的 `starts_with(library)` 过滤器；
库根未下载时仓内条目全被挡掉）。模板已随 `ui/sidebar.slint` 删除，"实例化次数"
的说法已无所指；空态的 `sidebar-empty` 注册也已随旧面板删除（`elements.rs`
只剩删除注释，见 `:193` / `:7573`）。

**像素面**：默认帧已随删除改变——面板是被删掉而非切到真实投影；基准已由后续轮次
重录三次（2026-10-09 / 10-11 / 12-01，最新 `cdde37513`），尖端 5 张 PNG 是
12-01 重录的产物（`[UI-MCP-003]`）。

## 2. 与主线漂移的合流（`1000fa00`，2026-11-01）

分支基线是 `c9e591e5`，主线此后领先 **241** 个提交。做法：`git merge origin/main`
**进分支**（⛔ 不做 9 个提交的 rebase —— 每个提交都要把同一批文件重解一遍）。
`git merge-tree` 预先量过冲突面：8 个文件重叠、其中 **4** 个真的内容冲突。

| 冲突文件 | 取舍 |
| :--- | :--- |
| `src/host.rs` | 三条回调的**唯一注册者**契约要同时满足两侧的搬迁：抽屉四条归主线新出的 `wire_proposal_drawer`，侧栏两条归本线新出的 `wire_sidebar_contents`，`wire_view_callbacks` 里两处都只剩"不在本函数"的说明。**手法**：先取主线的整份文件，再把本线 `git diff c9e591e5..b6eed1ca -- host.rs` 以 `git apply -3` 打上 ⇒ 原本 6 处**交织的函数体**冲突降到 2 处（⛔ 手工编织两份完整闭包，那种解法出错率极高） |
| `src/elements.rs` | 例外清单取**并集**（本线 `("sidebar-item-", "")` ＋ 主线两条 `musical-pr-proposal-*`），两侧理由都保留 |
| `src/main.rs` / `src/live_surface.rs` | 同一位置的**两个**装配调用都保留（`wire_sidebar_contents` ＋ `wire_proposal_drawer`）；回调归属文档表改成合并后的事实 |

本机已判定（⛔ 本机不做 Slint 编译 ⇒ 编译与判据一律交 CI）：
4 个解冲突文件 `rustfmt --edition 2024 --check` 通过；`scripts/guards/policy_check.py`
**20 条守卫全过**。

## 3. 判决与未决项

| 项 | 状态 |
| :--- | :--- |
| 合流后的 CI 判决（本分支 tip） | 已关闭——分支已于 2026-11-01 落地（`983080d23`），"本分支 tip pending"作为现状已无所指；计数规则本身仍成立（读回 `conclusion`、数 `Running tests/` 里有 `sidebar_item.rs` / `sidebar_category.rs`，见 AGENTS.md §5.5/§6.3） |
| 上一票为何不算数 | `b6eed1ca` 的 run 死在**链接期** `ld … signal 7 [Bus error]`（job `124408326215`）⇒ 按 §6.3 第 4 条那是"没跑到"，既不是失败也不是通过 |
| 基准重录 | **已做**——重录三次：2026-10-09（run `37874676733`，`a062c38`）、2026-10-11（run `38135994642`，`4f6cdfec`）、2026-12-01（`T-FIX-2003635`，`cdde37513`）；尖端 5 张 PNG 是 12-01 重录的产物。路径不变：`gates-manual.yml` 的 `gate=goldens`（`YEBAN_WRITE_GOLDEN=1 cargo test -p yeban-app --locked --test real_ui_tier1`）在 Linux 上生成 → 下载 artifact `golden-linux` → 复核后入库。本机生成不了（Linux 基准只能在 Linux 上录，macOS 走 CoreText 字形不同）。⚠ 续发观察（未证实）：12-01 重录之后 `transport.slint` / `piano_roll.slint` / `app.slint` / `mixer_console.slint` 四份文件又改了（12-03–12-06），基准可能再次过期——须在 Linux 上重跑 `gate=goldens` 逐像素比对后裁决，本单不下结论 |
| 与另两条线的顺序 | 已关闭——两条线已于 2026-11-01 同日落地（`fec6bd1b7` arrangement-scroll、`4c0d3153a` mixer-horizontal-scroll），本分支自身也已于同日落地（`983080d23`）；"再并一次 main"已无所指 |
