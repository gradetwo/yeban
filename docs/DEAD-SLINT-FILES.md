# 死 .slint 清单与文档替换表（T-FIX-230）

本清单由 T-FIX-230（issue `ISS-MWTZ0R8T-BE7904`）建立，用来阻止「照着文档去改一个不渲染的文件」。

判定口径：以 `crates/yeban-app/ui/app.slint` 的 import 可达性为准（组件被 import 且被实例化才算活树）。

## 一、已不在活树中的文件（4 个）

| 死文件 | 现状 | 活树对应文件 |
|---|---|---|
| `ui/transport.slint` | 从未被 import | `ui/transport_bar.slint` |
| `ui/sidebar.slint` | **已删除**（T-FIX-218） | `ui/left_panel.slint` |
| `ui/workspace/arrangement_view.slint` | 从未被 import | `ui/arrangement.slint` |
| `ui/module_actions.slint` | 从未被 import；其 10 条注册表条目已随 T-FIX-402 删除（五个动作回调中四条在菜单：导出音频 (WAV)、导入 MIDI、装载 SFZ、MIDI 输入；第五条录音在走带条 `transport-record-button`（`transport_bar.slint:1400`）；状态值在 MainWindow 属性） | **无**（该文件已不在活树中，改动无效） |

> `ui/workspace/session_view.slint` **不在死文件清单内**：T-FIX-223（`66b4eaa11`）已由 `app.slint:15`
> `import { SessionView } from "workspace/session_view.slint";` 正式接回活树，引用它的文档不算错。

## 一之二、accessible-id 覆盖口径（T-FIX-2019737）

`ui/transport.slint`（16 个 accessible-id）与 `ui/module_actions.slint`
（10 个 accessible-id）仍写着 accessible-id 标注，但文件不在活树中，
这些标注**不计入** accessible-id 覆盖：全量对账判据
`elements::tests::slint_accessible_ids_and_registry_cover_each_other`
显式排除这两个死文件（具名名单 `DEAD_SLINT_FILES`）。同理，
`app.slint` 的 `if false` ConsoleTabs 死实例化子树
（console_tabs / mixer_console / device_rack）与 lower_dock 活实例的
同名 id 走该判据的具名重名豁免名单，不构成活树重名。

## 二、替换表（只用于文档与注释；⛔ 不要在死文件本体上改代码）

```
ui/transport.slint                  → ui/transport_bar.slint
ui/sidebar.slint                    → （已删除，T-FIX-218）活树对应 ui/left_panel.slint
ui/workspace/arrangement_view.slint → ui/arrangement.slint
ui/module_actions.slint             → （无对应活文件）改动无效
```

## 三、顺带查到的陈旧引用（超出 4 个死文件，另行登记）

`docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` 的目录树还列了两个**根本不存在**的文件：

- `ui/pianoroll.slint`（实际是 `ui/console/piano_roll.slint`）
- `ui/mixer.slint`（实际是 `ui/console/mixer_console.slint`）

本轮已在这两行就地更正并加注。

## 四、判据口径

- 活架构描述（目录树、模块清单、"触点/落点"这类**今天要照着改**的段落）必须用活文件名；
- ADR 历史正文里的旧文件名**保留原样**（历史裁决不重写），需要时在文首加勘误行（例：`ADR-0051`）；
- `docs/DEVELOPMENT_LEDGER.md` 是历史台账，按工单口径不纳入本判据。

## 五、主窗口内的 `if false` 死挂载块（审计 B3 补登）

除上述独立死文件外，`crates/yeban-app/ui/app.slint` 中还有两处永不渲染的 `if false` 块，保留仅为满足既有无障碍/测试端口静态断言（`elements.rs` / `test_port_adapter.rs` / `.po`），**⛔ 不要把它们当成活 UI 路径去修改**：

| 位置 | 块说明 | 活树对应位置 |
|---|---|---|
| `ui/app.slint` `if false : console_tabs := ConsoleTabs { ... }` | `ConsoleTabs` 死副本（其钢琴卷帘 11 个回调未绑定） | `ui/lower_dock.slint` 内的活实例 |
| `ui/app.slint` `if false : Rectangle { accessible-id: "ai-rail"; ... }` | AI 协作栏永不渲染（保留供 `ai-rail*` 无障碍 ID 静态核查） | 暂无活树 GUI 入口（见诊断菜单禁用项） |
