# 编曲区框选边缘自动滚动 — 落地沿革与未验证面（T-FIX-859 / T-FIX-1477）

> 本文件是为了回应一次误判而写的：2026-12-02 的合入轮次把 **T-FIX-859** 判成 needs_rework
> （"改动未以改形方式进入 main"）。实际是**同一个需求后来以另一单落地了**，且落地面更大。
> 记在这里，避免下一个人只看符号缺失就再写一遍。

## 1. 已落地（当前 main）

`crates/yeban-app/ui/arrangement.slint`：

- 根属性 `marquee-edge-left / -right / -up / -down`（四边独立，`clear-marquee-edges()` 统一清零）。
- 一个 `Timer { interval: 16ms; running: root.marquee-pressed && (任一 edge) }`：
  横向走 `root.arrangement-scroll-to(next-x)`（宿主既有滚动落点，让 `roll-scroll-x` 与标尺/段落/滚动条同步），
  纵向直接写 `arr_tracks_flickable.content-y`（`interactive:false` 下手写），左右/上下各带钳位，每帧 `step = 24px`。
- 推进期间若 `marquee-active`，每帧重报 `clip-marquee-select(...)`，因此**新滚入视口的片段当场进选区**。
- 命中：`marquee-x1` 保持"指针所在视口帧"，终点换算时现读 `root.scroll-x`，⛔ 不再手抄滚动增量（会双计）。
- 覆盖**两处**框选状态机：空白车道（`:2615` 起，`lane-blank-touch`）与自动化泳道（`:2747` 起，`lane-touch`）。

判据：`crates/yeban-app/tests/clip_marquee_edge_scroll.rs`（三条结构判据：两处状态机都检测四边、
单 Timer 推两轴并重报选区、松手/cancel 清零），`clip_marquee_selection` 继续看守既有框选语义。

## 2. 与原单 T-FIX-859 的差别（不是同一份，也不是退化）

| 维度 | T-FIX-859（未合入） | 现行（T-FIX-1477） |
| --- | --- | --- |
| 滚动时机 | move 只累积待滚动量，**松手收尾一次性应用** | 每帧推进（"按住边缘持续滚"） |
| 覆盖范围 | 只有空白车道 | 空白车道 + 自动化泳道 |
| 推进期选区 | 不收尾不重报 | 每帧重报，视口外片段立即进选区 |
| 终点换算 | 扣除累计量防双计 | x1 保持视口帧、现读 scroll-x，结构上不产生双计 |

859 的回执自己写明，它之所以改成"收尾一次性应用"，是因为**实测**：Slint 在 `scroll-x` / `content-y`
变化时会给捕获中的 `TouchArea` 发 `cancel`，若在 move 中即时推进真滚动，框选会被打断
（松手走"单击选轨"分支、选区空、选轨 0→1）。这条测量是 859 唯一仍有价值的部分，已上报管理侧（seq=15355）。

## 3. 未验证面（响亮登记，⛔ 不当已看过）

现行实现是"每帧推进"，正落在 859 实测会 cancel 的那条路径上；而
`clip_marquee_edge_scroll.rs` 只有**源码结构判据**，其文件头明写：

> 本机 headless 无 DISPLAY/Xvfb：16ms Slint Timer + 真指针保持需要事件循环长跑，无法在本机可靠复现；
> 像素/时序级的"按住边缘持续滚动"由 CI/大机补跑。

因此**"按住边缘持续滚动、且框选不被打断"这条活窗口行为至今没有被任何判据覆盖**。
两种可能都要有人跑一次才能定性：

1. 现行写法在真机/CI 上工作（例如 `interactive:false` 的 Flickable 与程序化写 `content-y` 不触发 cancel）；
2. 或者 859 的测量仍然成立 ⇒ 第一个 Timer tick 推进滚动后框选即被 cancel 掉
   （`cancel` 分支会把 `marquee-pressed` 清零，Timer 随之停），表现为"滚一格就断"。

本环境做过一次 headless 探针尝试（`logs/probe_incomplete.log`——当时工作节点的一次性探针产物，**未入库**，⛔ 结论不计入）：
裸 `LivePort` 里未接 `arrangement-scroll-to` 的宿主链路，`scroll-x` 恒为 0、松手选区为空，
无法区分"没触发"与"触发了但被钳位"，故**该探针不足以定性**，已作为 INCOMPLETE 登记在案（该日志未入库，无法复核）。
定性需要：接了完整 host 接线的 Tier-1 活窗口，或 CI/GUI 节点跑"拖到右缘并保持 ≥300ms"。

若确认是情况 2，修法有两条（都需要单独立单，因为都会改行为）：
沿用 859 的"累积-收尾应用"（代价：拖到边缘时不即时视觉滚动），
或在推进后重新断言/重建捕获（代价：要压住 cancel 造成的语义歧义）。

## 4. 结论

- T-FIX-859 的需求已在 main 落地（T-FIX-1477），**不要再按 859 原样重贴**。
- 859 的测量（滚动会 cancel 捕获）是现行实现的**未验证风险**，需一次活窗口验证，而不是源码判据。
