# Logic ProjectData 偏差收口（审计 493）

> 来源：审计 `T-AUDIT-20261206-493`（执行节点 agy-apple2011；基线 `166422bd2`；
> 交付 submission `sub-agy-apple2011-2b7856feea0a49e6`），本页在活尖端 `96b50323`（pack105）复核。
> 上游文档：[`docs/research/logic-pro-projectdata-format.md`](../research/logic-pro-projectdata-format.md)
> （`BEGIN` 标记后逐字原文 **92,606** 字节，
> sha256 `52f577699c4fc36b08e4d431426ffda2dda37e14ae397a265cc3e3be940f1cb6`）。
> 实现：[`crates/yeban-render/src/logic.rs`](../../crates/yeban-render/src/logic.rs)（写入器）、
> [`crates/yeban-render/src/logic_read.rs`](../../crates/yeban-render/src/logic_read.rs)（只读读取器）。
>
> **只报告、不改写**：F-02..F-06 都是上游文档与夜半多样本实测的客观差异，**不改**
> 归档文档 `:35-1085` 的逐字原文，只在这里收口。本页是审计 493 要求的
> `docs/ledger/` 偏差收口页（F-01 的第二半）；F-01 的第一半（过期注释）已由
> T-FIX-2012120 在 `logic.rs` 模块头订正（见下）。

---

## F-01 收口：归档回链已闭环

- `logic.rs` 模块头曾写该文档尚未随仓库归档（旧 `:123`）——
  与该文档已随仓库归档矛盾。T-FIX-2012120 已改为指向已归档路径
  `docs/research/logic-pro-projectdata-format.md`（本模块仍只引用它的短句结论）。
- 本页即审计要求的台账收口页；偏差此前散在 `logic.rs` 模块头注释与
  [`docs/ledger/feature-alignment.md`](feature-alignment.md) §11 的 Logic 行。

## F-02：音符事件 `+0x10` / 末条 `+0x0f` 常量与实测不符（上游 §8.5，归档文档 L482–483）

- 上游写法：`+0x0f` 末条标志带 `0x80`（即 `0x81`），`+0x10` 写为恒定 `0x40`。
- 夜半实测：供体 1,422 个事件里 `+0x10` 恒为 **`0x80`** 而非 `0x40`；
  388 份真实工程 955,763 个事件里 `+0x10` 取 **128 个不同值**（非恒定常量）；
  供体三条载荷的末条事件 `+0x0f` 均为 **`0x01`**（无 `0x81`）。
- 夜半现状：写入器**仍按参考形态写 `0x40`/`0x81`**；差异已显式登记在
  `logic.rs:1396-1410` 的 [`NOTE_EVENT_SHAPE_CAVEAT`] 常量里（判据
  `note_event_constant_bytes_match_the_measured_donors_and_the_registered_write_form`
  钉住）。388 份 / 955,763 事件的数字是审计实测，见审计 REPORT §F-02；
  供体 1,422 事件的形态由该常量 corroborate。
- 影响：显示侧已实测（open7/open8 两轨音符逐音相同）；b0/b1 行携带的每 region
  MIDI 通道（供体第二条是 `0x91`）没有复现 ⇒ **播放通道/音色路由未验证**。

## F-03：音符载荷固定 `32·N + 16` 忽略供体 `b0`/`b1` 通道头行与多续行（上游 §8.5，归档文档 L473–478）

- 上游写法：音符 `qSvE` 载荷恒为 `32·N + 16`（仅含 `0x90` + 单条续行 + 16 B 尾）。
- 夜半实测：负责人 2 轨供体载荷为
  `[K × 16 B b0/b1 事件][N × 32 B 音符事件][16 B 尾]`——`b0`/`b1` 行首字节编码
  各 region 的 MIDI 通道（如 `0x90`/`0x91`）；实测算术见
  `logic.rs:1397-1401`：region1 `16,592 = 16×2 + 32×517 + 16`、
  region2 `12,448 = 16×1 + 32×388 + 16`，与两份 `.mid` 的 517/388 个 note-on 对上。
- 审计另测：真实工程中单音符的续行在 **16–96 字节**之间变化，不总是 32 字节/音符——
  该数字**没有仓内锚点**（本尖端 `logic.rs` 内 grep 无命中），此处照录审计实测，
  不作仓内已验证陈述。
- 夜半现状：写入器仍按 `32·N + 16` 写（无 b0/b1 行、续行首字节 `0x40`），差异同
  登记在 `NOTE_EVENT_SHAPE_CAVEAT`（`logic.rs:1396-1410`）；b0/b1 行其余字节的语义
  未反推，因此不写、不猜。

## F-04：§10.6.3 轨道激活判据与 `gnoS` 偏移在夜半供体上不成立（归档文档 L655–657、L691–707）

逐条对照（锚点均为本尖端 `logic.rs`）：

| 上游说法 | 夜半实测 | 锚点 |
| :--- | :--- | :--- |
| `OCuA @0xbd == all-zero` 判空闲槽 | 空闲槽按 `AuCO` 载荷 **201** 字节 + 名字 `Inst k` 判别，与 `@0xbd` 全 0 无关 | `logic.rs:397-398` |
| `gnoS` Table 2/3 在 `@0x4db0`/`@0x5240` | 负责人 2 轨供体的 `gnoS` 载荷总长仅 **12,436** 字节（`0x3094`），两偏移越界 | `logic.rs:399-400` |
| 新行只插在 master 前、master 序号抬至 `T+1` | 插入**同时**改了原有行与 master 的名次，文档没写这一步 | `logic.rs:400-401` |
| 配方只写插行 | 未提 `GenM` 轨道状态 JSON（实测 **+343** 字节，160 → 503）与被激活 `AuCO` 载荷后 52 字节里 `+0x06`/`+0x80` 随槽序号变化（`Inst 1` ⇒ 0，`Inst 3` ⇒ 2） | `logic.rs:353`、`:402` |
| “N 轨混音器 = N−1 空槽” | 在负责人供体上**成立**（2 轨那份有 2 个空乐器槽），在 MIT `F0` 供体上**不成立** | `logic.rs:392-393` |

- 补充：被激活的 `AuCO` 载荷 **201 → 253**（+52 字节）见 `logic.rs:344`、`:356`、`:2249-2262`。

## F-05：上游参考代码、工具链与夹具目录不在夜半仓库（归档文档 L54–60、§11–§13）

- 上游引用：`projectdata.py`、`midimap.py`、`re_probe.py`、`logicx/data/*.seed`、
  `bake_seeds.py`、`DONORS.md`、`afconvert`、`fixtures/`（`F1`–`F23`、`TEST_*.logicx`）、
  `templates/`。
- 仓库实况：上述 Python 代码、`seed` 包与测试工程**均未进入**夜半仓库（本尖端 grep
  仅命中归档文档自身的引用）；仓库内仅有的 `fixtures/` 目录是各 crate 的测试夹具，
  与 Logic 无关。
- 夜半仅随仓分发了 MIT `F0_baseline.logicx`（见
  [`crates/yeban-render/assets/logic-donor/README.md`](../../crates/yeban-render/assets/logic-donor/README.md)：
  ProjectData 127,689 B、MetaData.plist 576 B、ProjectInformation.plist 264 B、
  LICENSE 1,066 B；供体根头版本码 `0x09CF` 保留），并在
  `crates/yeban-render/assets/logic-donor-owner/` 自备 1/2/3 轨供体
  （`furelise-1track`、`furelise-2tracks`、`track3-3tracks` + `PROVENANCE.md`）。

## F-06：根头版本码与 `qeSM` 名称编码边界（归档文档 L85、L457、L536）

- 版本码：上游只列 `D0 09 / CF 09`（Logic 11.2.2）。夜半实测版本码随 Logic 版本
  单调增大（`logic.rs:733-759`：`0x06DC` 10.2.4 … `0x09CF` = 2511 11.2.2 …
  `0x09D0` = 2512 12.0.1）；自研写入器写
  [`LOGIC_FORMAT_VERSION_CODE`] = `0x09D0`（`logic.rs:760`），供体路径保留 `0x09CF`
  （`logic-donor/README.md:51`）。
- 区域名编码：上游写 ASCII。夜半 `qeSM` 区域名读取器按 **UTF-8** 解析、写入器直接
  写入 UTF-8（`logic.rs:33`、`:3509`、`:5101`；`logic_read.rs:1692`）。
- 例外：MIT 单轨拼接路线**故意保留**不缩放记录长的旧行为，以保持唯一通过实测打开的
  `LOGIC_OPENED_SINGLE_TRACK_SHA256`（`logic.rs:457-461`，常量在 `:1916`）——
  为一个没有观测到后果的差异改它，等于毁掉那一条打开实测。

## 能力边界（审计观察，照录）

- CLI/MCP 走供体拼接 `build_bundle_from_donor`（上限 **2** 条 MIDI 轨）；文档
  §8/§8.6/§10.6–§10.9 描述的音频 region、ALAC/CAF 或任意 N 轨混合合成尚未在夜半
  导出器中实现（见 `feature-alignment.md` §11 的 Logic 行）。
- 打开实测到现在只有三条，都只限本机 Logic Pro 12.2，不覆盖其它 Logic 版本或其它机器。
