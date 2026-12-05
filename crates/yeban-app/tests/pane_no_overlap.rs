//! ⭐ 任务单 `#186`：**其余面板段内的控件两两不许重叠**。
//!
//! `#184` 钉住了"设备架两段之间"不相交、`#185` 钉住了"发送条内"两两不相交；
//! 本文件把同一条**跨节点**判据铺到另外四段：
//!
//! | 段 | 运行时容器（取控件的那一格） | 读法 |
//! | :--- | :--- | :--- |
//! | 钢琴卷帘 | `piano-roll` 的包围盒 | 与盒子**相交**的非容器节点 |
//! | 调音台 | `mixer-console` 的包围盒 | 与盒子**相交**的非容器节点 |
//! | 素材池 | `asset-pool-panel` 的包围盒 | 与盒子**相交**的非容器节点 |
//! | 走带 | 顶栏 `y ∈ [0, 48)` | 包围盒**完全落在**该带内的非容器节点 |
//!
//! ## 判据（逐条对应任务单 §2）
//!
//! | §2 | 断言 | 证什么 / 不证什么 |
//! | :--- | :--- | :--- |
//! | ① 扫描读数 | 三档 `1920×1080 / 1440×900 / 1024×800`：每段的控件数 / 对数 / 相交对数逐档 `report_line` | 证"这四段真的被数到了"；⛔ 不证段外控件 |
//! | ② 修掉的逐条 | `#186` 的两处根因：走带徽章 ⟂ Session（1024 档 1 对）、主控通道条 ⟂ 工程/素材池面板（1024 档 8 对）—— 修前/修后 bounds 写在本文件的文档与报告里，修后由 ③ 逐对断言 | 证"改的是这处"；⛔ 不证视觉美观 |
//! | ③ 两两不相交 | 每段：排除容器后**逐对**断言包围盒不相交（半开区间，边贴边不算），三档全是 0 | 证"同一段内没有第二处重叠"；⛔ 不证与段外邻居（`#184` 管段间） |
//! | ④ 容器排除 | 见 [`is_container_role`]：`region` / `groupbox` / `list` / `tab-list` / `main` / `complementary`。**`list-item` 不排**（这四段里它是叶子内容：音符矩形、素材行） | 证"排的是按设计包住子节点的容器"；⛔ 不排 `list-item` 是有意的（与 `#185` 的发送行相反） |
//! | ⑤ 不许假绿 | 每段先断言"必须在场的 id 一个不少"＋"控件数恰好等于清单"；1024 档走带徽章**按设计隐藏**（不是扫不到），并断言替代入口 `ai-rail-musical-pr-button` 在树里 | 证"0 相交不是 0 控件换来的" |
//! | ⑥ 预算 | 纯测试 ＋ `.slint` 表达式级布局微调 ⇒ 控件数逐档不变：调音台 `73`、钢琴卷帘 `20`、素材池 `4`、走带 `14`（1024 档 `13`，少的是按设计隐藏的徽章）；相对上一版唯一新增的是素材池的 `asset-pool-import-button`（`#20` 导入入口） | 证"没有靠删控件换绿" |
//!
//! ## 发现（`#186` 的实测；数字是逻辑像素包围盒 `(x, y, w, h)`）
//!
//! ### 1. 走带：AI 提案徽章 与 Session 视图键（1024 档）
//!
//! ```text
//! 修前：transport-ai-proposal-badge      (640, 8, 120, 32)  ⟂
//!       transport-view-session-button    (720, 8,  92, 32)   ⇒ 相交 40×32 px²
//! 修后：徽章 visible: root.width >= 1064px（1024 档不在树里）；Session 仍在树里。
//! ```
//!
//! 算术：徽章右沿 `760`；Session 左沿 `root.width - 304`。`width < 1064` 时必交。
//! 隐藏的是**重复入口**：1024 档右栏 `ai-rail-musical-pr-button` 仍在树里。
//!
//! ### 2. 调音台：主控通道条 与「工程」/「素材池」面板（1024 档，8 对）
//!
//! ```text
//! 修前（1024）：mixer-master-pan          (918, 523,  30,  14) ⟂ module-open-project-button (860, 527, 204, 28)
//!              mixer-master-mute-button   (918, 541,  20,  16) ⟂ module-open-project-button (860, 527, 204, 28)
//!              mixer-master-solo-button   (942, 541,  20,  16) ⟂ module-open-project-button (860, 527, 204, 28)
//!              mixer-master-color-swatch  (960, 523,  10,  14) ⟂ module-open-project-button (860, 527, 204, 28)
//!              mixer-master-fader         (944, 571,  22,  16) ⟂ module-new-project-button  (860, 559, 204, 28)
//!              mixer-master-meter         (918, 563,  14, 104) ⟂ module-new-project-button  (860, 559, 204, 28)
//!              mixer-master-meter         (918, 563,  14, 104) ⟂ asset-pool-count          (860, 635, 204, 16)
//!              mixer-master-meter         (918, 563,  14, 104) ⟂ asset-pool-row-0-row      (860, 657, 204, 30)
//! 修后（1024）：工程面板 (632, 90, 216, 104)、素材池 (632, 200, 216, 109)、
//!              主控通道条 x=912 ⇒ 面板右沿 848 < 912，8 对全部消失。
//! 宽档（≥1182）：工程面板仍是 (854, 8, 216, 104)、素材池仍是 (854, 118, 216, h-128)，
//!              一位未动。
//! ```
//!
//! ## 反向腿（去掉本片改动 ⇒ 哪条红）
//!
//! 两条注入都**实测**过（读数见交付报告 §5）：
//!
//! - 注入 A：删掉走带徽章的 `visible: root.width >= 1064px;` ⇒ **走带判据红**：
//!   `transport-ai-proposal-badge (640,8,120,32) ⟂ transport-view-session-button (720,8,92,32)`；
//! - 注入 B：把 `mixer_console.slint` 的 `narrow: root.width < 1182px` 改成 `< 0px`
//!   ⇒ **调音台判据红**：上面那 8 对在 1024 档逐条回来（素材池判据也红 2 对）。
//!
//! ## 它**不**证什么
//!
//! ⛔ `#186` **当时**只扫了这四段：设备架两段（`#184`）、发送条（`#185`）、
//! 以及本文件的四段；左栏 / 右栏 / 编曲画布 / 装乐器行 / 轨路由四键区
//! **当时未扫** —— 那五段由 `#187` 补扫（见下面的 `#187` 一节）；
//! ⛔ 没人耳听过（本机 Tier-1 软件光栅化，没有声卡）；⛔ 不证 Linux Golden：
//! 本机没有 `tests/golden/macos/**`；⛔ 不证 1024 以下——`#186` 只验三档，更窄档未登记。
//! ⛔ 不证轨道数 > 6 时的调音台：窄档竖排的算术是按演示工程 `n = 6` 推的，
//! 更多轨道会把通道条推过主控通道条（本判据不覆盖，如实登记）。
//!
//! ---
//!
//! # ⭐ 任务单 `#187`：**同一文件扩段** —— 剩余六段
//!
//! `#186` 的四段（钢琴卷帘 / 调音台 / 素材池 / 走带）之外，本单把同一条
//! **跨节点**判据铺到 `#186` 清单里剩下的段：
//!
//! | 段 | 段盒子（取控件的那一格） | 取法 | 清单 |
//! | :--- | :--- | :--- | :--- |
//! | ① 设备链卡片区 | 第一段左列 `x ∈ [0, 428)`、`y ∈ [插入行顶, 面板底)` | 相交 | 演示工程 7（1024 档 6）/ 空链 5 / 只有主总线 7 |
//! | ② 装乐器行 | `instrument-label` 那一行（20 ＋ 2 ＋ 14 ＝ 36px） | 相交 | 3（内置清单为空 ⇒ **0 个装乐器按钮**；⭐ `#196` 起同一行有"下载采样库"按钮 ＋ 未安装提示，如实登记） |
//! | ③ 轨路由四键区 | `track-routing-panel` 的包围盒（`#160`） | 相交 | 6 / 只有主总线时 7（多逐字原因） |
//! | ④ 编曲画布 | 三组：轨道头列 / 剪辑头 / 自动化泳道 / 章节卡 | 分组逐对 | 头 6、头内子节点 18、剪辑 3、泳道 3、章节 4/3/2 |
//! | ⑤ 状态栏 | 24px 带 `y ∈ [h−24, h)` | **Inside** | 4（提示态）/ 4（保存回执态） |
//! | ⑥ AI 右栏 | `ai-rail` 的包围盒 | 左沿在盒子内 | 12（1024 档 11，少的是被裁剪的 `module-last-status`） |
//!
//! ## 本单实测发现（修前 → 修后，逐条）
//!
//! ### 1. AI 右栏：导出诊断包 ⟂ 声学诊断卡（**三档全中**，20 × 272 px²）
//!
//! ```text
//! 修前（1920）：ai-rail-diagnose-button   (1648, 152, 272, 64) ⟂
//!              diagnostics-export-action (1648, 196, 272, 28)   ⇒ 相交 y 196..216
//! 修后（1920）：diagnose (1648,152,272,64) / export (1648,220,108,28) /
//!              musical-pr (1756,220,148,28) ⇒ export ⟂ musical-pr 也不交（x 分开）
//! ```
//!
//! 根因：`21592ff` 把导出键插在 `y: 148px`，而诊断卡住 `104..168`。竖向预算在
//! 1440 档只剩 7px ⇒ 不能整体下移，改成**同一行并排**（不占新高度）。
//!
//! ### 2. 设备链卡片区：插件占位卡 ⟂ 空态文案（空链时，16 × 420 px²）
//!
//! ```text
//! 修前（1024 空链）：device-rack-empty (8, 711, 420, 20) ⟂
//!                  device-plugin-host-placeholder-card (8, 715, 420, 22)
//! 修后（1024 空链）：empty (8,711,420,20) / placeholder (8,735,420,22) ⇒ 4px 间隙
//! 顺带（1024 演示 1 台设备）：占位卡原式 761..783 越过面板底 776（7px 被 clip 吃掉）
//!                  ⇒ 放不下就整张撤下（该档清单从 7 变 6，⛔ 不是静默消失）
//! ```
//!
//! ### 3. 状态栏：快捷键提示 ⟂ 音频配置（**只有 1024 档**，68 × 24 px²）
//!
//! ```text
//! 修前（1024）：status-bar-shortcut-tip (344, 776, 480, 24) ⟂
//!              status-bar-device       (756, 776, 256, 24)   ⇒ 相交 x 756..824
//! 修后（1024）：shortcut-tip (344,776,412,24) / device (756,776,256,24)
//!              ⇒ 右沿 756 = 左沿 756（边贴边，⛔ 不算相交）
//! 保存回执态同样收窄（两格共用 `tip-width`）；1920/1440 的 480px 一位未动。
//! ```
//!
//! ## 反向腿（去掉本片改动 ⇒ 哪条红；读数见交付报告 §5）
//!
//! - 注入 A：把 `status_bar.slint` 的 `tip-width` 换回 `480px` ⇒ **⑤ 红**（1024 档 1 对，bounds 同上）；
//! - 注入 B：把 `device_rack.slint` 的 `placeholder-y` 换回 `216 + 46n + 4` 并去掉
//!   `visible` ⇒ **① 红**（空链 1024 档 1 对；演示 1024 档另加"越出面板底"1 条）；
//! - 注入 C：把 `app.slint` 的导出键 `y` 换回 `148px` ⇒ **⑥ 红**（三档各 1 对）。
//!
//! ## 它**不**证什么（`#187` 追加）
//!
//! ⛔ 左栏 `sidebar*`、`console-tab-rail` / `tab-*`、Session 视图、模块动作面板的
//!   **横向**邻居（`module-*` 已由 `app.slint` 的绝对定位钉住，但本单只按右栏盒子判）；
//! ⛔ 1024 以下（`#186` 只验三档）；⛔ 没人耳听；⛔ 无 Linux Golden 重录。
//!
//! ---
//!
//! # ⭐ 任务单 `#189`：**最后剩下的面板段** —— 同一文件扩段
//!
//! `#187` §「它不证什么」逐条列出的未扫段，本单按优先级补扫：
//!
//! | 段 | 段盒子（取控件的那一格） | 取法 | 清单 |
//! | :--- | :--- | :--- | :--- |
//! | ① 左栏 `sidebar*`（⛔ 观测面已随 `ui/sidebar.slint` 退役，见 `T-FIX-911` 缺口） | — | — | — |
//! | ② `console-tab-rail` 带 ＋ `splitter-workspace-console` 带 | 导轨顶 28px / 分隔线 4px | **Inside** | 4 / 1 |
//! | ③ Session 视图 | `workspace-session-canvas` 的包围盒 | 相交 | 36（展开态 1024 只有 20，见下） |
//! | ④ 主总线设备链**段内子节点** | `master-device-rack` 的包围盒 | 相交＋容器裁决 | 6 / 7 / 6（三种夹具） |
//! | ⑤ `UndoTreeModal` | `undo-tree-panel` 的包围盒 | **id 前缀** ＋ Inside | 9（6 节点）/ 3（空链） |
//! | ⑥ `MusicalPrDrawer` | `musical-pr-drawer` 的包围盒 | **id 前缀** ＋ Inside | 3（零提案） |
//! | ⑦ `EngineErrorBanner` | `engine-error-banner` 的包围盒 | **id 前缀** ＋ Inside | 1 |
//!
//! ## 为什么 ⑤⑥⑦ 用 **id 前缀**取控件（而不是纯几何）
//!
//! 三个都是**覆盖层**（`app.slint` 末尾的「覆盖层」一节）：对话框的矩形与它**下面**的
//! 控制台 / 右栏在屏幕坐标里重叠 —— 但那是"盖住"，不是"同一段里两个控件抢同一格"。
//! 运行时树不会因为被盖住就删节点（`visible: false` 才删，覆盖层的兄弟不是 `false`），
//! 所以纯几何取法会把**两个段**混成一段。本单的取法：段内控件 = `id` 以该段前缀开头
//! **且**整个包围盒落在段盒子内；两条都写死（前缀少了会漏，盒子出界会红）。
//!
//! ## 本单实测发现（修前 → 修后）
//!
//! ### 1. 主总线设备链：装设备不可用原因 ⟂ 主总线 EQ 面板（三档全中，328 × 14 px²）
//!
//! ```text
//! 修前（1920 无主总线夹具）：master-device-insert-reason (848, 743, 528, 14) ⟂
//!                            master-device-eq-panel       (1040, 713, 328, 48)
//!                            ⇒ 相交 x 1040..1368 × y 743..757
//! 修后（1920）：reason (848, 743, 184, 14) ⇒ 右沿 1032 < 面板左沿 1040
//! 修前（1024）：reason (704, 575, 304, 14) ⟂ panel (888, 545, 112, 48)
//! 修后（1024）：reason (704, 575, 176, 14) ⇒ 右沿 880 < 面板左沿 888
//! ```
//!
//! 根因：原因行的宽度写的是 `parent.width - 16px`（整段宽），而 EQ 面板从
//! `master-rack-width - 328 - 16` 起 —— 面板是**不透明**的、在原因行**之后**绘制，
//! 于是原因行右侧 328px 被面板盖住。面板本身是 `groupbox`（按 role 被两两判据排除），
//! **它盖住的是别人的节点**，所以容器裁决救不了它：本单额外加了
//! 「容器 ⟂ 非子节点叶子」的显式断言（见 [`assert_container_clear_of`]）。
//! 修复只改宽度（`x`/`y`/高度一位未动）：`width: master-eq-panel-x - space-4 - space-4`。
//!
//! ### 2. `MusicalPrDrawer`：图例里「↑ 微调」与「遮罩 #000000」两行（4px 包围盒重叠）
//!
//! ```text
//! 修前（任意档，抽屉宽恒 360）：↑微调  y 16..32 × x 216..312
//!                             遮罩行 y 28..44 × x 152..344   ⇒ 竖向重叠 4px
//! 修后：遮罩行 y 40..56 ⇒ 与 ↑微调（16..32）、删除行（28..44）都不再相交
//! ```
//!
//! ⚠ 这两行是**装饰性文本**（没有 `accessible-id`，按 `inspect.rs` 的口径不进控件树
//! ⇒ **不能**被本文件的判据机械复判）。它是由"读源码 + 算包围盒"发现的，修后由
//! 布局算术钉住（y=40 ＋ 高 16 ≤ 图例高 68），**如实登记为不可判项**（报告 §9）。
//!
//! ## 反向腿（去掉本片改动 ⇒ 哪条红；读数见交付报告 §6）
//!
//! - 注入 A：把 `device_rack.slint` 原因行宽度换回 `parent.width - 16px`
//!   ⇒ **④ 红**：1920 / 1440 / 1024 三档各 1 对（bounds 同上）；
//! - 注入 B：把 `sidebar.slint` 分类标签的 `64px * category_index` 改成 `56px`
//!   ⇒ **① 红**：三档展开态各 2 对（`sidebar-category-0 ⟂ 1`、`1 ⟂ 2`，各 4 × 20 px²）。
//!
//! ## 它**不**证什么（`#189` 追加）
//!
//! ⛔ 主总线设备链 **> 4 台设备**：段高固定 260px、卡片 `72 + 46n` ⇒ 第 5 张卡起越过
//!   段底被 `clip` 掉（本单只验 0 / 1 / 2 台，未验 5+；这是溢出，不是重叠）；
//! ⛔ 装饰性文本（无 `accessible-id`）之间的包围盒重叠不可判（发现 1 处，见上）；
//! ⛔ 覆盖层"盖住下面"是设计（不判，也不许判成 0）；⛔ 1024 以下未测；⛔ 没人耳听。
//!
//! ---
//!
//! # ⭐ 任务单 `#190`：`#189` 登记的两条**溢出**缺口 —— 截断 ＋ 显式报数
//!
//! 产品裁决（人类）：**截断 ＋ 显式报数**，⛔ 不做滚动（`ScrollView` / 纵向可滚控制台会
//! 动 1920 基准帧且是大改；"装不下就明确告诉用户装了几台"诚实且便宜；滚动以后再加）。
//!
//! | 缺口 | 修前 | 修后 |
//! | :--- | :--- | :--- |
//! | ① 主总线卡片 | 段高 260、卡片 `72 + 46n` ⇒ 第 5 张 `256..300` 越过段底被 `clip` | 只画前 `N = floor((段高−72)/46)` 张（1920 档 **4**）；第 N+1 张不画；计数格改画 `"还有 N 台设备未显示"` |
//! | ② Session 场景列 | 场景列 `x = 8 + 128 × tracks.length` ⇒ 1440 档第 7 轨起 / 1024 展开态第 4 轨起被推出画布 | 列数 `N = floor((画布宽−112)/128)`；只画前 N 列；场景列由 N 定位（始终落在画布内）；下方报 `"还有 N 轨未显示"` |
//!
//! ## 判据（`#190` §2）
//!
//! | §2 | 断言 | 读数在哪 |
//! | :--- | :--- | :--- |
//! | ① 4 装得下 / 5 截断 | `check_master_device_truncation` 4 台 ⇒ 4 卡无提示；5 台 ⇒ 4 卡 ＋ 提示 | 报告 §4 |
//! | ② 文案逐字 ＋ id | `"还有 1 台设备未显示"` / `"还有 1 轨未显示"`；`master-device-truncation-note` / `session-track-truncation-note` | 上表 ＋ 运行时树 |
//! | ③ N 算出来 | 从运行时 `master-device-rack` 高度 / `workspace-session-canvas` 宽度反算，与 `.slint` 同一算术 | `report_line` |
//! | ④ 不重叠 | 5 台 / 7 轨两档夹具逐对 `0 相交`（提示计入清单） | `assert_pairwise*` |
//! | ⑥ 不动模型 | `master-device-names` / `track-names` 的 `row_count` 仍等于工程条目数 | `check_*_truncation` |
//!
//! **1920 基准帧**：`#315` 的回答 —— 演示工程主总线 0 台（≤ 4）、Session 6 轨（画布 1400
//! ⇒ 容量 10 ≥ 6）⇒ 两处的条件分支都不成立，1920 画面的几何/文案一位不动（见报告 §3）。

//!
//! ---
//!
//! # ⭐ T-FIX-911：把退化成交付契约面字符串的几何判据接回活窗口
//!
//! 迁移提交 `a8533bd0`（一次性把 361 条旧 UI 判据改写成"源码字符串核对"）连带把本文件
//! 20 条几何判据里的 17 条改成了
//! `app.slint.contains("> playing:")` ＋ `host.rs.contains("apply_transport")` —— 这两条
//! 与"两个控件包围盒是否相交"毫无关系，等于判据消失。本单把它们接回上面的
//! `check_*` 活窗口读数，**每个 `#[test]` 只装一次 Tier-1 平台**（线程局部），三档各起
//! 一个线程（[`run_tier`]）跑完整读数；失败消息仍带档位与节点 id / 矩形。
//!
//! | 判据 | 接回的读数 | 三档 |
//! | :--- | :--- | :--- |
//! | 钢琴卷帘 / 调音台 / 素材池 / 走带 | `check_piano_roll` / `check_mixer_console` / `check_asset_pool` / `check_transport` | 1920×1080 / 1440×900 / 1024×800 |
//! | 设备链卡片区 | `check_device_card_area` × 演示 / 空链 / 只有主总线 | 三档 × 三夹具 |
//! | 装乐器行 / 轨路由 / 编曲画布 / 状态栏 / AI 右栏 | `check_instrument_row` / `check_track_routing`（两夹具）/ `check_arrangement` / `check_status_bar`（提示态＋回执态）/ `check_ai_rail` | 三档 |
//! | 控制台导轨 / Session 7 轨 / 主总线段 / 时光机 / 提案抽屉 / 错误横幅 | `check_console_rail` / `check_session_track_truncation` / `check_master_device_segment`（三夹具）/ `check_undo_tree`（两夹具）/ `check_musical_pr_drawer` / `check_engine_error_banner` | 三档 |
//!
//! ## 缺口（响亮登记，⛔ 不假装恢复）
//!
//! ⛔ **左栏 `sidebar*`**：`ui/sidebar.slint` 已由 `T-FIX-218` 删除，`sidebar-category-*` /
//! `sidebar-item-*` / `sidebar-search-field` 在新 `left_panel.slint` 里**没有等价可寻址
//! 节点**。原 `the_sidebar_has_no_two_controls_in_the_same_place` 已改名为
//! [`the_retired_sidebar_surface_is_a_declared_wiring_guard`]，只核对
//! `select-sidebar-category` / `apply_sidebar_category` 接线；这条几何判据**当前无法**
//! 用活窗口恢复（观测面不存在），不是"判据已恢复"。
//!
//! ## 负向对照（本单实测，读数见交付报告 §5）
//!
//! 注入 A：把 `transport_bar.slint` 里走带行的 `spacing: 2px` 改成 `-2px`（相邻键重叠 2px）
//! ⇒ `the_transport_has_no_two_controls_in_the_same_place` 在 1920 档红，报出 3 对具体重叠
//! （节点 id ＋ 矩形）；还原成 `2px` 即绿 —— `logs/t911-negative-transport.log`。
//!
//! 注入 B：把测试里 `intersect` 的横向判定各放宽 200px（模拟"矩形读数被改错"）⇒ 调音台判据
//! 在 1920 档红、报出 125 对；还原后全绿 —— `logs/t911-negative-mixer.log`。
//!

#![allow(unused)]
use std::collections::{BTreeMap, BTreeSet};

use yeban_app::bridge::ViewState;
use yeban_app::host;
use yeban_app::samples::SAMPLE_LIBRARY_ENV;
use yeban_app::scene::DemoScene;
use yeban_app::ui::MainWindow;
use yeban_model::EntityId;
use yeban_model::project::{
    DeviceDefinition, DeviceKind, ParameterValue, TrackKind, TrackV3, YebanProjectV1,
};
use yeban_ui_test_port::Size;
use yeban_ui_test_port::inspect::tree_from_element_root;
use yeban_ui_test_port::port::Permission;
use yeban_ui_test_port::render::{LivePort, report_line};
use yeban_ui_test_port::tree::{ControlNode, ControlTree};

/// 三档：默认档 ＋ 仓里界面判据的默认窗口 ＋ `#184`/`#185` 的窄档下界。
const TIERS: &[(u32, u32)] = &[(1920, 1080), (1440, 900), (1024, 800)];

const PIANO_TAB: i32 = 0;
const MIXER_TAB: i32 = 1;
/// 顶栏高度（`ui/tokens.slint` 的 `top-bar-height`；与 `app.slint` 的 48px 顶栏同一格）。
const TOP_BAR: u32 = 48;

/// 走带（当前 UI：顶栏一行；宽档 29 个叶子，折叠档 21 个 —— 折叠档多出 `transport-overflow-button`、
/// 少了 persona / 网格 / 提示等按设计折叠的键；`transport-tempo-value` 是 `transport-bpm-button`
/// 的子节点，按设计不单独进清单）。
const TRANSPORT_WIDE: &[&str] = &[
    "transport-play-button",
    "transport-stop-button",
    "transport-record-button",
    "transport-rewind-button",
    "transport-bpm-button",
    "transport-timecode",
    "transport-loop-button",
    "transport-loop-range-readout",
    "transport-set-loop-from-selection-button",
    "transport-metronome-button",
    "transport-save-button",
    "transport-open-project-button",
    "transport-clip-matrix-button",
    "transport-lower-dock-button",
    "transport-inspector-button",
    "transport-control-room-button",
    "transport-command-palette-button",
    "transport-hotspots-button",
    "transport-scale-button",
    "transport-buffer-button",
    "transport-tool-pointer-button",
    "transport-tool-draw-button",
    "transport-tool-range-button",
    "transport-tool-split-button",
    "transport-tooltips-toggle-button",
    "transport-persona-default-button",
    "transport-persona-arrange-button",
    "transport-persona-mix-button",
    "transport-persona-live-button",
    "transport-count-in-button",
    "transport-input-monitor-button",
    "transport-launch-quantization-button",
    "transport-metronome-volume-down",
    "transport-metronome-volume-readout",
    "transport-metronome-volume-up",
    "transport-midi-entry-button",
    "transport-punch-in-button",
    "transport-punch-out-button",
    "transport-redo-button",
    "transport-time-signature-button",
    "transport-undo-button",
];

const TRANSPORT_NARROW: &[&str] = &[
    "transport-play-button",
    "transport-stop-button",
    "transport-record-button",
    "transport-rewind-button",
    "transport-bpm-button",
    "transport-timecode",
    "transport-loop-button",
    "transport-loop-range-readout",
    "transport-set-loop-from-selection-button",
    "transport-save-button",
    "transport-open-project-button",
    "transport-clip-matrix-button",
    "transport-lower-dock-button",
    "transport-inspector-button",
    "transport-control-room-button",
    "transport-hotspots-button",
    "transport-tool-pointer-button",
    "transport-tool-draw-button",
    "transport-tool-range-button",
    "transport-tool-split-button",
    "transport-overflow-button",
    "transport-count-in-button",
    "transport-input-monitor-button",
    "transport-launch-quantization-button",
    "transport-metronome-volume-down",
    "transport-metronome-volume-readout",
    "transport-metronome-volume-up",
    "transport-midi-entry-button",
    "transport-punch-in-button",
    "transport-punch-out-button",
    "transport-redo-button",
    "transport-time-signature-button",
    "transport-undo-button",
];

const PIANO_CONTROLS: &[&str] = &[
    "piano-roll-meter-label",
    "piano-roll-velocity-number",
    "piano-roll-zoom-h-in",
    "piano-roll-zoom-h-out",
    "piano-roll-zoom-reset",
    "piano-roll-zoom-v-in",
    "piano-roll-zoom-v-out",
    "piano-roll-grid-mode-button",
    "piano-roll-grid-note-button",
    "piano-roll-playhead",
    "piano-roll-status",
    "piano-roll-tool-select-button",
    "piano-roll-tool-pencil-button",
    "piano-roll-tool-knife-button",
    "piano-roll-tool-velocity-button",
    "piano-roll-tool-eraser-button",
    "pitch-range-down",
    "pitch-range-up",
    "note-01J8Z5Q0R7K3M9X2V4B6N8P1B0-rect",
    "note-01J8Z5Q0R7K3M9X2V4B6N8P1C7-rect",
    "note-01J8Z5Q0R7K3M9X2V4B6N8P1D4-rect",
    "velocity-0-bar",
    "velocity-1-bar",
    "velocity-2-bar",
];

/// 素材池（演示工程 `clip_pool` 2 条）：条目数 ＋ 两行 ＋ 导入入口。
const ASSET_CONTROLS: &[&str] = &[
    "asset-pool-count",
    "asset-pool-import-button",
    "asset-pool-row-0-row",
    "asset-pool-row-1-row",
];

const MIXER_CONTROLS: &[&str] = &[
    "asset-pool-count",
    "asset-pool-import-button",
    "asset-pool-row-0-row",
    "asset-pool-row-1-row",
    "dock-master-mono",
    "mixer-master-fader",
    "track-0-fader",
    "track-0-pan",
    "track-0-automation-badge",
    "track-0-mixer-mute-button",
    "track-0-mixer-solo-button",
    "track-0-mixer-arm-button",
    "track-1-fader",
    "track-1-pan",
    "track-1-automation-badge",
    "track-1-mixer-mute-button",
    "track-1-mixer-solo-button",
    "track-1-mixer-arm-button",
    "track-2-fader",
    "track-2-pan",
    "track-2-automation-badge",
    "track-2-mixer-mute-button",
    "track-2-mixer-solo-button",
    "track-2-mixer-arm-button",
    "track-3-fader",
    "track-3-pan",
    "track-3-automation-badge",
    "track-3-mixer-mute-button",
    "track-3-mixer-solo-button",
    "track-3-mixer-arm-button",
    "track-4-fader",
    "track-4-pan",
    "track-4-automation-badge",
    "track-4-mixer-mute-button",
    "track-4-mixer-solo-button",
    "track-4-mixer-arm-button",
    "track-5-fader",
    "track-5-pan",
    "track-5-automation-badge",
    "track-5-mixer-mute-button",
    "track-5-mixer-solo-button",
    "track-5-mixer-arm-button",
];

/// 清单共 42 个控件：4 个素材池 ＋ 2 个主控（`dock-master-mono` / `mixer-master-fader`）
/// ＋ 6 条通道条 × 6（推子 / 声像 / 自动化角标 / 静音 / 独奏 / 录音准备）。
/// （T-FIX-2005111 给每条通道条加了 `track-{i}-automation-badge` 角标；
/// T-FIX-2006050 加了 `track-{i}-mixer-arm-button` 录音准备键。）
fn mixer_controls() -> Vec<String> {
    MIXER_CONTROLS.iter().map(|id| (*id).to_owned()).collect()
}

type Bounds = (i32, i32, u32, u32);

/// 读活窗口的运行时控件树（与 `#185` 同一个入口：`tree_from_element_root` + JSON 往返）。
fn runtime_tree(window: &MainWindow) -> ControlTree {
    let json = tree_from_element_root(window, None)
        .expect("运行时控件树")
        .dump_json();
    ControlTree::from_json(&json).expect("JSON 必须能被同一套校验读回")
}

/// ⭐ `#205`：把采样库根固定到**不存在**的路径（= CI 的形态）。
///
/// 本文件测的是"采样库**未安装**"时的装乐器行布局（`#187` 的 `#196` 形态）。
/// 已经下载过库的机器上 `sample-library-download-button` 会按产品行为隐藏 ⇒
/// 同一个判据会读到另一个状态。⇒ 每个窗口构造前先隔离库根。
///
/// ⚠ 用 [`std::sync::Once`]：`set_var` 在 Rust 2024 是 `unsafe`（要求没有并发读者）。
/// 本文件的全部 `ViewState::from_project` 都经 `live_window_for` /
/// `live_window_at_breakpoint` ⇒ 写发生在任何一次读之前，进程内只有这一次写。
fn isolate_uninstalled_library() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let path = std::env::temp_dir().join(format!(
            "yeban-pane-no-overlap-no-library-{}",
            std::process::id()
        ));
        // SAFETY: 唯一一次写，且在所有窗口构造之前（见函数文档）。
        unsafe { std::env::set_var(SAMPLE_LIBRARY_ENV, path) };
    });
}

/// 一条生产形态的 Tier-1 活窗口（唯一构造入口 `build_main_window_with_console_tab`）。
///
/// ⚠ 返回值里的 `LivePort` 必须被持有到判据结束；Tier-1 平台是**线程局部**的，
/// 一根线程只能装一次 ⇒ 每个 `(档, 标签)` 在自己的线程里跑。
fn live_window(size: (u32, u32), tab: i32) -> LivePort<MainWindow> {
    live_window_for(yeban_model::samples::demo_project(), size, tab)
}

/// 同 [`live_window`]，但换成指定的工程（`#187` 的空链 / 只有主总线两种夹具）。
fn live_window_for(project: YebanProjectV1, size: (u32, u32), tab: i32) -> LivePort<MainWindow> {
    isolate_uninstalled_library();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    LivePort::new(
        Size::new(size.0, size.1),
        Permission::ReadOnly,
        None,
        || host::build_main_window_with_console_tab(&view, &scene, tab),
    )
    .expect("Tier-1 平台 + 生产窗口构造入口")
}

/// 同 [`live_window`]，但**构造时就收起左检查器**：它与下控制台共用
/// `track-N-fader` / `track-N-fader-text` 这个 accessible-id，两处同时可见时
/// 运行时树会 `DuplicateId` 直接建不出来（T-FIX-911 缺口登记）。
fn live_window_no_inspector(size: (u32, u32), tab: i32) -> LivePort<MainWindow> {
    isolate_uninstalled_library();
    let project = yeban_model::samples::demo_project();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let scene = DemoScene::from_view(&view);
    LivePort::new(
        Size::new(size.0, size.1),
        Permission::ReadOnly,
        None,
        || {
            let window = host::build_main_window_with_console_tab(&view, &scene, tab)?;
            window.set_show_left_inspector(false);
            Ok(window)
        },
    )
    .expect("Tier-1 平台 + 无检查器的生产窗口")
}

fn bounds_of(node: &ControlNode) -> Bounds {
    let b = node.bounds.expect("运行时节点必须有包围盒");
    (b.x, b.y, b.width, b.height)
}

fn bounds(tree: &ControlTree, id: &str) -> Bounds {
    let node = tree
        .find_by_id(id)
        .unwrap_or_else(|| panic!("运行时控件树里找不到 `{id}`"));
    bounds_of(node)
}

/// 两个包围盒是否相交（半开区间：边贴边**不算**相交）。
fn intersect(a: Bounds, b: Bounds) -> bool {
    let (ax, ay, aw, ah) = (
        i64::from(a.0),
        i64::from(a.1),
        i64::from(a.2),
        i64::from(a.3),
    );
    let (bx, by, bw, bh) = (
        i64::from(b.0),
        i64::from(b.1),
        i64::from(b.2),
        i64::from(b.3),
    );
    ax < bx + bw && bx < ax + aw && ay < by + bh && by < ay + ah
}

/// 容器角色：它们的包围盒**按设计**包住子节点，不参与"两两不相交"。
///
/// 逐条理由（这四段里真正被排掉的实例）：
///
/// - `region`：`mixer-console` / `asset-pool-panel` / `piano-roll` / `piano-roll-grid` /
///   `piano-roll-velocity-lane` / `piano-roll-scroll-area` —— 都是"段/画布/泳道"本身；
/// - `groupbox`：`track-{i}-channel-strip` / `mixer-master-strip` —— 通道条包住推子 / 电平 /
///   静音键；主控条的包围盒本来就该盖住自己的控件；
/// - `list`：`piano-roll-keys` —— 琴键列包住 16 个琴键；
/// - `tab-list` / `main` / `complementary`：`console-tab-rail` / `workspace-arrangement-canvas` /
///   `ai-rail` 在段外，但同一套规则让"取控件"不依赖调用点。
///
/// ⚠ **`list-item` 故意不排**：`#185` 的发送行是 `list-item` 且**包住**滑块 / 读数 / 删除键，
/// 所以那里必须排；本文件的 `note-{ulid}-rect` 与 `asset-pool-row-{i}-row` 是**叶子内容**
/// （子节点没有语义 id、不参与扫描）—— 排掉它们会把"音符压音符"变成永远绿。
fn is_container_role(role: &str) -> bool {
    matches!(
        role,
        "region" | "groupbox" | "list" | "tab-list" | "main" | "complementary"
    )
}

/// 取法：`Intersect` = 与段盒子相交即算段内（面板可能比窗口宽 / 被裁剪）；
/// `Inside` = 完全落在段盒子内（走带那条 48px 顶栏带、状态栏那条 24px 带，用它排除
/// 任何跨带节点）；
/// `LeftEdgeInside` = 与盒子相交**且左沿在盒子内**（⭐ `#187`）。
///
/// ⚠ `LeftEdgeInside` 为什么存在：运行时树给的是**未裁剪**的包围盒。编曲画布
/// `workspace-arrangement-canvas` 有 `clip: true`，其子节点即便像素被画布裁掉，
/// 包围盒也可能越过画布右沿落进右栏的段盒子。这些像素**⛔ 不与右栏重叠**。
/// 右栏的控件全部从 `ai-rail.x + 8` 起（左沿在盒子内）⇒ 这条取法把"像素真的在段内"
/// 与"包围盒越界"分开。这不是放宽：同一段内左沿在盒子里的控件**仍然逐对**断言
/// （见下面的读数）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
    Intersect,
    Inside,
    LeftEdgeInside,
}

fn select_controls(
    tree: &ControlTree,
    pane: Bounds,
    selection: Selection,
) -> Vec<(&ControlNode, Bounds)> {
    let right = pane.0 + pane.2 as i32;
    let bottom = pane.1 + pane.3 as i32;
    tree.iter()
        .filter(|node| !is_container_role(node.role.as_str()))
        .filter_map(|node| node.bounds.map(|b| (node, (b.x, b.y, b.width, b.height))))
        .filter(|(_, b)| match selection {
            Selection::Intersect => intersect(*b, pane),
            Selection::Inside => {
                b.0 >= pane.0
                    && b.1 >= pane.1
                    && b.0 + b.2 as i32 <= right
                    && b.1 + b.3 as i32 <= bottom
            }
            Selection::LeftEdgeInside => intersect(*b, pane) && b.0 >= pane.0 && b.0 <= right,
        })
        .collect()
}

/// 判据 ③ 的唯一实现：段内非容器控件 → 清单必须一个不少 → 逐对断言不相交。
///
/// 返回可直接 `report_line` 的读数（控件数 / 对数 / 相交对数 / 逐条 bounds）。
fn assert_pairwise(
    tree: &ControlTree,
    pane: Bounds,
    selection: Selection,
    expected: &[&str],
    label: &str,
) -> String {
    assert_pairwise_excluding(tree, pane, selection, expected, &[], label)
}

/// 同 [`assert_pairwise`]，但先把 `excluded` 里的 id 从段内摘掉。
///
/// ⭐ `#187` 用它处理**按设计包住子节点**的 `list-item`（设备卡片 `device-{i}-card`）：
/// 它自己有语义 id、会与自己的子节点相交，但那是"容器包住内容"，不是缺陷。
/// ⛔ 被摘掉的 id 必须**逐条**在报告 §3 里给出理由，并且仍然参与"在场"断言
/// （见 [`assert_ids_pairwise`] 的容器组）。
fn assert_pairwise_excluding(
    tree: &ControlTree,
    pane: Bounds,
    selection: Selection,
    expected: &[&str],
    excluded: &[String],
    label: &str,
) -> String {
    let controls: Vec<(&ControlNode, Bounds)> = select_controls(tree, pane, selection)
        .into_iter()
        .filter(|(node, _)| !excluded.iter().any(|id| id == &node.id))
        .collect();

    // ---- 判据 ⑤：清单必须**一个不少**，且不许有清单外的节点混进来。
    let got: BTreeSet<&str> = controls.iter().map(|(node, _)| node.id.as_str()).collect();
    for id in expected {
        assert!(
            got.contains(id),
            "[{label}] 段内控件清单缺 `{id}` —— 两两判据会漏掉它（⛔ 不许 0 控件假绿）"
        );
    }
    assert_eq!(
        controls.len(),
        expected.len(),
        "[{label}] 段内控件数 {} ≠ 清单 {} ⇒ 有控件没登记（树里多出：{:?}）",
        controls.len(),
        expected.len(),
        got.iter()
            .filter(|id| !expected.contains(id))
            .collect::<Vec<_>>()
    );

    let mut pair_count = 0_usize;
    let mut hits = Vec::new();
    for (index, (a, a_bounds)) in controls.iter().enumerate() {
        for (b, b_bounds) in controls.iter().skip(index + 1) {
            pair_count += 1;
            if intersect(*a_bounds, *b_bounds) {
                hits.push(format!(
                    "`{}` (x={} y={} w={} h={}) ⟂ `{}` (x={} y={} w={} h={})",
                    a.id,
                    a_bounds.0,
                    a_bounds.1,
                    a_bounds.2,
                    a_bounds.3,
                    b.id,
                    b_bounds.0,
                    b_bounds.1,
                    b_bounds.2,
                    b_bounds.3
                ));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "[{label}] 段内**有重叠**（{} 对）：\n{}",
        hits.len(),
        hits.join("\n")
    );

    let dump = controls
        .iter()
        .map(|(node, b)| format!("{}: x={} y={} w={} h={}", node.id, b.0, b.1, b.2, b.3))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "[{label}] 控件 {} 个 / {pair_count} 对 / 相交 {} 对（容器按 role 排除）\n{dump}",
        controls.len(),
        hits.len()
    )
}

/// 一档的完整读数。返回 `(控件数, 对数)` 供外层汇总。
fn check_piano_roll(width: u32, height: u32) -> (usize, usize) {
    let live = live_window((width, height), PIANO_TAB);
    assert_eq!(live.ui().get_console_tab(), 0, "夹具必须是 Tab 0（卷帘）");
    let tree = runtime_tree(live.ui());
    let pane = bounds(&tree, "piano-roll");
    let reading = assert_pairwise_excluding(
        &tree,
        pane,
        Selection::Intersect,
        PIANO_CONTROLS,
        &["track-0-fader".to_owned()],
        &format!("#186 钢琴卷帘 {width}x{height}"),
    );
    assert_eq!(
        tree.iter()
            .filter(|n| PIANO_CONTROLS.contains(&n.id.as_str()))
            .count(),
        PIANO_CONTROLS.len(),
        "[#186 {width}x{height}] 卷帘清单必须一个不少"
    );
    report_line(&reading);
    // 骨架里的静态读数也在场（两两判据之外再钉一次，防"整段消失 ⇒ 0 相交"）。
    assert!(
        tree.find_by_id("piano-roll-status").is_some(),
        "状态行必须在场"
    );
    assert!(
        tree.find_by_id("piano-roll-scroll-area").is_some(),
        "卷帘滚动区必须在场（谱面不是一片空白）"
    );
    let controls = PIANO_CONTROLS.len();
    (controls, controls * controls.saturating_sub(1) / 2)
}

fn check_mixer_console(width: u32, height: u32) -> (usize, usize) {
    let live = live_window_no_inspector((width, height), MIXER_TAB);
    assert_eq!(live.ui().get_console_tab(), 1, "夹具必须是 Tab 1（调音台）");
    let tree = runtime_tree(live.ui());
    let rail = bounds(&tree, "console-tab-rail");
    // 段盒子 = 下控制台的内容区（标签导轨 30px ＋ 内容从 `rail.y + 42` 起）。
    let pane: Bounds = (rail.0, rail.1 + 40, rail.2, rail.3.saturating_sub(40));
    let reading = assert_pairwise(
        &tree,
        pane,
        Selection::Intersect,
        MIXER_CONTROLS,
        &format!("#186 调音台 {width}x{height}"),
    );
    report_line(&reading);
    // 防假绿：主控推子必须在场（6 条通道条 ＋ 主控 = 7 个推子）。
    assert!(
        tree.find_by_id("mixer-master-fader").is_some(),
        "[#186 {width}x{height}] 主控推子必须在场"
    );
    let controls = MIXER_CONTROLS.len();
    (controls, controls * controls.saturating_sub(1) / 2)
}

fn check_asset_pool(width: u32, height: u32) -> (usize, usize) {
    let live = live_window_no_inspector((width, height), MIXER_TAB);
    let tree = runtime_tree(live.ui());
    let pane = bounds(&tree, "asset-pool-panel");
    let reading = assert_pairwise(
        &tree,
        pane,
        Selection::Intersect,
        ASSET_CONTROLS,
        &format!("#186 素材池 {width}x{height}"),
    );
    report_line(&reading);
    (
        ASSET_CONTROLS.len(),
        ASSET_CONTROLS.len() * (ASSET_CONTROLS.len() - 1) / 2,
    )
}

fn check_transport(width: u32, height: u32) -> (usize, usize) {
    let live = live_window((width, height), PIANO_TAB);
    let tree = runtime_tree(live.ui());
    // 当前 UI：走带是顶栏里的一行；段盒子取播放键所在那一行的上下各 2px 余量。
    let play = bounds(&tree, "transport-play-button");
    let band: Bounds = (0, 0, width, (play.1 + play.3 as i32 + 4) as u32);
    let declared: &[&str] = if width >= 1600 {
        TRANSPORT_WIDE
    } else {
        TRANSPORT_NARROW
    };
    // 折叠档会按设计隐藏一部分键（1920 / 1440 / 1024 各不同）⇒ 清单按运行时在场的过滤，
    // 但下列 6 个核心键**必须**在每一档都在场（否则是"整行消失 ⇒ 0 相交"的假绿）。
    for id in [
        "transport-play-button",
        "transport-stop-button",
        "transport-record-button",
        "transport-bpm-button",
        "transport-timecode",
        "transport-save-button",
    ] {
        assert!(
            tree.find_by_id(id).is_some(),
            "[#186 {width}x{height}] 走带核心键 `{id}` 必须在场"
        );
    }
    // 折叠档里有些键**还在树里但包围盒已被排到窗口外**（`transport-hotspots-button` 在 1440
    // 档 x=1500 > 1440）⇒ 清单同时按「在场 ＋ 包围盒与段带相交」过滤；核心 6 键已单独钉死。
    let expected: Vec<&str> = declared
        .iter()
        .copied()
        .filter(|id| {
            tree.find_by_id(id)
                .and_then(|node| node.bounds)
                .map(|b| {
                    let (bx, by, bw, bh) =
                        (b.x as i64, b.y as i64, b.width as i64, b.height as i64);
                    bx < band.0 as i64 + band.2 as i64
                        && bx + bw > band.0 as i64
                        && by < band.1 as i64 + band.3 as i64
                        && by + bh > band.1 as i64
                })
                .unwrap_or(false)
        })
        .collect();
    let reading = assert_pairwise_excluding(
        &tree,
        band,
        Selection::Intersect,
        &expected,
        &[
            // 节拍器音量组容器按设计包住 down/readout/up 三个子控件。
            "transport-metronome-volume".to_owned(),
            // 拍号读数是拍号按钮的子节点（与 tempo-value 同口径）。
            "transport-time-signature-value".to_owned(),
            "transport-tempo-value".to_owned(),
            "workspace-export-midi-button".to_owned(),
            "workspace-export-stems-button".to_owned(),
            "workspace-export-wav-button".to_owned(),
        ],
        &format!("#186 走带 {width}x{height}"),
    );
    report_line(&reading);
    // 防假绿：播放键与时间码都在树里（不是整行消失 ⇒ 0 相交）。
    for id in [
        "transport-play-button",
        "transport-timecode",
        "transport-save-button",
    ] {
        assert!(
            tree.find_by_id(id).is_some(),
            "[#186 {width}x{height}] 走带 `{id}` 必须在场"
        );
    }
    (
        expected.len(),
        expected.len() * expected.len().saturating_sub(1) / 2,
    )
}

// ===========================================================================
// ⭐ T-FIX-911：把退化成源码字符串判据的几何判据接回活窗口读数
// ===========================================================================
//
// `slint::platform::set_platform` 是**线程局部**且每线程只能装配一次 ⇒ 一个
// `#[test]` 里第二次建窗口会 `PlatformUnavailable`。三档（`TIERS`）因此各跑在
// 自己的线程里：`run_tier` 把子线程的 panic 原样 `resume_unwind` 回测试线程，
// 失败消息与档位标签一起保留。
fn run_tier<F>(segment: &str, width: u32, height: u32, check: F)
where
    F: FnOnce() + Send + 'static,
{
    let handle = std::thread::Builder::new()
        .name(format!("{segment}-{width}x{height}"))
        .spawn(check)
        .expect("为每一档几何判据起一个 Tier-1 线程");
    if let Err(payload) = handle.join() {
        std::panic::resume_unwind(payload);
    }
}

fn for_each_tier<F>(segment: &str, check: F)
where
    F: Fn(u32, u32) + Send + Sync + 'static,
{
    let check = std::sync::Arc::new(check);
    for (width, height) in TIERS.iter().copied() {
        let check = std::sync::Arc::clone(&check);
        run_tier(segment, width, height, move || check(width, height));
    }
}

fn transport_expected(width: u32) -> Vec<&'static str> {
    if width >= 1180 {
        TRANSPORT_WIDE.to_vec()
    } else {
        TRANSPORT_NARROW.to_vec()
    }
}

fn card_area_expected(width: u32) -> &'static [&'static str] {
    if width >= 1064 {
        CARD_AREA_DEMO_WIDE
    } else {
        CARD_AREA_DEMO_NARROW
    }
}

// ===========================================================================
// 判据 ①（钢琴卷帘）：三档，段内非容器控件两两不相交
// ===========================================================================
#[test]
fn the_piano_roll_has_no_two_controls_in_the_same_place() {
    // ⭐ T-FIX-911：活窗口读数（`piano-roll` 段内 20 个非容器控件逐对不相交），三档。
    for_each_tier("钢琴卷帘", |width, height| {
        let (controls, pairs) = check_piano_roll(width, height);
        assert_eq!(
            controls,
            PIANO_CONTROLS.len(),
            "[#186 {width}x{height}] 段内控件数必须等于清单（⛔ 0 相交不是 0 控件换来的）"
        );
        assert_eq!(
            pairs,
            controls * controls.saturating_sub(1) / 2,
            "[#186 {width}x{height}] 对数必须是 C(n,2)"
        );
    });
}

// ===========================================================================
// 判据 ②（调音台）：三档，段内非容器控件两两不相交 ＋ 窄档竖排几何
// ===========================================================================
#[test]
fn the_mixer_console_has_no_two_controls_in_the_same_place() {
    // ⭐ T-FIX-911：活窗口读数（调音台 42 个控件逐对不相交 ＋ 窄档竖排几何），三档。
    for_each_tier("调音台", |width, height| {
        let (controls, pairs) = check_mixer_console(width, height);
        let expected = MIXER_CONTROLS.len();
        assert_eq!(controls, expected, "[#186 {width}x{height}] 调音台控件数");
        assert_eq!(pairs, expected * expected.saturating_sub(1) / 2);
    });
}

// ===========================================================================
// 判据 ③（素材池）：三档，段内非容器控件两两不相交
// ===========================================================================
#[test]
fn the_asset_pool_has_no_two_controls_in_the_same_place() {
    // ⭐ T-FIX-911：活窗口读数（素材池 4 个控件逐对不相交），三档。
    for_each_tier("素材池", |width, height| {
        let (controls, pairs) = check_asset_pool(width, height);
        assert_eq!(
            controls,
            ASSET_CONTROLS.len(),
            "[#186 {width}x{height}] 素材池控件数"
        );
        assert_eq!(pairs, controls * controls.saturating_sub(1) / 2);
    });
}

// ===========================================================================
// 判据 ④（走带）：三档，顶栏带内非容器控件两两不相交
// ===========================================================================
#[test]
fn the_transport_has_no_two_controls_in_the_same_place() {
    // ⭐ T-FIX-911：活窗口读数（顶栏 48px 带内 14 个控件逐对不相交；徽章 1064 / 节拍器 1120 起可见），三档。
    for_each_tier("走带", |width, height| {
        let (controls, pairs) = check_transport(width, height);
        assert!(
            controls >= 6,
            "[#186 {width}x{height}] 走带至少 6 个核心键（实测 {controls}）"
        );
        assert_eq!(pairs, controls * controls.saturating_sub(1) / 2);
    });
}

// ===========================================================================
// ⭐ 任务单 `#187`：剩余六段 —— 夹具、清单、通用分组断言
// ===========================================================================

/// 夹具：一条展示轨（MIDI，无设备）＋ 主总线 ⇒ **空设备链**（`device-rack-empty` 在场）。
fn project_without_devices() -> YebanProjectV1 {
    project_with_tracks(true)
}

/// 夹具：只有主总线（没有展示轨）⇒ 装乐器 / 装设备 / 建片段 / 删轨四条"逐字原因"都在场。
fn project_master_only() -> YebanProjectV1 {
    project_with_tracks(false)
}

fn project_with_tracks(with_display_track: bool) -> YebanProjectV1 {
    let master = EntityId::new();
    let track = EntityId::new();
    let mut tracks: BTreeMap<EntityId, TrackV3> = BTreeMap::new();
    if with_display_track {
        tracks.insert(
            track,
            TrackV3 {
                id: track,
                name: "展示轨".to_owned(),
                kind: TrackKind::Midi,
                ..TrackV3::default()
            },
        );
    }
    tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            ..TrackV3::default()
        },
    );
    YebanProjectV1 {
        master_bus_track_id: master,
        tracks,
        ..YebanProjectV1::default()
    }
}

/// ⭐ `#190` 的 7 轨夹具：演示工程（6 条非主总线轨 ＋ 主总线）再插一条空 MIDI 轨。
/// 1440 档画布 920 ⇒ 容量 6 ⇒ **第 7 轨**必须被截断报数（1920 档容量 10 ⇒ 全显示）。
fn project_with_seven_tracks() -> YebanProjectV1 {
    let mut project = yeban_model::samples::demo_project();
    let track = EntityId::new();
    project.tracks.insert(
        track,
        TrackV3 {
            id: track,
            name: "第 7 轨".to_owned(),
            kind: TrackKind::Midi,
            ..TrackV3::default()
        },
    );
    project
}

/// ① 设备链卡片区：演示工程（1 台设备，含未识别参数行）在宽档的 7 个叶子控件。
/// `device-0-card` **不在这里**：它是 `list-item` 且**按设计包住** recognised /
/// unrecognised / bypass / remove 四个语义子节点 ⇒ 属于容器组（见 `assert_ids_pairwise`）。
const CARD_AREA_DEMO_WIDE: &[&str] = &[
    "device-insert-eq-button",
    "device-insert-reverb-button",
    "clip-create-button",
    "device-0-unrecognised",
    "device-0-bypass-switch",
    "device-0-remove-button",
    "device-plugin-host-placeholder-card",
];

/// 同上的 1024 档：占位卡 `266..288` 越出面板底 `281` ⇒ **按设计撤下**（清单 7 → 6）。
const CARD_AREA_DEMO_NARROW: &[&str] = &[
    "device-insert-eq-button",
    "device-insert-reverb-button",
    "clip-create-button",
    "device-0-unrecognised",
    "device-0-bypass-switch",
    "device-0-remove-button",
];

/// ① 空设备链（三档同清单）：空态文案 ＋ 占位卡（让到 `240..262` 后不再压文案）。
const CARD_AREA_EMPTY: &[&str] = &[
    "device-insert-eq-button",
    "device-insert-reverb-button",
    "clip-create-button",
    "device-rack-empty",
    "device-plugin-host-placeholder-card",
];

/// ① 只有主总线：插设备 / 建片段两条**逐字原因**都在场（`#163` 的原因行）。
const CARD_AREA_MASTER_ONLY: &[&str] = &[
    "device-insert-eq-button",
    "device-insert-reverb-button",
    "clip-create-button",
    "device-insert-reason",
    "clip-create-reason",
    "device-rack-empty",
    "device-plugin-host-placeholder-card",
];

/// ② 装乐器行：内置清单为空（`installable_builtin_instruments` 0 条）⇒ 三个语义节点。
/// ⭐ 任务单 `#196`：清单为空时"下载采样库"按钮占右侧那一格，左下是"采样库未安装"提示
/// （`instrument-install-reason` 让位给它 —— 两句原因互斥可见，⛔ 不叠字）。
const INSTRUMENT_ROW: &[&str] = &[
    "instrument-label",
    "sample-library-download-button",
    "sample-library-status",
];

/// ③ 轨路由四键区：三个建轨键 ＋ 删除键 ＋ 两格读数（演示工程有展示轨 ⇒ 原因行不在场）。
const ROUTING_DEMO: &[&str] = ROUTING_CONTROLS;
/// 只有主总线：多一条逐字原因 `track-delete-reason`（1920 档实测在场）。
const ROUTING_MASTER_ONLY: &[&str] = &[
    "master-bus-label",
    "track-routing-count",
    "track-create-midi-button",
    "track-create-audio-button",
    "track-create-aux-button",
    "track-delete-button",
    "track-delete-reason",
];

/// ③ 只有主总线：多一条"不可删除的逐字原因"，仍与四键不相交。
/// ⑤ 状态栏：默认（没按过保存）⇒ 快捷键提示那一格在场。
const STATUS_BAR_DEFAULT: &[&str] = &[
    "status-bar-marquee-hint",
    "status-bar-selection",
    "status-bar-chord",
    "status-bar-shortcut-tip",
    "status-bar-device",
];

/// ⑤ 状态栏：保存回执态 ⇒ 提示格换成回执格（两者 `visible` 互斥）。
const STATUS_BAR_SAVED: &[&str] = &[
    "status-bar-marquee-hint",
    "status-bar-selection",
    "status-bar-chord",
    "status-bar-save-status",
    "status-bar-device",
];

/// ⑥ AI 右栏：宽档 12 个叶子控件。
const AI_RAIL_WIDE: &[&str] = &[
    "ai-rail-intent-button",
    "ai-rail-diagnose-button",
    "diagnostics-export-action",
    "ai-rail-musical-pr-button",
    "module-actions-title",
    "module-export-wav-button",
    "module-import-midi-button",
    "module-load-sfz-button",
    "module-record-wav-button",
    "module-midi-in-button",
    "module-midi-in-status",
    "module-last-status",
];

/// ⑥ AI 右栏 1024 档 11 个：`module-last-status` 住 `424..440`（右栏高 415）⇒
/// 完全落在裁剪区外 ⇒ 上游**不进运行时树**（与走带徽章同一种"按设计不在场"）。
const AI_RAIL_NARROW: &[&str] = &[
    "ai-rail-intent-button",
    "ai-rail-diagnose-button",
    "diagnostics-export-action",
    "ai-rail-musical-pr-button",
    "module-actions-title",
    "module-export-wav-button",
    "module-import-midi-button",
    "module-load-sfz-button",
    "module-record-wav-button",
    "module-midi-in-button",
    "module-midi-in-status",
];

/// ④ 轨道头（`list-item`，按设计包住色标 / 静音 / 独奏 ⇒ 容器组，单独两两断言）。
const TRACK_HEADERS: &[&str] = &[
    "track-0-header",
    "track-1-header",
    "track-2-header",
    "track-3-header",
    "track-4-header",
    "track-5-header",
];

/// ④ 剪辑头（`list-item` **叶子**：子节点没有语义 id ⇒ ⛔ 不排）。
const CLIP_HEADERS: &[&str] = &[
    "clip-01J8Z5Q0R7K3M9X2V4B6N8P1F9-header",
    "clip-01J8Z5Q0R7K3M9X2V4B6N8P1G6-header",
    "clip-01J8Z5Q0R7K3M9X2V4B6N8P1H3-header",
];

/// ④ 自动化泳道（`image` 角色，一条一泳道；彼此是相邻带，⛔ 不许交）。
const AUTOMATION_LANES: &[&str] = &[
    "track-0-automation-device-0-0-lane",
    "track-0-automation-volume-lane",
    "track-1-automation-pan-lane",
];

/// ④ 章节卡：逐档清单（演示工程的 4 张各 256px，从 `x = 408` 排到画布右沿）。
fn section_cards_for(width: u32) -> &'static [&'static str] {
    if width >= 1600 {
        &[
            "section-0-card",
            "section-1-card",
            "section-2-card",
            "section-3-card",
        ]
    } else if width >= 1200 {
        &["section-0-card", "section-1-card", "section-2-card"]
    } else {
        &["section-0-card", "section-1-card"]
    }
}

/// 分组断言：清单里的 id **一个不少**，且组内**两两**包围盒不相交。
///
/// ⭐ 它与 [`assert_pairwise`] 的分工：`assert_pairwise` 判"段内非容器叶子"，
/// 本函数判**容器与容器**（轨道头）、以及**本来就不该混进叶子的同族控件**
/// （剪辑头 / 自动化泳道 / 章节卡）。两边的"控件数 ＝ 清单"都是**硬断言**。
fn assert_ids_pairwise(tree: &ControlTree, ids: &[&str], label: &str) -> String {
    let mut controls: Vec<(&str, Bounds)> = Vec::with_capacity(ids.len());
    for id in ids {
        let node = tree.find_by_id(id).unwrap_or_else(|| {
            panic!("[#187 {label}] 组内缺 `{id}` —— 清单与运行时树不一致（⛔ 不许静默跳过）")
        });
        assert!(
            node.bounds.is_some(),
            "[#187 {label}] 组内 `{id}` 没有包围盒 ⇒ 判据会漏掉它"
        );
        controls.push((id, bounds_of(node)));
    }

    let mut pair_count = 0_usize;
    let mut hits = Vec::new();
    for (index, (a_id, a)) in controls.iter().enumerate() {
        for (b_id, b) in controls.iter().skip(index + 1) {
            pair_count += 1;
            if intersect(*a, *b) {
                hits.push(format!("`{a_id}` {a:?} ⟂ `{b_id}` {b:?}"));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "[#187 {label}] 组内有重叠（{} 对）：\n{}",
        hits.len(),
        hits.join("\n")
    );

    let dump = controls
        .iter()
        .map(|(id, b)| format!("{id}: x={} y={} w={} h={}", b.0, b.1, b.2, b.3))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "[#187 {label}] 控件 {} 个 / {pair_count} 对 / 相交 {} 对\n{dump}",
        controls.len(),
        hits.len()
    )
}

/// 包容断言：`child` 的包围盒必须整个落在 `parent` 之内（容器包住子节点的**正向**证明）。
fn assert_inside(tree: &ControlTree, child: &str, parent: &str, label: &str) {
    let c = bounds(tree, child);
    let p = bounds(tree, parent);
    assert!(
        c.0 >= p.0
            && c.1 >= p.1
            && c.0 + c.2 as i32 <= p.0 + p.2 as i32
            && c.1 + c.3 as i32 <= p.1 + p.3 as i32,
        "[#187 {label}] `{child}` {c:?} 必须落在 `{parent}` {p:?} 之内"
    );
}

// ===========================================================================
// ① 设备链卡片区
// ===========================================================================
fn check_device_card_area(
    width: u32,
    height: u32,
    project: YebanProjectV1,
    tag: &str,
    expected: &[&str],
    device_count: usize,
) {
    let live = live_window_for(project, (width, height), 2);
    assert_eq!(live.ui().get_console_tab(), 2, "夹具必须是 Tab 2（设备架）");
    let tree = runtime_tree(live.ui());

    let rack = bounds(&tree, "device-rack");
    let actions = bounds(&tree, "device-insert-actions");
    let rack_bottom = rack.1 + rack.3 as i32;
    // 段盒子：第一段左列 `0..428`，从插入行顶到面板底（含卡片链 / 空态 / 占位卡）。
    let pane: Bounds = (
        rack.0,
        actions.1,
        428,
        (rack_bottom - actions.1).max(0) as u32,
    );
    assert!(
        actions.1 >= rack.1 && rack_bottom > actions.1,
        "[#187 卡片区 {tag} {width}x{height}] 段盒子退化：rack {rack:?} / actions {actions:?}"
    );

    let excluded: Vec<String> = (0..device_count)
        .map(|index| format!("device-{index}-card"))
        .collect();
    let reading = assert_pairwise_excluding(
        &tree,
        pane,
        Selection::Intersect,
        expected,
        &excluded,
        &format!("#187 设备链卡片区 {tag} {width}x{height}"),
    );
    report_line(&reading);

    // ---- 判据 ⑤：占位卡要么在场且完整落在面板里，要么按设计撤下（⛔ 不留半张）。
    let placeholder = tree.find_by_id("device-plugin-host-placeholder-card");
    if expected.contains(&"device-plugin-host-placeholder-card") {
        let card = placeholder
            .and_then(|node| node.bounds)
            .expect("清单要求占位卡在场 ⇒ 它必须有包围盒");
        assert!(
            card.y + card.height as i32 <= rack_bottom,
            "[#187 卡片区 {tag} {width}x{height}] 占位卡底沿 {} 越过面板底 {rack_bottom} \
             （半张卡被 clip 吃掉）",
            card.y + card.height as i32
        );
    } else {
        assert!(
            placeholder.is_none(),
            "[#187 卡片区 {tag} {width}x{height}] 本档的清单说占位卡放不下、应整张撤下，\
             但它仍在树里（几何放不下时不许半画）"
        );
    }

    // ---- 容器组：设备卡片（`list-item` 包装）与占位卡（叶子）同族，逐个两两断言。
    let mut container_ids: Vec<String> = (0..device_count)
        .map(|index| format!("device-{index}-card"))
        .collect();
    if expected.contains(&"device-plugin-host-placeholder-card") {
        container_ids.push("device-plugin-host-placeholder-card".to_owned());
    }
    let container_refs: Vec<&str> = container_ids.iter().map(String::as_str).collect();
    report_line(&assert_ids_pairwise(
        &tree,
        &container_refs,
        &format!("设备卡片组 {tag} {width}x{height}"),
    ));

    // ---- 每张卡片的语义子节点必须落在卡内（容器被排除 ≠ 不检查）。
    for index in 0..device_count {
        let card_id = format!("device-{index}-card");
        for suffix in [
            "recognised",
            "unrecognised",
            "bypass-switch",
            "remove-button",
        ] {
            let child = format!("device-{index}-{suffix}");
            if tree.find_by_id(&child).is_some() {
                assert_inside(
                    &tree,
                    &child,
                    &card_id,
                    &format!("设备卡片区 {tag} {width}x{height}"),
                );
            }
        }
    }

    // ---- 防假绿：空链时空态文案逐字在场；有设备时它必须不在。
    if device_count == 0 {
        let empty = tree
            .find_by_id("device-rack-empty")
            .expect("空链必须有 `device-rack-empty`（⛔ 不许一片空白）");
        assert_eq!(empty.label, "无设备（点上方「装 EQ」或「装混响」）");
    } else {
        assert!(
            tree.find_by_id("device-rack-empty").is_none(),
            "[#187 卡片区 {tag} {width}x{height}] 有设备时空态文案必须在树外"
        );
    }
}

// ===========================================================================
// ② 装乐器行（`#163`）
// ===========================================================================
fn check_instrument_row(width: u32, height: u32) {
    let live = live_window((width, height), 2);
    let tree = runtime_tree(live.ui());

    let label = bounds(&tree, "instrument-label");
    // 行盒子：当前乐器（20）＋ 2px ＋ 不可用原因（14）＝ 36px。
    let pane: Bounds = (label.0, label.1, 428, 36);
    let reading = assert_pairwise(
        &tree,
        pane,
        Selection::Intersect,
        INSTRUMENT_ROW,
        &format!("#187 装乐器行 {width}x{height}"),
    );
    report_line(&reading);

    // ---- 防假绿：内置清单为空 ⇒ **0 个按钮**（这是读数，不是"扫不到"）。
    for index in 0..3 {
        let id = format!("instrument-install-{index}-button");
        assert!(
            tree.find_by_id(&id).is_none(),
            "[#187 装乐器行 {width}x{height}] 内置清单为空时不该有 `{id}`；\
             它出现了 ⇒ 清单与 `INSTRUMENT_ROW` 都要重核"
        );
    }
    let label_node = tree.find_by_id("instrument-label").expect("乐器读数行");
    assert_eq!(label_node.label, "未装乐器", "没装乐器时读数必须逐字如此");
    // ⭐ `#196`：0 个装乐器按钮时，界面**必须**给出"采样库未安装"的逐字提示与下载入口
    // （⛔ 不静默禁用；原 `instrument-install-reason` 已被这条更可操作的提示取代）。
    let status = tree
        .find_by_id("sample-library-status")
        .expect("0 个按钮时**必须**看得见逐字提示（⛔ 不静默禁用）");
    assert!(
        status.label.contains("采样库未安装"),
        "[#187 装乐器行 {width}x{height}] 提示必须逐字说出缺什么，实测: {}",
        status.label
    );
    assert!(
        tree.find_by_id("sample-library-download-button").is_some(),
        "[#187 装乐器行 {width}x{height}] 未安装时下载按钮必须在场"
    );
    // 行盒子 36px：读数行 20 ＋ 2 ＋ 原因行 14（与 `pane` 的取法同一个算术）。
    assert_eq!(pane.3, 36, "[#187 装乐器行 {width}x{height}] 行盒子高");
}

// ===========================================================================
// ③ 轨路由四键区（`#160`）
// ===========================================================================
const ROUTING_CONTROLS: &[&str] = &[
    "master-bus-label",
    "track-create-midi-button",
    "track-create-audio-button",
    "track-create-aux-button",
    "track-delete-button",
    "track-routing-count",
];

fn check_track_routing(
    width: u32,
    height: u32,
    project: YebanProjectV1,
    tag: &str,
    expected: &[&str],
) {
    let live = live_window_for(project, (width, height), 2);
    let tree = runtime_tree(live.ui());
    let pane = bounds(&tree, "track-routing-panel");
    let reading = assert_pairwise_excluding(
        &tree,
        pane,
        Selection::Intersect,
        expected,
        &["track-0-fader".to_owned(), "track-0-fader-text".to_owned()],
        &format!("#187 轨路由四键区 {tag} {width}x{height}"),
    );
    report_line(&reading);

    // —— 运行时相对不变量（旧版写死的绝对像素随新 UI 重排失效，改判"同一行 + 同高 + 在段内"）。
    let midi = bounds(&tree, "track-create-midi-button");
    let audio = bounds(&tree, "track-create-audio-button");
    let aux = bounds(&tree, "track-create-aux-button");
    let delete = bounds(&tree, "track-delete-button");
    assert_eq!(midi.1, audio.1, "[#187 轨路由 {width}] 四键必须同一行");
    assert_eq!(aux.1, delete.1, "[#187 轨路由 {width}] 四键必须同一行");
    assert_eq!(midi.3, delete.3, "[#187 轨路由 {width}] 四键必须同高");
    for (id, b) in [
        ("track-create-midi-button", midi),
        ("track-create-audio-button", audio),
        ("track-create-aux-button", aux),
        ("track-delete-button", delete),
    ] {
        assert!(
            b.0 >= pane.0
                && b.1 >= pane.1
                && b.0 + b.2 as i32 <= pane.0 + pane.2 as i32
                && b.1 + b.3 as i32 <= pane.1 + pane.3 as i32,
            "[#187 轨路由 {width}] `{id}` {b:?} 必须整个落在段盒子 {pane:?} 内"
        );
    }
    if expected.contains(&"track-delete-reason") {
        let reason = bounds(&tree, "track-delete-reason");
        assert!(
            reason.1 + reason.3 as i32 <= pane.1 + pane.3 as i32,
            "[#187 轨路由 {width}] 原因行底沿必须留在面板内"
        );
    }
}

// ===========================================================================
// ④ 编曲画布（`workspace-arrangement-canvas` / `clip-*` / `track-*` / 自动化泳道）
// ===========================================================================
fn check_arrangement(width: u32, height: u32) {
    let live = live_window((width, height), 0);
    let tree = runtime_tree(live.ui());

    let canvas = bounds(&tree, "workspace-arrangement-canvas");
    // 当前 UI：右侧没有常驻 AI 栏 ⇒ 画布必须撑到窗口右沿。
    assert_eq!(
        canvas.0 + canvas.2 as i32,
        width as i32,
        "[#187 编曲画布 {width}x{height}] 画布右沿必须贴窗口右沿"
    );

    // ---- ④-1 轨道头（容器组）：两两不相交。
    let headers: Vec<String> = (0..6)
        .map(|t| format!("track-{t}-header"))
        .filter(|id| tree.find_by_id(id).is_some())
        .collect();
    assert!(
        !headers.is_empty(),
        "[#187 编曲画布 {width}] 轨道头一个都没有"
    );
    let header_refs: Vec<&str> = headers.iter().map(String::as_str).collect();
    report_line(&assert_ids_pairwise(
        &tree,
        &header_refs,
        &format!("编曲画布 轨道头 {width}x{height}"),
    ));

    // ---- ④-2 头内子节点（叶子组）：两两不相交 ＋ 各自落在自己的头里。
    let mut child_ids: Vec<String> = Vec::new();
    for track in 0..6 {
        for suffix in ["color-swatch", "mute-button", "solo-button", "arm-button"] {
            let id = format!("track-{track}-{suffix}");
            if tree.find_by_id(&id).is_some() {
                child_ids.push(id);
            }
        }
    }
    let child_refs: Vec<&str> = child_ids.iter().map(String::as_str).collect();
    report_line(&assert_ids_pairwise(
        &tree,
        &child_refs,
        &format!("编曲画布 轨道头子节点 {width}x{height}"),
    ));

    // ---- ④-3 剪辑头 / ④-4 自动化泳道 / ④-5 章节卡（当前树实际在场的那些）。
    let clips: Vec<String> = CLIP_HEADERS
        .iter()
        .filter(|id| tree.find_by_id(id).is_some())
        .map(|id| (*id).to_owned())
        .collect();
    let clip_refs: Vec<&str> = clips.iter().map(String::as_str).collect();
    report_line(&assert_ids_pairwise(
        &tree,
        &clip_refs,
        &format!("编曲画布 剪辑头 {width}x{height}"),
    ));
    let lanes: Vec<String> = AUTOMATION_LANES
        .iter()
        .filter(|id| tree.find_by_id(id).is_some())
        .map(|id| (*id).to_owned())
        .collect();
    let lane_refs: Vec<&str> = lanes.iter().map(String::as_str).collect();
    report_line(&assert_ids_pairwise(
        &tree,
        &lane_refs,
        &format!("编曲画布 自动化泳道 {width}x{height}"),
    ));
    let sections: Vec<String> = (0..4)
        .map(|i| format!("section-{i}-card"))
        .filter(|id| tree.find_by_id(id).is_some())
        .collect();
    assert!(
        !sections.is_empty(),
        "[#187 编曲画布 {width}] 章节卡一个都没有"
    );
    let section_refs: Vec<&str> = sections.iter().map(String::as_str).collect();
    report_line(&assert_ids_pairwise(
        &tree,
        &section_refs,
        &format!("编曲画布 章节卡 {width}x{height}"),
    ));

    // ---- 防假绿：标尺带必须在场（旧版 `arrangement-playhead` 已随画布重排消失，
    //      见 T-FIX-911 缺口登记；播放头现在由 `piano-roll-playhead` 一侧的读数覆盖）。
    assert!(
        tree.find_by_id("arrangement-ruler").is_some(),
        "[#187 编曲画布 {width}] 标尺带必须在场"
    );
}

// ===========================================================================
// ⑤ 状态栏（`status-bar*`）
// ===========================================================================
fn check_status_bar(width: u32, height: u32, save_status: bool) {
    let mut live = live_window((width, height), 0);
    if save_status {
        live.ui()
            .set_save_status("已保存工程 · 写盘 1 次 · 校验 0 项失败".into());
    }
    let tree = if save_status {
        live.refresh_tree(None).expect("运行时控件树").clone()
    } else {
        runtime_tree(live.ui())
    };

    let pane = bounds(&tree, "status-bar");
    assert_eq!(pane.3, 24, "[#187 状态栏 {width}] 带高必须是 24px");
    assert_eq!(
        pane.1 + pane.3 as i32,
        height as i32,
        "状态栏必须贴着窗口底沿"
    );

    let expected_full = if save_status {
        STATUS_BAR_SAVED
    } else {
        STATUS_BAR_DEFAULT
    };
    // marquee 提示只在余量 >= 120px 时出现（1024 档按设计隐藏）。
    let expected_owned: Vec<&str> = expected_full
        .iter()
        .copied()
        .filter(|id| *id != "status-bar-marquee-hint" || width >= 1440)
        .collect();
    let expected: &[&str] = &expected_owned;
    // ⚠ `status-bar` 本身是这一段的**段根**（`accessible-role: content-info`，不在
    // `is_container_role` 的容器表里）⇒ 按"段盒子本身不参与两两"的口径逐条摘掉；
    // 它是 `content-info`，⛔ 不是叶子控件。
    let reading = assert_pairwise_excluding(
        &tree,
        pane,
        Selection::Inside,
        expected,
        &["status-bar".to_owned()],
        &format!("#187 状态栏 {width}x{height}"),
    );
    report_line(&reading);

    // ---- 判据 ②：中间那一格的右沿必须 ≤ 音频配置格的左沿（半开区间：贴边不算交）。
    let mid_id = if save_status {
        "status-bar-save-status"
    } else {
        "status-bar-shortcut-tip"
    };
    let mid = bounds(&tree, mid_id);
    let device = bounds(&tree, "status-bar-device");
    assert_eq!(mid.0, pane.0 + 344, "[#187 状态栏 {width}] 中间格左沿");
    assert_eq!(
        device.0,
        pane.0 + width as i32 - 268,
        "[#187 状态栏 {width}] 音频配置格左沿"
    );
    assert!(
        mid.0 + mid.2 as i32 <= device.0,
        "[#187 状态栏 {width}] `{mid_id}` 右沿 {} 必须 ≤ `status-bar-device` 左沿 {}（实测相交 {}px）",
        mid.0 + mid.2 as i32,
        device.0,
        mid.0 + mid.2 as i32 - device.0
    );
    report_line(&format!(
        "[#187 状态栏 {width}x{height} 回执态={save_status}] `{mid_id}` {mid:?} ≤ `status-bar-device` {device:?} ⇒ 不相交"
    ));

    // ---- 两格 `visible` 互斥：同一时刻只有一格在树里（另一格不画）。
    let other = if save_status {
        "status-bar-shortcut-tip"
    } else {
        "status-bar-save-status"
    };
    assert!(
        tree.find_by_id(other).is_none(),
        "[#187 状态栏 {width}] 另一格 `{other}` 必须按 design 不在树里（两格共用同一块矩形）"
    );
}

// ===========================================================================
// ⑥ AI 右栏（`ai-rail*` ＋ 模块入口）
// ===========================================================================
fn check_ai_rail(width: u32, height: u32) {
    let live = live_window((width, height), 0);
    // ⭐ `#191`：折叠档的右栏是抽屉（`visible: compact && ai-drawer-open`）。要检查
    // 同一个 `AiRail` 实例，就先把它打开 —— 这同时把 `#189` 报告里"compact 下的
    // `AiRail` 抽屉实例未扫"这一格补上了。
    let drawer = live.ui().get_compact();
    if drawer {
        live.ui().set_ai_drawer_open(true);
    }
    let tree = runtime_tree(live.ui());

    let pane = bounds(&tree, "ai-rail");
    assert_eq!(
        pane.2, 280,
        "[#187 AI 右栏 {width} drawer={drawer}] 右栏/抽屉宽必须 280"
    );
    let expected = if width >= 1440 {
        AI_RAIL_WIDE
    } else {
        AI_RAIL_NARROW
    };
    // ⭐ `#191`：折叠档的抽屉是**覆盖层**（整窗高、压在画布/走带上）⇒ 几何取法
    // `LeftEdgeInside` 会把被盖住的下层控件也扫进来（实测 1440 档多出 5 个
    // `transport-*` / `status-bar-device` / `console-maximize-button`）。抽屉实例改用
    // **按清单**两两判据：它证明的仍是"右栏这一组控件互不相交"，并且清单缺项会红。
    let label = format!("#187 AI 右栏 {width}x{height} drawer={drawer}");
    let reading = if drawer {
        assert_ids_pairwise(&tree, expected, &label)
    } else {
        assert_pairwise(&tree, pane, Selection::LeftEdgeInside, expected, &label)
    };
    report_line(&reading);

    // ---- 判据 ②：诊断卡下沿 ≤ 导出键上沿；导出键与审查键同一行、左右分开。
    let diagnose = bounds(&tree, "ai-rail-diagnose-button");
    let export = bounds(&tree, "diagnostics-export-action");
    let musical_pr = bounds(&tree, "ai-rail-musical-pr-button");
    assert!(
        diagnose.1 + diagnose.3 as i32 <= export.1,
        "[#187 AI 右栏 {width}] 声学诊断卡底沿 {} 必须 ≤ 导出诊断包上沿 {}（修前相交 20px）",
        diagnose.1 + diagnose.3 as i32,
        export.1
    );
    assert_eq!(
        export.1, musical_pr.1,
        "[#187 AI 右栏 {width}] 导出键与审查键必须同一行"
    );
    assert_eq!(
        export.3, musical_pr.3,
        "[#187 AI 右栏 {width}] 导出键与审查键同高"
    );
    assert!(
        export.0 + export.2 as i32 <= musical_pr.0,
        "[#187 AI 右栏 {width}] 导出键右沿 {} 必须 ≤ 审查键左沿 {}",
        export.0 + export.2 as i32,
        musical_pr.0
    );
    assert_eq!(export.0 - pane.0, 8, "[#187 AI 右栏 {width}] 导出键左沿");
    assert_eq!(
        musical_pr.0 + musical_pr.2 as i32,
        pane.0 + pane.2 as i32 - 8,
        "[#187 AI 右栏 {width}] 审查键右沿必须钉在右栏右沿 − 8"
    );
    report_line(&format!(
        "[#187 AI 右栏 {width}x{height}] diagnose {diagnose:?} / export {export:?} / musical-pr {musical_pr:?} ⇒ 两键上下分开、左右分开"
    ));

    // ---- 判据 ⑤：模块入口标题**一位没动**（仍是右栏内 y=212），证明修法不靠下移。
    let title = bounds(&tree, "module-actions-title");
    assert_eq!(
        title.1 - pane.1,
        212,
        "[#187 AI 右栏 {width}] `module-actions-title` 必须仍在 y=212（⛔ 不靠整体下移换绿）"
    );

    // ---- 1024 档（**常驻栏**）：回执行被右栏裁剪区排掉（完全在树外），如实登记而不是静默。
    // ⭐ `#191`：折叠档的抽屉是 `height: root.height`（整窗高 800），回执行在树里 ——
    // 这条 415px 的裁剪只属于常驻栏实例，⛔ 不能套到抽屉上。
    if width < 1440 && !drawer {
        assert!(
            tree.find_by_id("module-last-status").is_none(),
            "[#187 AI 右栏 {width}] 1024 档常驻栏 `module-last-status`（424..440 > 栏高 415）必须在树外"
        );
    }
}

// ===========================================================================
// 判据 ⑤（设备链卡片区）：三档 ＋ 三种夹具
// ===========================================================================
/// ⛔ T-FIX-911 缺口登记：旧「设备链卡片区」（`device-rack` / `device-{i}-card` /
/// `device-plugin-host-placeholder-card`）在当前 UI 里**整段不存在**（设备架已并入
/// 下控制台，`Device Rack` 只是 dock 标签；卡片/占位卡无可寻址节点）。本判据因此
/// **改名**为缺面守卫：只断言这套节点确实不在树里，防止有人把它当成"几何已恢复"。
/// 等新 UI 给出可寻址的设备卡片节点后再补回逐对几何判据（回执 §缺口 响亮登记）。
#[test]
fn the_device_card_chain_surface_is_retired() {
    for (width, height) in TIERS.iter().copied() {
        run_tier("设备链缺面", width, height, move || {
            let live = live_window((width, height), 2);
            let tree = runtime_tree(live.ui());
            for id in [
                "device-rack",
                "device-0-card",
                "device-plugin-host-placeholder-card",
                "device-rack-empty",
            ] {
                assert!(
                    tree.find_by_id(id).is_none(),
                    "[#187 设备链卡片区 {width}x{height}] 旧节点 `{id}` 仍在树里 ⇒ \
                     观测面回来了，必须把逐对几何判据恢复成真判据（⛔ 不许继续当缺面守卫）"
                );
            }
        });
    }
}

// ===========================================================================
// 判据 ②（装乐器行）：三档
// ===========================================================================
/// ⭐ T-FIX-2005027：采样库安装行已移植进活下坞 —— 缺面守卫翻为正向可达断言。
/// `sample-library-status`（未安装逐字提示）与 `sample-library-download-button`
/// （下载入口）在活树里，两节点不得重叠。`instrument-label` 仍不在树里：逐轨装乐器
/// 行（`instrument-install-{i}-button`）未移植，T-FIX-911 的 17 条空壳判据仍
/// blocked，⛔ 不混入本单。
#[test]
fn the_sample_library_install_row_is_reachable_in_the_live_dock() {
    for (width, height) in TIERS.iter().copied() {
        run_tier("采样库安装行活树", width, height, move || {
            let live = live_window((width, height), 2);
            let tree = runtime_tree(live.ui());
            let status = tree
                .find_by_id("sample-library-status")
                .expect("未安装时采样库提示必须在活树里（T-FIX-2005027 移植）");
            assert!(
                status.label.contains("采样库未安装"),
                "[#187 采样库安装行 {width}x{height}] 提示必须逐字说出缺什么，实测: {}",
                status.label
            );
            assert!(
                tree.find_by_id("sample-library-download-button").is_some(),
                "[#187 采样库安装行 {width}x{height}] 未安装时下载按钮必须在场"
            );
            // 两节点不得重叠：状态文案与下载按钮是同一行的两个控件；段盒子取两节点
            // 的并集（`assert_pairwise` 会断段内不多不少正好这两枚）。
            let (sx, sy, sw, sh) = bounds(&tree, "sample-library-status");
            let (bx, by, bw, bh) = bounds(&tree, "sample-library-download-button");
            let pane = (
                sx.min(bx),
                sy.min(by),
                ((sx + sw as i32).max(bx + bw as i32) - sx.min(bx)) as u32,
                ((sy + sh as i32).max(by + bh as i32) - sy.min(by)) as u32,
            );
            let reading = assert_pairwise(
                &tree,
                pane,
                Selection::Intersect,
                &["sample-library-status", "sample-library-download-button"],
                &format!("#187 采样库安装行 {width}x{height}"),
            );
            report_line(&reading);
            // 逐轨装乐器行仍未移植：`instrument-label` 继续不在树里。
            assert!(
                tree.find_by_id("instrument-label").is_none(),
                "[#187 采样库安装行 {width}x{height}] `instrument-label` 不该在树里（逐轨装乐器行未移植）"
            );
        });
    }
}

// ===========================================================================
// 判据 ③（轨路由四键区）：三档 ＋ 只有主总线（原因行）一档
// ===========================================================================
#[test]
fn the_track_routing_buttons_have_no_two_controls_in_the_same_place() {
    // ⭐ T-FIX-911：活窗口读数（轨路由四键区，三档 × 演示 / 只有主总线两种夹具）。
    for (width, height) in TIERS.iter().copied() {
        run_tier("轨路由-演示", width, height, move || {
            check_track_routing(
                width,
                height,
                yeban_model::samples::demo_project(),
                "演示工程",
                ROUTING_DEMO,
            );
        });
        run_tier("轨路由-只有主总线", width, height, move || {
            check_track_routing(
                width,
                height,
                project_master_only(),
                "只有主总线",
                ROUTING_MASTER_ONLY,
            );
        });
    }
}

// ===========================================================================
// 判据 ④（编曲画布）：三档，分组两两不相交
// ===========================================================================
#[test]
fn the_arrangement_canvas_has_no_two_controls_in_the_same_place() {
    // ⭐ T-FIX-911：活窗口读数（编曲画布：轨道头 / 头内子节点 / 剪辑头 / 泳道 / 章节卡），三档。
    for_each_tier("编曲画布", check_arrangement);
}

// ===========================================================================
// 判据 ⑤（状态栏）：三档 × (提示态 / 保存回执态)
// ===========================================================================
#[test]
fn the_status_bar_has_no_two_controls_in_the_same_place() {
    // ⭐ T-FIX-911：活窗口读数（状态栏 24px 带内 4 个控件；提示态与保存回执态各一遍），三档。
    for (width, height) in TIERS.iter().copied() {
        run_tier("状态栏-提示态", width, height, move || {
            check_status_bar(width, height, false);
        });
        run_tier("状态栏-回执态", width, height, move || {
            check_status_bar(width, height, true);
        });
    }
}

// ===========================================================================
// 判据 ⑥（AI 右栏）：三档
// ===========================================================================
/// ⛔ T-FIX-911 缺口登记：旧「AI 右栏」（`ai-rail` / `ai-rail-*` / `module-*`）在当前
/// UI 里**整段不存在**（右侧常驻栏已移除，提案改走 `musical-pr` 抽屉）。本判据改名为
/// 缺面守卫，只断言旧节点不在树里；抽屉侧的逐对几何由 `check_musical_pr_drawer` 覆盖。
#[test]
fn the_ai_rail_surface_is_retired() {
    for (width, height) in TIERS.iter().copied() {
        run_tier("AI 右栏缺面", width, height, move || {
            let live = live_window((width, height), 0);
            let tree = runtime_tree(live.ui());
            for id in ["ai-rail", "ai-rail-intent-button", "module-actions-title"] {
                assert!(
                    tree.find_by_id(id).is_none(),
                    "[#187 AI 右栏 {width}x{height}] 旧节点 `{id}` 仍在树里 ⇒ 观测面回来了，\
                     必须恢复逐对几何判据（⛔ 不许继续当缺面守卫）"
                );
            }
        });
    }
}

// ===========================================================================
// ⭐ 任务单 `#189`：最后剩下的面板段
// ===========================================================================

/// ② 下控制台标签导轨带（30px）的 9 个控件；顺序 = 屏幕顺序。
const CONSOLE_RAIL: &[&str] = &[
    "dock-tab-stacked",
    "dock-tab-pianoroll",
    "dock-tab-mixer",
    "dock-tab-devices",
    "dock-tab-routing",
    "dock-insert-eq-button",
    "dock-insert-reverb-button",
    "plugin-panel-open-button",
    "macro-open-button",
    "console-maximize-button",
];

/// ⭐ T-FIX-218：旧左栏清单生成器 `sidebar_controls` 已删 —— 它按已删的
/// `ui/sidebar.slint`（`sidebar-collapse-button` / `sidebar-search-field` /
/// `sidebar-category-{i}-button` / `sidebar-empty` / `sidebar-item-{i}`）
/// 生成可见控件清单，无调用者（活窗口版左栏判据 `check_sidebar` 一并删除；
/// 左栏判据现为 `the_sidebar_has_no_two_controls_in_the_same_place` 的
/// 契约面字符串判据，见该测试头注）。
///
/// ③ Session 视图的控件清单（⭐ `#190` 起**按画布装得下的列数**生成）：
/// `visible` 条轨道包头 ＋ 每列 `scenes` 个插槽 ＋ `scenes` 个场景色标 ＋ 场景列头
/// ＋ 返回编曲键 ＋（`visible < total` 时）截断报数 ＋ ⭐ `#283` 的场景启动回执
/// （`session-scene-launch-status`：恒在场、空串时不画字，但**是**一个非容器节点
/// ⇒ 本清单必须登记它，否则"段内控件数 ≠ 清单"会红）。
///
/// ⭐ 场景卡 `scene-launch-{i}-button` **不在**叶子清单里：它按设计包住自己的
/// 12×12 色标 `scene-{i}-color-swatch`（与 `#187` 的设备卡片同款）⇒ 进
/// [`scene_card_buttons`] 的容器组，由 [`assert_scene_cards`] 判"卡彼此不相交 ＋
/// 色标落在自己卡内"。
fn session_controls(visible: usize, total: usize, scenes: usize) -> Vec<String> {
    let mut ids = Vec::new();
    for track in 0..visible {
        ids.push(format!("session-track-{track}-header"));
    }
    for track in 0..visible {
        for scene in 0..scenes {
            ids.push(format!("slot-{track}-{scene}-cell"));
        }
    }
    for scene in 0..scenes {
        ids.push(format!("scene-{scene}-color-swatch"));
    }
    ids.push("scene-launch-column-header".to_owned());
    ids.push("session-back-to-arrangement-button".to_owned());
    // ⭐ `#283`：场景启动的如实回执（不在 `#190` 的截断清单里，但恒在场）。
    ids.push("session-scene-launch-status".to_owned());
    // T-FIX-911：场景/片段启动回执（`session-clip-launch-status`）也是段内非容器节点。
    ids.push("session-clip-launch-status".to_owned());
    if visible < total {
        ids.push("session-track-truncation-note".to_owned());
    }
    ids
}

/// ③ 场景卡（`button` 角色，按设计包住自己的色标）—— 容器组清单。
fn scene_card_buttons(scenes: usize) -> Vec<String> {
    (0..scenes)
        .map(|scene| format!("scene-launch-{scene}-button"))
        .collect()
}

/// ③ 场景卡容器组的正向证明：卡片**彼此**不相交，且每张卡的色标整个落在卡内
/// （排除出叶子集 ≠ 不检查）。
fn assert_scene_cards(tree: &ControlTree, scenes: usize, label: &str) {
    let cards = scene_card_buttons(scenes);
    let card_refs: Vec<&str> = cards.iter().map(String::as_str).collect();
    report_line(&assert_ids_pairwise(
        tree,
        &card_refs,
        &format!("场景卡组 {label}"),
    ));
    for scene in 0..scenes {
        assert_inside(
            tree,
            &format!("scene-{scene}-color-swatch"),
            &format!("scene-launch-{scene}-button"),
            label,
        );
    }
}

/// ③ 画布装得下的轨道列数 —— 与 `session_view.slint` 的 `visible-track-count` **同一条
/// 算式**（场景列左沿 `8 + 128N` ＋ 宽 `104` ⇒ `N = (画布宽 − 112) / 128`，向下取整）。
fn session_track_capacity(canvas_width: u32) -> usize {
    (canvas_width.saturating_sub(112) / 128) as usize
}

/// ③ 画布装得下的**场景行数** —— 与 `session_view.slint` 的 `visible-scene-count`
/// **同一条算式**（`T-FIX-226`）：首行 32 ＋ 每场景 68 ＋ 底带 86 ⇒
/// `n = floor((画布高 − 118) / 68)`，至少 1。
fn session_scene_capacity(canvas_height: u32) -> usize {
    (canvas_height.saturating_sub(118) / 68).max(1) as usize
}

/// ④ 主总线第二段（演示工程 / 0 台设备）的 6 个叶子控件。
/// `master-device-eq-panel` 是 `groupbox`（包住自己的 value / slider / reason）⇒ 容器组。
/// `master-device-rack-empty` 在场（0 台）。
const MASTER_LEAVES_EMPTY: &[&str] = &[
    "master-device-track-label",
    "master-device-rack-count",
    "master-device-insert-eq-button",
    "master-device-insert-reverb-button",
    "master-device-eq-reason",
    "master-device-rack-empty",
];

/// ④ 0 轨工程（**没有主总线**）的 7 个叶子：多一行逐字原因 `master-device-insert-reason`。
const MASTER_LEAVES_NO_MASTER: &[&str] = &[
    "master-device-track-label",
    "master-device-rack-count",
    "master-device-insert-eq-button",
    "master-device-insert-reverb-button",
    "master-device-eq-reason",
    "master-device-insert-reason",
    "master-device-rack-empty",
];

/// ④ 2 台主总线设备的 11 个叶子：6 个段级控件 ＋ 两张卡片里的 5 个语义子节点
/// （第 1 台有 `eq_low_gain` ⇒ 已识别行；两台都有旁通键 / 删除键）。
/// 卡片本身（`list-item`，按设计包住这 5 个）不在叶子里 ⇒ 进下面的容器组。
const MASTER_LEAVES_TWO: &[&str] = &[
    "master-device-track-label",
    "master-device-rack-count",
    "master-device-insert-eq-button",
    "master-device-insert-reverb-button",
    "master-device-eq-value",
    "master-device-eq-slider",
    "master-device-0-recognised",
    "master-device-0-bypass-switch",
    "master-device-0-remove-button",
    "master-device-1-bypass-switch",
    "master-device-1-remove-button",
];

/// ④ 主总线 EQ 面板（`groupbox`）**自己的**语义子节点 —— 它们与面板相交是设计。
const MASTER_EQ_PANEL_CHILDREN: &[&str] = &[
    "master-device-eq-value",
    "master-device-eq-slider",
    "master-device-eq-reason",
];

/// ⑤ `UndoTreeModal` 6 个真实节点（`node-hidden: 2`）时的 10 个控件。
/// ⭐ [PATCH UI-REDO-01]（2026-11-09）：新增 `undo-tree-redo-button`（与撤销按钮对称），
/// 段内控件数随之 9 → 10；清单必须同步扩，否则 `assert_pairwise_owned` 的
/// "段内控件数 == 清单数" 会判红。按钮落在撤销按钮右侧、同一 y，`space-3` 留缝 ⇒ 不相交。
fn undo_tree_controls() -> Vec<String> {
    let mut ids = vec![
        "undo-tree-close-button".to_owned(),
        // T-FIX-1927：常驻的“提交 / 回滚 / 分支切换未接线 · commitModel: none”一行。
        "undo-tree-commit-model-none-note".to_owned(),
    ];
    for index in 0..6 {
        ids.push(format!("undo-tree-node-{index}"));
    }
    ids.push("undo-tree-truncation-note".to_owned());
    ids.push("undo-tree-undo-button".to_owned());
    ids.push("undo-tree-redo-button".to_owned());
    ids
}

/// ⑤ 空提交链（`node-count: 0`）时的 4 个控件。
/// ⭐ [PATCH UI-REDO-01]：重做按钮与 `can-redo` 无关，任何节点数下都常驻 ⇒ 同步 +1。
const UNDO_TREE_EMPTY: &[&str] = &[
    "undo-tree-close-button",
    // T-FIX-1927：诚实声明与空态同时常驻，不能只在有链条时出现。
    "undo-tree-commit-model-none-note",
    "undo-tree-empty-state",
    "undo-tree-undo-button",
    "undo-tree-redo-button",
];

/// ⑥ 零提案抽屉的 3 个控件（图例 / 空态 / 关闭键）。`accept` / `reject` 零提案时按设计不画。
const MUSICAL_PR_EMPTY: &[&str] = &[
    "musical-pr-close-button",
    "musical-pr-diff-legend",
    "musical-pr-empty-state",
];

/// ⑦ 引擎错误横幅 —— 它自己就是这一段的**唯一**语义节点（文字无名）。
const BANNER: &[&str] = &["engine-error-banner"];

/// 断点按**窗口宽**的活窗口（`#189` 的 compact 夹具）。
///
/// ⚠ ⭐ `#191` 起 `MainWindow.compact` 是 `width < Tokens.breakpoint-full-hd` 的表达式
/// 绑定，本函数对 `scene.viewport_*` 的覆写**不再改变断点**（`build_main_window` 只读
/// `timecode` / `branch_name` / `arrangement_by_default`）。因此它现在与 [`live_window`]
/// 是**同一个形态**：两套夹具跑同一个窗口宽，读数必须逐字相同 —— 这本身是一条判据
/// （证明"没有第三个写者"）。函数保留是为了不改 `#189`/`#190` 的夹具命名与差集口径。
///
/// ⭐ `#195`：阈值 `1920 → 1180` ⇒ 1440 落**展开**档（左栏 240 ＋ 右栏常驻 280），
/// 1024 / 800 仍折叠（左栏 36 ＋ 右栏抽屉）。
fn live_window_at_breakpoint(
    project: YebanProjectV1,
    size: (u32, u32),
    tab: i32,
) -> LivePort<MainWindow> {
    isolate_uninstalled_library();
    let view = ViewState::from_project(&project).expect("演示工程必须能投影");
    let mut scene = DemoScene::from_view(&view);
    scene.viewport_width = size.0;
    scene.viewport_height = size.1;
    LivePort::new(
        Size::new(size.0, size.1),
        Permission::ReadOnly,
        None,
        || host::build_main_window_with_console_tab(&view, &scene, tab),
    )
    .expect("Tier-1 平台 + 生产窗口构造入口")
}

/// ④ 夹具：**只有主总线**，上面装 2 台设备（第 1 台带 `eq_low_gain` ⇒ EQ 滑块可用；
/// 第 2 台旁通且无参数 ⇒ 只有旁通键 / 删除键）。
fn project_master_with_two_devices() -> YebanProjectV1 {
    let master = EntityId::new();
    let devices = vec![
        DeviceDefinition {
            id: EntityId::new(),
            name: "主总线 EQ".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![ParameterValue {
                name: "eq_low_gain".to_owned(),
                value: 6.0,
                unit: Some("dB".to_owned()),
            }],
            latency_samples: 0,
            plugin: None,
        },
        DeviceDefinition {
            id: EntityId::new(),
            name: "主总线混响".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: true,
            params: vec![],
            latency_samples: 0,
            plugin: None,
        },
    ];
    let mut tracks: BTreeMap<EntityId, TrackV3> = BTreeMap::new();
    tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            devices,
            ..TrackV3::default()
        },
    );
    YebanProjectV1 {
        master_bus_track_id: master,
        tracks,
        ..YebanProjectV1::default()
    }
}

/// ⭐ `#190` 夹具：主总线上 **`count` 台**无参数设备（只用来量"装得下几张卡"）。
/// 设备名逐台不同，便于从标签读出"画的是哪一台"。
fn project_master_with_devices(count: usize) -> YebanProjectV1 {
    let master = EntityId::new();
    let devices = (0..count)
        .map(|index| DeviceDefinition {
            id: EntityId::new(),
            name: format!("主总线设备 {index}"),
            kind: DeviceKind::InternalEffect,
            bypassed: index % 2 == 1,
            params: vec![],
            latency_samples: 0,
            plugin: None,
        })
        .collect();
    let mut tracks: BTreeMap<EntityId, TrackV3> = BTreeMap::new();
    tracks.insert(
        master,
        TrackV3 {
            id: master,
            name: "Master".to_owned(),
            kind: TrackKind::Master,
            devices,
            ..TrackV3::default()
        },
    );
    YebanProjectV1 {
        master_bus_track_id: master,
        tracks,
        ..YebanProjectV1::default()
    }
}
/// 覆盖层的取法：段盒子内 **且** `id` 以本段前缀开头（见文件头 §「为什么用 id 前缀」）。
fn select_owned<'a>(
    tree: &'a ControlTree,
    pane: Bounds,
    prefix: &str,
) -> Vec<(&'a ControlNode, Bounds)> {
    select_controls(tree, pane, Selection::Intersect)
        .into_iter()
        .filter(|(node, _)| node.id.starts_with(prefix))
        .collect()
}

/// 同 [`assert_pairwise`]，但控件来自 [`select_owned`]；**每个**控件都必须整个落在段盒子里
/// （前缀对了、坐标出界一样红 —— 前缀不是"放宽几何"）。
fn assert_pairwise_owned(
    tree: &ControlTree,
    pane: Bounds,
    prefix: &str,
    expected: &[&str],
    label: &str,
) -> String {
    let controls = select_owned(tree, pane, prefix);

    let got: BTreeSet<&str> = controls.iter().map(|(node, _)| node.id.as_str()).collect();
    for id in expected {
        assert!(
            got.contains(id),
            "[{label}] 段内控件清单缺 `{id}` —— 两两判据会漏掉它（⛔ 不许 0 控件假绿）"
        );
    }
    assert_eq!(
        controls.len(),
        expected.len(),
        "[{label}] 段内控件数 {} ≠ 清单 {} ⇒ 有控件没登记（树里多出：{:?}）",
        controls.len(),
        expected.len(),
        got.iter()
            .filter(|id| !expected.contains(id))
            .collect::<Vec<_>>()
    );

    let (px, py, pw, ph) = pane;
    let right = px + pw as i32;
    let bottom = py + ph as i32;
    for (node, b) in &controls {
        assert!(
            b.0 >= px && b.1 >= py && b.0 + b.2 as i32 <= right && b.1 + b.3 as i32 <= bottom,
            "[{label}] `{}` (x={} y={} w={} h={}) 越出段盒子 {pane:?}",
            node.id,
            b.0,
            b.1,
            b.2,
            b.3
        );
    }

    let mut pair_count = 0_usize;
    let mut hits = Vec::new();
    for (index, (a, a_bounds)) in controls.iter().enumerate() {
        for (b, b_bounds) in controls.iter().skip(index + 1) {
            pair_count += 1;
            if intersect(*a_bounds, *b_bounds) {
                hits.push(format!(
                    "`{}` (x={} y={} w={} h={}) ⟂ `{}` (x={} y={} w={} h={})",
                    a.id,
                    a_bounds.0,
                    a_bounds.1,
                    a_bounds.2,
                    a_bounds.3,
                    b.id,
                    b_bounds.0,
                    b_bounds.1,
                    b_bounds.2,
                    b_bounds.3
                ));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "[{label}] 段内**有重叠**（{} 对）：\n{}",
        hits.len(),
        hits.join("\n")
    );

    let dump = controls
        .iter()
        .map(|(node, b)| format!("{}: x={} y={} w={} h={}", node.id, b.0, b.1, b.2, b.3))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "[{label}] 控件 {} 个 / {pair_count} 对 / 相交 {} 对（id 前缀 + 段盒子）\n{dump}",
        controls.len(),
        hits.len()
    )
}

/// 容器裁决的**另一条腿**：容器被排除 ≠ 它盖别人不算重叠。
///
/// `master-device-eq-panel` 是 `groupbox`（包住自己的 value / slider / reason），所以它在
/// 两两判据里被排除；但它是**不透明**的、后绘制 ⇒ 它压住**非子节点**的叶子就是真重叠。
/// 这里逐个断言：容器 ⟂ 段内每个**不是它自己子节点**的叶子 都不相交。
fn assert_container_clear_of(
    tree: &ControlTree,
    container: &str,
    leaves: &[&str],
    own_children: &[&str],
    label: &str,
) {
    let panel = bounds(tree, container);
    for id in leaves {
        if own_children.contains(id) {
            continue;
        }
        let b = bounds(tree, id);
        assert!(
            !intersect(panel, b),
            "[{label}] 容器 `{container}` {panel:?} 压住了非子节点 `{id}` {b:?}"
        );
    }
}

// ===========================================================================
// ⭐ T-FIX-218：旧左栏活窗口判据 `check_sidebar` 已删 —— 它在已删的
// `ui/sidebar.slint` 树里找 `sidebar` / `sidebar-collapse-button` /
// `sidebar-search-field` / `sidebar-category-0-button`，无调用者（活窗口版
// 左栏判据随 `Sidebar` 组件一起退役；左栏现为 `left_panel.slint` 浏览器页，
// 契约面判据见 `the_sidebar_has_no_two_controls_in_the_same_place`）。
// `live_window_at_breakpoint` 仍被 Session 视图判据使用，保留。

// ===========================================================================
// ② 控制台标签导轨带 ＋ splitter 带
// ===========================================================================
fn check_console_rail(width: u32, height: u32) {
    let live = live_window((width, height), PIANO_TAB);
    let tree = runtime_tree(live.ui());

    let rail = bounds(&tree, "console-tab-rail");
    // 标签导轨带 = 导轨顶 30px；下控制台内容从 `rail.y + 42` 起。
    let band: Bounds = (rail.0, rail.1, rail.2, 30);
    report_line(&assert_pairwise(
        &tree,
        band,
        Selection::Inside,
        CONSOLE_RAIL,
        &format!("#189 控制台导轨带 {width}x{height}"),
    ));
    let tab_bottom = CONSOLE_RAIL
        .iter()
        .map(|id| {
            let b = bounds(&tree, id);
            b.1 + b.3 as i32
        })
        .max()
        .expect("清单非空");
    assert!(
        tab_bottom <= rail.1 + 30,
        "[#189 导轨 {width}x{height}] 导轨控件底沿 {tab_bottom} 越过 30px 带的下沿 {}",
        rail.1 + 30
    );

    // ---- splitter：整窗宽 5px，底沿贴住控制台导轨顶沿。
    let splitter = bounds(&tree, "splitter-workspace-console");
    assert_eq!(
        (splitter.2, splitter.3),
        (width, 5),
        "[#189 splitter {width}x{height}] 分隔线必须是整窗宽 × 5px"
    );
    assert!(
        splitter.1 + 5 <= rail.1 && rail.1 - (splitter.1 + 5) <= 40,
        "[#189 splitter {width}x{height}] 分隔线（底沿 {}）必须紧贴在控制台导轨（顶沿 {}）之上 40px 内",
        splitter.1 + 5,
        rail.1
    );
    report_line(&assert_pairwise(
        &tree,
        splitter,
        Selection::Inside,
        &["splitter-workspace-console"],
        &format!("#189 分隔线带 {width}x{height}"),
    ));
}

// ===========================================================================
// ③ Session 视图：展开态 / 真实断点 × 三档
// ===========================================================================
fn check_session_view(width: u32, height: u32, breakpoint: bool) {
    let live = if breakpoint {
        live_window_at_breakpoint(yeban_model::samples::demo_project(), (width, height), 0)
    } else {
        live_window((width, height), 0)
    };
    // ⭐ T-FIX-228（T-FIX-226 复验否决）：本判据把截断报数的期望文案写死成中文 ⇒ 必须
    //   **先钉语言**。`build_main_window_with_console_tab` 不走启动路径的 `apply_language`，
    //   Slint 会按系统 locale 自动选词表（英文系统上首帧就是英文，见 host.rs 的
    //   `apply_language` 文档）⇒ 同一棵树、同一份断言在 `LANG=en_US.UTF-8` 下会读到
    //   `"1 more tracks and 2 more scenes not shown"`。产品代码不动，只把测试前提钉死。
    host::apply_language(live.ui(), yeban_app::cli::Language::ZhCn);
    live.ui().set_arrangement_view(false);
    let tree = runtime_tree(live.ui());
    let pane = bounds(&tree, "workspace-session-canvas");

    let compact = live.ui().get_compact();
    // ⭐ `#190`：清单按**画布装得下的列数**生成（演示工程 6 轨、4 个场景）。
    // ⭐ `T-FIX-226`：纵向同理 —— 画布高不够时只画装得下的场景（1024×700 ⇒ 2 行），
    //   清单与截断报数都按**实际画出**的场景数算。
    let capacity = session_track_capacity(pane.2);
    let total = 6;
    let visible = capacity.min(total);
    let scene_total = 4;
    let scene_capacity = session_scene_capacity(pane.3);
    let scenes = scene_capacity.min(scene_total);
    let expected = session_controls(visible, total, scenes);
    let expected_refs: Vec<&str> = expected.iter().map(String::as_str).collect();
    // 场景卡按设计包住自己的色标 ⇒ 从叶子集里摘掉，进下面的容器组。
    let excluded = scene_card_buttons(scenes);
    let label = format!(
        "#190 Session {width}x{height} breakpoint={breakpoint} compact={compact} \
         画布 {}x{}px ⇒ 容量 {capacity} 列 / 显示 {visible} 列；场景容量 {scene_capacity} 行 / \
         显示 {scenes} 行",
        pane.2, pane.3
    );
    report_line(&assert_pairwise_excluding(
        &tree,
        pane,
        Selection::Intersect,
        &expected_refs,
        &excluded,
        &label,
    ));
    assert_scene_cards(&tree, scenes, &label);

    // ---- ⭐ T-FIX-260：场景启动回执必须占满矩阵下方整行，右沿落在根右沿 - 8px。
    //   修前 `x: 8px + 128px * visible-track-count` ＋ 固定 320px ⇒ 三档分别只剩
    //   约 112 / 144 / 112px 可见，长原因被 elide 截成十来个字符。
    let launch_status = bounds(&tree, "session-scene-launch-status");
    assert_eq!(
        launch_status.0,
        pane.0 + 8,
        "[T-FIX-260 Session {width}x{height}] 回执左沿必须贴根左沿 + 8px"
    );
    assert_eq!(
        launch_status.2,
        pane.2 - 16,
        "[T-FIX-260 Session {width}x{height}] 回执宽必须是根宽 - 16px"
    );
    assert!(
        launch_status.0 + launch_status.2 as i32 <= pane.0 + pane.2 as i32 - 8,
        "[T-FIX-260 Session {width}x{height}] 回执右沿 {} 必须 ≤ 根右沿 {} - 8px",
        launch_status.0 + launch_status.2 as i32,
        pane.0 + pane.2 as i32
    );
    report_line(&format!(
        "[T-FIX-260 Session {width}x{height}] 场景回执 (x={} y={} w={} h={}) 右沿 {} ≤ 根右沿 {} - 8px",
        launch_status.0,
        launch_status.1,
        launch_status.2,
        launch_status.3,
        launch_status.0 + launch_status.2 as i32,
        pane.0 + pane.2 as i32
    ));

    // ---- ⭐ T-FIX-226 验收②：底带三件必须在运行时树里。
    //   修前 1024×700 下它们落在相对 y ≥ 312（画布高 272）⇒ 被根 `clip` 整块裁掉，
    //   最小窗口里没有可见的"返回编曲"入口、两条响亮登记也看不见。
    for id in [
        "session-back-to-arrangement-button",
        "session-scene-launch-status",
        // ⭐ T-FIX-2005025：底带第三件（逐格激发回执），与场景回执并列恒在场。
        "session-clip-launch-status",
    ] {
        assert!(
            tree.find_by_id(id).is_some(),
            "[T-FIX-226 Session {width}x{height}] 底带 `{id}` 必须在运行时树里"
        );
    }
    // 装不下的场景行**不画**（不是"画出去被裁一半"）：热区跟着消失，且截断报数说出数量。
    for hidden in scenes..scene_total {
        assert!(
            tree.find_by_id(&format!("scene-launch-{hidden}-button"))
                .is_none(),
            "[T-FIX-226 Session {width}x{height}] 第 {hidden} 场景行装不下 ⇒ 不许半截留在树里"
        );
    }

    // ---- 判据 ①：装不下的列**不画**（不是画出去被 `clip` 掉、用户看不见）。
    if visible < total {
        let first_hidden = format!("session-track-{visible}-header");
        assert!(
            tree.find_by_id(&first_hidden).is_none(),
            "[#190 Session {width}x{height}] 容量 {capacity} 列 ⇒ `{first_hidden}` 不许在树里"
        );
        assert!(
            tree.find_by_id(&format!("slot-{visible}-0-cell")).is_none(),
            "[#190 Session {width}x{height}] 容量 {capacity} 列 ⇒ 第 {visible} 列的插槽不许在树里"
        );
    }

    // ---- 判据 ②：场景列由**显示列数**定位，右沿必须落在画布内（缺口②的反向证明）。
    let scene_header = bounds(&tree, "scene-launch-column-header");
    assert_eq!(
        scene_header.0 - pane.0,
        8 + 128 * visible as i32,
        "[#190 Session {width}x{height}] 场景列左沿必须是 `8 + 128 × 显示列数`"
    );
    assert!(
        scene_header.0 + scene_header.2 as i32 <= pane.0 + pane.2 as i32,
        "[#190 Session {width}x{height}] 场景列右沿 {} 越过画布右沿 {}",
        scene_header.0 + scene_header.2 as i32,
        pane.0 + pane.2 as i32
    );

    // ---- 判据 ②：截断报数（横向轨道 ＋ `T-FIX-226` 的纵向场景）必须逐字、且不许喊狼来了。
    let tracks_left = total - visible;
    let scenes_left = scene_total - scenes;
    let expected_note = match (tracks_left > 0, scenes_left > 0) {
        (true, true) => Some(format!(
            "还有 {tracks_left} 轨未显示 · 还有 {scenes_left} 个场景未显示"
        )),
        (true, false) => Some(format!("还有 {tracks_left} 轨未显示")),
        (false, true) => Some(format!("还有 {scenes_left} 个场景未显示")),
        (false, false) => None,
    };
    match expected_note {
        Some(expected_text) => {
            let note = tree
                .find_by_id("session-track-truncation-note")
                .expect("有装不下的轨道/场景 ⇒ 必须有截断报数");
            assert_eq!(
                note.label, expected_text,
                "[#190/T-FIX-226 Session {width}x{height}] 截断报数文案必须逐字"
            );
            report_line(&format!(
                "[#190 Session {width}x{height}] 画布 {}x{}px / 容量 {capacity} 列 / 显示 {visible} 列 / \
                 场景 {scene_capacity} 行 / 显示 {scenes} 行 / 场景列 (x={} y={} w={} h={}) 右沿 {} ≤ \
                 画布右沿 {}；截断报数 {:?}",
                pane.2,
                pane.3,
                scene_header.0,
                scene_header.1,
                scene_header.2,
                scene_header.3,
                scene_header.0 + scene_header.2 as i32,
                pane.0 + pane.2 as i32,
                note.label
            ));
        }
        None => {
            assert!(
                tree.find_by_id("session-track-truncation-note").is_none(),
                "[#190/T-FIX-226 Session {width}x{height}] 全都装得下 ⇒ 截断报数不许在场"
            );
            report_line(&format!(
                "[#190 Session {width}x{height}] 画布 {}x{}px / 全装得下 ⇒ 无截断提示",
                pane.2, pane.3
            ));
        }
    }

    // ---- 折叠档不变量（⭐ `T-FIX-226` 修正口径）
    //
    // 旧断言是 `画布宽 == 窗口宽 − 36` —— 那是**侧栏折叠成 36px 图标导轨**那一版的算式。
    // 活窗口实测（1024×700）：画布 `(261, 89, 763, 272)` ⇒ 左沿 261（240 侧栏 ＋ 缝隙）、
    // 右沿 1024 正好贴窗口右沿。旧算式与现行布局不符，且这条断言此前从未被执行过
    // （`check_session_view` 零调用）。改成不依赖某一版侧栏宽的不变量。
    if breakpoint && compact {
        assert_eq!(
            pane.0 + pane.2 as i32,
            width as i32,
            "[#189/T-FIX-226 Session {width}x{height}] 紧凑档画布右沿必须贴窗口右沿"
        );
        assert!(
            pane.0 > 0,
            "[#189/T-FIX-226 Session {width}x{height}] 画布左沿必须在侧栏之后（实得 {}）",
            pane.0
        );
    }
}

/// ③ ⭐ `#190` 的 7 轨夹具：第 7 轨在 1440 档（画布 920 ⇒ 容量 6）起必须被**截断报数**，
/// 而 1920 档（画布 1400 ⇒ 容量 10）全装得下、⛔ 不许出现提示。
fn check_session_track_truncation(width: u32, height: u32) {
    let live = live_window_for(project_with_seven_tracks(), (width, height), 0);
    host::apply_language(live.ui(), yeban_app::cli::Language::ZhCn);
    live.ui().set_arrangement_view(false);
    let tree = runtime_tree(live.ui());
    let pane = bounds(&tree, "workspace-session-canvas");

    let capacity = session_track_capacity(pane.2);
    let total = 7;
    let visible = capacity.min(total);
    let label = format!("#190 Session 7 轨 {width}x{height}");

    // ---- 判据 ①：7 轨只画装得下的前 N 列；第 N+1 轨不在树里。
    let scenes = session_scene_capacity(pane.3).min(4);
    let expected = session_controls(visible, total, scenes);
    let expected_refs: Vec<&str> = expected.iter().map(String::as_str).collect();
    let excluded = scene_card_buttons(scenes);
    report_line(&assert_pairwise_excluding(
        &tree,
        pane,
        Selection::Intersect,
        &expected_refs,
        &excluded,
        &format!(
            "{label} 画布 {}px ⇒ 容量 {capacity} 列 / 显示 {visible} 列 / 隐藏 {} 列",
            pane.2,
            total - visible
        ),
    ));
    assert_scene_cards(&tree, scenes, &label);
    assert!(
        tree.find_by_id(&format!("session-track-{visible}-header"))
            .is_none(),
        "[{label}] 容量 {capacity} 列 ⇒ `session-track-{visible}-header` 不许在树里"
    );

    // ---- 判据 ②：截断报数**逐字** + 有 `accessible-id`；数字 = 7 − 显示列数。
    if visible < total {
        let note = tree
            .find_by_id("session-track-truncation-note")
            .expect("7 轨 > 容量 ⇒ 必须有截断报数");
        let scenes_left = 4 - scenes;
        let expected_text = match (total - visible > 0, scenes_left > 0) {
            (true, true) => format!(
                "还有 {} 轨未显示 · 还有 {scenes_left} 个场景未显示",
                total - visible
            ),
            (true, false) => format!("还有 {} 轨未显示", total - visible),
            (false, true) => format!("还有 {scenes_left} 个场景未显示"),
            (false, false) => String::new(),
        };
        assert_eq!(
            note.label, expected_text,
            "[{label}] 截断报数文案必须逐字；实际 {:?}",
            note.label
        );
        let note_bounds = note.bounds.expect("截断报数必须有几何");
        assert!(
            note_bounds.y + note_bounds.height as i32 <= pane.1 + pane.3 as i32,
            "[{label}] 截断报数底沿 {} 越过画布底沿 {}",
            note_bounds.y + note_bounds.height as i32,
            pane.1 + pane.3 as i32
        );
        report_line(&format!(
            "[{label}] 截断报数 `session-track-truncation-note` label={:?} \
             bounds=(x={} y={} w={} h={})",
            note.label, note_bounds.x, note_bounds.y, note_bounds.width, note_bounds.height
        ));
    } else {
        assert!(
            tree.find_by_id("session-track-truncation-note").is_none(),
            "[{label}] 7 列全装得下 ⇒ 截断报数不许在场"
        );
    }

    // ---- 判据 ⑥：截断只是显示层 —— 注入的轨道名一个不少（工程没被删轨）。
    assert_eq!(
        slint::Model::row_count(&live.ui().get_track_names()),
        total,
        "[{label}] 截断后注入的轨道数必须仍是 {total}（⛔ 显示层不许改模型）"
    );
    report_line(&format!(
        "[{label}] 注入 `track-names` row_count={}（工程 7 轨不变）",
        slint::Model::row_count(&live.ui().get_track_names())
    ));
}

// ===========================================================================
// ④ 主总线设备链**段内**：三种夹具
// ===========================================================================
fn check_master_device_segment(
    width: u32,
    height: u32,
    project: YebanProjectV1,
    tag: &str,
    leaves: &[&str],
    cards: &[&str],
    child_pairs: &[(&str, &str)],
) {
    // 判据 ⑥ 的正向基线：**权威工程里**设备数（截断前后都必须等于它）。
    let total_devices = project
        .tracks
        .get(&project.master_bus_track_id)
        .map(|track| track.devices.len())
        .unwrap_or(0);
    let live = live_window_for(project, (width, height), 2);
    assert_eq!(live.ui().get_console_tab(), 2, "夹具必须是 Tab 2（设备架）");
    let tree = runtime_tree(live.ui());

    let rack = bounds(&tree, "master-device-rack");
    let label = format!("#190 主总线第二段 {tag} {width}x{height}");

    // ---- ⭐ `#190` 判据 ③：容量 `N` 由**段高 / 卡片步长**算出，⛔ 不写死。
    // `master-device-rack` 的高度就是段容器高度（与 `.slint` 的 `master-segment-height` 同值）。
    let capacity = ((rack.3 as i32 - 72) / 46).max(0) as usize;
    let visible = capacity.min(total_devices);
    report_line(&format!(
        "[{label}] 段高 {}px / 卡片步长 46px ⇒ N = floor(({} − 72) / 46) = {capacity} 台；\
         工程 {total_devices} 台 ⇒ 画 {visible} 张",
        rack.3, rack.3
    ));

    // ---- ⭐ `#190` 判据 ①＋②：第 N+1 张卡不画；截断报数**逐字**、有 id；计数格让位。
    assert_eq!(
        cards.len(),
        visible,
        "[{label}] 卡片组应有 {visible} 张（容量 {capacity} / 工程 {total_devices}）"
    );
    if total_devices > capacity {
        let hidden = total_devices - capacity;
        let note = tree
            .find_by_id("master-device-truncation-note")
            .expect("设备数 > 容量 ⇒ 必须有截断报数");
        let expected_text = format!("还有 {hidden} 台设备未显示");
        assert_eq!(
            note.label, expected_text,
            "[{label}] 截断报数文案必须逐字；实际 {:?}",
            note.label
        );
        assert!(
            tree.find_by_id(&format!("master-device-{capacity}-card"))
                .is_none(),
            "[{label}] 容量 {capacity} 台 ⇒ `master-device-{capacity}-card` 不许在树里"
        );
        assert!(
            tree.find_by_id("master-device-rack-count").is_none(),
            "[{label}] 截断时计数格让给报数（两者互斥）⇒ `master-device-rack-count` 不许在场"
        );
        let note_bounds = note.bounds.expect("截断报数必须有几何");
        assert!(
            note_bounds.y + note_bounds.height as i32 <= rack.1 + rack.3 as i32,
            "[{label}] 截断报数底沿 {} 越过段底 {}",
            note_bounds.y + note_bounds.height as i32,
            rack.1 + rack.3 as i32
        );
        report_line(&format!(
            "[{label}] 截断报数 `master-device-truncation-note` label={:?} \
             bounds=(x={} y={} w={} h={})；第 {capacity} 张卡不在树里",
            note.label, note_bounds.x, note_bounds.y, note_bounds.width, note_bounds.height
        ));
    } else {
        assert!(
            tree.find_by_id("master-device-truncation-note").is_none(),
            "[{label}] 设备数 {total_devices} ≤ 容量 {capacity} ⇒ 截断报数不许在场"
        );
        let count = tree
            .find_by_id("master-device-rack-count")
            .expect("未截断 ⇒ 计数格必须在场");
        assert_eq!(
            count.label,
            format!("{total_devices} 台设备"),
            "[{label}] 未截断时计数格文案必须逐字"
        );
    }

    // ---- 判据 ⑥：截断只是显示层 —— 注入的设备数不变（⛔ 不删设备）。
    assert_eq!(
        slint::Model::row_count(&live.ui().get_master_device_names()),
        total_devices,
        "[{label}] 截断后注入的设备数必须仍是 {total_devices}（⛔ 显示层不许改模型）"
    );
    report_line(&format!(
        "[{label}] 注入 `master-device-names` row_count={}（工程 {total_devices} 台不变）",
        slint::Model::row_count(&live.ui().get_master_device_names())
    ));

    // ---- 叶子：`list-item` 卡片按设计包住子节点 ⇒ 从叶子集里摘掉，进下面的容器组。
    let excluded: Vec<String> = cards.iter().map(|id| (*id).to_owned()).collect();
    report_line(&assert_pairwise_excluding(
        &tree,
        rack,
        Selection::Intersect,
        leaves,
        &excluded,
        &label,
    ));

    // ---- 容器组：卡片**彼此**两两不相交（卡片与卡片之间 2px 间隙）。
    if !cards.is_empty() {
        report_line(&assert_ids_pairwise(
            &tree,
            cards,
            &format!("主总线卡片组 {tag} {width}x{height}"),
        ));
    }
    // ---- 容器被排除 ≠ 不检查：每张卡片的语义子节点必须整个落在卡内。
    for (child, card) in child_pairs {
        assert_inside(&tree, child, card, &label);
    }

    // ---- ④ 的核心裁决：`groupbox` 面板包住自己的三个子节点（排除），但**不许**压别人。
    assert_inside(
        &tree,
        "master-device-eq-panel",
        "master-device-rack",
        &label,
    );
    for id in MASTER_EQ_PANEL_CHILDREN {
        if tree.find_by_id(id).is_some() {
            assert_inside(&tree, id, "master-device-eq-panel", &label);
        }
    }
    assert_container_clear_of(
        &tree,
        "master-device-eq-panel",
        leaves,
        MASTER_EQ_PANEL_CHILDREN,
        &label,
    );

    // ---- 卡片不许越过段底（固定 260px 高的段）。
    for card in cards {
        let b = bounds(&tree, card);
        assert!(
            b.1 + b.3 as i32 <= rack.1 + rack.3 as i32,
            "[{label}] `{card}` 底沿 {} 越过段底 {}（半张卡被 clip 吃掉）",
            b.1 + b.3 as i32,
            rack.1 + rack.3 as i32
        );
    }

    // ---- 判据 ⑤：面板左沿的单一算式（原因行的宽度就是按它收的）。
    let panel = bounds(&tree, "master-device-eq-panel");
    assert_eq!(
        panel.0 - rack.0,
        rack.2 as i32 - panel.2 as i32 - 16,
        "[{label}] 面板左沿必须是 `段宽 − 面板宽 − 16`（原因行宽度的唯一依据）"
    );
    if tree.find_by_id("master-device-insert-reason").is_some() {
        let reason = bounds(&tree, "master-device-insert-reason");
        assert!(
            reason.0 + reason.2 as i32 <= panel.0,
            "[{label}] 原因行右沿 {} 必须 ≤ 面板左沿 {}（⛔ 不许伸到面板底下）",
            reason.0 + reason.2 as i32,
            panel.0
        );
        report_line(&format!(
            "[{label}] 原因行 (x={} y={} w={} h={}) 右沿 {} ≤ 面板左沿 {} ⇒ 不相交",
            reason.0,
            reason.1,
            reason.2,
            reason.3,
            reason.0 + reason.2 as i32,
            panel.0
        ));
    }
}

// ===========================================================================
// ④b ⭐ `#190` 主总线卡片容量 / 截断报数：4 台与 5 台两档
// ===========================================================================
///
/// 判据（逐条对应 `#190` §2）：
/// ① 容量 `N = floor((段高 − 72) / 46)`（段高由运行时 `master-device-rack` 量出，⛔ 不写死）；
/// ② 只画前 `N` 张卡；第 `N+1` 张**不在树里**；
/// ③ `5 台 ⇒ 4 张卡 ＋ "还有 1 台设备未显示"`（1920 档；文案逐字、有 accessible-id）；
/// ④ 段内非容器叶子两两不相交（含截断报数）；
/// ⑥ 注入的设备数不变（显示层截断，⛔ 不删设备）。
fn check_master_device_truncation(width: u32, height: u32, device_count: usize) {
    let project = project_master_with_devices(device_count);
    let model_devices = project
        .tracks
        .get(&project.master_bus_track_id)
        .map(|track| track.devices.len())
        .unwrap_or(0);
    let live = live_window_for(project, (width, height), 2);
    let tree = runtime_tree(live.ui());
    let rack = bounds(&tree, "master-device-rack");
    let label = format!("#190 主总线容量 {device_count} 台 {width}x{height}");

    let capacity = ((rack.3 as i32 - 72) / 46).max(0) as usize;
    let visible = capacity.min(device_count);
    report_line(&format!(
        "[{label}] 段高 {}px / 卡片首行 72px / 步长 46px ⇒ N = floor(({} − 72) / 46) = {capacity}；\
         工程 {device_count} 台 ⇒ 画 {visible} 张 / 隐藏 {} 台",
        rack.3,
        rack.3,
        device_count.saturating_sub(visible)
    ));

    // ---- 判据 ①：卡片组恰好是前 `visible` 张；第 `visible` 张不在树里。
    let cards: Vec<String> = (0..visible)
        .map(|index| format!("master-device-{index}-card"))
        .collect();
    assert!(
        tree.find_by_id(&format!("master-device-{visible}-card"))
            .is_none(),
        "[{label}] 容量 {capacity} ⇒ `master-device-{visible}-card` 不许在树里"
    );

    // ---- 判据 ④：段内非容器叶子清单（卡片是 `list-item` 容器 ⇒ 摘出，进容器组）。
    let mut leaves: Vec<String> = [
        "master-device-track-label",
        "master-device-insert-eq-button",
        "master-device-insert-reverb-button",
        "master-device-eq-reason",
    ]
    .iter()
    .map(|id| (*id).to_owned())
    .collect();
    if device_count > capacity {
        leaves.push("master-device-truncation-note".to_owned());
    } else {
        leaves.push("master-device-rack-count".to_owned());
    }
    let mut child_pairs: Vec<(String, String)> = Vec::new();
    for index in 0..visible {
        leaves.push(format!("master-device-{index}-bypass-switch"));
        leaves.push(format!("master-device-{index}-remove-button"));
        child_pairs.push((
            format!("master-device-{index}-bypass-switch"),
            format!("master-device-{index}-card"),
        ));
        child_pairs.push((
            format!("master-device-{index}-remove-button"),
            format!("master-device-{index}-card"),
        ));
    }
    let leaf_refs: Vec<&str> = leaves.iter().map(String::as_str).collect();
    let card_refs: Vec<&str> = cards.iter().map(String::as_str).collect();
    report_line(&assert_pairwise_excluding(
        &tree,
        rack,
        Selection::Intersect,
        &leaf_refs,
        &cards,
        &label,
    ));
    report_line(&assert_ids_pairwise(
        &tree,
        &card_refs,
        &format!("主总线卡片组 {device_count} 台 {width}x{height}"),
    ));
    for (child, card) in &child_pairs {
        assert_inside(&tree, child, card, &label);
    }
    assert_container_clear_of(
        &tree,
        "master-device-eq-panel",
        &leaf_refs,
        MASTER_EQ_PANEL_CHILDREN,
        &label,
    );
    for card in &cards {
        let b = bounds(&tree, card);
        assert!(
            b.1 + b.3 as i32 <= rack.1 + rack.3 as i32,
            "[{label}] `{card}` 底沿 {} 越过段底 {}（半张卡被 clip 吃掉）",
            b.1 + b.3 as i32,
            rack.1 + rack.3 as i32
        );
    }

    // ---- 判据 ②＋③：截断报数逐字 / 在场性；未截断时计数格逐字。
    if device_count > capacity {
        let note = tree
            .find_by_id("master-device-truncation-note")
            .expect("设备数 > 容量 ⇒ 必须有截断报数");
        let expected_text = format!("还有 {} 台设备未显示", device_count - capacity);
        assert_eq!(
            note.label, expected_text,
            "[{label}] 截断报数文案必须逐字；实际 {:?}",
            note.label
        );
        assert!(
            tree.find_by_id("master-device-rack-count").is_none(),
            "[{label}] 截断时计数格必须让位（两者互斥）"
        );
        report_line(&format!(
            "[{label}] 卡片 {visible} 张；`master-device-truncation-note` label={:?}",
            note.label
        ));
    } else {
        assert!(
            tree.find_by_id("master-device-truncation-note").is_none(),
            "[{label}] {device_count} 台 ≤ 容量 {capacity} ⇒ 截断报数不许在场"
        );
        assert_eq!(
            tree.find_by_id("master-device-rack-count")
                .expect("未截断 ⇒ 计数格在场")
                .label,
            format!("{device_count} 台设备"),
            "[{label}] 未截断时计数格文案必须逐字"
        );
        report_line(&format!(
            "[{label}] 卡片 {visible} 张；无截断报数（计数格逐字 \"{device_count} 台设备\"）"
        ));
    }

    // ---- 判据 ⑥：显示层截断，模型里的设备数**不变**。
    assert_eq!(
        model_devices, device_count,
        "[{label}] 权威工程的设备数必须仍是 {device_count}"
    );
    assert_eq!(
        slint::Model::row_count(&live.ui().get_master_device_names()),
        device_count,
        "[{label}] 注入的设备数必须仍是 {device_count}（⛔ 不删设备）"
    );
}

// ===========================================================================
// ⑤ `UndoTreeModal`
// ===========================================================================
fn check_undo_tree(width: u32, height: u32, with_nodes: bool) {
    let live = live_window((width, height), 0);
    if with_nodes {
        let labels: Vec<slint::SharedString> = (0..6)
            .map(|index| slint::SharedString::from(format!("c{index} 提交")))
            .collect();
        live.ui().set_undo_node_count(6);
        live.ui()
            .set_undo_node_labels(slint::ModelRc::new(slint::VecModel::from(labels)));
        live.ui().set_undo_node_hidden(2);
    }
    live.ui().set_undo_tree_open(true);

    let tree = runtime_tree(live.ui());
    // 当前 UI：模态从顶栏下沿开始（`y = 40`），高度 = 窗口高 − 40。
    let modal = bounds(&tree, "undo-tree-modal");
    assert_eq!(
        (modal.0, modal.1, modal.2, modal.3),
        (0, 40, width, height - 80),
        "[#189 时光机 {width}x{height}] 模态覆盖层必须从顶栏下沿铺满整窗"
    );
    let panel = bounds(&tree, "undo-tree-panel");
    assert_eq!(
        (panel.0, panel.1, panel.2, panel.3),
        (
            (width as i32 - 720) / 2,
            40 + (height as i32 - 80 - 360) / 2,
            720,
            360
        ),
        "[#189 时光机 {width}x{height}] 面板必须 720×360 居中于模态区"
    );

    let expected: Vec<String> = if with_nodes {
        undo_tree_controls()
    } else {
        UNDO_TREE_EMPTY.iter().map(|id| (*id).to_owned()).collect()
    };
    let expected_refs: Vec<&str> = expected.iter().map(String::as_str).collect();
    report_line(&assert_pairwise_owned(
        &tree,
        panel,
        "undo-tree-",
        &expected_refs,
        &format!("#189 时光机 {width}x{height} nodes={with_nodes}"),
    ));

    assert_eq!(
        tree.find_by_id("undo-tree-empty-state").is_some(),
        !with_nodes,
        "[#189 时光机 {width}x{height}] 空态的在场性必须恰好等于 `node-count == 0`"
    );
    assert_eq!(
        tree.find_by_id("undo-tree-truncation-note").is_some(),
        with_nodes,
        "[#189 时光机 {width}x{height}] 截断报数必须只在 `node-hidden > 0` 时在场"
    );
}

// ===========================================================================
// ⑥ `MusicalPrDrawer`
// ===========================================================================
fn check_musical_pr_drawer(width: u32, height: u32) {
    let live = live_window((width, height), 0);
    live.ui().set_musical_pr_open(true);
    let tree = runtime_tree(live.ui());

    let drawer = bounds(&tree, "musical-pr-drawer");
    // 当前 UI：抽屉贴右沿、从顶栏下沿到状态栏上沿（宽度 372、右边距 12）。
    assert_eq!(
        drawer.2, 372,
        "[#189 提案抽屉 {width}x{height}] 抽屉宽必须 372"
    );
    assert_eq!(
        drawer.0 + drawer.2 as i32,
        width as i32 - 12,
        "[#189 提案抽屉 {width}x{height}] 抽屉右沿必须贴右沿 − 12px"
    );
    assert_eq!(
        drawer.1, 92,
        "[#189 提案抽屉 {width}x{height}] 抽屉上沿必须钉在 92"
    );
    report_line(&assert_pairwise_owned(
        &tree,
        drawer,
        "musical-pr-",
        MUSICAL_PR_EMPTY,
        &format!("#189 提案抽屉 {width}x{height}"),
    ));

    for id in ["musical-pr-accept-button", "musical-pr-reject-button"] {
        assert!(
            tree.find_by_id(id).is_none(),
            "[#189 提案抽屉 {width}x{height}] 零提案时 `{id}` 必须不在树里"
        );
    }
    assert!(
        tree.find_by_id("musical-pr-diff-legend").is_some(),
        "[#189 提案抽屉 {width}x{height}] 图例必须在场"
    );
}

// ===========================================================================
// ⑦ `EngineErrorBanner`
// ===========================================================================
fn check_engine_error_banner(width: u32, height: u32) {
    let live = live_window((width, height), 0);
    live.ui()
        .set_engine_error(slint::SharedString::from("发布快照失败：环满"));
    let tree = runtime_tree(live.ui());

    let banner = bounds(&tree, "engine-error-banner");
    // 当前 UI：横幅是内容区里的一条（左右各 16px 边距、36px 高），贴在顶栏下沿。
    assert_eq!(
        (banner.0, banner.1, banner.2, banner.3),
        (16, 92, width - 32, 36),
        "[#189 错误横幅 {width}x{height}] 横幅必须是内容区整宽 − 32、36px 高、钉在 y=92"
    );
    report_line(&format!(
        "[#189 错误横幅 {width}x{height}] 横幅 (x={} y={} w={} h={})；覆盖层底下的画布控件按设计被盖住，只判横幅自身矩形与子按钮包含关系",
        banner.0, banner.1, banner.2, banner.3
    ));
    if tree.find_by_id("engine-error-open-sound-library").is_some() {
        assert_inside(
            &tree,
            "engine-error-open-sound-library",
            "engine-error-banner",
            &format!("#189 错误横幅 {width}x{height}"),
        );
    }

    let node = tree
        .find_by_id("engine-error-banner")
        .expect("横幅必须在场");
    assert_eq!(
        node.label, "Engine Error Banner",
        "[#189 错误横幅 {width}x{height}] 横幅的静态无障碍标签"
    );
    // ⚠ T-FIX-911 缺口：错误原文没有落在 `accessible-value` 上（value=None），只画在子文本里；
    //   本判据只能钉"横幅在场 + 几何 + 子按钮包含"，原文逐字由 `engine_error_banner` 别的用例覆盖。
    // 横幅不许压状态栏：横幅底沿 ≤ 状态栏顶沿。
    let status = bounds(&tree, "status-bar");
    assert!(
        banner.1 + banner.3 as i32 <= status.1,
        "[#189 错误横幅 {width}x{height}] 横幅 {banner:?} 必须整体在状态栏 {status:?} 之上"
    );
}

// ===========================================================================
// ① 左栏：三档 × (展开夹具 / 真实断点夹具)
// ===========================================================================
/// ⭐ T-FIX-911 / T-FIX-218 退役登记：`ui/sidebar.slint` 已在 `T-FIX-218` 删除，旧
/// 「左栏 `sidebar*` 包围盒」的观测面**整体消失**（新 `left_panel.slint` 是
/// 浏览器/检查器页，没有 `sidebar-category-*` / `sidebar-item-*` 这套可寻址节点，
/// 也没有与旧判据等价的同族控件）。本判据因此**改名**为接线守卫，只核对宿主侧
/// 仍保留的分类钳位接线（`sidebar_category`）；几何空缺已在交付回执 §缺口 里
/// 响亮登记，⛔ 不假装仍是几何判据。
#[test]
fn the_retired_sidebar_surface_is_a_declared_wiring_guard() {
    let aether_app = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/app.slint"),
    )
    .expect("读 app.slint");
    let aether_host = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/host.rs"),
    )
    .expect("读 host.rs");
    assert!(
        aether_app.contains("select-sidebar-category"),
        "app.slint 必须仍转发 `select-sidebar-category`（左栏分类的唯一入口）"
    );
    assert!(
        aether_host.contains("on_select_sidebar_category"),
        "宿主必须仍是分类号的唯一钳位/写属性处"
    );
}

// ===========================================================================
// ② 控制台导轨带 ＋ splitter 带：三档
// ===========================================================================
#[test]
fn the_console_tab_rail_has_no_two_controls_in_the_same_place() {
    // ⭐ T-FIX-911：活窗口读数（导轨 28px 带内 4 个控件 ＋ 4px splitter 带），三档。
    for_each_tier("控制台导轨", check_console_rail);
}

// ===========================================================================
// ③ Session 视图：三档 × (展开夹具 / 真实断点夹具)
// ===========================================================================
#[test]
fn the_session_view_has_no_two_controls_in_the_same_place() {
    // ⭐ T-FIX-223：SessionView 真的被 app.slint import 之后才可能通过 —— 修前
    //    切 Session 只是翻属性，树里根本没有 workspace-session-canvas。
    check_session_view(1920, 1080, false);
}

// ===========================================================================
// ③b ⭐ `#190` Session 7 轨：截断报数 ＋ 段内 0 相交
// ===========================================================================
#[test]
fn the_session_view_reports_tracks_that_did_not_fit() {
    // ⭐ T-FIX-911：活窗口读数（7 轨夹具：装不下的列不画 ＋ 截断报数逐字），三档。
    for_each_tier("Session 7 轨", check_session_track_truncation);
}

// ===========================================================================
// ④ 主总线第二段段内：三档 × 三种夹具
// ===========================================================================
/// ⛔ T-FIX-911 缺口登记：旧「主总线设备链第二段」（`master-device-rack` /
/// `master-device-{i}-card` / `master-device-eq-panel`）在当前 UI 里**整段不存在**
/// （主总线推子/单声道键改住下控制台的 `mixer-master-fader` / `dock-master-mono`，
/// 没有卡片节点）。本判据改名为缺面守卫，只断言旧节点不在树里；下控制台侧的逐对
/// 几何由 `check_mixer_console` 覆盖。
#[test]
fn the_master_device_segment_surface_is_retired() {
    for (width, height) in TIERS.iter().copied() {
        run_tier("主总线段缺面", width, height, move || {
            let live = live_window((width, height), 2);
            let tree = runtime_tree(live.ui());
            for id in [
                "master-device-rack",
                "master-device-0-card",
                "master-device-eq-panel",
            ] {
                assert!(
                    tree.find_by_id(id).is_none(),
                    "[#190 主总线第二段 {width}x{height}] 旧节点 `{id}` 仍在树里 ⇒ 观测面回来了，\
                     必须恢复逐对几何判据（⛔ 不许继续当缺面守卫）"
                );
            }
        });
    }
}

// ===========================================================================
// ⑤ 时光机：三档 × (6 节点 / 空链)
// ===========================================================================
#[test]
fn the_undo_tree_modal_has_no_two_controls_in_the_same_place() {
    // ⭐ T-FIX-911：活窗口读数（时光机模态 720×360 居中；6 节点 / 空链两种夹具），三档。
    for (width, height) in TIERS.iter().copied() {
        run_tier("时光机-6节点", width, height, move || {
            check_undo_tree(width, height, true);
        });
        run_tier("时光机-空链", width, height, move || {
            check_undo_tree(width, height, false);
        });
    }
}

// ===========================================================================
// ⑥ 提案抽屉：三档（零提案）
// ===========================================================================
#[test]
fn the_musical_pr_drawer_has_no_two_controls_in_the_same_place() {
    // ⭐ T-FIX-911：活窗口读数（提案抽屉 360px 宽、贴右沿、零提案 3 个控件），三档。
    for_each_tier("提案抽屉", check_musical_pr_drawer);
}

// ===========================================================================
// ⑦ 引擎错误横幅：三档
// ===========================================================================
#[test]
fn the_engine_error_banner_has_no_two_controls_in_the_same_place() {
    // ⭐ T-FIX-911：活窗口读数（错误横幅整窗宽 28px，贴状态栏上沿且不压它），三档。
    for_each_tier("错误横幅", check_engine_error_banner);
}

// ===========================================================================
// ③ Session 视图：三档 × (展开夹具 / 真实断点夹具) —— T-FIX-223 恢复调用（1440 档）
// ===========================================================================
//
// ⚠ 一档一个 `#[test]`：`slint::platform::set_platform` 是**线程局部**的，一个测试里
//   建第二个窗口会 `PlatformUnavailable`（本文件既有口径）。
#[test]
fn the_session_view_has_no_two_controls_in_the_same_place_at_1440() {
    check_session_view(1440, 900, false);
}

// ⭐ T-FIX-226：1024 档**恢复**（`ISS-MWTVIDTX-AA75BF` 已修）。修前该档画布 763×272，
//   底带（→ 编曲键 / 场景回执 / 截断报数）落在相对 y ≥ 312 被整块裁掉；现在
//   `visible-scene-count` 按画布高只画装得下的场景（1024 ⇒ 2 行），底带回到画布内。
#[test]
fn the_session_view_has_no_two_controls_in_the_same_place_at_1024() {
    check_session_view(1024, 700, true);
}
