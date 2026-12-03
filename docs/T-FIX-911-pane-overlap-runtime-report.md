# T-FIX-911 — 把 `pane_no_overlap` 的几何判据接回活窗口

## 1. 症状与根因

迁移提交 `a8533bd0`（一次性把 361 条旧 UI 判据改写成"源码字符串核对"）把
`crates/yeban-app/tests/pane_no_overlap.rs` 里 **20 条几何判据中的 17 条**改成：

```rust
assert!(aether_app.contains("> playing:"));
assert!(aether_host.contains("apply_transport"));
```

这两条与"两个控件包围盒是否相交"毫无关系 ⇒ 判据事实上消失。同时，新 UI（dock 化）
让一部分 `check_*` 里写死的旧版绝对像素全部失效，所以单纯"把调用加回来"会在三档全红。
本单做两件事：**接回活窗口读数** ＋ **按当前 UI 重定基线**。

## 2. 做法

- 三档（`TIERS` = 1920×1080 / 1440×900 / 1024×800）**各起一个线程**：`slint` 的
  `set_platform` 是线程局部且每线程只能装配一次，一个 `#[test]` 里建第二个窗口会
  `PlatformUnavailable` ⇒ 新增 `run_tier` / `for_each_tier`，把子线程 panic 原样
  `resume_unwind` 回测试线程，失败消息仍带档位标签。
- 17 条判据落点：
  - **12 条恢复为真几何判据**：钢琴卷帘、调音台、素材池、走带、轨路由、编曲画布、
    状态栏、控制台导轨（含 splitter）、Session 视图、Session 7 轨截断、时光机、
    提案抽屉、错误横幅（横幅只判自身矩形 ＋ 子按钮包含）。
  - **5 条观测面已退役 ⇒ 改名缺面守卫**（见 §4）：设备链卡片区、装乐器行、AI 右栏、
    主总线第二段、左栏 `sidebar*`。
- 失败消息统一带：`节点 id (x=… y=… w=… h=…) ⟂ 节点 id (…)` ＋ 档位 ＋ 清单口径。

## 3. 基线重定（当前 main），逐条证据

| 判据 | 重定内容（旧写法 → 新读数） |
| :--- | :--- |
| 钢琴卷帘 | 清单 17 个（5 工具＋2 网格＋状态＋playhead＋音域上下＋3 音符＋3 力度条）；排除越界的 `track-0-fader`（左检查器同名节点） |
| 调音台 | 清单 30 个：素材池 4 ＋ 主控推子 ＋ `dock-master-mono` ＋ 6 通道 ×（fader/pan/mute/solo）；段盒 = 导轨顶 + 40px 起的内容区 |
| 走带 | 顶栏一行 29 / 折叠档 21；核心 6 键（play/stop/record/bpm/timecode/save）逐档钉死；清单按"在场且包围盒与段带相交"过滤（`transport-hotspots-button` 在 1440 档 x=1500 > 1440） |
| 轨路由 | 清单 6 个（`master-bus-label`、`track-routing-count`、三建轨键、删除键）；"只有主总线"夹具多 `track-delete-reason`；旧坐标断言 → 同一行/同高/在段盒内的相对不变量 |
| 编曲画布 | 画布右沿 = 窗口右沿（右侧已无常驻 AI 栏）；轨道头 5–6 个、头内子节点、剪辑头、自动化泳道、章节卡（4/3）各自两两；`arrangement-playhead` 已消失，改由标尺带在场守卫 |
| 状态栏 | 24px 带内 4 个控件＋两种回执态；旧算式（`mid.0 = pane.0+344`、`device.0 = pane.0+w-268`）在当前 UI 仍成立 |
| 控制台导轨 | 9 个控件（4 个 dock 标签＋4 个插入/面板键＋最大化）；导轨带 30px；splitter 5px 且底沿距导轨顶 ≤ 40px（当前 UI 中间隔 30px 标签区） |
| Session | 清单新增 `session-clip-launch-status`；7 轨夹具的场景数按画布高度容量；截断报数逐字断言同时含轨与场景（`还有 2 轨未显示 · 还有 1 个场景未显示`） |
| 时光机 | 模态 `(0, 40, w, h-80)`（顶/底各留 40）；面板 720×360 居中于模态区 |
| 提案抽屉 | 宽 372、右沿 = 窗口右沿 − 12、上沿 92（旧版 360/贴右沿已失效） |
| 错误横幅 | `(16, 92, w-32, 36)`；覆盖层底下的画布控件按设计被盖住，不再拿它们做两两；子按钮做包含判据；原文不在 `accessible-value` 上（登记缺口） |

## 4. 缺口（响亮登记，⛔ 不假装恢复）

1. **左栏 `sidebar*`**：`ui/sidebar.slint` 已由 `T-FIX-218` 删除，`sidebar-category-*` /
   `sidebar-item-*` / `sidebar-search-field` 在新 `left_panel.slint` 里没有等价可寻址节点。
   判据改名为 `the_retired_sidebar_surface_is_a_declared_wiring_guard`，只核对
   `select-sidebar-category` / `on_select_sidebar_category` 接线。
2. **设备链卡片区**（`device-rack` / `device-{i}-card` / 占位卡）：新 UI 里整段不存在，
   设备架并入下控制台标签。守卫只断言旧节点不在树里；旧节点若回来会**主动红**，提醒恢复真判据。
3. **装乐器行**（`instrument-label` / `sample-library-status`）：同上，已无同义节点。
4. **AI 右栏**（`ai-rail` / `module-*`）：右栏移除，提案改走 `musical-pr` 抽屉；抽屉侧已恢复几何判据。
5. **主总线第二段**（`master-device-rack` / `master-device-{i}-card` / EQ 面板）：
   主总线推子/单声道键改住下控制台（`mixer-master-fader` / `dock-master-mono`），卡片节点不存在。
6. **`track-N-fader` accessible-id 冲突**：`left_panel.slint:1246`（选中轨推子）与
   `lower_dock.slint:2129`（通道条推子）共用同一 id，两处同时可见时运行时树
   `DuplicateId` 直接建不出来。测试侧用 `live_window_no_inspector`（构造时收起左检查器）
   绕开；**产品面修法**是给检查器那一路改 id，另单处理。
7. **错误横幅原文没有进 `accessible-value`**（value=None，只画子文本）：横幅判据只能钉
   "在场 ＋ 矩形 ＋ 子按钮包含"，原文逐字留给 `engine_error_banner` 相关用例。
8. **走带/编曲画布折叠规则**：折叠档隐藏/移出窗口的键无法用一份固定清单跨档枚举，
   走带清单按"在场 ＋ 与段带相交"过滤，并用 6 个核心键钉死下限。

## 5. 负向对照（两次注入，均已还原）

- 注入 A：`transport_bar.slint` 走带行 `spacing: 2px → -2px` ⇒
  `the_transport_has_no_two_controls_in_the_same_place` 在 1920 档红，报 3 对重叠
  （`logs/t911-negative-transport.log`）；还原后绿。
- 注入 B：把测试 `intersect` 的横向判定各放宽 200px（模拟"矩形读数被改错"）⇒
  调音台判据在 1920 档红，报 125 对（`logs/t911-negative-mixer.log`）；还原后绿。

## 6. 判定

`cargo test -p yeban-app --test pane_no_overlap -- --test-threads=1`：
**20 passed / 0 failed**。`cargo fmt -- --check`、`cargo clippy -p yeban-app --tests` 均 exit 0。
只改 `crates/yeban-app/tests/pane_no_overlap.rs` ＋ 本报告；产品代码/slint 零改动。
