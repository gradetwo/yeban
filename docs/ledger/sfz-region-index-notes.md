# SFZ 区域索引化落地记录（T-FIX-2012540 / OPT-03）

## 结构

`PreparedSfz` 带一个 `Box<RegionKeyIndex>` 指针（新尖端 `f33715afa` 的独立实现，
`ranges` ＋ `Vec` 布局，另带 CC 触发桶；`T-FIX-2012540` 仅向其中移植 `choke_groups`
预聚合，`lane_choke_split` 二分查表）：

- note-on 键桶与释放族键桶：按 `key_mask` / `release_key_mask` 建立，`release_key`
  与 `key` 可以不同，⚠ 不能共用 note-on 桶。
- `choke_groups`：`group` → 该组全部区域键掩码并集，构造期一遍聚合、按 `group`
  升序，`lane_choke_split` 二分查表。
- CC 触发桶：CC 直触发也有索引桶（新尖端），⛔ 不再扫全表。

索引本体都在堆上、随 `PreparedSfz` 生命周期；实时回调只读，不分配。
`PreparedSfz` 表头只多一个 `Box` 指针（8 B）。

> 沿革：`T-FIX-2012540` 原设计是自研 `KeyIndex`（`offsets[129]` ＋ `indices: Box<[u16]>`
> 等两组键桶，`PreparedSfz` 424 → 432 B）；rebase 到 `6344a68a` 时新尖端 `f33715afa`
> 已独立实现同型优化，`Box<KeyIndex>` 被 `Box<RegionKeyIndex>` 取代，仅 `choke_groups`
> 与测试访问器被移植。原设计细节不再是现状，留此段作沿革。

## 触发口径

- `trigger_note` / `trigger_event` 的 note-on 与释放族只遍历本键桶；CC 直触发
  走 CC 触发桶，⛔ 不再扫全表。
- `round_robin_fallback` 同样走本键桶（note-on 用 `key_mask` 桶，释放用
  `release_key_mask` 桶）。
- 桶内保留原始顺序，轮替/随机/off_by/窃取逐位不变。

## 对拍

3000 区域夹具（100 键 × 30 力度层 ＋ 一条释放区域），同一 LCG 序列 100 次
note-on/每 5 步 release；每步打印 `active` 与活声部区域下标异或和。基线
`b5411f52d` 与本次实现 stdout 除测试耗时/过滤计数外**逐行相同**。

性能（release，200/100 次均值，同一 3000 区域夹具；**`T-FIX-2012540` 在基线
`b5411f52d` 的交付时测量，非本树重测**）：

| 路径 | 基线 | 索引化 | 倍数 |
| :--- | ---: | ---: | ---: |
| `trigger_note`（key=60，桶 30） | 11.57 µs | 0.12 µs | ~96× |
| `lane_choke_split` | 23.50 µs | 2.02 µs | ~11.6× |

## 尺寸与边界

- `PreparedSfz` / `SfzPlan` **456 B**（s91 钉值，本树实测；链：424（`b5411f52`）
  ＋ 24 `var_defs`（T-FIX-2012515）＋ 8 `Box<RegionKeyIndex>`（`f33715afa`））。
- `PreparedRegion` **6688 B**（s91 打印，本树实测）。⚠ `sfz_instrument.rs（旧记 :5293）`
  的沿革注仍写 6456（T-FIX-2004042 时的测量），已滞后于实测 6688，待另单核查
  ＋232 的来源；本记录不编造成因。
- `SfzVoice` 40 B / `SfzVoicePool` 17688 B（s91 打印，本树实测；`SfzVoicePool`
  钉值已由 `f2171a0b` 更新为 17688）；索引不进实时对象。
- CC 直触发走索引桶：CC 事件有键轴外的触发桶，正确性优先。
