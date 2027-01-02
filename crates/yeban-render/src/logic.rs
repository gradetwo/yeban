//! 实验性 Logic Pro (`.logicx`) 导出 [ARCH-FMT-002] [ROAD-M4-007]。

use std::collections::{BTreeMap, BTreeSet};

use yeban_model::{ClipContent, ClipPlacement, EntityId, PPQ, TrackKind, TrackV3, YebanProjectV1};

/// `.logicx` 根 chunk 的魔数（实测两例一致）。
pub const LOGIC_ROOT_MAGIC: [u8; 4] = [0x23, 0x47, 0xC0, 0xAB];

/// 根头长度（实测 **0x18** = 24 字节）。
pub const LOGIC_ROOT_HEADER: usize = 0x18;

/// 声明载荷长度（`u32` 小端）在根头里的偏移（实测 0x10）。
pub const LOGIC_DECLARED_LENGTH_OFFSET: usize = 0x10;

/// 根头里**工程格式版本码**（`u16` 小端）的偏移。参考实现
pub const LOGIC_FORMAT_VERSION_OFFSET: usize = 0x04;

/// 根头 0x06..0x0f 那十个**恒定字节**的偏移。
pub const LOGIC_ROOT_STABLE_OFFSET: usize = 0x06;

/// 根头的工程格式版本码（`u16` 小端）。
pub const LOGIC_FORMAT_VERSION_CODE: u16 = 0x09D0;

/// 根头 0x06..0x0f 的十个字节。**实测恒定**：本机全部真实 `ProjectData`
pub const LOGIC_ROOT_STABLE_FIELDS: [u8; 10] =
    [0x03, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x00, 0x08, 0x00];

/// 第一个记录（chunk）的偏移 = [`LOGIC_ROOT_HEADER`]。
pub const LOGIC_FIRST_RECORD_OFFSET: usize = LOGIC_ROOT_HEADER;

/// 记录头长度（实测 0x24 = 36 字节）。
pub const LOGIC_RECORD_HEADER: usize = 0x24;

/// 记录头里 cluster 索引（`u32` 小端）的偏移（groove 读取器读 +8）。
pub const LOGIC_RECORD_CLUSTER_OFFSET: usize = 0x08;

/// 记录头里 **kind**（`u16` 小端）的偏移。参考实现的格式文档记作 "kind@+4"。
pub const LOGIC_RECORD_KIND_OFFSET: usize = 0x04;

/// 记录头里 **subtype**（`u16` 小端）的偏移。参考实现的格式文档记作 "subtype@+6"。
pub const LOGIC_RECORD_SUBTYPE_OFFSET: usize = 0x06;

/// 记录头 +0x16（`u16` 小端）：实测**本机全部真实记录恒为 2**，无例外。
pub const LOGIC_RECORD_FIELD_16: u16 = 2;

/// 记录头 +0x18（`u16` 小端）：实测恒为 0。
pub const LOGIC_RECORD_FIELD_18: u16 = 0;

/// 记录头 +0x1a（`u16` 小端）：实测格式版本码 `>= 2509` 时恒为 **2**，`<= 2507` 时为 1。
pub const LOGIC_RECORD_FIELD_1A: u16 = 2;

/// `gnoS`（`Song`）记录头的 kind：实测 2511/2512 为 **6**、2509 为 5、`<= 2507` 为 3。
pub const LOGIC_SONG_KIND: u16 = 6;

/// `gnoS` 记录头的 subtype：实测**恒为 `0xFFFF`**（本机全部真实工程与参考实现产物）。
pub const LOGIC_SONG_SUBTYPE: u16 = 0xFFFF;

/// `qSvE`（`EvSq`）记录头的 kind：实测**恒为 1**。
pub const LOGIC_SEQUENCE_KIND: u16 = 1;

/// 拍号 `qSvE` 的 subtype（载荷第一个字 = `0x30` 的那条）：实测**恒为 1**。
pub const LOGIC_METER_SUBTYPE: u16 = 1;

/// 速度 `qSvE` 的 subtype（载荷第一个字 = `0x60` 的那条）：实测**恒为 3**。
pub const LOGIC_TEMPO_SUBTYPE: u16 = 3;

/// `qeSM`（`MSeq`，region）记录头的 kind：实测 2509+（11.0.1 / 11.2.2 / 12.0.1）恒为 **5**，
pub const LOGIC_REGION_KIND: u16 = 5;

/// `gnoS` 载荷开头那段嵌套 `#G` 子帧前缀里，紧跟版本码的四个实测字节。
pub const LOGIC_SONG_SUBFRAME_SUFFIX: [u8; 4] = [0x18, 0x00, 0x11, 0x00];

/// 记录头里载荷长度（`u32` 小端）的偏移（实测 +0x1c）。
pub const LOGIC_RECORD_SIZE_OFFSET: usize = 0x1c;

/// 工程/速度 chunk 的名字：`Song` 按**小端**存放即 `gnoS`（实测）。
pub const LOGIC_SONG_TAG: [u8; 4] = *b"gnoS";

/// [`LOGIC_SONG_TAG`] 对应的可读 ASCII —— 判据用它证明"chunk 名是字节反序的"。
pub const LOGIC_SONG_NAME: &[u8; 4] = b"Song";

/// 事件序列 chunk 的名字（拍号 / 速度 / 音符序列共用）。
pub const LOGIC_SEQUENCE_TAG: [u8; 4] = *b"qSvE";

/// region chunk 的名字。
pub const LOGIC_REGION_TAG: [u8; 4] = *b"qeSM";

/// 事件行长度（16 字节）。
pub const LOGIC_EVENT_LINE_SIZE: usize = 16;

/// 音符头行的**状态 nibble**（MIDI 风格的 `0x90`；低 4 位是通道号）。
pub const LOGIC_NOTE_STATUS: u8 = 0x90;

/// 音符状态字节的**高半字节**掩码（`0xF0`）—— 用来把状态与 MIDI 通道分开。
pub const LOGIC_NOTE_STATUS_MASK: u8 = 0xF0;

/// 事件行第 7 字节的续行标志位。
pub const LOGIC_CONTINUATION_FLAG: u8 = 0x80;

/// 每条 `qSvE`（事件序列）载荷**结尾**的 16 字节尾。
pub const LOGIC_EVENT_SEQUENCE_TAIL: [u8; 16] = [
    0xF1, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x3F, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// 拍号序列载荷的第一个字（判定"这是拍号序列"的记号）。
pub const LOGIC_METER_MARKER: u32 = 0x30;

/// 速度序列载荷的第一个字（判定"这是速度序列"的记号）。
pub const LOGIC_TEMPO_MARKER: u32 = 0x60;

/// 拍号 `qSvE` 载荷里**头部**的长度。参考实现（MIT，§5）写
pub const LOGIC_METER_BODY_LEN: usize = 80;

/// 拍号 `qSvE` 载荷在**没有**拍号变化时的长度：80 字节头 + 16 字节尾（实测字面量 96）。
pub const LOGIC_METER_PAYLOAD_LEN: usize = 96;

/// 拍号头里分母的以 2 为底指数（`den = 2^exp`）的偏移。实测：`F0`/`quiet`/`01 Hip Hop` 的
pub const LOGIC_METER_DENOMINATOR_EXPONENT_OFFSET: usize = 0x0b;

/// 拍号头里分子的偏移（见 [`LOGIC_METER_DENOMINATOR_EXPONENT_OFFSET`]）。
pub const LOGIC_METER_NUMERATOR_OFFSET: usize = 0x0c;

/// **没有**拍号变化时头部 `+0x0f` 的标志位。参考实现（MIT，§5）记
pub const LOGIC_METER_NO_CHANGE_FLAG: u8 = 0x80;

/// 一条速度事件的长度（`u32` 小端位置 + 7 个字段 = 32 字节）。
pub const LOGIC_TEMPO_EVENT_LEN: usize = 0x20;

/// 速度 `qSvE` 载荷在**单条**初始速度时的长度：32 字节事件 + 16 字节尾。
pub const LOGIC_TEMPO_PAYLOAD_LEN: usize = 0x30;

/// 一条拍号变化记录的长度（参考实现 §5：`payload_size = 80 + 48*changes + 16`）。
pub const LOGIC_METER_CHANGE_LEN: usize = 48;

/// 拍号头 / 变化记录里 `+0x0f` 标志位的偏移。
pub const LOGIC_METER_FLAG_OFFSET: usize = 0x0f;

/// 拍号变化记录里位置（`u32` 小端）的偏移。
pub const LOGIC_METER_CHANGE_POSITION_OFFSET: usize = 0x04;

/// 拍号变化记录里 `+0x10` 的恒定字（与 `LOGIC_METER_MARKER` 相同）。
pub const LOGIC_METER_CHANGE_CONST_10_OFFSET: usize = 0x10;

/// 拍号变化记录里 `+0x17` 的恒定字节。
pub const LOGIC_METER_CHANGE_CONST_17: u8 = 0x88;

/// 拍号变化记录里 `+0x17` 的偏移。
pub const LOGIC_METER_CHANGE_CONST_17_OFFSET: usize = 0x17;

/// 拍号变化记录里 `secidx`（`u32` 小端，参考实现用 `1,3,5,…`）的偏移。
pub const LOGIC_METER_CHANGE_SECIDX_OFFSET: usize = 0x18;

/// 拍号变化记录里重复位置（`u32` 小端）的偏移。
pub const LOGIC_METER_CHANGE_REPEATED_POSITION_OFFSET: usize = 0x1c;

/// 拍号变化记录里 `+0x27` 的恒定字节。
pub const LOGIC_METER_CHANGE_CONST_27_OFFSET: usize = 0x27;

/// 速度事件 `+0x0f` 的标志：`0x01` = 显式变化点。
pub const LOGIC_TEMPO_FLAG_CHANGE: u8 = 0x01;

/// 速度事件里的位置（`u64` 小端）＝**速度/记号原点** 38400（= [`LOGIC_NOTE_ORIGIN_TICKS`]）。
pub const LOGIC_TEMPO_POSITION_TICKS: u64 = LOGIC_NOTE_ORIGIN_TICKS;

/// 速度事件 `+0x0f` 的标志：`0x00` = 首个/初始事件（实测五份文件全为 `0x00`）。
pub const LOGIC_TEMPO_FLAG_FIRST: u8 = 0x00;

/// 速度事件 `+0x14..+0x18` 的恒定四个字节（实测五份文件一致）。
pub const LOGIC_TEMPO_EVENT_CONST_14: [u8; 4] = [0x00, 0x00, 0x40, 0x88];

/// 速度事件（32 字节）里速度值的偏移：`u32` 小端 = `round(bpm × 10000)`。
pub const LOGIC_TEMPO_VALUE_OFFSET: usize = 0x10;

/// 速度事件 `+0x18` 的绝对时间缓存（`u32` 小端）。
pub const LOGIC_TEMPO_ALT_POSITION_BASE: u32 = 7_200_000;

/// 一拍等于多少 tick（= 夜半的 [`PPQ`] = 960）。
pub const LOGIC_TICKS_PER_QUARTER: u64 = PPQ;

/// region 摆放的计数原点（九个 4/4 小节 = 34560 tick）；本切片只把它写进文档与损失表。
pub const LOGIC_REGION_ORIGIN_TICKS: u64 = 34_560;

/// 音符事件的计数原点（region 原点 + 一整个 4/4 小节 = 38400 tick，实测写入器加、读取器减）。
pub const LOGIC_NOTE_ORIGIN_TICKS: u64 = 38_400;

/* ------------------------------------------------------------------ *
 * 编排区（arrange）里的**摆放事件** —— 本轮为"第二条轨道的音符为什么不出现"逐字段量过
 * ------------------------------------------------------------------ */

/// 编排区摆放事件所在的 `qSvE` 的**对象号**（记录头 `+0x08`）。
pub const LOGIC_ARRANGE_CLUSTER: u32 = 0x0004_0000;

/// 每槽一条 `karT` Track 对象所在的**对象号**（实测 `0x0008_0000`，自动化根文件夹）。
pub const LOGIC_ARRANGE_TRACK_CLUSTER: u32 = 0x0008_0000;

/// 一条摆放事件的字节数（实测 **80**；事件之间没有别的分隔）。
pub const LOGIC_ARRANGE_EVENT_LEN: usize = 80;

/// 摆放事件的类型记号（`u32` 小端 @事件 `+0x00`）：**MIDI** = [`LOGIC_ARRANGE_MIDI_MARKER`]
pub const LOGIC_ARRANGE_MIDI_MARKER: u32 = 0x20;

/// 摆放事件里**位置**的偏移（`u32` 小端 @ `+0x04` = `34560 + region 起点 tick`）。
pub const LOGIC_PLACEMENT_POSITION_OFFSET: usize = 0x04;

/// 摆放事件里**链接 id** 的偏移（`u32` 小端 @ `+0x10`）。
pub const LOGIC_PLACEMENT_LINK_ID_OFFSET: usize = 0x10;

/// 摆放事件里**1 起的轨道号**的偏移（**单字节** @ `+0x14`；实测 1 / 2，其后 3 字节是 `00 00 89`）。
pub const LOGIC_PLACEMENT_TRACK_OFFSET: usize = 0x14;

/// 摆放事件里 region 对象号**槽字节**的偏移（`u32` 小端 @ `+0x20`；实测 `0x20` / `0x24`，
pub const LOGIC_PLACEMENT_REGION_OFFSET: usize = 0x20;

/// `gnoS` 载荷里速度的**权威槽**（`u32` 小端，`round(bpm × 10000)`）。
pub const LOGIC_SONG_TEMPO_SLOT_AUTHORITATIVE: usize = 0x3a6;

/// `gnoS` 载荷里速度的**回退槽**。
pub const LOGIC_SONG_TEMPO_SLOT_FALLBACK: usize = 0x92;

/// region（`qeSM`）**载荷**里名字字段的偏移：长度 `u16` **小端** @ **+0x10**，
pub const LOGIC_REGION_NAME_PAYLOAD_OFFSET: usize = 0x10;

/// region（`qeSM`）名字字段**之后**那段固定结构（本模块称 `rest`）起点相对**载荷 0** 的对齐：
pub const LOGIC_REGION_REST_ALIGNMENT: usize = 2;

/// `rest`（见 [`LOGIC_REGION_REST_ALIGNMENT`]）内的两个字段偏移。
pub const LOGIC_REGION_LENGTH_FROM_REST: usize = 0x3C;

/// `rest` 内**链接 id** 的偏移（`rest + 0xcc`，`u32` 小端）。
pub const LOGIC_REGION_LINK_ID_FROM_REST: usize = 0xCC;

/// `rest` 起点的实测换算：`0x12 + 名字字节数`，按 [`LOGIC_REGION_REST_ALIGNMENT`] 向上取整。
#[must_use]
pub fn region_rest_start(name_len: usize) -> usize {
    let at = LOGIC_REGION_NAME_PAYLOAD_OFFSET + 2 + name_len;
    at + (LOGIC_REGION_REST_ALIGNMENT - at % LOGIC_REGION_REST_ALIGNMENT)
        % LOGIC_REGION_REST_ALIGNMENT
}

/// `未映射:` —— 该构造在产物里没有任何表示。
pub const LOSS_UNMAPPED_PREFIX: &str = "未映射:";

/// `非等价:` —— 该构造有表示，但等价性未经证实。
pub const LOSS_NOT_EQUIVALENT_PREFIX: &str = "非等价:";

/// 每一次导出都会登记的那条"打开结论的适用范围"警告。
pub const LOGIC_OPEN_SCOPE_CAVEAT: &str = concat!(
    "非等价: 打开结论的适用范围 —— 本机 Logic Pro 12.2 实测能打开**供体拼接**（donor-spliced）产物",
    "（负责人，2026-10-06）：借用 MIT 供体 `F0_baseline` 的 527 条记录、按供体顺序、只改 4 条",
    "（全局拍号、全局速度、被摆放 region 的名字字段、该 region 的音符载荷）。这**不覆盖**自研",
    "（synthesised）写入器的产物 —— 它被拒绝过两次（账本第 403、405 轮），也不覆盖其它 Logic 版本或其它机器。",
    "ProjectData 的字节布局仍是按**实测**重建的（根魔数 `23 47 C0 AB` 在 0、根头 0x18 字节、",
    "声明载荷长度 u32 小端在 0x10、第一个 chunk 名在 0x18、36 字节记录头、16 字节事件行；",
    "chunk 名小端存放，`Song` 落盘为 `gnoS`）。"
);

/// **负责人供体路线**专用的"打开结论的适用范围"。
pub const LOGIC_OPEN_SCOPE_CAVEAT_OWNER_DONOR: &str = concat!(
    "非等价: 打开结论的适用范围 —— **负责人**用**本机 Logic Pro 12.2** 打开过本路线的**两份**产物",
    "（负责人自己用 Logic Pro 12.2 存的两轨工程 507 条记录作骨架，2026-10-06）：",
    "① **修复前**的 `/tmp/yeban-logic-open7/Yeban.logicx`，逐字回报「**两条轨道，第一条有音符，第二条没有**」",
    "—— **骨架能打开、两条轨道画得出来**，但第二条轨道的音符当时没有出现；",
    "② **修复后**的 `/tmp/yeban-logic-open8/Yeban.logicx`（缺陷定位到 region `qeSM` 名字是变长字段：名字之后",
    "`rest` 的偏移随名字长度平移，`rest+0x3c` 是 region 长度、`rest+0xcc` 是摆放引用的链接 id，记录已重建），",
    "逐字回报音符内容「**低音轨是 C2 G2 C2 D2  高音轨 C5 D5 E5 F5 G5 A5**」—— 与源工程**逐音相同**",
    "（第 1 条轨道 `Lead Arp` = 72/74/76/77/79/81 = C5 D5 E5 F5 G5 A5，第 2 条 `Bass` = 36/43/36/38 = C2 G2 C2 D2）",
    "⇒ **产物能打开、Logic 显示两条轨道、两条轨道都带音符、音符内容正确**。",
    "**范围没有放宽**：只覆盖这两份产物、本机 Logic Pro 12.2、两条轨道；不覆盖其它 Logic 版本或其它机器，",
    "也不声称任意轨数（容量仍是 2 条 MIDI 轨，第 3 条仍 `未映射:`）。负责人报的是**显示侧**",
    "（音符出现且正确）：供体音符序列 `b0`/`b1` 头行编码的每 region MIDI 通道没有复现（本写入器恒写 0x90）",
    "⇒ **播放通道/音色路由仍未验证**，见 `NOTE_EVENT_SHAPE_CAVEAT`。",
    "单 MIDI 轨（MIT 供体）那条另有 [`LOGIC_OPEN_SCOPE_CAVEAT`] 的实测。",
    "ProjectData 的字节布局仍是按**实测**重建的（根魔数 `23 47 C0 AB` 在 0、根头 0x18 字节、",
    "声明载荷长度 u32 小端在 0x10、第一个 chunk 名在 0x18、36 字节记录头、16 字节事件行；",
    "chunk 名小端存放，`Song` 落盘为 `gnoS`）。"
);

/// **3 轨产物**的打开结论适用范围（`HD-52` / #194 / #200）。
pub const LOGIC_OPEN_SCOPE_CAVEAT_OWNER_DONOR_3T: &str = concat!(
    "非等价: 打开结论的适用范围 —— 本产物走的是**负责人 3 轨供体**（`track3.logicx`，",
    "Logic Pro 12.2 `(6644)`，2026-10-18 存出，515 条记录 / 282,527 字节 / sha256 ",
    "`192d440e…`）：",
    "① 供体是 Logic **自己**存的，且它自己的 `export.mid`（6,788 字节 / 4 个 `MTrk` / 480 PPQ）",
    "带三条命名轨 `control track` / `up:` / `down:`（note-on 0 / 517 / 388）—— 本模块用它做语义对账；",
    "② 第 3 个槽的 `qeSM`（对象号 `0x001c_0000`，名字逐字 `control track`，载荷 311 字节）与它的",
    "配对 `qSvE`（176 字节）与 `up:` / `down:` **同形**（`kind=5` / `subtype=23`、`kind=1` / 同 subtype、",
    "变长名字 + `rest`），因此音符写入器按同一套规则重建它；",
    "③ **已由负责人在真机 Logic Pro 12.2 上验证（2026-10-18）：三条轨正常播放** —— ",
    "负责人逐字回报「**logic 3轨道播放正常**」，即本模块的 3 轨产物**能被打开、三条轨道都画得出来、",
    "三条都正常播放**（含第 3 条 `control track` 槽）；",
    "③a **同一批人类验收还验了音色（2026-10-18，负责人真机 Logic Pro 12.2）**：三条轨**各有自己的",
    "音色** —— 第 1 轨 `Studio Grand`、第 2 轨 `Studio Grand`、**第 3 轨 `Epic Cloud Formation`** ⇒ ",
    "第 3 轨**不是**静音、也**不是**与第 1/2 轨相同的音色 ⇒ **第 3 个槽能承载并发出它自己的乐器**成立；",
    "③b ⚠ **由此产生的语义限制（本产物最重要的一条）**：上面那三个音色来自**供体**的三条通道条",
    "（`AuCU` / `InSt` / `Envi` 由供体**原样携带**，见本损失表的 chunk 家族条目），",
    "⛔ **不是用户工程的设备链** ⇒ `--export-logic` 的实际语义 = **供体克隆 ＋ 把我们的音符倒进它的",
    "三个槽**：音色永远是**供体**那三个，**用户工程里挂的 EQ / 混响 / 采样器一个都不会出现在 ",
    "`.logicx` 里**（我们自己的设备链另有 `未映射:` 条目逐条点名）；",
    "③c **仍未验证**：第 3 个槽的 region **长度字段**仍是供体的 `3,840` tick（`rest+0x3c`；960 PPQ 下 1 小节），",
    "本模块**不改**它（`rest` 逐字节是供体的）⇒ **超过 1 小节的音符可能被 region 边界裁掉（未测）**；",
    "③d **仍未验证**：**其它 Logic 版本 / 其它机器**（本项只覆盖**本机 Logic Pro 12.2**）；",
    "③e **仍未验证（结构差异、语义未反推）**：供体音符序列 `b0`/`b1` 头行那 **16 字节的结构**",
    "我们仍未复现（本写入器恒写 `0x90`）—— ⭐ 既然三条轨的音色都能正常出来 ⇒ 它**不是**音色路由的",
    "必要条件，本条因此从「阻塞音色」**降级**为**结构差异、语义未反推**（见 `NOTE_EVENT_SHAPE_CAVEAT`）。",
    "Scope **没有**放宽：只覆盖本机 Logic Pro 12.2 与这份供体的字节；不覆盖其它 Logic 版本/机器，",
    "第 4 条起改用同形克隆槽（见 `LOGIC_DYNAMIC_SLOT_CAVEAT`），但克隆槽的 Logic 打开行为未实测。"
);

/// 每一次导出都会登记的那条"轨道对象未写入"警告。
pub const TRACK_OBJECTS_UNMAPPED: &str = concat!(
    "未映射: Logic 的 `Trak` 轨道家族（**落盘**四个字节 `6b 61 72 54`，即 `karT`）未写入 —— ",
    "本切片只写 `gnoS`(工程/速度)、`qSvE`(拍号与速度事件)、`qeSM`(region) 与 region 的音符序列。",
    "**语义本轮已由 MIT 参考实现 `jonkubis/logicproformatwriter`（`PROJECTDATA_FORMAT.md` §8.1/§10.6）",
    "给出，并在本机五份真实文件（F0 夹具 + Swing!/ocean eyes/quiet/01 Hip Hop）上复现**：",
    "这一族按记录头 `+0x08` 的对象号分三个子群 —— `0x00040000` 是**编排轨行**（非 0 载荷条数 − 1 ",
    "恰等于 `NumberOfTracks`：2−1=1、77−1=76、43−1=42、11−1=10、35−1=34，五份全中；多出的那条是 ",
    "master 行，载荷 +0x00 = 3、载荷 +0x08 指向通道槽 0x50），`0x00080000` 是**每个预分配混音槽一条 ",
    "Track 对象**（载荷 +0x08 = 槽号、记录头 +0x12 = 名次，流顺序即轨道表顺序），其余对象号下还有少量 ",
    "空载荷记录。上一轮「条数 799/753/118/179 与轨道数 76/42/10/34 不相等」的谜底就是这三个子群。",
    "记录头在这一族里实测恒定：kind 随版本 5/4/6、**subtype 恒 23**、+0x16 = 2、+0x18 = 0。",
    "**仍然不写的理由换成了参考实现的实测结论**：轨道不能凭空合成 —— 新建通道会触发混音器 / ",
    "Environment 扩张并重排整个 `OCuA` 通道块，参考实现自己也只能克隆 **Logic 存过的** donor 模板的 ",
    "通道簇（`ivnE` + `OCuA` + `gnoS` 注册表 + `MneG`）。本仓库的**自研**路线不引入任何这类 donor",
    "（Apple 演示工程有版权）⇒ 凭空写轨道表这条路**没有任何可用来源验证过**；",
    "⚠ **本条描述的是自研产物**：donor 路线（`build_bundle_from_donor`，也是 `--export-logic` 现在走的那条）",
    "把供体的 22 条 `karT`（含 2 条编排轨行 = 1 条轨道 + 1 条 master）与两条摆放事件**原样带进来**，",
    "它的登记是 `LogicBuilder::write_donor_losses` 的另一套逐族条目"
);

/// region **摆放链**未写入（`未映射:`）—— 这是本轮从参考实现读到的、关于"region 属于哪条轨道"
pub const REGION_PLACEMENT_UNMAPPED: &str = concat!(
    "未映射: region 的**摆放链**没有写入 —— region 自己不指向轨道，关系在**轨道的** `qSvE` 里：",
    "一条摆放事件（类型记号 `20`(MIDI)/`24`(音频)、位置 @+0x04 = 34560 + tick、",
    "链接 id @+0x10（与 region `qeSM` 的 +0x108 相同）、**1 起的轨道号 @+0x14**、region 链接 @+0x2c），",
    "位置另存一份在 region `qeSM` 的 +0x11c、长度在 +0x78（以上来自 MIT 参考实现 ",
    "`jonkubis/logicproformatwriter` 的 `PROJECTDATA_FORMAT.md` §8.1/§8.5，并与本机实测一致）。",
    "本切片不写摆放事件，也不写 `qeSM` 的 +0x78/+0x11c，因此 region 在产物里**无法落到任何轨道上**，",
    "位置只由音符的绝对 tick 隐含 —— 写一条落在空处的摆放事件比不写更坏"
);

/// region 自身起点字段的诚实说明（groove 记录的限制一并承接）。
pub const REGION_TIMING_CAVEAT: &str = concat!(
    "非等价: region 的自身起点字段一律写 0（实测真实工程里名字后的 u32 也是 0），",
    "因此 region 的摆放位置不由该字段表达；音符携带的是绝对 tick",
    "（placement.start_tick + note.start_tick + 38400）。",
    "参考实现（MIT，§8.5）给出位置真正存放的两处 —— 摆放事件的 +0x04 与 region `qeSM` 的 +0x11c —— ",
    "两处本切片都没写（见 `REGION_PLACEMENT_UNMAPPED`）。",
    "groove 记录的读取限制同样适用：ProjectData 里的一部分时限无法可靠读取，",
    "其读取器把每个 part 放在 beat 0 —— 本写入器不掩盖这一点"
);

/// **通道槽激活**：`capacity` 条以内**已经实施**（由所选供体自带），超出时**只有一半**有证据。
pub const LOGIC_ACTIVATION_UNMAPPED: &str = concat!(
    "未映射: 超出所选供体容量的 MIDI 轨没有可画的槽 —— 负责人供体对（1 轨 ↔ 2 轨）给出的激活配方",
    "只覆盖「通道混音那一半」（AuCO 载荷 201 → 253 即 +52 字节、+8 条 AuCU、+1 条 Envi），",
    "而「编排轨行那一半」在本仓库的测量里没有：实测 Logic 加一行 Trak（对象号 0x0004_0000）时把整张表重写",
    "（原有行载荷 u16@+0x02 21 → 20、名次 0 → 1、master 1 → 2、新行 u32@+0x28 = 0x0c100000 而旧行 0x4c100020、",
    "每行带 16 字节 time-UUID），GenM 的轨道状态 JSON 也从 160 字节长到 503（+343）——",
    "这些字段的用途未证实，因此本模块不发明第 3 条轨道的编排行 / region 三元组 / 状态 JSON"
);

/// 第 4 条起轨道用“同形克隆”槽（region 三元组 + 编排轨行 + 每槽 Track 对象 + 通道对象）的登记。
pub const LOGIC_DYNAMIC_SLOT_CAVEAT: &str = concat!(
    "非等价: 第 4 条起的 MIDI 轨使用**同形克隆槽**：复制 3 轨供体 `control track` 的 region 三元组",
    "（`qeSM` + `qSvE`）、每槽 `Trak` 对象（对象号 `0x0008_0000`）、编排轨行（对象号 `0x0004_0000`）与",
    "通道对象（`Envi`），并把摆放事件追加到编排 `qSvE`（对象号 `0x0004_0000`）。槽号按",
    "`max(region cluster) + 0x40000`、链接 id 按 `max(link) + 4` 递增，因此不会覆盖前三条轨。",
    "克隆出来的 time-UUID、`AuCU` 通道条状态、`GenM` 轨道状态与 Logic 的实际打开行为**没有 4 轨供体可实测**",
    " ⇒ 本条目逐次登记哪几条轨道走了克隆槽；若 Logic 不显示，按本条目回查，不得当作已验证"
);

/// region（`qeSM`）载荷里**除名字字段以外**的实测差异（`非等价:`）。
pub const REGION_PAYLOAD_CAVEAT: &str = concat!(
    "非等价: region（`qeSM`）载荷除名字字段以外的内容没有重建 —— 名字字段已按实测写入",
    "（长度 u16 小端字节数 @载荷 +0x10、UTF-8 名字 @+0x12、其后 4 字节 0；两例演示 790/790 条一致，",
    "记录内偏移 0x34 = 0x24 + 0x10，因此账本第 402 轮记的 +0x34 差异是参照系混淆而非字节差异）；",
    "但真实载荷长 296..324 字节，+0x00 起是 `2e 03` 与一段随记录变化的字节（语义未反推），",
    "`ocean eyes`（10.5.1）的部分记录在名字后还有一份空格前缀的字符串副本；`Swing!`（10.8.1）的 545 条里未发现同类副本；",
    "本写入器的 region 载荷只有名字字段（0x16 + 名字字节数）。载荷其余字节的语义未证实，本切片不猜"
);

/// 供体路线的**音符序列形状**与供体的实测差异（`非等价:`）—— 已测量、但"是否影响 Logic"未证实。
pub const NOTE_EVENT_SHAPE_CAVEAT: &str = concat!(
    "非等价: region 的音符序列形状与供体不同（已测量，显示已实测、通道语义未证实）—— 供体的载荷是",
    "`[K × 16 字节 b0/b1 事件][N × 32 字节音符事件][16 字节 f1…3f 尾]`，b0/b1 行首字节编码该 region 的",
    "MIDI 通道、+0x04 是位置（供体 region1 两行：38400 与 150720），音符头行首字节同为 0x90/0x91、",
    "续行首字节 0x80（实测 region1 16,592 = 16×2 + 32×517 + 16、region2 12,448 = 16×1 + 32×388 + 16，",
    "与两份 .mid 的 517/388 note-on 对上）；本写入器按 MIT 参考实现 §8.5 写 `32·N + 16`（无 b0/b1 行、",
    "续行首字节 0x40、音符首字节恒 0x90）。两处**逐字节**差异（判据",
    "`note_event_constant_bytes_match_the_measured_donors_and_the_registered_write_form` 钉住）：",
    "① `+0x10`（续行首字节）本写入器恒 0x40，供体 **1,422** 个事件读数（517/517/388）里恒 **0x80**；",
    "② 末条音符的 `+0x0f` 本写入器带 0x80 位（写 **0x81**），供体三条载荷的**末条**事件都是 **0x01**。",
    "该形态**已被实测显示**（open7 第一条轨道与 open8 的**两条**",
    "轨道的音符都由负责人用本机 Logic Pro 12.2 读出且与源工程逐音相同），",
    "但 b0/b1 行携带的每 region MIDI 通道（供体第二条是 0x91）没有复现 ⇒ 播放通道/音色路由未验证；",
    "b0/b1 行其余字节的语义未反推，因此不写、不猜"
);

/// 本机两个 Apple 演示工程**实测**到的 chunk 家族（**解码后**的可读名，只记名字，不记内容）。
pub const MEASURED_REAL_CHUNK_FAMILIES: [&str; 27] = [
    "AFld", "AuCO", "AuCU", "AuCn", "AuEv", "AuFl", "AuRg", "Clip", "CorM", "Envi", "EvSq", "GAdd",
    "GenM", "Grid", "Hypr", "InSt", "Layr", "MSeq", "ScSt", "SngO", "Song", "Styl", "Trak", "Trns",
    "TxSq", "TxSt", "Vide",
];

/// 本写入器**真正写进** `ProjectData` 的 chunk 家族（解码后可读名）。
pub const WRITTEN_CHUNK_FAMILIES: [&str; 3] = ["EvSq", "MSeq", "Song"];

/// "用途在本仓库内未证实"的家族共用的理由尾巴（22/24 条）。
const MISSING_FAMILY_TAIL_UNKNOWN: &str = concat!(
    "它的**用途在本仓库内未证实**——只实测到它在本机两个 Apple 演示工程里存在，",
    "未读到其字段语义，因此这里只说“没有写入”，不猜测它是什么"
);

/// 真实工程有、本写入器**不写**的 chunk 家族 = [`MEASURED_REAL_CHUNK_FAMILIES`] 减
pub const MISSING_CHUNK_FAMILIES: [(&str, &str); 24] = [
    ("AFld", MISSING_FAMILY_TAIL_UNKNOWN),
    ("AuCO", MISSING_FAMILY_TAIL_UNKNOWN),
    ("AuCU", MISSING_FAMILY_TAIL_UNKNOWN),
    ("AuCn", MISSING_FAMILY_TAIL_UNKNOWN),
    ("AuEv", MISSING_FAMILY_TAIL_UNKNOWN),
    ("AuFl", MISSING_FAMILY_TAIL_UNKNOWN),
    (
        "AuRg",
        "音频 region 一族——groove 的 `docs/OPEN_WORK.md` 把落盘字节 `gRuA` 记为音频素材；\
         本仓库未进一步证实它的字段，本切片也不写 `Media/`",
    ),
    ("Clip", MISSING_FAMILY_TAIL_UNKNOWN),
    ("CorM", MISSING_FAMILY_TAIL_UNKNOWN),
    ("Envi", MISSING_FAMILY_TAIL_UNKNOWN),
    ("GAdd", MISSING_FAMILY_TAIL_UNKNOWN),
    ("GenM", MISSING_FAMILY_TAIL_UNKNOWN),
    ("Grid", MISSING_FAMILY_TAIL_UNKNOWN),
    ("Hypr", MISSING_FAMILY_TAIL_UNKNOWN),
    ("InSt", MISSING_FAMILY_TAIL_UNKNOWN),
    ("Layr", MISSING_FAMILY_TAIL_UNKNOWN),
    ("ScSt", MISSING_FAMILY_TAIL_UNKNOWN),
    ("SngO", MISSING_FAMILY_TAIL_UNKNOWN),
    ("Styl", MISSING_FAMILY_TAIL_UNKNOWN),
    (
        "Trak",
        "Logic 的轨道家族（**落盘**四个字节 `karT`）——**语义已由 MIT 参考实现 \
         `jonkubis/logicproformatwriter`（`PROJECTDATA_FORMAT.md` §8.1/§10.6）给出并在本机五份真实文件上复现**：\
         记录头 +0x08 的对象号把它分成三个子群 —— `0x00040000` 编排轨行（非 0 载荷条数 − 1 恰等于 \
         `NumberOfTracks`，多出的那条是 master）、`0x00080000` 每个预分配混音槽一条 Track 对象、\
         其余对象号下少量空载荷记录；上一轮「条数 799/753/118/179 与轨道数 76/42/10/34 不相等」的谜底即此。\
         仍然**不写**的理由是参考实现的结论：轨道不能凭空合成（新建通道会触发混音器 / Environment 扩张），\
         它自己也只能克隆 **Logic 存过的** donor 模板的通道簇（详见 `TRACK_OBJECTS_UNMAPPED`）",
    ),
    ("Trns", MISSING_FAMILY_TAIL_UNKNOWN),
    ("TxSq", MISSING_FAMILY_TAIL_UNKNOWN),
    ("TxSt", MISSING_FAMILY_TAIL_UNKNOWN),
    ("Vide", MISSING_FAMILY_TAIL_UNKNOWN),
];

/// 与真实工程**逐字节**对账后**仍然存在**的一处实测偏差（不是省略，是写了不同的值）。
pub const CONTAINER_HEADER_CAVEAT: &str = concat!(
    "非等价: 容器头仍有未重建的字段——根头版本码与 0x06..0x0f、每条记录的 kind@+4 与 ",
    "+0x16 / +0x18 / +0x1a、`gnoS` 的 subtype（0xFFFF）与拍号/速度 `qSvE` 的 subtype（1 / 3）、",
    "`gnoS` 载荷开头的 `#G` 子帧前缀，以及拍号/速度/音符 `qSvE` 载荷结尾的 16 字节尾与速度事件的 ",
    "32 字节正文（本轮按实测与 MIT 参考实现 `jonkubis/logicproformatwriter` 写入，见 ",
    "`LOGIC_EVENT_SEQUENCE_TAIL` / `LOGIC_TEMPO_PAYLOAD_LEN`），都已按本机实测的 Logic 12.0.1",
    "（格式版本码 0x09D0）取值写入；但记录头 +0x08..+0x14 的对象号**分配规则**没有反推出来",
    "（含义已读到：u32 对象号 = 槽字节 << 16，qeSM 与其配对 qSvE 共享对象号与 subtype；",
    "本切片写的是 0/1/2… 递增序号，不是实测形态），0xFFFF / 0xFFFF0000 哨兵实测随格式版本变化，",
    "region 的 `qeSM` 与音符 `qSvE` 的 subtype（与配对序列共享的序列号，实测 1/3/5/14/17/22/23/25，",
    "无编号规则可推）保持 0，`gnoS` 载荷里嵌套 `#G` 子帧除实测前缀外的内容（真实工程约 10 KB ",
    "全局设置）也没有重建。这是**写了不同的值**而不是省略：",
    "本切片不猜这些字段的语义，是否被接受**未经证实**"
);

/// 把落盘的四个 tag 字节反序解码成可读名：`gnoS` ⇒ `Song`。
#[must_use]
pub fn decode_chunk_tag(tag: &[u8; 4]) -> String {
    let mut bytes = *tag;
    bytes.reverse();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// 可读名对应的**落盘**四个字节（`Song` ⇒ `gnoS`），只用于损失表里点名。
fn stored_chunk_tag(name: &str) -> String {
    name.chars().rev().collect()
}

/// `MetaData.plist` 里承载整张损失表的**夜半扩展键**（字符串数组）。
pub const META_DATA_LOSS_KEY: &str = "YebanMappingLosses";

/// 一条"无法等价映射"的记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogicLoss {
    /// 被降级的夜半实体的稳定文本寻址。
    pub entity: String,
    /// 人话解释。**前缀**是机器可读的两分法（见模块头）。
    pub reason: String,
}

/// `ProjectData` 的产物 + 损失表 + 映射计数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogicProjectData {
    /// `Alternatives/<NNN>/ProjectData` 的完整字节。
    pub bytes: Vec<u8>,
    /// 映射损失表（对任何含未映射构造的工程都非空，且从不静默为空）。
    pub losses: Vec<LogicLoss>,
    /// 写进 `ProjectData` 的 region 条数（= 成功映射的 MIDI 摆放数）。
    pub mapped_regions: usize,
    /// 写进 `ProjectData` 的音符事件数。
    pub mapped_notes: usize,
}

/// 一个 `.logicx` bundle：**相对路径 → 字节**。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogicBundle {
    /// 包内相对路径 → 文件字节（`BTreeMap` ⇒ 迭代顺序确定）。
    pub files: BTreeMap<String, Vec<u8>>,
    /// 映射损失表（与 [`LogicProjectData::losses`] 同一份，且同时写进 `MetaData.plist`）。
    pub losses: Vec<LogicLoss>,
    /// 同 [`LogicProjectData::mapped_regions`]。
    pub mapped_regions: usize,
    /// 同 [`LogicProjectData::mapped_notes`]。
    pub mapped_notes: usize,
    /// 规范化后的 alternative 目录名（三位十进制，如 `"004"`）。
    pub alternative: String,
}

/// 流式遍历 `qSvE` 音符序列体中的全部音符，零堆分配回调 `(start, duration, pitch, velocity)`。
pub(crate) fn for_each_note_line(body: &[u8], mut f: impl FnMut(u64, u64, u8, u8)) {
    let mut at = 0usize;
    while at + LOGIC_EVENT_LINE_SIZE <= body.len() {
        let line = &body[at..at + LOGIC_EVENT_LINE_SIZE];
        if is_continuation(line) {
            break;
        }
        let mut next = at + LOGIC_EVENT_LINE_SIZE;
        while next + LOGIC_EVENT_LINE_SIZE <= body.len()
            && is_continuation(&body[next..next + LOGIC_EVENT_LINE_SIZE])
        {
            next += LOGIC_EVENT_LINE_SIZE;
        }
        if line[0] & LOGIC_NOTE_STATUS_MASK == LOGIC_NOTE_STATUS {
            let raw = u64::from(u32::from_le_bytes([line[4], line[5], line[6], line[7]]));
            let start = raw.saturating_sub(LOGIC_NOTE_ORIGIN_TICKS);
            let duration = if next > at + LOGIC_EVENT_LINE_SIZE {
                let continuation = &body[at + LOGIC_EVENT_LINE_SIZE..next];
                u64::from(u32::from_le_bytes([
                    continuation[0x0c],
                    continuation[0x0d],
                    continuation[0x0e],
                    continuation[0x0f],
                ]))
            } else {
                0
            };
            f(start, duration, line[0x0c], line[0x0b]);
        }
        at = next;
    }
}

/// 取出 `qSvE` 音符序列体（供调用方/判据复用，不重新发明事件行模型）。
#[must_use]
pub fn decode_note_lines(body: &[u8]) -> Vec<(u64, u64, u8, u8)> {
    let mut notes = Vec::new();
    for_each_note_line(body, |start, duration, pitch, velocity| {
        if notes.is_empty() {
            notes.reserve(body.len() / (LOGIC_EVENT_LINE_SIZE * 2));
        }
        notes.push((start, duration, pitch, velocity));
    });
    notes
}

/// 一个事件行是否"续上一事件"（第 7 字节最高位）。
#[must_use]
pub fn is_continuation(line: &[u8]) -> bool {
    line.get(7)
        .is_some_and(|byte| byte & LOGIC_CONTINUATION_FLAG != 0)
}

/// 把工程映射成 `ProjectData` 字节 + 损失表（纯函数、无 I/O、确定性）。
#[must_use]
pub fn project_data(project: &YebanProjectV1) -> LogicProjectData {
    let mut builder = LogicBuilder::new();
    builder.records.push(song_record(project.bpm));
    builder.records.push(meter_record(project, None));
    builder.records.push(tempo_record(project, None));

    builder.write_project_losses(project);

    for track in project.tracks.values() {
        builder.write_track(project, track);
    }

    let referenced: BTreeSet<EntityId> = project
        .tracks
        .values()
        .flat_map(|track| track.clips.values().map(|placement| placement.clip_id))
        .collect();
    for entry in project.clip_pool.values() {
        if !referenced.contains(&entry.id) {
            builder.loss(
                format!("clip:{}#{}", entry.name, entry.id.to_canonical_string()),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 片段池条目没有被任何时间轴摆放引用\
                     （池里 {}/{} 条被引用）⇒ 不导出",
                    referenced.len(),
                    project.clip_pool.len()
                ),
            );
        }
    }

    let bytes = root_document(&builder.records);
    LogicProjectData {
        bytes,
        losses: builder.losses,
        mapped_regions: builder.mapped_regions,
        mapped_notes: builder.mapped_notes,
    }
}

/// `Alternatives/<NNN>/MetaData.plist`：标准二进制 plist（`bplist00`）。
#[must_use]
pub fn meta_data_plist(project: &YebanProjectV1, losses: &[LogicLoss]) -> Vec<u8> {
    meta_data_plist_with_track_count(project, losses, project.tracks.len())
}

/// 同 [`meta_data_plist`]，但 `NumberOfTracks` 由调用方给定。
#[must_use]
pub fn meta_data_plist_with_track_count(
    project: &YebanProjectV1,
    losses: &[LogicLoss],
    track_count: usize,
) -> Vec<u8> {
    use PlistValue::{Array, Bool, Integer, Real, Text};

    let empty = || Array(Vec::new());
    let empty_keys = [
        "PlaybackFiles",
        "UnusedAudioFiles",
        "AudioFiles",
        "AlchemyFiles",
        "QuicksamplerFiles",
        "UltrabeatFiles",
        "SamplerInstrumentsFiles",
        "ImpulsResponsesFiles",
        "VideoFiles",
    ];

    let mut entries: Vec<(String, PlistValue)> = vec![
        ("BeatsPerMinute".to_owned(), Real(project.bpm)),
        (
            "SongSignatureNumerator".to_owned(),
            Integer(i64::from(project.time_signature.numerator)),
        ),
        (
            "SongSignatureDenominator".to_owned(),
            Integer(i64::from(project.time_signature.denominator)),
        ),
        ("NumberOfTracks".to_owned(), Integer(track_count as i64)),
        (
            "SampleRate".to_owned(),
            Integer(i64::from(project.audio_config.sample_rate.hz())),
        ),
        ("FrameRateIndex".to_owned(), Integer(1)),
        ("SurroundFormatIndex".to_owned(), Integer(5)),
        ("Version".to_owned(), Integer(3)),
        ("isTimeCodeBased".to_owned(), Bool(false)),
        ("HasARAPlugins".to_owned(), Bool(false)),
        ("HasGrid".to_owned(), Bool(false)),
    ];
    for key in empty_keys {
        entries.push((key.to_owned(), empty()));
    }
    entries.push((
        META_DATA_LOSS_KEY.to_owned(),
        Array(
            losses
                .iter()
                .map(|loss| Text(format!("{}: {}", loss.entity, loss.reason)))
                .collect(),
        ),
    ));

    encode_binary_plist(&PlistValue::Dict(entries))
}

/// `Resources/ProjectInformation.plist`：标准二进制 plist，`ActiveVariant` 是**整数**。
#[must_use]
pub fn project_information_plist(alternative_index: u32, variant_name: &str) -> Vec<u8> {
    use PlistValue::{Bool, Dict, Integer, Real, Text};

    let key = alternative_index.to_string();
    let names = || Dict(vec![(key.clone(), Text(variant_name.to_owned()))]);
    encode_binary_plist(&PlistValue::Dict(vec![
        (
            "ActiveVariant".to_owned(),
            Integer(i64::from(alternative_index)),
        ),
        ("BundleVersion".to_owned(), Real(2.0)),
        ("HasProjectFolder".to_owned(), Bool(false)),
        ("VariantNames".to_owned(), names()),
        ("VariantNamesV2".to_owned(), names()),
    ]))
}

/// `Alternatives/<NNN>/DisplayState.plist`：实测的五个键，值一律取空形态。
#[must_use]
pub fn display_state_plist() -> Vec<u8> {
    use PlistValue::{Array, Dict, Integer};

    encode_binary_plist(&PlistValue::Dict(vec![
        ("displayDataVersion".to_owned(), Integer(1)),
        ("docPreferences".to_owned(), Dict(Vec::new())),
        ("screenVisibleFrames".to_owned(), Array(Vec::new())),
        ("screensetCurrSlot".to_owned(), Integer(0)),
        ("screensetDictArray".to_owned(), Array(Vec::new())),
    ]))
}

/// 组装一个 `.logicx` bundle（纯函数，零文件系统 I/O）。
#[must_use]
pub fn build_bundle(
    project: &YebanProjectV1,
    alternative: &str,
    variant_name: &str,
) -> LogicBundle {
    let track_count = project.tracks.len();
    assemble_bundle(
        project,
        alternative,
        variant_name,
        project_data(project),
        track_count,
    )
}

/// [`build_bundle`] 与 [`build_bundle_from_donor`] 共用的装配体：四个文件 + 损失表。
fn assemble_bundle(
    project: &YebanProjectV1,
    alternative: &str,
    variant_name: &str,
    data: LogicProjectData,
    track_count: usize,
) -> LogicBundle {
    let mut losses = data.losses;
    let index = alternative_index(alternative);
    let alternative_name = match index {
        Some(value) => format!("{value:03}"),
        None => {
            losses.push(LogicLoss {
                entity: project_entity(project),
                reason: format!(
                    "{LOSS_UNMAPPED_PREFIX} alternative 编号 `{alternative}` 不是 0..=999 的十进制整数\
                     ⇒ 目录退回 `000`（时间轴上的另一种静默：不发明一个编号）"
                ),
            });
            "000".to_owned()
        }
    };
    let index = index.unwrap_or(0);

    let mut files = BTreeMap::new();
    files.insert(
        format!("Alternatives/{alternative_name}/ProjectData"),
        data.bytes,
    );
    files.insert(
        format!("Alternatives/{alternative_name}/MetaData.plist"),
        meta_data_plist_with_track_count(project, &losses, track_count),
    );
    files.insert(
        format!("Alternatives/{alternative_name}/DisplayState.plist"),
        display_state_plist(),
    );
    files.insert(
        "Resources/ProjectInformation.plist".to_owned(),
        project_information_plist(index, variant_name),
    );

    LogicBundle {
        files,
        losses,
        mapped_regions: data.mapped_regions,
        mapped_notes: data.mapped_notes,
        alternative: alternative_name,
    }
}

/* ------------------------------------------------------------------ *
 * 供体模板（donor）路线 —— 参考实现**经 Logic 验证**的轨道来源
 * ------------------------------------------------------------------ */

/// 供体 `ProjectData` 的字节：`jonkubis/logicproformatwriter` 的 Logic 夹具 `F0_baseline`
pub const LOGIC_DONOR_PROJECT_DATA: &[u8] =
    include_bytes!("../assets/logic-donor/Alternatives/000/ProjectData");

/// 供体 `ProjectData` 的字节数（实测，`stat -f%z` 口径）。
pub const LOGIC_DONOR_PROJECT_DATA_BYTES: usize = 127_689;

/// 供体 `ProjectData` 的 sha256（`shasum -a 256`，实测）。
pub const LOGIC_DONOR_SHA256: &str =
    "8a5ec7371e89f07fa53e873725c856bbe29eeef1dac14ff54df8b23962dde893";

/// 供体的根头格式版本码（实测 `0x09CF`）。
pub const LOGIC_DONOR_VERSION_CODE: u16 = 0x09CF;

/// 供体的记录条数（实测：按 36 字节记录头的载荷长度 `u32` 小端 @+0x1c 驱动走完
pub const LOGIC_DONOR_RECORD_COUNT: usize = 527;

/// **被 Logic Pro 12.2 实测打开过**的那份 `ProjectData` 的 sha256（`--project-sample filled`，
pub const LOGIC_OPENED_SINGLE_TRACK_SHA256: &str =
    "aa5db6c99f5766b1b04b242bda5faf52162ed9ae0eec0c2c7911c2f6ff02fe57";

/// 供体 `MetaData.plist` 的 `NumberOfTracks`（实测 `1`），也是供体携带的**编排轨行**条数
pub const LOGIC_DONOR_TRACK_COUNT: usize = 1;

/// 供体那个**被摆放的 MIDI region**（`qeSM`）的对象号（实测 `0x00e40000`）。
pub const LOGIC_DONOR_REGION_CLUSTER: u32 = 0x00E4_0000;

/// 供体被摆放 region 的 `qeSM` **载荷**长度（实测 305 字节）。
pub const LOGIC_DONOR_REGION_PAYLOAD_BYTES: usize = 305;

/// 供体 region 载荷里名字字段之后的**第一个非零字段**的载荷偏移（实测 `+0x57`）。
pub const LOGIC_DONOR_REGION_FIRST_OTHER_FIELD: usize = 0x57;

/// 供体 region 的 `rest` 起点（实测载荷 **`0x1a`** = 名字 `Untitled` 8 字节补齐到偶数）。
pub const LOGIC_DONOR_REGION_REST_START: usize = 0x1A;

/// 供体 `gnoS` 的载荷长度（实测 10,756 字节 = 参考实现说的 compact 形态 ≈10,792 字节一族）。
pub const LOGIC_DONOR_SONG_PAYLOAD_BYTES: usize = 10_756;

/// 供体 `gnoS` 载荷里**实测**内嵌的初始速度三连的偏移（值 `round(120 × 10000)` = 1,200,000）。
pub const LOGIC_DONOR_SONG_TEMPO_OFFSETS: [usize; 3] = [0x6F, 0x73, 0xC6];

/// 供体逐 chunk 家族的实测条数（合计 = [`LOGIC_DONOR_RECORD_COUNT`]）。
pub const LOGIC_DONOR_CHUNK_FAMILIES: [(&str, usize); 18] = [
    ("AuCO", 376),
    ("TxSt", 32),
    ("Styl", 32),
    ("Trak", 22),
    ("MSeq", 13),
    ("EvSq", 13),
    ("AuCn", 13),
    ("Envi", 12),
    ("Hypr", 3),
    ("SngO", 2),
    ("CorM", 2),
    ("Song", 1),
    ("InSt", 1),
    ("Layr", 1),
    ("ScSt", 1),
    ("Vide", 1),
    ("AuCU", 1),
    ("GenM", 1),
];

/// 供体路线**只改这 4 条**记录：两个全局 `qSvE`（拍号 / 速度）+ 被摆放 region 的 `qeSM` 名字
pub const LOGIC_DONOR_PATCHED_RECORDS: usize = 4;

/* ------------------------------------------------------------------ *
 * 通道槽激活（参考实现 §10.6.3）—— **实测的布局**
 *
 * 下面所有偏移都是**记录内偏移**（从 36 字节记录头的第 0 字节起算）。这不是随便挑的参照系：
 * 参考实现 `PROJECTDATA_FORMAT.md` 的 §10.6.2/§10.6.3 用的就是它（`gnoS @0x80`、
 * `ivnE @0x1eb`、`OCuA @0xbd`、`karT @0x2a`/`@0x12`），而 §5/§7 里写成 "payload +0x.."
 * 的少数几处（`qeSM` 名字 "payload +0x34"）按记录内偏移才能对上实测（0x34 − 0x24 = 载荷
 * `+0x10`，正是本模块 [`LOGIC_REGION_NAME_PAYLOAD_OFFSET`] 的实测值）。
 * ------------------------------------------------------------------ */

/// `ivnE`（`Envi`，环境对象 / 混音通道）记录**落盘**的四个字节（可读名 = 反序 = `ivnE`）。
pub const LOGIC_IVNE_TAG: [u8; 4] = *b"ivnE";

/// `OCuA`（`AuCO`，混音条）记录**落盘**的四个字节。
pub const LOGIC_OCUA_TAG: [u8; 4] = *b"OCuA";

/// `karT`（`Trak`，轨道对象）记录**落盘**的四个字节。
pub const LOGIC_KART_TAG: [u8; 4] = *b"karT";

/// 预分配混音槽的索引步长（实测）。
pub const LOGIC_SLOT_INDEX_STRIDE: u32 = 0x0004_0000;

/// `gnoS`（`Song`）记录内**当前最大** `ivnE` 对象号的偏移（实测 `0x80`）。
pub const LOGIC_SONG_MAX_CHANNEL_INDEX_OFFSET: usize = 0x80;

/// `gnoS`（`Song`）记录内"轨道计数 `<< 16`"字段的偏移（实测 `0xf4`）。
pub const LOGIC_SONG_TRACK_COUNT_OFFSET: usize = 0xf4;

/// `gnoS`（`Song`）记录内 `(T << 16) | 1` 字段的偏移（实测 `0xf8`）。
pub const LOGIC_SONG_TRACK_COUNT_TAIL_OFFSET: usize = 0xf8;

/// `gnoS`（`Song`）记录内会话 UUID **中段**（参考实现的 `CONST_A`）的偏移（实测 `0x1e14`）。
pub const LOGIC_SONG_SESSION_CONST_A_OFFSET: usize = 0x1e14;

/// `gnoS` 记录内注册表 Table 1（`ivnE` 注册表）的偏移（实测 `0x1e20`）。
pub const LOGIC_SONG_REGISTRY_TABLE_1_OFFSET: usize = 0x1e20;

/// `gnoS` 记录内注册表 Table 2 的偏移（参考实现 §10.6.3(a) 给出的 `0x4db0`）。
pub const LOGIC_SONG_REGISTRY_TABLE_2_OFFSET: usize = 0x4db0;

/// `gnoS` 记录内注册表 Table 3 的偏移（参考实现 §10.6.3(a) 给出的 `0x5240`）。
pub const LOGIC_SONG_REGISTRY_TABLE_3_OFFSET: usize = 0x5240;

/// `OCuA` 混音条记录内 16 字节**通道 UUID** 的偏移（实测 `0xbd`）。
pub const LOGIC_MIXER_STRIP_UUID_OFFSET: usize = 0xbd;

/// `OCuA` 混音条里预分配**序号**的偏移（参考实现 §10.6.3(c) 的 `@0x82`，实测同）。
pub const LOGIC_MIXER_STRIP_ORDINAL_OFFSET: usize = 0x82;

/// `karT` 编排轨行（对象号 `0x0004_0000`）里**它指向的通道索引**的偏移（实测 `0x2a`）。
pub const LOGIC_TRACK_ROW_CHANNEL_OFFSET: usize = 0x2a;

/// master 编排轨行指向的通道索引（实测 `0x0050_0000` = 供体的 `Stereo Out`）。
pub const LOGIC_MASTER_CHANNEL_INDEX: u32 = 0x0050_0000;

/// 供体 `gnoS @0x80` 的实测值：最大通道索引 = `Inst 1` 的 `0x0058_0000`（低 16 位为 0）。
pub const LOGIC_DONOR_MAX_CHANNEL_INDEX: u32 = 0x0058_0000;

/// 供体携带的**非 master 编排轨行**条数（实测 `1`）。
pub const LOGIC_DONOR_ARRANGE_ROWS: usize = 1;

/// 供体携带的 `ivnE` 通道记录条数（实测 `12`）。
pub const LOGIC_DONOR_CHANNEL_RECORDS: usize = 12;

/// 供体里**够长到能装下通道 UUID** 的 `OCuA` 混音条条数（实测 `363`）。
pub const LOGIC_DONOR_MIXER_STRIPS: usize = 363;

/// 供体里 [`LOGIC_MIXER_STRIP_UUID_OFFSET`] 处 **16 字节全 0** 的混音条条数（实测 **`0`**）。
pub const LOGIC_DONOR_ZERO_UUID_STRIPS: usize = 0;

/// 供体 `gnoS` 的会话 UUID 中段（`CONST_A`，实测 `5b1211f1`）。
pub const LOGIC_DONOR_SESSION_CONST_A: [u8; 4] = [0x5b, 0x12, 0x11, 0xf1];

/// 供体 `gnoS` 注册表 Table 1 起点处那段 24 字节行的**连续段长度**（实测 `7`）。
pub const LOGIC_DONOR_REGISTRY_TABLE_1_ROWS: usize = 7;

/// 供体**没有**的注册表：参考实现 §10.6.3(a) 点名的 Table 2 / Table 3 的偏移都越过了
pub const LOGIC_DONOR_MISSING_REGISTRY_TABLES: [(&str, usize); 2] = [
    ("Table 2", LOGIC_SONG_REGISTRY_TABLE_2_OFFSET),
    ("Table 3", LOGIC_SONG_REGISTRY_TABLE_3_OFFSET),
];

/* ------------------------------------------------------------------ *
 * 负责人供体对（Logic Pro 12.2，2026-10-06）—— **多轨导出的激活配方**
 *
 * 与 `../logic-donor/`（MIT 的 `F0_baseline`）不同：这两份**不是第三方材料**，而是本仓库
 * 负责人（人类责任人）用本机 **Logic Pro 12.2** 在同一天、同一台机器上存出来的**自己**的
 * 工程。出处见 `crates/yeban-render/assets/logic-donor-owner/PROVENANCE.md`。
 *
 * 这是一次**受控实验**：两份工程除**轨道数**外没有别的差别（同一个 Logic 版本、同一个
 * `Alternatives/000`、`MetaData.plist` 的 `NumberOfTracks` 分别是 1 与 2）。因此
 * `2 轨 − 1 轨` 的差就是"多一条轨道"这条**激活配方**的字节本身 —— 见
 * [`owner_donor_differential`]，它从这两份字节里重新量出配方而不是抄常量。
 * ------------------------------------------------------------------ */

/// 负责人的 **1 轨**供体 `ProjectData`（`stat -f%z` = {@link LOGIC_OWNER_DONOR_1T_BYTES}）。
pub const LOGIC_OWNER_DONOR_1T_PROJECT_DATA: &[u8] =
    include_bytes!("../assets/logic-donor-owner/furelise-1track/ProjectData");

/// 负责人的 **2 轨**供体 `ProjectData`（`stat -f%z` = {@link LOGIC_OWNER_DONOR_2T_BYTES}）。
pub const LOGIC_OWNER_DONOR_2T_PROJECT_DATA: &[u8] =
    include_bytes!("../assets/logic-donor-owner/furelise-2tracks/ProjectData");

/// 负责人**自己**从 1 轨那份工程导出的标准 MIDI 文件（交叉核对用，不进产物）。
pub const LOGIC_OWNER_DONOR_1T_EXPORT_MID: &[u8] =
    include_bytes!("../assets/logic-donor-owner/furelise-1track/export.mid");

/// 负责人**自己**从 2 轨那份工程导出的标准 MIDI 文件（交叉核对用，不进产物）。
pub const LOGIC_OWNER_DONOR_2T_EXPORT_MID: &[u8] =
    include_bytes!("../assets/logic-donor-owner/furelise-2tracks/export.mid");

/// 1 轨供体的字节数（实测 181,105）。
pub const LOGIC_OWNER_DONOR_1T_BYTES: usize = 181_105;

/// 2 轨供体的字节数（实测 227,309）。
pub const LOGIC_OWNER_DONOR_2T_BYTES: usize = 227_309;

/// 1 轨供体的记录条数（实测 494；行走恰好停在 EOF）。
pub const LOGIC_OWNER_DONOR_1T_RECORDS: usize = 494;

/// 2 轨供体的记录条数（实测 507；行走恰好停在 EOF）。
pub const LOGIC_OWNER_DONOR_2T_RECORDS: usize = 507;

/// 1 轨供体的 sha256（`shasum -a 256`，实测）。
pub const LOGIC_OWNER_DONOR_1T_SHA256: &str =
    "c18c913ec21ef9eb005638e2fa5008bd912f003ef932611d6f905b50abb52953";

/// 2 轨供体的 sha256（`shasum -a 256`，实测）。
pub const LOGIC_OWNER_DONOR_2T_SHA256: &str =
    "cfeabcfc11c5f001edfb48d5711cbccb57944aa23c22bd926483c704dde36db6";

/// 1 轨供体那份 **Logic 自己导出的** `.mid` 的 sha256（实测）。
pub const LOGIC_OWNER_DONOR_1T_MID_SHA256: &str =
    "da184d44b77c817ae8239b5862ea6a7842a2e240dccc08f2e16a3866e646ae42";

/// 2 轨供体那份 **Logic 自己导出的** `.mid` 的 sha256（实测）。
pub const LOGIC_OWNER_DONOR_2T_MID_SHA256: &str =
    "a80f39556afb851e7af5ee63858113d85484fe644bac63c02c1894f218b88984";

/* ------------------------------------------------------------------ *
 * 两份 `.mid` 的**逐字段**实测读数 —— 参考文件级对账的参照物（**不是** Logic 往返）
 * ------------------------------------------------------------------ */

/// 1 轨 `.mid` 的 SMF **格式**（`MThd` 的 format 字段，实测 **0** = 单块）。
pub const LOGIC_OWNER_DONOR_MID_1T_FORMAT: u8 = 0;

/// 2 轨 `.mid` 的 SMF **格式**（实测 **1** = 并行多条 `MTrk`，第 1 块是纯 meta 的指挥轨）。
pub const LOGIC_OWNER_DONOR_MID_2T_FORMAT: u8 = 1;

/// 两份 `.mid` 的 `MThd` division（实测**两份都是 480 PPQ**）。
pub const LOGIC_OWNER_DONOR_MID_DIVISION: u16 = 480;

/// 1 轨 `.mid` 的 `MTrk` 块数（实测 **1**，等于 `MThd` 声明的轨道数）。
pub const LOGIC_OWNER_DONOR_MID_1T_CHUNKS: usize = 1;

/// 2 轨 `.mid` 的 `MTrk` 块数（实测 **3** = 1 条纯 meta 的指挥轨 + `up:` + `down:`）。
pub const LOGIC_OWNER_DONOR_MID_2T_CHUNKS: usize = 3;

/// 1 轨 `.mid` 里**力度 > 0 的 note-on** 条数（实测 **517**；每个都被同音高 note-off 关闭）。
pub const LOGIC_OWNER_DONOR_MID_1T_NOTE_ONS: usize = 517;

/// 2 轨 `.mid` 里**有音符的两条 `MTrk`** 各自的 note-on 条数（实测 `up:` **517** + `down:` **388**）。
pub const LOGIC_OWNER_DONOR_MID_2T_TRACK_NOTE_ONS: [usize; 2] = [517, 388];

/// 负责人 `.mid` 与**他自己的** `.logicx`（同目录 `ProjectData`）之间**不**严格成 2 倍的音符条数。
pub const LOGIC_OWNER_DONOR_PAIR_START_TICK_OFF_BY_ONE: usize = 1;

/// 见 [`LOGIC_OWNER_DONOR_PAIR_START_TICK_OFF_BY_ONE`]（实测时值差 1 的也是 **1** 条）。
pub const LOGIC_OWNER_DONOR_PAIR_DURATION_OFF_BY_ONE: usize = 1;

/// 两份负责人供体的根头格式版本码（实测**两份都是** `0x09D0`）。
pub const LOGIC_OWNER_DONOR_VERSION_CODE: u16 = 0x09D0;

/// 负责人存这两份工程时用的 Logic 版本（`Resources/ProjectInformation.plist` 的
pub const LOGIC_OWNER_DONOR_SAVED_FROM: &str = "Logic Pro 12.2 (6644)";

/// 负责人存这两份工程的日期（负责人给出）。
pub const LOGIC_OWNER_DONOR_SAVED_ON: &str = "2026-10-06";

/// 负责人供体自带的**可映射轨道槽**数（实测：2 轨那份有 `MetaData.plist NumberOfTracks` = **2**
pub const LOGIC_OWNER_DONOR_TRACK_CAPACITY: usize = 2;

/// 负责人供体里**属于用户轨道的 region 三元组**（`qeSM` + `karT` + 配对 `qSvE`）。
pub const LOGIC_OWNER_DONOR_TRACK_REGIONS: [(u32, usize, usize, usize); 2] = [
    (0x0020_0000, 301, 0x16, 0x1F),
    (0x0024_0000, 303, 0x18, 0x21),
];

/// 负责人供体 `karT`（对象号 `0x0004_0000`）编排轨行的**名次字段**偏移（记录内 `+0x10`）。
pub const LOGIC_OWNER_DONOR_ORDINAL_OFFSET: usize = 0x10;

/// 上面那个字段的基值（实测 `0xFFFF`）。
pub const LOGIC_OWNER_DONOR_ORDINAL_BASE: u32 = 0x0000_FFFF;

/// 负责人 2 轨供体里**已经被激活**的乐器通道槽（实测 `AuCO` 载荷 **253** 字节、名字
pub const LOGIC_OWNER_DONOR_REALIZED_INSTRUMENT_SLOTS: [u8; 3] = [0x07, 0x09, 0x0B];

/// 负责人 2 轨供体里**仍然空闲**的预分配乐器通道槽（实测 `AuCO` 载荷 **201** 字节、名字
pub const LOGIC_OWNER_DONOR_FREE_INSTRUMENT_SLOTS: [u8; 2] = [0x08, 0x0A];

/// 空闲通道槽的 `AuCO` 载荷字节数（实测 201）。
pub const LOGIC_OWNER_DONOR_AUCO_FREE_BYTES: usize = 201;

/// 已激活通道槽的 `AuCO` 载荷字节数（实测 253）。
pub const LOGIC_OWNER_DONOR_AUCO_ACTIVE_BYTES: usize = 253;

/// 激活一个通道槽时 `AuCO` 载荷**长大**的字节数（实测 `253 − 201` = **52**）。
pub const LOGIC_OWNER_DONOR_ACTIVATION_TAIL_BYTES: usize = 52;

/// 激活一个通道槽时新出现的 `AuCU`（通道条组件状态）记录条数（实测 **8**）。
pub const LOGIC_OWNER_DONOR_ACTIVATION_AUCU_RECORDS: usize = 8;

/// 激活一个通道槽时新出现的 `Envi`（环境对象）记录条数（实测 **1**）。
pub const LOGIC_OWNER_DONOR_ACTIVATION_ENVI_RECORDS: usize = 1;

/// 负责人供体对上"多一条轨道"的**记录**差（实测 `507 − 494` = **13**）。
pub const LOGIC_OWNER_DONOR_ACTIVATION_RECORDS: usize = 13;

/// 负责人供体对上"多一条轨道"的**字节**差（实测 `227,309 − 181,105` = **46,204**）。
pub const LOGIC_OWNER_DONOR_ACTIVATION_BYTES: usize = 46_204;

/// 负责人 2 轨供体逐 chunk 家族的实测条数（合计 = [`LOGIC_OWNER_DONOR_2T_RECORDS`]）。
pub const LOGIC_OWNER_DONOR_2T_CHUNK_FAMILIES: [(&str, usize); 18] = [
    ("AuCO", 286),
    ("Envi", 45),
    ("TxSt", 32),
    ("Styl", 32),
    ("Trak", 31),
    ("AuCU", 19),
    ("MSeq", 18),
    ("EvSq", 18),
    ("AuCn", 13),
    ("Hypr", 3),
    ("SngO", 2),
    ("CorM", 2),
    ("Song", 1),
    ("InSt", 1),
    ("Layr", 1),
    ("ScSt", 1),
    ("Vide", 1),
    ("GenM", 1),
];

/// 负责人 1 轨供体逐 chunk 家族的实测条数（合计 = [`LOGIC_OWNER_DONOR_1T_RECORDS`]）。
pub const LOGIC_OWNER_DONOR_1T_CHUNK_FAMILIES: [(&str, usize); 18] = [
    ("AuCO", 286),
    ("Envi", 44),
    ("TxSt", 32),
    ("Styl", 32),
    ("Trak", 29),
    ("AuCU", 11),
    ("MSeq", 17),
    ("EvSq", 17),
    ("AuCn", 13),
    ("Hypr", 3),
    ("SngO", 2),
    ("CorM", 2),
    ("Song", 1),
    ("InSt", 1),
    ("Layr", 1),
    ("ScSt", 1),
    ("Vide", 1),
    ("GenM", 1),
];

/* ------------------------------------------------------------------ *
 * 负责人 **3 轨**供体（`track3.logicx`，Logic Pro 12.2，2026-10-18）—— 第 3 个槽
 * ------------------------------------------------------------------ *
 *
 * `HD-52` (#194)：把多轨容量从 2 推到 3。这份工程与 1 轨 / 2 轨那两份**同机、同版本**
 * （`Resources/ProjectInformation.plist` 的 `LastSavedFrom` = `Logic Pro 12.2 (6644)`），
 * 而且 `up:` / `down:` 两个 region 的 `qSvE` 载荷与 2 轨那份**逐字节相同**
 * （16,592 / 12,448 字节）⇒ 2 轨 ↔ 3 轨的**家族条数差**是结构增量，不是内容差异
 * （见 [`owner_donor_three_track_differential`]）。
 *
 * ⚠ **实测到的第 3 条轨道不是一条带音符的 MIDI 轨**：它是一条 `control track`
 * （`qeSM` 名字逐字 `control track`、对象号 `0x001c_0000`、`qSvE` 176 字节 / 0 条音符；
 * Logic **自己**导出的 `export.mid` 里它是一条 0 note-on 的 `MTrk`，名字逐字 `control track`）。
 * 本模块把它当作**第 3 个可填的 region 槽**：结构上它与 `up:` / `down:` 同形
 * （`qeSM kind=5` / `subtype=23`、配对 `qSvE kind=1` / 同一 subtype、变长名字 + `rest`），
 * 因此第 3 条轨的音符可以写进去；⭐ **`#200`：负责人已于 2026-10-18 在真机 Logic Pro 12.2
 * 上验过 3 轨产物「播放正常」（含第 3 条 `control track` 槽）** ⇒ "Logic 会不会把它当一条普通
 * MIDI 轨播放"这一问已由人类验收回答（见 [`LOGIC_OPEN_SCOPE_CAVEAT_OWNER_DONOR_3T`]）；
 * **同一批验收还看到三条轨各有自己的音色**（`Studio Grand` / `Studio Grand` /
 * `Epic Cloud Formation`）⇒ 第 3 槽**能承载并发出它自己的乐器**。⚠ 但那三个音色是**供体**的
 * 通道条（`AuCU` / `InSt` / `Envi` 原样携带），⛔ 不是用户工程的设备链；
 * ⚠ 仍**未验**的三项：**超过 1 小节的音符是否被 region 长度裁掉**、**其它版本/机器**、
 * **`b0`/`b1` 头行那 16 字节的结构**（它已证明**不是**音色路由的必要条件）。
 * ------------------------------------------------------------------ */

/// 负责人的 **3 轨**供体 `ProjectData`（`stat -f%z` = {@link LOGIC_OWNER_DONOR_3T_BYTES}）。
pub const LOGIC_OWNER_DONOR_3T_PROJECT_DATA: &[u8] =
    include_bytes!("../assets/logic-donor-owner/track3-3tracks/ProjectData");

/// 负责人**自己**从 3 轨那份工程导出的标准 MIDI 文件（交叉核对用，不进产物）。
pub const LOGIC_OWNER_DONOR_3T_EXPORT_MID: &[u8] =
    include_bytes!("../assets/logic-donor-owner/track3-3tracks/export.mid");

/// 3 轨供体**自己的** `MetaData.plist`（1,806 字节；只用于**读回判据**）。
pub const LOGIC_OWNER_DONOR_3T_META_DATA: &[u8] =
    include_bytes!("../assets/logic-donor-owner/track3-3tracks/MetaData.plist");

/// 上面那份 `MetaData.plist` 的字节数（实测 1,806）。
pub const LOGIC_OWNER_DONOR_3T_META_DATA_BYTES: usize = 1_806;

/// 上面那份 `MetaData.plist` 的 sha256（实测）。
pub const LOGIC_OWNER_DONOR_3T_META_DATA_SHA256: &str =
    "092e5470e7de7ea586868e42e411f626da48a87a58cbdcaf16c59f34b7178e42";

/// 3 轨供体**自己的** `Resources/ProjectInformation.plist`（258 字节；只用于**读回判据**）。
pub const LOGIC_OWNER_DONOR_3T_PROJECT_INFORMATION: &[u8] =
    include_bytes!("../assets/logic-donor-owner/track3-3tracks/ProjectInformation.plist");

/// 上面那份 `ProjectInformation.plist` 的字节数（实测 258）。
pub const LOGIC_OWNER_DONOR_3T_PROJECT_INFORMATION_BYTES: usize = 258;

/// 上面那份 `ProjectInformation.plist` 的 sha256（实测）。
pub const LOGIC_OWNER_DONOR_3T_PROJECT_INFORMATION_SHA256: &str =
    "741cc6775e2662eac659334e9f4b86ab11313e0c68246c892a73010cd464d2fd";

/// 3 轨供体的字节数（实测 282,527）。
pub const LOGIC_OWNER_DONOR_3T_BYTES: usize = 282_527;

/// 3 轨供体的记录条数（实测 515；行走恰好停在 EOF）。
pub const LOGIC_OWNER_DONOR_3T_RECORDS: usize = 515;

/// 3 轨供体的 sha256（`shasum -a 256`，实测）。
pub const LOGIC_OWNER_DONOR_3T_SHA256: &str =
    "192d440eccd64943f5fc92d06df7c4f99e0e85c5e2507760b065b77183fe4bb8";

/// 3 轨供体那份 **Logic 自己导出的** `.mid` 的字节数（实测 6,788）。
pub const LOGIC_OWNER_DONOR_3T_MID_BYTES: usize = 6_788;

/// 3 轨供体那份 **Logic 自己导出的** `.mid` 的 sha256（实测）。
pub const LOGIC_OWNER_DONOR_3T_MID_SHA256: &str =
    "653cf2e3a3a4040390ca0a9be721a192fe4d8b29407c618057693bf52a121414";

/// 负责人存这份工程时用的 Logic 版本（逐字 `Logic Pro 12.2 (6644)`）。
pub const LOGIC_OWNER_DONOR_3T_SAVED_FROM: &str = "Logic Pro 12.2 (6644)";

/// 负责人存这份工程的日期（`track3.logicx` 目录的日期：**2026-10-18**）。
pub const LOGIC_OWNER_DONOR_3T_SAVED_ON: &str = "2026-10-18";

/// 3 轨供体自带的**可映射 region 槽**数（实测：`MetaData.plist NumberOfTracks` = **3**、
pub const LOGIC_OWNER_DONOR_3T_TRACK_CAPACITY: usize = 3;

/// 3 轨供体里**属于用户轨道的 region 三元组**（`qeSM` + 配对 `qSvE`）。
pub const LOGIC_OWNER_DONOR_3T_TRACK_REGIONS: [(u32, usize, usize, usize); 3] = [
    (0x0020_0000, 301, 0x16, 0x1F),
    (0x0024_0000, 303, 0x18, 0x21),
    (0x001C_0000, 311, 0x20, 0x5D),
];

/// 3 轨供体的编排摆放事件把三个槽绑到**哪一条轨道行**（1 起；实测）：
pub const LOGIC_OWNER_DONOR_3T_PLACEMENT_TRACKS: [u32; 3] = [2, 3, 1];

/// 3 轨供体逐 chunk 家族的实测条数（合计 = [`LOGIC_OWNER_DONOR_3T_RECORDS`]）。
pub const LOGIC_OWNER_DONOR_3T_CHUNK_FAMILIES: [(&str, usize); 18] = [
    ("AuCO", 286),
    ("Envi", 46),
    ("TxSt", 32),
    ("Styl", 32),
    ("Trak", 33),
    ("AuCU", 22),
    ("MSeq", 19),
    ("EvSq", 19),
    ("AuCn", 13),
    ("Hypr", 3),
    ("SngO", 2),
    ("CorM", 2),
    ("Song", 1),
    ("InSt", 1),
    ("Layr", 1),
    ("ScSt", 1),
    ("Vide", 1),
    ("GenM", 1),
];

/// 3 轨供体那份 `.mid` 的 SMF **格式**（实测 **1** = 并行多条 `MTrk`，第 1 块是纯 meta 的指挥轨）。
pub const LOGIC_OWNER_DONOR_3T_MID_FORMAT: u8 = 1;

/// 3 轨供体那份 `.mid` 的 `MThd` division（实测 **480 PPQ**，与 1 轨 / 2 轨两份相同）。
pub const LOGIC_OWNER_DONOR_3T_MID_DIVISION: u16 = 480;

/// 3 轨供体那份 `.mid` 的 `MTrk` 块数（实测 **4** = 1 条纯 meta 指挥轨 + `control track` +
pub const LOGIC_OWNER_DONOR_3T_MID_CHUNKS: usize = 4;

/// 3 轨供体那份 `.mid` 里**三条命名轨**的轨道名（文件顺序，逐字）：
pub const LOGIC_OWNER_DONOR_3T_MID_TRACK_NAMES: [&str; 3] = ["control track", "up:", "down:"];

/// 3 轨供体那份 `.mid` 里三条命名轨**各自**的 note-on 条数（实测 `0 / 517 / 388`）。
pub const LOGIC_OWNER_DONOR_3T_MID_TRACK_NOTE_ONS: [usize; 3] = [0, 517, 388];

/// 2 轨 → 3 轨的**记录**差（实测 `515 − 507` = **8**）。
pub const LOGIC_OWNER_DONOR_3T_ACTIVATION_RECORDS: usize = 8;

/// 2 轨 → 3 轨的**字节**差（实测 `282,527 − 227,309` = **55,218**）。
pub const LOGIC_OWNER_DONOR_3T_ACTIVATION_BYTES: usize = 55_218;

/// 第 3 个槽**结构增量**逐条的字节数合计（含 36 字节记录头）：**49,960**。
pub const LOGIC_OWNER_DONOR_3T_GATE_BYTES: usize = 49_960;

/// 供体记录（只读视图：整条记录 + 解码后的头字段）。
struct DonorRecord<'a> {
    full: &'a [u8],
    tag: [u8; 4],
    kind: u16,
    subtype: u16,
    cluster: u32,
}

impl DonorRecord<'_> {
    /// 载荷（记录头之后的部分）。
    fn payload(&self) -> &[u8] {
        &self.full[LOGIC_RECORD_HEADER..]
    }
}

/// 按 36 字节记录头的载荷长度（`u32` 小端 @+0x1c）走完供体的整个 chunk 流。
fn donor_records(bytes: &[u8]) -> Result<Vec<DonorRecord<'_>>, String> {
    if bytes.len() < LOGIC_ROOT_HEADER || bytes[..4] != LOGIC_ROOT_MAGIC {
        return Err("根魔数不符".to_owned());
    }
    let mut out = Vec::new();
    let mut at = LOGIC_FIRST_RECORD_OFFSET;
    while at < bytes.len() {
        if at + LOGIC_RECORD_HEADER > bytes.len() {
            return Err(format!("记录头越过 EOF（偏移 {at:#x}）"));
        }
        let size = u32::from_le_bytes([
            bytes[at + LOGIC_RECORD_SIZE_OFFSET],
            bytes[at + LOGIC_RECORD_SIZE_OFFSET + 1],
            bytes[at + LOGIC_RECORD_SIZE_OFFSET + 2],
            bytes[at + LOGIC_RECORD_SIZE_OFFSET + 3],
        ]) as usize;
        let end = at + LOGIC_RECORD_HEADER + size;
        if end > bytes.len() {
            return Err(format!("载荷越过 EOF（记录 {at:#x}，长度 {size}）"));
        }
        out.push(DonorRecord {
            full: &bytes[at..end],
            tag: [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]],
            kind: u16::from_le_bytes([bytes[at + LOGIC_RECORD_KIND_OFFSET], bytes[at + 5]]),
            subtype: u16::from_le_bytes([bytes[at + LOGIC_RECORD_SUBTYPE_OFFSET], bytes[at + 7]]),
            cluster: u32::from_le_bytes([
                bytes[at + LOGIC_RECORD_CLUSTER_OFFSET],
                bytes[at + 9],
                bytes[at + 10],
                bytes[at + 11],
            ]),
        });
        at = end;
    }
    if at != bytes.len() {
        return Err("记录流没有恰好铺满文件".to_owned());
    }
    Ok(out)
}

/// 在供体里找**恰好一条**满足 `(tag, cluster, 载荷首字节)` 的记录。
fn donor_unique_index(
    records: &[DonorRecord<'_>],
    tag: [u8; 4],
    cluster: u32,
    first: Option<u8>,
) -> Option<usize> {
    let mut found = None;
    for (index, record) in records.iter().enumerate() {
        let first_ok = match first {
            Some(byte) => record.payload().first() == Some(&byte),
            None => true,
        };
        if record.tag == tag && record.cluster == cluster && first_ok {
            if found.is_some() {
                return None;
            }
            found = Some(index);
        }
    }
    found
}

/// 从**供体的字节本身**量出来的通道 / 混音条 / 编排轨清单。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicDonorInventory {
    /// 按 36 字节记录头走完供体得到的记录条数（实测 527）。
    pub records: usize,
    /// `ivnE` 记录条数（实测 12）。
    pub channel_records: usize,
    /// 长到足以容纳 [`LOGIC_MIXER_STRIP_UUID_OFFSET`] 处那 16 字节的 `OCuA` 条数（实测 363）。
    pub mixer_strips: usize,
    /// 其中 [`LOGIC_MIXER_STRIP_UUID_OFFSET`] 处 16 字节全 0 的条数（实测 0）。
    pub zero_uuid_strips: usize,
    /// `gnoS @0x80` 的索引部分（`& 0xFFFF_0000`，实测 `0x0058_0000`）。
    pub max_channel_index: u32,
    /// `gnoS @0xf4 >> 16`（实测 1）。
    pub track_count_field: usize,
    /// 非 master 的 `karT`（对象号 `0x0004_0000`）非空行条数（实测 1）。
    pub arrange_rows: usize,
    /// `karT`（对象号 `0x0008_0000`）非空行条数，即预分配的"每个槽一条 Track 对象"（实测 5）。
    pub per_slot_track_objects: usize,
    /// `gnoS @0x1e14` 的 4 字节会话 UUID 中段（实测 `5b1211f1`）。
    pub session_const_a: [u8; 4],
    /// `gnoS @0x1e20` 起、每 24 字节一行、UUID 里含 [`Self::session_const_a`] 的连续行数
    pub registry_table_1_rows: usize,
    /// 上面那段行里 `[u32 marker]` 字段出现过的**不同**取值（实测 `0x17`/`0x19`/`0x1e`/`0x21`）。
    pub registry_table_1_markers: Vec<u32>,
    /// 参考实现点名的 Table 2 / Table 3 是否**落在** `gnoS` 载荷内（实测 `(false, false)`）。
    pub registry_tables_2_and_3_present: (bool, bool),
}

impl DonorRecord<'_> {
    /// 按**记录内偏移**读一个 `u32` 小端；越界返回 `None`。
    fn u32_at(&self, record_offset: usize) -> Option<u32> {
        let at = record_offset.checked_sub(LOGIC_RECORD_HEADER)?;
        let bytes = self.payload().get(at..at + 4)?;
        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// 按**记录内偏移**读一段字节；越界返回 `None`。
    fn bytes_at(&self, record_offset: usize, len: usize) -> Option<&[u8]> {
        let at = record_offset.checked_sub(LOGIC_RECORD_HEADER)?;
        self.payload().get(at..at + len)
    }
}

/// 量一遍供体（[`LOGIC_DONOR_PROJECT_DATA`]）。形状与本模块钉住的不符时返回 `None`。
#[must_use]
pub fn donor_inventory() -> Option<LogicDonorInventory> {
    let parsed = donor_records(LOGIC_DONOR_PROJECT_DATA).ok()?;
    if parsed.len() != LOGIC_DONOR_RECORD_COUNT {
        return None;
    }
    let song = parsed.iter().find(|record| record.tag == LOGIC_SONG_TAG)?;
    let max_raw = song.u32_at(LOGIC_SONG_MAX_CHANNEL_INDEX_OFFSET)?;
    let session_const_a: [u8; 4] = song
        .bytes_at(LOGIC_SONG_SESSION_CONST_A_OFFSET, 4)?
        .try_into()
        .ok()?;
    let payload_len = song.payload().len();

    let uuid_len_at = LOGIC_MIXER_STRIP_UUID_OFFSET - LOGIC_RECORD_HEADER;
    let strips: Vec<&DonorRecord<'_>> = parsed
        .iter()
        .filter(|record| record.tag == LOGIC_OCUA_TAG && record.payload().len() >= uuid_len_at + 16)
        .collect();
    let zero_uuid = strips
        .iter()
        .filter(|record| {
            record
                .bytes_at(LOGIC_MIXER_STRIP_UUID_OFFSET, 16)
                .is_some_and(|uuid| uuid == [0u8; 16])
        })
        .count();

    let arrange = parsed
        .iter()
        .filter(|record| {
            record.tag == LOGIC_KART_TAG
                && record.cluster == LOGIC_SLOT_INDEX_STRIDE
                && !record.payload().is_empty()
                && record.u32_at(LOGIC_TRACK_ROW_CHANNEL_OFFSET) != Some(LOGIC_MASTER_CHANNEL_INDEX)
        })
        .count();
    let per_slot = parsed
        .iter()
        .filter(|record| {
            record.tag == LOGIC_KART_TAG
                && record.cluster == 2 * LOGIC_SLOT_INDEX_STRIDE
                && !record.payload().is_empty()
        })
        .count();

    let mut rows = 0usize;
    let mut markers: Vec<u32> = Vec::new();
    let mut at = LOGIC_SONG_REGISTRY_TABLE_1_OFFSET;
    while let Some(row) = song.bytes_at(at, 24) {
        if row[12..16] != session_const_a {
            break;
        }
        let marker = u32::from_le_bytes([row[0], row[1], row[2], row[3]]);
        if !markers.contains(&marker) {
            markers.push(marker);
        }
        rows += 1;
        at += 24;
    }

    Some(LogicDonorInventory {
        records: parsed.len(),
        channel_records: parsed
            .iter()
            .filter(|record| record.tag == LOGIC_IVNE_TAG)
            .count(),
        mixer_strips: strips.len(),
        zero_uuid_strips: zero_uuid,
        max_channel_index: max_raw & 0xFFFF_0000,
        track_count_field: (song.u32_at(LOGIC_SONG_TRACK_COUNT_OFFSET)? >> 16) as usize,
        arrange_rows: arrange,
        per_slot_track_objects: per_slot,
        session_const_a,
        registry_table_1_rows: rows,
        registry_table_1_markers: markers,
        registry_tables_2_and_3_present: (
            LOGIC_SONG_REGISTRY_TABLE_2_OFFSET - LOGIC_RECORD_HEADER < payload_len,
            LOGIC_SONG_REGISTRY_TABLE_3_OFFSET - LOGIC_RECORD_HEADER < payload_len,
        ),
    })
}

/// 负责人供体对量出来的**激活配方**（从两份字节本身重算，不是抄常量）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicOwnerDifferential {
    /// 1 轨那份的记录条数（实测 494）。
    pub records_1track: usize,
    /// 2 轨那份的记录条数（实测 507）。
    pub records_2tracks: usize,
    /// 1 轨那份的字节数（实测 181,105）。
    pub bytes_1track: usize,
    /// 2 轨那份的字节数（实测 227,309）。
    pub bytes_2tracks: usize,
    /// 1 轨那份逐家族的条数（按家族名升序）。
    pub families_1track: Vec<(String, usize)>,
    /// 2 轨那份逐家族的条数（按家族名升序）。
    pub families_2tracks: Vec<(String, usize)>,
}

impl LogicOwnerDifferential {
    /// 记录条数之差（实测 13）。
    #[must_use]
    pub fn gained_records(&self) -> usize {
        self.records_2tracks.saturating_sub(self.records_1track)
    }

    /// 字节数之差（实测 46,204）。
    #[must_use]
    pub fn gained_bytes(&self) -> usize {
        self.bytes_2tracks.saturating_sub(self.bytes_1track)
    }

    /// **获得了记录**的家族及其条数差（实测 `AuCU +8`、`Trak +2`、`Envi +1`、`MSeq +1`、
    #[must_use]
    pub fn gained_families(&self) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        for (name, two) in &self.families_2tracks {
            let one = self
                .families_1track
                .iter()
                .find(|(other, _)| other == name)
                .map_or(0, |(_, count)| *count);
            if *two > one {
                out.push((name.clone(), two - one));
            }
        }
        out
    }
}

/// 从**负责人供体对的字节本身**量出激活配方（记录条数、家族差、字节差）。
#[must_use]
pub fn owner_donor_differential() -> Option<LogicOwnerDifferential> {
    fn families(parsed: &[DonorRecord<'_>]) -> Vec<(String, usize)> {
        let mut map: BTreeMap<String, usize> = BTreeMap::new();
        for record in parsed {
            let mut tag = record.tag;
            tag.reverse();
            *map.entry(String::from_utf8_lossy(&tag).into_owned())
                .or_default() += 1;
        }
        map.into_iter().collect()
    }
    let one = donor_records(LOGIC_OWNER_DONOR_1T_PROJECT_DATA).ok()?;
    let two = donor_records(LOGIC_OWNER_DONOR_2T_PROJECT_DATA).ok()?;
    Some(LogicOwnerDifferential {
        records_1track: one.len(),
        records_2tracks: two.len(),
        bytes_1track: LOGIC_OWNER_DONOR_1T_PROJECT_DATA.len(),
        bytes_2tracks: LOGIC_OWNER_DONOR_2T_PROJECT_DATA.len(),
        families_1track: families(&one),
        families_2tracks: families(&two),
    })
}

/// 负责人 **2 轨 ↔ 3 轨**两份供体量出来的**第 3 个槽配方**（从字节本身重算，不是抄常量）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicOwnerThreeTrackDifferential {
    /// 2 轨那份的记录条数（实测 507）。
    pub records_2tracks: usize,
    /// 3 轨那份的记录条数（实测 515）。
    pub records_3tracks: usize,
    /// 2 轨那份的字节数（实测 227,309）。
    pub bytes_2tracks: usize,
    /// 3 轨那份的字节数（实测 282,527）。
    pub bytes_3tracks: usize,
    /// 2 轨那份逐家族的条数（按家族名升序）。
    pub families_2tracks: Vec<(String, usize)>,
    /// 3 轨那份逐家族的条数（按家族名升序）。
    pub families_3tracks: Vec<(String, usize)>,
    /// 2 轨那份逐家族的**记录字节数**（载荷 + 36 字节记录头，按家族名升序）。
    pub family_bytes_2tracks: Vec<(String, usize)>,
    /// 3 轨那份逐家族的**记录字节数**（载荷 + 36 字节记录头，按家族名升序）。
    pub family_bytes_3tracks: Vec<(String, usize)>,
}

impl LogicOwnerThreeTrackDifferential {
    /// 记录条数之差（实测 8）。
    #[must_use]
    pub fn gained_records(&self) -> usize {
        self.records_3tracks.saturating_sub(self.records_2tracks)
    }

    /// 字节数之差（实测 55,218；**含**内容差异，结构部分见 [`LOGIC_OWNER_DONOR_3T_GATE_BYTES`]）。
    #[must_use]
    pub fn gained_bytes(&self) -> usize {
        self.bytes_3tracks.saturating_sub(self.bytes_2tracks)
    }

    /// **获得了记录**的家族及其条数差（实测 `AuCU +3`、`Envi +1`、`EvSq +1`、`MSeq +1`、
    #[must_use]
    pub fn gained_families(&self) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        for (name, three) in &self.families_3tracks {
            let two = self
                .families_2tracks
                .iter()
                .find(|(other, _)| other == name)
                .map_or(0, |(_, count)| *count);
            if *three > two {
                out.push((name.clone(), three - two));
            }
        }
        out
    }

    /// 逐家族的**记录字节数**差（含 36 字节记录头；负值 = 3 轨那份更小）。
    #[must_use]
    pub fn gained_family_bytes(&self) -> Vec<(String, isize)> {
        let mut out = Vec::new();
        for (name, three) in &self.family_bytes_3tracks {
            let two = self
                .family_bytes_2tracks
                .iter()
                .find(|(other, _)| other == name)
                .map_or(0, |(_, bytes)| *bytes);
            if *three != two {
                out.push((name.clone(), *three as isize - two as isize));
            }
        }
        for (name, two) in &self.family_bytes_2tracks {
            if !self
                .family_bytes_3tracks
                .iter()
                .any(|(other, _)| other == name)
                && *two != 0
            {
                out.push((name.clone(), -(*two as isize)));
            }
        }
        out
    }

    /// **条数不变、只有字节变了**的家族（= 内容差异，不是结构增量）。
    #[must_use]
    pub fn content_only_families(&self) -> Vec<(String, isize)> {
        let counts: BTreeMap<&str, usize> = self
            .families_3tracks
            .iter()
            .map(|(name, count)| (name.as_str(), *count))
            .collect();
        self.gained_family_bytes()
            .into_iter()
            .filter(|(name, _)| {
                let two = self
                    .families_2tracks
                    .iter()
                    .find(|(other, _)| other == name)
                    .map_or(0, |(_, count)| *count);
                counts.get(name.as_str()).copied().unwrap_or(0) == two
            })
            .collect()
    }
}

/// 从**负责人 2 轨 / 3 轨两份供体的字节本身**量出第 3 个槽的配方。
#[must_use]
pub fn owner_donor_three_track_differential() -> Option<LogicOwnerThreeTrackDifferential> {
    fn families(parsed: &[DonorRecord<'_>]) -> Vec<(String, usize)> {
        let mut map: BTreeMap<String, usize> = BTreeMap::new();
        for record in parsed {
            let mut tag = record.tag;
            tag.reverse();
            *map.entry(String::from_utf8_lossy(&tag).into_owned())
                .or_default() += 1;
        }
        map.into_iter().collect()
    }
    fn family_bytes(parsed: &[DonorRecord<'_>]) -> Vec<(String, usize)> {
        let mut map: BTreeMap<String, usize> = BTreeMap::new();
        for record in parsed {
            let mut tag = record.tag;
            tag.reverse();
            *map.entry(String::from_utf8_lossy(&tag).into_owned())
                .or_default() += record.full.len();
        }
        map.into_iter().collect()
    }
    let two = donor_records(LOGIC_OWNER_DONOR_2T_PROJECT_DATA).ok()?;
    let three = donor_records(LOGIC_OWNER_DONOR_3T_PROJECT_DATA).ok()?;
    Some(LogicOwnerThreeTrackDifferential {
        records_2tracks: two.len(),
        records_3tracks: three.len(),
        bytes_2tracks: LOGIC_OWNER_DONOR_2T_PROJECT_DATA.len(),
        bytes_3tracks: LOGIC_OWNER_DONOR_3T_PROJECT_DATA.len(),
        families_2tracks: families(&two),
        families_3tracks: families(&three),
        family_bytes_2tracks: family_bytes(&two),
        family_bytes_3tracks: family_bytes(&three),
    })
}

/// 一份可用的供体**模板**：字节 + 由实测钉住的形状 + 逐族读数 + 出处。
struct DonorTemplate {
    bytes: &'static [u8],
    byte_len: usize,
    record_count: usize,
    sha256: &'static str,
    version_code: u16,
    saved_from: &'static str,
    saved_on: &'static str,
    capacity: usize,
    /// (region 对象号, `qeSM` 供体载荷字节数, 供体 `rest` 起点, 名字之后第一个非零载荷偏移)
    regions: &'static [(u32, usize, usize, usize)],
    patched_records: usize,
    families: &'static [(&'static str, usize)],
    /// 损失表里点名这份供体用的短标签。
    label: &'static str,
    /// 损失表里描述"这份供体携带了什么工程"的短语（逐族那一行用）。
    carried_phrase: &'static str,
    /// 这份供体是不是负责人自己存的那一对。
    owner_supplied: bool,
}

/// MIT 夹具 `F0_baseline`（容量 1）—— **不改动**：`--export-logic` 在单 MIDI 轨工程上
static LOGIC_F0_TEMPLATE: DonorTemplate = DonorTemplate {
    bytes: LOGIC_DONOR_PROJECT_DATA,
    byte_len: LOGIC_DONOR_PROJECT_DATA_BYTES,
    record_count: LOGIC_DONOR_RECORD_COUNT,
    sha256: LOGIC_DONOR_SHA256,
    version_code: LOGIC_DONOR_VERSION_CODE,
    saved_from: "Logic Pro 11.2.2（上游夹具自报）",
    saved_on: "上游仓库",
    capacity: LOGIC_DONOR_TRACK_COUNT,
    regions: &[(
        LOGIC_DONOR_REGION_CLUSTER,
        LOGIC_DONOR_REGION_PAYLOAD_BYTES,
        LOGIC_DONOR_REGION_REST_START,
        LOGIC_DONOR_REGION_FIRST_OTHER_FIELD,
    )],
    patched_records: LOGIC_DONOR_PATCHED_RECORDS,
    families: &LOGIC_DONOR_CHUNK_FAMILIES,
    label: "jonkubis/logicproformatwriter 的 MIT 夹具 `F0_baseline`",
    carried_phrase: "1 条 `Inst 1` 轨 + 预分配混音槽 + 环境对象",
    owner_supplied: false,
};

/// 负责人的 2 轨工程（容量 2）—— **多轨导出走这条**。
static LOGIC_OWNER_DONOR_TEMPLATE: DonorTemplate = DonorTemplate {
    bytes: LOGIC_OWNER_DONOR_2T_PROJECT_DATA,
    byte_len: LOGIC_OWNER_DONOR_2T_BYTES,
    record_count: LOGIC_OWNER_DONOR_2T_RECORDS,
    sha256: LOGIC_OWNER_DONOR_2T_SHA256,
    version_code: LOGIC_OWNER_DONOR_VERSION_CODE,
    saved_from: LOGIC_OWNER_DONOR_SAVED_FROM,
    saved_on: LOGIC_OWNER_DONOR_SAVED_ON,
    capacity: LOGIC_OWNER_DONOR_TRACK_CAPACITY,
    regions: &LOGIC_OWNER_DONOR_TRACK_REGIONS,
    patched_records: 2 + 2 * LOGIC_OWNER_DONOR_TRACK_REGIONS.len(),
    families: &LOGIC_OWNER_DONOR_2T_CHUNK_FAMILIES,
    label: "负责人自己用 Logic Pro 12.2 存的两轨工程",
    carried_phrase: "2 条 `Inst` 乐器轨 + 预分配混音槽 + 环境对象",
    owner_supplied: true,
};

/// 负责人的 **3 轨**工程（容量 3）—— `HD-52` (#194) 起 **3 条及以上 MIDI 轨走这条**。
static LOGIC_OWNER_DONOR_3T_TEMPLATE: DonorTemplate = DonorTemplate {
    bytes: LOGIC_OWNER_DONOR_3T_PROJECT_DATA,
    byte_len: LOGIC_OWNER_DONOR_3T_BYTES,
    record_count: LOGIC_OWNER_DONOR_3T_RECORDS,
    sha256: LOGIC_OWNER_DONOR_3T_SHA256,
    version_code: LOGIC_OWNER_DONOR_VERSION_CODE,
    saved_from: LOGIC_OWNER_DONOR_3T_SAVED_FROM,
    saved_on: LOGIC_OWNER_DONOR_3T_SAVED_ON,
    capacity: LOGIC_OWNER_DONOR_3T_TRACK_CAPACITY,
    regions: &LOGIC_OWNER_DONOR_3T_TRACK_REGIONS,
    patched_records: 2 + 2 * LOGIC_OWNER_DONOR_3T_TRACK_REGIONS.len(),
    families: &LOGIC_OWNER_DONOR_3T_CHUNK_FAMILIES,
    label: "负责人自己用 Logic Pro 12.2 存的三轨工程（`track3.logicx`）",
    carried_phrase: "3 条 `Inst` 乐器轨（第 3 条在供体里是 `control track`）+ 预分配混音槽 + 环境对象",
    owner_supplied: true,
};

/// 负责人供体路线的 `非等价:` 出处行（**这一份**供体的字节、sha256、版本与日期）。
fn owner_donor_provenance(template: &DonorTemplate) -> String {
    format!(
        "{LOSS_NOT_EQUIVALENT_PREFIX} 本次产物是**供体克隆**：`ProjectData` 的 {} 条记录里最多 {} 条被改动\
         （全局拍号 `qSvE`、全局速度 `qSvE`、每条被映射 region 的 `qeSM` 名字与该 region 的配对音符 \
         `qSvE`；本次映射 {} 条轨道），其余 {} 条**逐字节是供体的** —— 供体 = {}，\
         由**本仓库负责人**（人类责任人）用 **{saved_from}** 在 **{saved_on}** 存出（`Resources/\
         ProjectInformation.plist` 的 `LastSavedFrom`），sha256 `{}`，{} 字节，根头版本码 {:#06x}。\
         它与同批的 1 轨那份（{} 字节 / {} 条记录 / sha256 `{}`）构成一次**受控实验**：\
         两份除轨道数外没有差别，实测差 = {} 条记录 / {} 字节（见 [`owner_donor_differential`]）。",
        template.record_count,
        template.patched_records,
        template.capacity,
        template.record_count - template.patched_records,
        template.label,
        template.sha256,
        template.byte_len,
        template.version_code,
        LOGIC_OWNER_DONOR_1T_BYTES,
        LOGIC_OWNER_DONOR_1T_RECORDS,
        LOGIC_OWNER_DONOR_1T_SHA256,
        LOGIC_OWNER_DONOR_ACTIVATION_RECORDS,
        LOGIC_OWNER_DONOR_ACTIVATION_BYTES,
        saved_from = template.saved_from,
        saved_on = template.saved_on,
    )
}

/// **3 轨模板**的出处行：第 3 个槽的配方 = 2 轨那份 ↔ 这份 3 轨那份的字节差。
fn owner_donor_three_track_provenance(template: &DonorTemplate) -> String {
    format!(
        "{LOSS_NOT_EQUIVALENT_PREFIX} 本次产物是**供体克隆**（3 轨路线，`HD-52` / #194）：`ProjectData` 的 \
         {} 条记录里最多 {} 条被改动（全局拍号 `qSvE`、全局速度 `qSvE`、每条被映射 region 的 `qeSM` 名字\
         与该 region 的配对音符 `qSvE`；本次映射 {} 条轨道），其余 {} 条**逐字节是供体的** —— 供体 = {}，\
         由**本仓库负责人**（人类责任人）用 **{saved_from}** 在 **{saved_on}** 存出（`Resources/\
         ProjectInformation.plist` 的 `LastSavedFrom`），sha256 `{}`，{} 字节，根头版本码 {:#06x}。\
         它与同批的 **2 轨**那份（{} 字节 / {} 条记录 / sha256 `{}`）构成第 2 次**受控实验**：\
         实测差 = {} 条记录 / {} 字节（见 [`owner_donor_three_track_differential`]）；\
         其中**结构增量**逐条 = `Trak` +2、`Envi` +1、`MSeq` +1、`EvSq` +1、`AuCU` +3，\
         结构字节合计 {}（`AuCU` +3 的载荷随通道条内容变化：本次是 192 / 256 / 48,116 字节）；\
         剩下的字节差是可归因的内容差异（`Song` +40、`GenM` −343、工程名 +6、`AuCO` +16、\
         既有 `AuCU` 载荷漂移 +5,539）—— 两份工程的前两个 region（`up:` / `down:`）的 `qSvE`\
         载荷**逐字节相同**（16,592 + 12,448 字节），所以音符内容没有参与这条差分。",
        template.record_count,
        template.patched_records,
        template.capacity,
        template.record_count - template.patched_records,
        template.label,
        template.sha256,
        template.byte_len,
        template.version_code,
        LOGIC_OWNER_DONOR_2T_BYTES,
        LOGIC_OWNER_DONOR_2T_RECORDS,
        LOGIC_OWNER_DONOR_2T_SHA256,
        LOGIC_OWNER_DONOR_3T_ACTIVATION_RECORDS,
        LOGIC_OWNER_DONOR_3T_ACTIVATION_BYTES,
        LOGIC_OWNER_DONOR_3T_GATE_BYTES,
        saved_from = template.saved_from,
        saved_on = template.saved_on,
    )
}

/// 工程里 `TrackKind::Midi` 的轨道条数（**指标**：条）。
fn midi_track_count(project: &YebanProjectV1) -> usize {
    project
        .tracks
        .values()
        .filter(|track| track.kind == TrackKind::Midi)
        .count()
}

/// 选哪份供体：3 条及以上 MIDI 轨走负责人的 3 轨那份，2 条走 2 轨那份，否则走 MIT 的 1 轨那份。
fn donor_template_for(project: &YebanProjectV1) -> &'static DonorTemplate {
    let midi_tracks = midi_track_count(project);
    if midi_tracks >= LOGIC_OWNER_DONOR_3T_TRACK_CAPACITY {
        &LOGIC_OWNER_DONOR_3T_TEMPLATE
    } else if midi_tracks >= LOGIC_OWNER_DONOR_TRACK_CAPACITY {
        &LOGIC_OWNER_DONOR_TEMPLATE
    } else {
        &LOGIC_F0_TEMPLATE
    }
}

/// 本工程**需要**多少个槽、以及每个槽的索引 —— 纯算术，来自实测的索引公式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogicSlotPlan {
    /// 工程里 `TrackKind::Midi` 的轨道条数。
    pub midi_tracks: usize,
    /// 供体自带的编排轨容量（[`LOGIC_DONOR_ARRANGE_ROWS`]）。
    pub capacity: usize,
    /// 还差几个槽（`midi_tracks.saturating_sub(capacity)`）。
    pub slots_to_activate: usize,
    /// 每个待激活槽的 `ivnE` / `karT` 对象号（`max_idx + k × stride`）。
    pub new_channel_indices: Vec<u32>,
    /// 每个待激活槽的**槽字节**（`idx >> 16`）。
    pub new_slot_bytes: Vec<u8>,
    /// 供体里 UUID 全 0 的预分配条数（实测 0 ⇒ (c) 段无法按文档执行）。
    pub zero_uuid_strips: usize,
}

/// 按实测的索引公式算出"要激活哪些槽"。供体形状不符时返回 `None`。
#[must_use]
pub fn donor_slot_plan(project: &YebanProjectV1) -> Option<LogicSlotPlan> {
    let inventory = donor_inventory()?;
    slot_plan_from(project, &inventory)
}

/// [`donor_slot_plan`] 的纯算术部分（不再解析供体，便于一次导出里共用一份读数）。
fn slot_plan_from(
    project: &YebanProjectV1,
    inventory: &LogicDonorInventory,
) -> Option<LogicSlotPlan> {
    let midi_tracks = project
        .tracks
        .values()
        .filter(|track| track.kind == TrackKind::Midi)
        .count();
    let capacity = inventory.arrange_rows;
    let slots = midi_tracks.saturating_sub(capacity);
    let mut indices = Vec::with_capacity(slots);
    let mut bytes = Vec::with_capacity(slots);
    for step in 1..=slots {
        let index = inventory
            .max_channel_index
            .checked_add((step as u32).checked_mul(LOGIC_SLOT_INDEX_STRIDE)?)?;
        indices.push(index);
        bytes.push((index >> 16) as u8);
    }
    Some(LogicSlotPlan {
        midi_tracks,
        capacity,
        slots_to_activate: slots,
        new_channel_indices: indices,
        new_slot_bytes: bytes,
        zero_uuid_strips: inventory.zero_uuid_strips,
    })
}

/// 供体路线的产物：供体的根头 + 记录流（供体顺序）+ 映射计数。
struct DonorSplice {
    /// 用的是哪份供体（决定损失表的措辞与逐族读数）。
    template: &'static DonorTemplate,
    header: [u8; LOGIC_ROOT_HEADER],
    records: Vec<Vec<u8>>,
    mapped_regions: usize,
    mapped_notes: usize,
    mapped_tracks: usize,
    mapped_track_ids: Vec<EntityId>,
    /// 被映射摆放的起点（tick）；没有映射时 0。region 自身落在供体的第 1 小节，见损失表。
    mapped_start_tick: u64,
    /// 有音符的 tick 超出 `u32`（已饱和）时为真。
    clamped: bool,
    /// **只有**不走重建的那条路径（供体 region 的链接 id = 0 ⇒ 单 MIDI 轨的 MIT 夹具）才可能为真：
    name_truncated: bool,
}

/// 供体的通道簇 + 我们自己的"歌"。
fn donor_splice(project: &YebanProjectV1) -> Option<DonorSplice> {
    donor_splice_with(project, donor_template_for(project))
}

/// [`donor_splice`] 的实现：形状核对 + 逐 region 打补丁，供体由 `template` 给出。
fn donor_splice_with(
    project: &YebanProjectV1,
    template: &'static DonorTemplate,
) -> Option<DonorSplice> {
    let donor = template.bytes;
    if donor.len() != template.byte_len {
        return None;
    }
    let parsed = donor_records(donor).ok()?;
    if parsed.len() != template.record_count {
        return None;
    }
    let meter_index = donor_unique_index(
        &parsed,
        LOGIC_SEQUENCE_TAG,
        0,
        Some(LOGIC_METER_MARKER as u8),
    )?;
    let tempo_index = donor_unique_index(
        &parsed,
        LOGIC_SEQUENCE_TAG,
        0,
        Some(LOGIC_TEMPO_MARKER as u8),
    )?;
    if parsed[meter_index].kind != LOGIC_SEQUENCE_KIND
        || parsed[tempo_index].kind != LOGIC_SEQUENCE_KIND
    {
        return None;
    }

    let mut slots: Vec<(usize, usize, usize, usize, bool)> =
        Vec::with_capacity(template.regions.len());
    for (cluster, payload_bytes, rest_start, first_other) in template.regions {
        let region_index = donor_unique_index(&parsed, LOGIC_REGION_TAG, *cluster, None)?;
        let note_index = donor_unique_index(&parsed, LOGIC_SEQUENCE_TAG, *cluster, None)?;
        let payload = parsed[region_index].payload();
        if payload.len() != *payload_bytes
            || parsed[region_index].kind != LOGIC_REGION_KIND
            || parsed[note_index].kind != LOGIC_SEQUENCE_KIND
            || parsed[region_index].subtype != parsed[note_index].subtype
        {
            return None;
        }
        let donor_name_len = usize::from(u16::from_le_bytes([
            *payload.get(LOGIC_REGION_NAME_PAYLOAD_OFFSET)?,
            *payload.get(LOGIC_REGION_NAME_PAYLOAD_OFFSET + 1)?,
        ]));
        if region_rest_start(donor_name_len) != *rest_start {
            return None;
        }
        if payload
            .get(*rest_start..*first_other)?
            .iter()
            .any(|byte| *byte != 0)
        {
            return None;
        }
        let link = u32::from_le_bytes(
            payload
                .get(
                    *rest_start + LOGIC_REGION_LINK_ID_FROM_REST
                        ..*rest_start + LOGIC_REGION_LINK_ID_FROM_REST + 4,
                )?
                .try_into()
                .ok()?,
        );
        slots.push((
            region_index,
            note_index,
            *rest_start,
            *first_other,
            link != 0,
        ));
    }

    let mut records: Vec<Vec<u8>> = parsed.iter().map(|record| record.full.to_vec()).collect();
    let desired_midi = project
        .tracks
        .values()
        .filter(|track| {
            track.kind == TrackKind::Midi
                && track.clips.values().any(|placement| {
                    project
                        .clip_pool
                        .get(&placement.clip_id)
                        .is_some_and(|entry| matches!(entry.content, ClipContent::Midi { .. }))
                })
        })
        .count();
    let extra_slots = desired_midi.saturating_sub(slots.len());
    if extra_slots > 0
        && template.capacity >= LOGIC_OWNER_DONOR_3T_TRACK_CAPACITY
        && !extend_owner_donor_3t_slots(&mut records, &mut slots, extra_slots)
    {
        slots.truncate(template.regions.len());
        records = parsed.iter().map(|record| record.full.to_vec()).collect();
    }

    let mut mapped: Vec<(&TrackV3, &ClipPlacement, &yeban_model::ClipPoolEntry)> = Vec::new();
    for track in project.tracks.values() {
        if track.kind != TrackKind::Midi || mapped.len() >= slots.len() {
            continue;
        }
        for placement in track.clips.values() {
            if let Some(entry) = project.clip_pool.get(&placement.clip_id)
                && matches!(entry.content, ClipContent::Midi { .. })
            {
                mapped.push((track, placement, entry));
                break;
            }
        }
    }

    let mut payloads: Vec<(String, Vec<WrittenNote>, bool)> = Vec::with_capacity(mapped.len());
    for (track, placement, entry) in &mapped {
        let name = if entry.name.is_empty() {
            track.name.clone()
        } else {
            entry.name.clone()
        };
        let notes = match &entry.content {
            ClipContent::Midi { notes } => notes,
            ClipContent::Audio { .. } => {
                return None;
            }
        };
        let mut lines = Vec::with_capacity(notes.len());
        let mut clamped = false;
        for note in notes.values() {
            let absolute = placement
                .start_tick
                .checked_add(note.start_tick)
                .and_then(|ticks| ticks.checked_add(LOGIC_NOTE_ORIGIN_TICKS));
            let start = match absolute.and_then(|ticks| u32::try_from(ticks).ok()) {
                Some(value) => value,
                None => {
                    clamped = true;
                    u32::MAX
                }
            };
            let duration = match u32::try_from(note.duration_ticks) {
                Ok(value) => value,
                Err(_) => {
                    clamped = true;
                    u32::MAX
                }
            };
            lines.push(WrittenNote {
                start,
                duration,
                pitch: note.pitch,
                velocity: note.velocity,
            });
        }
        payloads.push((name, lines, clamped));
    }

    if project.time_signature_map.is_empty() {
        let exponent = project.time_signature.denominator.trailing_zeros() as u8;
        records[meter_index][LOGIC_RECORD_HEADER + LOGIC_METER_DENOMINATOR_EXPONENT_OFFSET] =
            exponent;
        records[meter_index][LOGIC_RECORD_HEADER + LOGIC_METER_NUMERATOR_OFFSET] =
            project.time_signature.numerator;
    } else {
        let header: Vec<u8> = records[meter_index]
            [LOGIC_RECORD_HEADER..LOGIC_RECORD_HEADER + LOGIC_METER_BODY_LEN]
            .to_vec();
        let rebuilt = meter_record(project, Some(&header));
        records[meter_index] =
            replace_record_payload(&records[meter_index], &rebuilt[LOGIC_RECORD_HEADER..]);
    }

    if project.tempo_map.is_empty() {
        put_u32_le(
            &mut records[tempo_index],
            LOGIC_RECORD_HEADER + LOGIC_TEMPO_VALUE_OFFSET,
            tempo_ticks(project.bpm),
        );
    } else {
        let header: Vec<u8> = records[tempo_index]
            [LOGIC_RECORD_HEADER..LOGIC_RECORD_HEADER + LOGIC_TEMPO_EVENT_LEN]
            .to_vec();
        let rebuilt = tempo_record(project, Some(&header));
        records[tempo_index] =
            replace_record_payload(&records[tempo_index], &rebuilt[LOGIC_RECORD_HEADER..]);
    }

    let mut mapped_notes = 0usize;
    let mut clamped = false;
    let mut name_truncated = false;
    for (index, (region_index, note_index, donor_rest_start, first_other, linked)) in
        slots.iter().enumerate()
    {
        let Some((region_name, lines, slot_clamped)) = payloads.get(index) else {
            continue;
        };
        clamped |= *slot_clamped;
        let name_bytes = region_name.as_bytes();
        if *linked {
            let donor_rest =
                records[*region_index][LOGIC_RECORD_HEADER + *donor_rest_start..].to_vec();
            let mut rebuilt = records[*region_index][..LOGIC_RECORD_HEADER].to_vec();
            rebuilt.extend_from_slice(
                &records[*region_index]
                    [LOGIC_RECORD_HEADER..LOGIC_RECORD_HEADER + LOGIC_REGION_NAME_PAYLOAD_OFFSET],
            );
            rebuilt.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            rebuilt.extend_from_slice(name_bytes);
            rebuilt.resize(LOGIC_RECORD_HEADER + region_rest_start(name_bytes.len()), 0);
            rebuilt.extend_from_slice(&donor_rest);
            let rebuilt_len = (rebuilt.len() - LOGIC_RECORD_HEADER) as u32;
            put_u32_le(&mut rebuilt, LOGIC_RECORD_SIZE_OFFSET, rebuilt_len);
            records[*region_index] = rebuilt;
        } else {
            let capacity = *first_other - LOGIC_REGION_NAME_PAYLOAD_OFFSET - 2;
            let truncated = utf8_prefix(region_name, capacity).as_bytes();
            name_truncated |= truncated.len() < region_name.len();
            let name_at = LOGIC_RECORD_HEADER + LOGIC_REGION_NAME_PAYLOAD_OFFSET;
            put_u16_le(&mut records[*region_index], name_at, truncated.len() as u16);
            for byte in &mut records[*region_index][name_at + 2..LOGIC_RECORD_HEADER + *first_other]
            {
                *byte = 0;
            }
            records[*region_index][name_at + 2..name_at + 2 + truncated.len()]
                .copy_from_slice(truncated);
        }

        let payload_len = note_lines_len(lines.len());
        let mut rebuilt = vec![0u8; LOGIC_RECORD_HEADER + payload_len];
        rebuilt[..LOGIC_RECORD_HEADER]
            .copy_from_slice(&records[*note_index][..LOGIC_RECORD_HEADER]);
        put_u32_le(&mut rebuilt, LOGIC_RECORD_SIZE_OFFSET, payload_len as u32);
        write_note_lines_into(lines, &mut rebuilt[LOGIC_RECORD_HEADER..]);
        records[*note_index] = rebuilt;
        mapped_notes += lines.len();
    }

    let mut header = [0u8; LOGIC_ROOT_HEADER];
    header.copy_from_slice(&donor[..LOGIC_ROOT_HEADER]);

    Some(DonorSplice {
        template,
        header,
        records,
        mapped_regions: payloads.len(),
        mapped_notes,
        mapped_tracks: payloads.len(),
        mapped_track_ids: mapped.iter().map(|(track, _, _)| track.id).collect(),
        mapped_start_tick: mapped
            .first()
            .map_or(0, |(_, placement, _)| placement.start_tick),
        clamped,
        name_truncated,
    })
}

/// 供体记录头里的 `u32` 字段：对象号（cluster）。
fn owned_record_cluster(record: &[u8]) -> u32 {
    u32::from_le_bytes([
        record[LOGIC_RECORD_CLUSTER_OFFSET],
        record[LOGIC_RECORD_CLUSTER_OFFSET + 1],
        record[LOGIC_RECORD_CLUSTER_OFFSET + 2],
        record[LOGIC_RECORD_CLUSTER_OFFSET + 3],
    ])
}

/// 供体记录载荷里的 `u32` 小端字段；越界返回 `None`。
fn owned_payload_u32(record: &[u8], payload_offset: usize) -> Option<u32> {
    let bytes = record
        .get(LOGIC_RECORD_HEADER + payload_offset..LOGIC_RECORD_HEADER + payload_offset + 4)?;
    Some(u32::from_le_bytes(bytes.try_into().expect("四字节切片")))
}

/// 把 3 轨供体**没有实测配方**的第 4 条起轨道按“同形克隆”补出来。
fn extend_owner_donor_3t_slots(
    records: &mut Vec<Vec<u8>>,
    slots: &mut Vec<(usize, usize, usize, usize, bool)>,
    extra: usize,
) -> bool {
    if extra == 0 {
        return true;
    }
    let Some(&(last_region_index, last_note_index, last_rest_start, _last_first, true)) =
        slots.last()
    else {
        return false;
    };
    let last_link = some_or_return!(
        owned_payload_u32(
            &records[last_region_index],
            last_rest_start + LOGIC_REGION_LINK_ID_FROM_REST,
        ),
        false
    );

    let mut max_cluster = 0u32;
    let mut max_link = 0u32;
    for record in records.iter() {
        if record.get(..4) != Some(LOGIC_REGION_TAG.as_slice()) {
            continue;
        }
        max_cluster = max_cluster.max(owned_record_cluster(record));
        let payload = &record[LOGIC_RECORD_HEADER..];
        let Some(name_len) = payload
            .get(LOGIC_REGION_NAME_PAYLOAD_OFFSET..LOGIC_REGION_NAME_PAYLOAD_OFFSET + 2)
            .and_then(|bytes| <[u8; 2]>::try_from(bytes).ok())
            .map(|bytes| usize::from(u16::from_le_bytes(bytes)))
        else {
            return false;
        };
        let rest = region_rest_start(name_len);
        if let Some(link) = owned_payload_u32(record, rest + LOGIC_REGION_LINK_ID_FROM_REST) {
            max_link = max_link.max(link);
        }
    }

    let Some(master_index) = records.iter().position(|record| {
        record.get(..4) == Some(b"karT".as_slice())
            && owned_record_cluster(record) == LOGIC_ARRANGE_CLUSTER
            && record.len() == LOGIC_RECORD_HEADER + 58
            && record.get(LOGIC_RECORD_HEADER) == Some(&3)
    }) else {
        return false;
    };
    let master_ordinal = usize::from(records[master_index][0x12]);
    let Some(last_row_index) = records.iter().rposition(|record| {
        record.get(..4) == Some(b"karT".as_slice())
            && owned_record_cluster(record) == LOGIC_ARRANGE_CLUSTER
            && record.len() == LOGIC_RECORD_HEADER + 58
            && record.get(LOGIC_RECORD_HEADER) == Some(&1)
    }) else {
        return false;
    };
    let Some(track_object_index) = records.iter().rposition(|record| {
        record.get(..4) == Some(b"karT".as_slice())
            && owned_record_cluster(record) == LOGIC_ARRANGE_TRACK_CLUSTER
            && record.len() == LOGIC_RECORD_HEADER + 58
            && owned_payload_u32(record, 0x08) == Some(last_link)
    }) else {
        return false;
    };
    let envi_index = some_or_return!(
        records
            .iter()
            .rposition(|record| record.get(..4) == Some(LOGIC_IVNE_TAG.as_slice())),
        false
    );
    let Some(events_index) = records.iter().position(|record| {
        record.get(..4) == Some(LOGIC_SEQUENCE_TAG.as_slice())
            && owned_record_cluster(record) == LOGIC_ARRANGE_CLUSTER
            && owned_payload_u32(record, 0) == Some(LOGIC_ARRANGE_MIDI_MARKER)
    }) else {
        return false;
    };
    let base_events = records[events_index][LOGIC_RECORD_HEADER..].to_vec();
    let old_event_count = base_events.len().saturating_sub(16) / LOGIC_ARRANGE_EVENT_LEN;
    if old_event_count == 0 {
        return false;
    }
    let tail = base_events[old_event_count * LOGIC_ARRANGE_EVENT_LEN..].to_vec();
    let base_event = base_events[(old_event_count - 1) * LOGIC_ARRANGE_EVENT_LEN
        ..old_event_count * LOGIC_ARRANGE_EVENT_LEN]
        .to_vec();
    let base_region = records[last_region_index].clone();
    let base_note = records[last_note_index].clone();
    let base_row = records[last_row_index].clone();
    let base_track_object = records[track_object_index].clone();
    let base_envi = records[envi_index].clone();
    let track_object_ordinal = usize::from(records[track_object_index][0x12]);
    let mut new_rows = Vec::with_capacity(extra);
    let mut new_events = Vec::with_capacity(base_events.len() + extra * LOGIC_ARRANGE_EVENT_LEN);
    new_events.extend_from_slice(&base_events[..old_event_count * LOGIC_ARRANGE_EVENT_LEN]);
    for step in 1..=extra {
        let new_link = max_link.saturating_add((step as u32).saturating_mul(4));
        let new_cluster = max_cluster.saturating_add((step as u32).saturating_mul(0x0004_0000));

        let mut region = base_region.clone();
        put_u32_le(&mut region, LOGIC_RECORD_CLUSTER_OFFSET, new_cluster);
        put_u32_le(
            &mut region,
            LOGIC_RECORD_HEADER + last_rest_start + LOGIC_REGION_LINK_ID_FROM_REST,
            new_link,
        );
        let region_index = records.len();
        records.push(region);

        let mut note = base_note.clone();
        put_u32_le(&mut note, LOGIC_RECORD_CLUSTER_OFFSET, new_cluster);
        let note_index = records.len();
        records.push(note);
        slots.push((region_index, note_index, last_rest_start, 0x5D, true));

        let mut track_object = base_track_object.clone();
        put_u32_le(&mut track_object, LOGIC_RECORD_HEADER + 0x08, new_link);
        let object_ordinal = track_object_ordinal + step;
        put_u32_le(
            &mut track_object,
            0x10,
            LOGIC_OWNER_DONOR_ORDINAL_BASE | ((object_ordinal as u32) << 16),
        );
        track_object[LOGIC_RECORD_HEADER + 0x18 + 15] =
            track_object[LOGIC_RECORD_HEADER + 0x18 + 15].wrapping_add(step as u8);
        records.push(track_object);

        let mut row = base_row.clone();
        put_u32_le(
            &mut row,
            0x10,
            LOGIC_OWNER_DONOR_ORDINAL_BASE | ((master_ordinal + step - 1) as u32) << 16,
        );
        put_u32_le(&mut row, LOGIC_RECORD_HEADER + 0x08, new_link);
        put_u32_le(
            &mut row,
            LOGIC_TRACK_ROW_CHANNEL_OFFSET,
            new_link.saturating_mul(0x0001_0000),
        );
        row[LOGIC_RECORD_HEADER + 0x18 + 15] =
            row[LOGIC_RECORD_HEADER + 0x18 + 15].wrapping_add(step as u8);
        new_rows.push(row);

        let mut envi = base_envi.clone();
        put_u32_le(
            &mut envi,
            LOGIC_RECORD_CLUSTER_OFFSET,
            new_link.saturating_mul(0x0001_0000),
        );
        records.push(envi);

        let mut event = base_event.clone();
        put_u32_le(&mut event, LOGIC_PLACEMENT_LINK_ID_OFFSET, new_link);
        event[LOGIC_PLACEMENT_TRACK_OFFSET] = (master_ordinal as u8).saturating_add(step as u8);
        put_u32_le(&mut event, LOGIC_PLACEMENT_REGION_OFFSET, new_cluster >> 16);
        new_events.extend_from_slice(&event);
    }
    new_events.extend_from_slice(&tail);

    records.splice(master_index..master_index, new_rows);
    for (region_index, note_index, _, _, _) in slots.iter_mut() {
        if *region_index >= master_index {
            *region_index += extra;
        }
        if *note_index >= master_index {
            *note_index += extra;
        }
    }

    let master_index = records.iter().position(|record| {
        record.get(..4) == Some(b"karT".as_slice())
            && owned_record_cluster(record) == LOGIC_ARRANGE_CLUSTER
            && record.len() == LOGIC_RECORD_HEADER + 58
            && record.get(LOGIC_RECORD_HEADER) == Some(&3)
    });
    let master_index = some_or_return!(master_index, false);
    put_u32_le(
        &mut records[master_index],
        0x10,
        LOGIC_OWNER_DONOR_ORDINAL_BASE | (((master_ordinal + extra) as u32) << 16),
    );
    let events_index = records.iter().position(|record| {
        record.get(..4) == Some(LOGIC_SEQUENCE_TAG.as_slice())
            && owned_record_cluster(record) == LOGIC_ARRANGE_CLUSTER
            && owned_payload_u32(record, 0) == Some(LOGIC_ARRANGE_MIDI_MARKER)
    });
    let events_index = some_or_return!(events_index, false);
    records[events_index] = replace_record_payload(&records[events_index], &new_events);
    true
}

/// 用给定记录头（36 字节）替换载荷，并把记录头的载荷长度改写为实际值。
fn replace_record_payload(record: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut out = record[..LOGIC_RECORD_HEADER].to_vec();
    out.extend_from_slice(payload);
    put_u32_le(&mut out, LOGIC_RECORD_SIZE_OFFSET, payload.len() as u32);
    out
}

/// 用**给定的**根头（供体的 24 字节）+ 记录流拼出 `ProjectData`，只把声明长度改写成实际值。
fn root_document_from_header(header: &[u8], records: &[Vec<u8>]) -> Vec<u8> {
    let payload: usize = records.iter().map(Vec::len).sum();
    let mut out = vec![0u8; LOGIC_ROOT_HEADER + payload];
    out[..LOGIC_ROOT_HEADER].copy_from_slice(&header[..LOGIC_ROOT_HEADER]);
    put_u32_le(&mut out, LOGIC_DECLARED_LENGTH_OFFSET, payload as u32);
    let mut at = LOGIC_ROOT_HEADER;
    for entry in records {
        out[at..at + entry.len()].copy_from_slice(entry);
        at += entry.len();
    }
    out
}

/// 供体路线的 `ProjectData` + 实际映射的轨道数（`MetaData.plist` 的 `NumberOfTracks`）。
fn donor_project_data(project: &YebanProjectV1) -> (LogicProjectData, usize) {
    let mut builder = LogicBuilder::new();
    match donor_splice(project) {
        Some(splice) => {
            builder.write_donor_losses(project, &splice);
            let bytes = root_document_from_header(&splice.header, &splice.records);
            (
                LogicProjectData {
                    bytes,
                    losses: builder.losses,
                    mapped_regions: splice.mapped_regions,
                    mapped_notes: splice.mapped_notes,
                },
                splice.mapped_tracks,
            )
        }
        None => {
            let template = donor_template_for(project);
            let mut data = project_data(project);
            data.losses.insert(
                0,
                LogicLoss {
                    entity: project_entity(project),
                    reason: format!(
                        "{LOSS_NOT_EQUIVALENT_PREFIX} 供体 `ProjectData` 的形状与本模块钉住的实测不符\
                         （{}：{} 字节 / {} 条记录 / 被摆放 region 的对象号 {:#010x}）⇒ 本次退回自研写入器，\
                         产物**不含**供体的通道簇",
                        template.label,
                        template.byte_len,
                        template.record_count,
                        template
                            .regions
                            .first()
                            .map_or(0, |(cluster, _, _, _)| *cluster)
                    ),
                },
            );
            (data, 0)
        }
    }
}

/// 供体路线的 `ProjectData`：**供体的通道簇** + 我们的拍号 / 速度 / region 名 / 音符。
#[must_use]
pub fn project_data_from_donor(project: &YebanProjectV1) -> LogicProjectData {
    donor_project_data(project).0
}

/// 供体路线的 bundle（四个文件），`MetaData.plist` 的 `NumberOfTracks` = **实际映射**的轨道数。
#[must_use]
pub fn build_bundle_from_donor(
    project: &YebanProjectV1,
    alternative: &str,
    variant_name: &str,
) -> LogicBundle {
    let (data, mapped_tracks) = donor_project_data(project);
    assemble_bundle(project, alternative, variant_name, data, mapped_tracks)
}

/* ------------------------------------------------------------------ *
 * 记录构造
 * ------------------------------------------------------------------ */

/// 逐记录拼 `ProjectData`。
struct LogicBuilder {
    records: Vec<Vec<u8>>,
    losses: Vec<LogicLoss>,
    mapped_regions: usize,
    mapped_notes: usize,
    next_cluster: u32,
}

impl LogicBuilder {
    fn new() -> Self {
        Self {
            records: Vec::new(),
            losses: Vec::new(),
            mapped_regions: 0,
            mapped_notes: 0,
            next_cluster: 1,
        }
    }

    fn loss(&mut self, entity: String, reason: String) {
        self.losses.push(LogicLoss { entity, reason });
    }

    fn write_project_losses(&mut self, project: &YebanProjectV1) {
        let entity = project_entity(project);
        self.loss(entity.clone(), LOGIC_OPEN_SCOPE_CAVEAT.to_owned());
        self.loss(entity.clone(), TRACK_OBJECTS_UNMAPPED.to_owned());
        self.loss(entity.clone(), REGION_PLACEMENT_UNMAPPED.to_owned());
        self.loss(entity.clone(), REGION_TIMING_CAVEAT.to_owned());
        self.loss(entity.clone(), REGION_PAYLOAD_CAVEAT.to_owned());
        self.loss_meta_data_key(&entity);
        self.loss_tempo_quantisation(&entity, project.bpm);
        self.loss_missing_key(&entity, project.tracks.len());
        self.loss(
            entity.clone(),
            format!(
                "{LOSS_UNMAPPED_PREFIX} 真实工程的另外三个 alternative 文件\
                 （`WindowImage.jpg`、`DisplayStateArchive`、`Undo Data.nosync`）不写 —— \
                 它们是不透明二进制/缩略图，本切片不伪造"
            ),
        );
        for (name, role) in MISSING_CHUNK_FAMILIES {
            self.loss(
                entity.clone(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 真实工程的 chunk 家族 `{name}`（落盘字节 `{}`）\
                     没有写入 —— {role}",
                    stored_chunk_tag(name)
                ),
            );
        }
        self.loss(entity.clone(), CONTAINER_HEADER_CAVEAT.to_owned());
        self.write_container_losses(&entity, project);
    }

    /// 工程级容器（段落 / 场景 / 片段池 / 资产 / 路由边）里**没有 Logic 侧对应物**的那些。
    fn write_container_losses(&mut self, entity: &str, project: &YebanProjectV1) {
        let mut unmapped_containers: Vec<(&str, usize)> = Vec::new();
        if !project.sections.is_empty() {
            unmapped_containers.push(("段落 sections", project.sections.len()));
        }
        if !project.scenes.is_empty() {
            unmapped_containers.push(("场景 scenes", project.scenes.len()));
        }
        if !project.clip_pool.is_empty() {
            unmapped_containers.push(("片段池 clip_pool", project.clip_pool.len()));
        }
        if !project.assets.is_empty() {
            unmapped_containers.push(("资产索引 assets", project.assets.len()));
        }
        if !project.routing_graph.edges.is_empty() {
            unmapped_containers.push(("路由边 routing_graph", project.routing_graph.edges.len()));
        }
        for (name, count) in unmapped_containers {
            self.loss(
                entity.to_owned(),
                format!("{LOSS_UNMAPPED_PREFIX} {name} 共 {count} 条没有 Logic 侧对应物 ⇒ 不导出"),
            );
        }
    }

    /// 一条轨道的**非 region** 属性（混音 / 设备 / 宏 / 自动化 / 色标 / `folder_id`）。
    fn write_track_caveats(&mut self, entity: &str, track: &TrackV3) {
        if track.volume_db != 0.0 || track.pan != 0.0 || track.mute || track.solo || track.solo_safe
        {
            self.loss(
                entity.to_owned(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 轨道混音（volume_db={} / pan={} / mute={} / solo={} / \
                     solo_safe={}）不在本切片子集内 ⇒ 只导出 region 与音符",
                    track.volume_db, track.pan, track.mute, track.solo, track.solo_safe
                ),
            );
        }
        if !track.devices.is_empty() {
            self.loss(
                entity.to_owned(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 设备链 {} 个（{}）没有 Logic 侧的 AU/插件对象 ⇒ 不导出",
                    track.devices.len(),
                    track
                        .devices
                        .iter()
                        .map(|device| device.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
        }
        if !track.macros.is_empty() {
            self.loss(
                entity.to_owned(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 宏 {} 个没有 Logic 侧对应物 ⇒ 不导出",
                    track.macros.len()
                ),
            );
        }
        if !track.automation_lanes.is_empty() {
            self.loss(
                entity.to_owned(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 自动化泳道 {} 条（Logic 的自动化是另一族 chunk）⇒ 不导出",
                    track.automation_lanes.len()
                ),
            );
        }
        if let Some(color) = &track.color {
            self.loss(
                entity.to_owned(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 轨道色标 {color} 的 Logic 整数编码不在仓库内 ⇒ 不导出"
                ),
            );
        }
        if track.folder_id.is_some() {
            self.loss(
                entity.to_owned(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} `folder_id`（仅界面折叠语义）没有 Logic 侧表示 ⇒ 不导出"
                ),
            );
        }
    }

    /// `MetaData.plist` 里的夜半扩展键这条（两条路线共用同一句）。
    fn loss_meta_data_key(&mut self, entity: &str) {
        self.loss(
            entity.to_owned(),
            format!(
                "{LOSS_NOT_EQUIVALENT_PREFIX} `{}` 是夜半写进 MetaData.plist 的**扩展键**，\
                 用于让整张损失表随文件走；Logic 忽略未知 plist 键这件事在本机未验证",
                META_DATA_LOSS_KEY
            ),
        );
    }

    /// 速度是 `u32` 的 `round(bpm × 10000)`，写不下的精度必须说出来。
    fn loss_tempo_quantisation(&mut self, entity: &str, bpm: f64) {
        let quantised = (bpm * 10_000.0).round() / 10_000.0;
        if (quantised - bpm).abs() > f64::EPSILON {
            self.loss(
                entity.to_owned(),
                format!(
                    "{LOSS_NOT_EQUIVALENT_PREFIX} 速度 {bpm} BPM 以 `round(bpm × 10000)` 整数写入，\
                     回读为 {quantised} BPM（差 {}）",
                    quantised - bpm
                ),
            );
        }
    }

    /// 调性三键刻意不写这条。
    fn loss_missing_key(&mut self, entity: &str, tracks: usize) {
        self.loss(
            entity.to_owned(),
            format!(
                "{LOSS_UNMAPPED_PREFIX} 调性（`SongKey`/`SongGenderKey`/`SignatureKey`）\
                 刻意不写 —— 夜半工程没有调性字段，写 \"C\"/\"major\" 等于替作者声明（工程 {tracks} 轨）"
            ),
        );
    }

    /// 供体路线的损失表：**逐族**说明哪些记录是供体的、哪些是我们的、哪些没写。
    fn write_donor_losses(&mut self, project: &YebanProjectV1, splice: &DonorSplice) {
        let entity = project_entity(project);
        let template = splice.template;
        let three_track = template.capacity >= LOGIC_OWNER_DONOR_3T_TRACK_CAPACITY;
        self.loss(
            entity.clone(),
            if template.owner_supplied {
                if three_track {
                    LOGIC_OPEN_SCOPE_CAVEAT_OWNER_DONOR_3T.to_owned()
                } else {
                    LOGIC_OPEN_SCOPE_CAVEAT_OWNER_DONOR.to_owned()
                }
            } else {
                LOGIC_OPEN_SCOPE_CAVEAT.to_owned()
            },
        );
        if template.owner_supplied {
            self.loss(
                entity.clone(),
                if three_track {
                    owner_donor_three_track_provenance(template)
                } else {
                    owner_donor_provenance(template)
                },
            );
        } else {
            self.loss(
                entity.clone(),
                format!(
                    "{LOSS_NOT_EQUIVALENT_PREFIX} 本次产物是**供体克隆**：`ProjectData` 的 {} 条记录里只有 \
                     {} 条被改动（全局拍号 `qSvE`、全局速度 `qSvE`、被摆放 region 的 `qeSM` 名字、该 region \
                     的配对音符 `qSvE`），其余 {} 条**逐字节是供体的** —— 供体 = \
                     `jonkubis/logicproformatwriter` 的 Logic 夹具 `F0_baseline`（MIT，\
                     Copyright (c) 2026 Jon Kubis），sha256 `{}`，{} 字节，根头版本码 {:#06x}",
                    LOGIC_DONOR_RECORD_COUNT,
                    LOGIC_DONOR_PATCHED_RECORDS,
                    LOGIC_DONOR_RECORD_COUNT - LOGIC_DONOR_PATCHED_RECORDS,
                    LOGIC_DONOR_SHA256,
                    LOGIC_DONOR_PROJECT_DATA_BYTES,
                    LOGIC_DONOR_VERSION_CODE
                ),
            );
        }
        self.loss(entity.clone(), NOTE_EVENT_SHAPE_CAVEAT.to_owned());
        for (name, count) in template.families {
            self.loss(
                entity.clone(),
                format!(
                    "{LOSS_NOT_EQUIVALENT_PREFIX} chunk 家族 `{name}`（落盘字节 `{}`）由供体**原样携带** \
                     {count} 条 —— 它描述的是供体的工程（{}），\
                     不是我们的；本模块没有逐字段对账",
                    stored_chunk_tag(name),
                    template.carried_phrase
                ),
            );
        }
        if template.owner_supplied {
            self.write_owner_donor_caveats(&entity, project, splice);
        } else {
            self.loss(
                entity.clone(),
                format!(
                    "{LOSS_NOT_EQUIVALENT_PREFIX} `gnoS`（`Song`）载荷 {} 字节由供体原样携带（compact 形态）：\
                     它内嵌的初始速度三连（实测 1,200,000 = `round(120 × 10000)` 在载荷 {}）**没有**改成\
                     我们的 {} BPM —— 参考实现（§10.4）记 compact base 的速度/拍号写入器只动独立的 `qSvE`、\
                     从不动 `gnoS`；它为 settled 模板给的槽位 `+0x92`/`+0xEA`/`+0x3A6` 在供体里实测**全是 0**\
                     （compact 布局不同，因此没有可复用的规则）",
                    LOGIC_DONOR_SONG_PAYLOAD_BYTES,
                    LOGIC_DONOR_SONG_TEMPO_OFFSETS
                        .iter()
                        .map(|offset| format!("`+{offset:#04x}`"))
                        .collect::<Vec<_>>()
                        .join("/"),
                    project.bpm
                ),
            );
            self.loss(
                entity.clone(),
                format!(
                    "{LOSS_NOT_EQUIVALENT_PREFIX} 被摆放 region 的 `qeSM` 载荷除名字字段外的其余字节是供体的，\
                     且这条 region **故意**仍按旧行为写（名字在容量内**原地**写、记录长度不变）：载荷长 {} 保持\
                     不变，名字之后第一个非零字段在载荷 `{:#04x}`，名字字段的原地容量因此是 {} 字节。**为什么\
                     不按本轮实测的变长名字重建**：这条 region 的 `rest+{:#04x}` 链接 id 实测为 **0**（没有任何\
                     摆放事件引用它），而这份 527 条记录的产物是**单 MIDI 轨路线唯一被 Logic Pro 12.2 打开过**\
                     的字节（sha256 `{LOGIC_OPENED_SINGLE_TRACK_SHA256}`；另外两条打开实测属于负责人供体\
                     路线）—— 为一个没有观测到后果的差异改它，等于毁掉那条打开实测。它的名字补位差异因此\
                     只登记、不修。（负责人供体路线的 region 链接 id 非 0，走变长重建。）",
                    LOGIC_DONOR_REGION_PAYLOAD_BYTES,
                    LOGIC_DONOR_REGION_FIRST_OTHER_FIELD,
                    LOGIC_DONOR_REGION_FIRST_OTHER_FIELD - LOGIC_REGION_NAME_PAYLOAD_OFFSET - 2,
                    LOGIC_REGION_LINK_ID_FROM_REST,
                ),
            );
            if splice.name_truncated {
                self.loss(
                    entity.clone(),
                    format!(
                        "{LOSS_NOT_EQUIVALENT_PREFIX} region 名超过供体名字字段的原地容量 {} 字节，\
                         已按 UTF-8 边界截断（移动名字之后的供体字节比截断更坏）",
                        LOGIC_DONOR_REGION_FIRST_OTHER_FIELD - LOGIC_REGION_NAME_PAYLOAD_OFFSET - 2
                    ),
                );
            }
            if splice.clamped {
                self.loss(
                    entity.clone(),
                    format!(
                        "{LOSS_NOT_EQUIVALENT_PREFIX} 有音符的 tick 超出 `u32` 能表示的范围\
                         （起始 = 摆放 + 音符 + {}），已饱和到 u32::MAX ⇒ 相对位置不再可信",
                        LOGIC_NOTE_ORIGIN_TICKS
                    ),
                );
            }
            self.loss(
                entity.clone(),
                format!(
                    "{LOSS_NOT_EQUIVALENT_PREFIX} region 的**摆放**与自身起点都是供体的：编排 `qSvE`\
                     （对象号 `0x00080000`）里那两条 `20 00 00 00` 事件（位置 `+0x04` = 34560）与 region \
                     `qeSM` 记录内 `+0x11c` = 0（第 1 小节）都没动；我们保留供体的第 1 小节摆放，把音符写成 \
                     `{} + 绝对 tick`（实测语义：音符位置是 region 相对的，region 的绝对位置只由摆放与 \
                     `qeSM +0x11c` 表达）。region 记录内 `+0x78` 的长度字段实测为 0，与 `quiet` 的两条含音符 \
                     region 相同，因此没有改；由此 region 的音符从第 1 小节起算，而不是从我们摆放的 {} tick \
                     起算（那一条没有可供体结构承载）",
                    LOGIC_NOTE_ORIGIN_TICKS,
                    splice.mapped_start_tick
                ),
            );
        }
        self.loss_meta_data_key(&entity);
        self.loss_tempo_quantisation(&entity, project.bpm);
        self.loss_missing_key(&entity, project.tracks.len());
        self.loss(
            entity.clone(),
            format!(
                "{LOSS_UNMAPPED_PREFIX} 真实工程的另外三个 alternative 文件\
                 （`WindowImage.jpg`、`DisplayStateArchive`、`Undo Data.nosync`）不写 —— \
                 它们是不透明二进制/缩略图，本切片不伪造"
            ),
        );
        self.write_container_losses(&entity, project);
        let inventory = donor_inventory();
        if splice.mapped_regions < midi_track_count(project) {
            self.write_donor_activation_loss(&entity, project, splice.template, inventory.as_ref());
        }
        self.write_donor_track_losses(project, splice, inventory.as_ref());
    }

    /// 负责人供体特有的 `非等价:` 逐条登记：**这一份**供体量出来的读数，不套 MIT 那份的常量。
    fn write_owner_donor_caveats(
        &mut self,
        entity: &str,
        project: &YebanProjectV1,
        splice: &DonorSplice,
    ) {
        let template = splice.template;
        let parsed = donor_records(template.bytes).ok();
        let song_bytes = parsed
            .as_deref()
            .and_then(|records| records.iter().find(|record| record.tag == LOGIC_SONG_TAG))
            .map_or(0, |record| record.payload().len());
        self.loss(
            entity.to_owned(),
            format!(
                "{LOSS_NOT_EQUIVALENT_PREFIX} `gnoS`（`Song`）载荷 {song_bytes} 字节由负责人供体**原样携带**、\
                 一个字节都没改：本模块没有反推它内嵌的正文（含它自己的初始速度/拍号三连），因此它说的\
                 还是**供体**的速度与拍号；我们只写独立的 `qSvE`（拍号 / 速度各一条）。参考实现（§10.4）\
                 对 compact 形态也只动独立的 `qSvE`。本工程 {bpm} BPM。",
                bpm = project.bpm
            ),
        );
        for (index, (cluster, payload_bytes, rest_start, first_other)) in
            template.regions.iter().enumerate()
        {
            let carrier = if index < splice.mapped_regions {
                "本 region 承载了我们的一条轨道：它的 `qeSM` 被**按实测重建**（`[0x00..0x0f]\
                 [u16 名字字节数][名字][补到偶数][供体 rest 原样]`，载荷长度随名字变化），配对音符 `qSvE` 的\
                 **载荷**被替换；`rest` 的字节只整体平移、一个都没改"
            } else {
                "本 region 保持供体原样（没有第 N 条轨道要映射到这里）"
            };
            let rest = parsed
                .as_deref()
                .and_then(|records| {
                    records
                        .iter()
                        .find(|record| record.tag == LOGIC_REGION_TAG && record.cluster == *cluster)
                })
                .map_or(String::new(), |record| {
                    format!(
                        "载荷 `+0x08` 的实测字 `{:#010x}`、`+0x0c` 的 `{:#010x}`；供体 `rest` 从载荷 \
                         `{rest_start:#04x}` 起、长 {} 字节，`rest+{LOGIC_REGION_LENGTH_FROM_REST:#04x}` 是 \
                         region 自身长度、`rest+{LOGIC_REGION_LINK_ID_FROM_REST:#04x}` 是摆放事件引用的链接 id",
                        record.u32_at(0x24 + 0x08).unwrap_or(0),
                        record.u32_at(0x24 + 0x0c).unwrap_or(0),
                        payload_bytes - rest_start,
                    )
                });
            self.loss(
                entity.to_owned(),
                format!(
                    "{LOSS_NOT_EQUIVALENT_PREFIX} 第 {} 条轨道 region（对象号 `{cluster:#010x}`）的 `qeSM` \
                     供体载荷 {payload_bytes} 字节、名字之后第一个非零字段在载荷 `{first_other:#04x}`；\
                     名字之前（`+0x00` 起 `70 03 01 00`）的字节是供体的（{rest}）—— {carrier}",
                    index + 1
                ),
            );
        }
        if splice.clamped {
            self.loss(
                entity.to_owned(),
                format!(
                    "{LOSS_NOT_EQUIVALENT_PREFIX} 有音符的 tick 超出 `u32` 能表示的范围\
                     （起始 = 摆放 + 音符 + {}），已饱和到 u32::MAX ⇒ 相对位置不再可信",
                    LOGIC_NOTE_ORIGIN_TICKS
                ),
            );
        }
        self.loss(
            entity.to_owned(),
            format!(
                "{LOSS_NOT_EQUIVALENT_PREFIX} region 的**摆放**与自身起点都是供体的：编排区 `qSvE`\
                 （对象号 `0x0004_0000`）里的摆放事件与每条 region `qeSM` 记录内 `+0x11c` 的自身起点\
                 都没动；我们保留供体的摆放，把音符写成 `{} + 绝对 tick`（实测语义：音符位置是 region \
                 相对的，region 的绝对位置只由摆放与 `qeSM +0x11c` 表达）⇒ region 的音符从供体的第 1 \
                 小节起算，而不是从我们摆放的 {} tick 起算（那一条没有可供体结构承载）",
                LOGIC_NOTE_ORIGIN_TICKS, splice.mapped_start_tick
            ),
        );
        if template.capacity >= LOGIC_OWNER_DONOR_3T_TRACK_CAPACITY {
            self.loss(
                entity.to_owned(),
                format!(
                    "{LOSS_NOT_EQUIVALENT_PREFIX} **通道槽激活已实施的那一半**（3 轨路线）：所选供体自带 {} 条\
                     **已绘制**的轨道槽（实测：`MetaData.plist NumberOfTracks` = {}，`Trak` 对象号 \
                     `0x0004_0000` 的非 0 载荷 {} 条 − 1 条 master = {} 条编排轨行，配 {} 个 region 三元组），\
                     本次映射了 {} 条。第 3 个槽是供体的 `control track` region（对象号 `0x001c_0000`）：\
                     它在供体里 0 条音符（Logic 自己的 `.mid` 里那条 `MTrk` 的 note-on = 0），本模块把我们的\
                     第 3 条轨写进去 —— 这是**可填槽**的结构用法，**不是**供体自带第 3 条音符轨的证据。\
                     2 轨 ↔ 3 轨两份供体实测出的「多一个槽」差是 \
                     {LOGIC_OWNER_DONOR_3T_ACTIVATION_RECORDS} 条记录 / \
                     {LOGIC_OWNER_DONOR_3T_ACTIVATION_BYTES} 字节（家族条数：`AuCU` +3、`Trak` +2、\
                     `Envi` +1、`MSeq` +1、`EvSq` +1）；其中**结构增量**逐条 = \
                     {LOGIC_OWNER_DONOR_3T_GATE_BYTES} 字节（`Trak` +2 = 130、`Envi` +1 = 519、\
                     `EvSq` +1 = 292、`MSeq` +1 = 347、`AuCU` +3 = 48,672），其余 5,258 字节是内容差异\
                     （`Song` +40、`GenM` −343、工程名 +6、`AuCO` +16、既有 `AuCU` 载荷漂移 +5,539）。\
                     两份供体的 `up:` / `down:` 音符载荷逐字节相同（16,592 + 12,448 字节），因此音符内容\
                     没有参与这条差分。**未证实的字段**（因此留供体的值、不改）：`AuCO` 载荷 `+0xcc` 的 16 \
                     字节 time-UUID、`+0x06`/`+0x51`/`+0x80` 三个随槽变化的字节、3 条 `AuCU` 通道条状态\
                     （插件/发送/音量，含 48,116 字节的大件）的语义、`Envi` 环境对象的 483 字节、`GenM` 的\
                     轨道状态 JSON、以及 `Trak` 编排轨行载荷里 `u16@+0x02`/`u32@+0x08`/`u32@+0x28`/16 字节 \
                     time-UUID 的含义 —— 它们的**用途未证实**，本模块只原样携带（或对多出来的轨道**不写**）。",
                    template.capacity,
                    template.capacity,
                    template.capacity + 1,
                    template.capacity,
                    template.regions.len(),
                    splice.mapped_regions,
                ),
            );
            if splice.mapped_regions > template.regions.len() {
                self.loss(
                    entity.to_owned(),
                    format!(
                        "{LOGIC_DYNAMIC_SLOT_CAVEAT} —— 本次映射 {} 条，其中 {} 条使用克隆槽（第 4 条起）",
                        splice.mapped_regions,
                        splice.mapped_regions - template.regions.len()
                    ),
                );
            }
            return;
        }
        self.loss(
            entity.to_owned(),
            format!(
                "{LOSS_NOT_EQUIVALENT_PREFIX} **通道槽激活已实施的那一半**：所选供体自带 {} 条**已绘制**的\
                 轨道槽（实测：`MetaData.plist NumberOfTracks` = {}，`Trak` 对象号 `0x0004_0000` 的非 0 \
                 载荷 {} 条 − 1 条 master = {} 条编排轨行，配 {} 个 region 三元组），本次映射了 {} 条。\
                 负责人供体对（1 轨 181,105 字节 / 494 条 ↔ 2 轨 227,309 字节 / 507 条）实测出的「多一条\
                 轨道」差是 {LOGIC_OWNER_DONOR_ACTIVATION_RECORDS} 条记录 / \
                 {LOGIC_OWNER_DONOR_ACTIVATION_BYTES} 字节：`AuCU` +8、`Trak` +2、`Envi` +1、`MSeq` +1、\
                 `EvSq` +1，其中 `AuCO` 载荷 {LOGIC_OWNER_DONOR_AUCO_FREE_BYTES} → \
                 {LOGIC_OWNER_DONOR_AUCO_ACTIVE_BYTES}（+{LOGIC_OWNER_DONOR_ACTIVATION_TAIL_BYTES} 字节）\
                 把空闲乐器槽变成已激活。**未证实的字段**（因此留供体的值、不改）：`AuCO` 载荷 `+0xcc` 的 \
                 16 字节 time-UUID、`+0x06`/`+0x51`/`+0x80` 三个随槽变化的字节、8 条 `AuCU` 通道条状态\
                 （插件/发送/音量，含 24,432 字节的大件）的语义、`Envi` 环境对象的 475 字节、`GenM` 的\
                 轨道状态 JSON、以及 `Trak` 编排轨行载荷里 `u16@+0x02`/`u32@+0x08`/`u32@+0x28`/16 字节 \
                 time-UUID 的含义 —— 它们的**用途未证实**，本模块只原样携带（或对多出来的轨道**不写**）。",
                template.capacity,
                template.capacity,
                template.capacity + 1,
                template.capacity,
                template.capacity,
                splice.mapped_regions,
            ),
        );
    }

    /// **槽激活的登记**：`capacity` 条以内**一个字都不加**（激活由所选供体自带）。
    fn write_donor_activation_loss(
        &mut self,
        entity: &str,
        project: &YebanProjectV1,
        template: &DonorTemplate,
        inventory: Option<&LogicDonorInventory>,
    ) {
        let midi_tracks = midi_track_count(project);
        if midi_tracks <= template.capacity {
            return;
        }
        if template.owner_supplied {
            let extra = midi_tracks - template.capacity;
            if template.capacity >= LOGIC_OWNER_DONOR_3T_TRACK_CAPACITY {
                self.loss(
                    entity.to_owned(),
                    format!(
                        "{LOGIC_ACTIVATION_UNMAPPED} —— 本工程有 {midi_tracks} 条 `TrackKind::Midi` 轨，所选供体\
                         （{}）自带的**已绘制**轨道槽是 {} 条 ⇒ 多出来的 {extra} 条没有槽。**原因不是「没时间」**：\
                         负责人供体对目前只覆盖 `1 轨 → 2 轨`（13 条记录 / 46,204 字节）与 \
                         `2 轨 → 3 轨`（{LOGIC_OWNER_DONOR_3T_ACTIVATION_RECORDS} 条记录 / \
                         {LOGIC_OWNER_DONOR_3T_ACTIVATION_BYTES} 字节，结构增量 \
                         {LOGIC_OWNER_DONOR_3T_GATE_BYTES} 字节）这两件事；**第 4 个槽的配方没有实测** —— \
                         仓库里没有一份 4 轨供体，因此无法把「第 4 条轨道的编排行 / region 三元组 / `Envi` / \
                         `AuCU` 组合」从字节里量出来。本模块**不发明**它，只把多出来的轨道逐条登记\
                         （见 `track:` 条目）。要解锁 4 轨：需要负责人再提供一份 **4 轨** `.logicx`（同一个\
                         Logic 版本、最好与 3 轨那份只差一条轨道）＋ Logic 自己导出的 `.mid`，然后按 \
                         `HD-52` 的同一套判据量 `3 轨 → 4 轨` 的家族条数与字节差。",
                        template.label,
                        template.capacity,
                    ),
                );
                return;
            }
            let free_slots = LOGIC_OWNER_DONOR_FREE_INSTRUMENT_SLOTS;
            self.loss(
                entity.to_owned(),
                format!(
                    "{LOGIC_ACTIVATION_UNMAPPED} —— 本工程有 {midi_tracks} 条 `TrackKind::Midi` 轨，所选供体\
                     （{}）自带的**已绘制**轨道槽是 {} 条 ⇒ 多出来的 {extra} 条没有槽。**原因不是「没时间」**：\
                     负责人供体对只覆盖 `1 轨 → 2 轨` 这一件事，第 3 条轨道需要的**另一半**在测量里没有：\
                     ① 通道混音那一半**有货** —— 2 轨供体仍有 {} 个空闲的预分配乐器槽（槽字节 {}，`AuCO` 载荷 \
                     {LOGIC_OWNER_DONOR_AUCO_FREE_BYTES} 字节），「激活一个槽」的字节配方也实测了\
                     （载荷 {LOGIC_OWNER_DONOR_AUCO_FREE_BYTES} → {LOGIC_OWNER_DONOR_AUCO_ACTIVE_BYTES} 即 \
                     +{LOGIC_OWNER_DONOR_ACTIVATION_TAIL_BYTES} 字节、新出现 \
                     {LOGIC_OWNER_DONOR_ACTIVATION_AUCU_RECORDS} 条 `AuCU` 与 \
                     {LOGIC_OWNER_DONOR_ACTIVATION_ENVI_RECORDS} 条 `Envi`）；② **编排轨行那一半没有货** —— \
                     一条能画出来的轨道还需要 `Trak`（对象号 `0x0004_0000`）的**一行**，而实测的差分显示 \
                     Logic 加一行时把整张表**重写**了：原有行的载荷 `u16@+0x02` 从 21 变成 20、名次从 0 挪到 \
                     1、master 行的名次从 1 挪到 2、新行的 `u32@+0x28` = `0x0c100000`（旧行是 `0x4c100020`），\
                     每行还带一个 16 字节 time-UUID；③ 同样地 `GenM` 的轨道状态 JSON 从 160 字节长到 503 字节\
                     （+343），其模式未反推。⇒ 本模块**不发明**第 3 条轨道的编排行 / region 三元组 / 状态 \
                     JSON，只把多出来的轨道逐条登记（见 `track:` 条目）。多出来的第 k 条轨道对应的空闲乐器槽\
                     （实测，按 k 升序）：{}",
                    template.label,
                    template.capacity,
                    free_slots.len(),
                    free_slots
                        .iter()
                        .map(|slot| format!("{slot:#04x}"))
                        .collect::<Vec<_>>()
                        .join("/"),
                    free_slots
                        .iter()
                        .enumerate()
                        .map(|(index, slot)| format!("k={} ⇒ {slot:#04x}", index + 1))
                        .collect::<Vec<_>>()
                        .join("、"),
                ),
            );
            return;
        }
        let inventory = some_or_return!(inventory);
        let plan = some_or_return!(slot_plan_from(project, inventory));
        if plan.slots_to_activate == 0 {
            return;
        }
        let indices = plan
            .new_channel_indices
            .iter()
            .map(|index| format!("{index:#010x}"))
            .collect::<Vec<_>>()
            .join("/");
        let slots = plan
            .new_slot_bytes
            .iter()
            .map(|slot| format!("{slot:#04x}"))
            .collect::<Vec<_>>()
            .join("/");
        let (table2, table3) = inventory.registry_tables_2_and_3_present;
        self.loss(
            entity.to_owned(),
            format!(
                "{LOGIC_ACTIVATION_UNMAPPED} —— 本工程有 {} 条 `TrackKind::Midi` 轨，供体的编排轨容量是 \
                 {} 条 ⇒ 要激活 {} 个槽：索引 {}（槽字节 {}）。实测读数（单位：条 / 字节）：供体记录 {}、\
                 `ivnE` {}、够长的 `OCuA` 混音条 {}（其中 `@0xbd` 16 字节全 0 的 **{}**）、\
                 `karT` 非空行 {}/{}（`0x0004_0000` 编排行 / `0x0008_0000` 每槽一条）、\
                 `gnoS @0x80` = {:#010x}（低 16 位是哨兵，取索引时必须屏蔽）、`gnoS @0xf4>>16` = {}、\
                 会话中段 `CONST_A` = {}、注册表 Table 1 {} 行、Table 2/3（记录内 {:#06x}/{:#06x} ⇒ 载荷 \
                 {:#06x}/{:#06x}）落在 `gnoS` 载荷内 = {}/{}",
                plan.midi_tracks,
                plan.capacity,
                plan.slots_to_activate,
                indices,
                slots,
                inventory.records,
                inventory.channel_records,
                inventory.mixer_strips,
                inventory.zero_uuid_strips,
                inventory.arrange_rows,
                inventory.per_slot_track_objects,
                inventory.max_channel_index,
                inventory.track_count_field,
                inventory
                    .session_const_a
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<Vec<_>>()
                    .join(""),
                inventory.registry_table_1_rows,
                LOGIC_SONG_REGISTRY_TABLE_2_OFFSET,
                LOGIC_SONG_REGISTRY_TABLE_3_OFFSET,
                LOGIC_SONG_REGISTRY_TABLE_2_OFFSET - LOGIC_RECORD_HEADER,
                LOGIC_SONG_REGISTRY_TABLE_3_OFFSET - LOGIC_RECORD_HEADER,
                table2,
                table3,
            ),
        );
    }

    /// 供体路线里**每一条夜半轨道**的登记：被映射的那些登记非 region 属性，其余整条登记为未映射。
    fn write_donor_track_losses(
        &mut self,
        project: &YebanProjectV1,
        splice: &DonorSplice,
        inventory: Option<&LogicDonorInventory>,
    ) {
        let template = splice.template;
        let mut midi_seen = 0usize;
        for track in project.tracks.values() {
            let entity = format!("track:{}#{}", track.name, track.id.to_canonical_string());
            if track.kind == TrackKind::Midi {
                midi_seen += 1;
            }
            if splice.mapped_track_ids.contains(&track.id) {
                self.write_track_caveats(&entity, track);
                let midi_placements = track
                    .clips
                    .values()
                    .filter(|placement| {
                        project
                            .clip_pool
                            .get(&placement.clip_id)
                            .is_some_and(|entry| matches!(entry.content, ClipContent::Midi { .. }))
                    })
                    .count();
                if midi_placements > 1 {
                    self.loss(
                        entity.clone(),
                        format!(
                            "{LOSS_UNMAPPED_PREFIX} 所选供体给每条轨道 **1** 个可填的 MIDI region；本轨的 \
                             {midi_placements} 个 MIDI 摆放里只有第 1 个被映射 ⇒ 其余 {} 个不导出",
                            midi_placements - 1
                        ),
                    );
                }
                continue;
            }
            if template.owner_supplied {
                let would_be_slot = if track.kind == TrackKind::Midi
                    && midi_seen > template.capacity
                {
                    let step = midi_seen - template.capacity;
                    if template.capacity >= LOGIC_OWNER_DONOR_3T_TRACK_CAPACITY {
                        format!(
                            "；本条是容量（{} 条）之外的第 {step} 条 ⇒ **第 4 个槽的配方未实测**\
                             （仓库里没有 4 轨供体；已实测的是 `1→2` 与 `2→3` 两段）",
                            template.capacity
                        )
                    } else {
                        match LOGIC_OWNER_DONOR_FREE_INSTRUMENT_SLOTS.get(step - 1) {
                            Some(slot) => format!(
                                "；本条在实测的空闲乐器槽里排第 {step} 号 = 槽字节 {slot:#04x}\
                             （`AuCO` 载荷 {LOGIC_OWNER_DONOR_AUCO_FREE_BYTES} 字节，已激活的同族槽是 \
                             {LOGIC_OWNER_DONOR_AUCO_ACTIVE_BYTES} 字节）"
                            ),
                            None => format!(
                                "；实测的空闲乐器槽只有 {} 个（{}），第 {step} 号没有实测到的槽",
                                LOGIC_OWNER_DONOR_FREE_INSTRUMENT_SLOTS.len(),
                                LOGIC_OWNER_DONOR_FREE_INSTRUMENT_SLOTS
                                    .iter()
                                    .map(|slot| format!("{slot:#04x}"))
                                    .collect::<Vec<_>>()
                                    .join("/"),
                            ),
                        }
                    }
                } else {
                    String::new()
                };
                self.loss(
                    entity,
                    format!(
                        "{LOSS_UNMAPPED_PREFIX} 所选供体（{}）自带 {} 条**已绘制**的编排轨行\
                         （`Trak` 记录头 `+0x08 == 0x0004_0000` 的非 0 载荷 {} 条 − 1 条 master 行 = \
                         `MetaData.plist NumberOfTracks` {}）；我们的轨道（kind={:?}，摆放 {} 条）没有可供体\
                         插槽 ⇒ 整条不导出 —— 参考实现（§10.6.1）的结论是新增通道会重排整个 `OCuA` 通道块，\
                         而实测的差分又显示 Logic 加一行编排轨行时会重写整张表（见本工程那条 project \
                         级「槽激活」登记的逐项读数）{}",
                        template.label,
                        template.capacity,
                        template.capacity + 1,
                        template.capacity,
                        track.kind,
                        track.clips.len(),
                        would_be_slot,
                    ),
                );
                continue;
            }
            let would_be_slot = match (track.kind, inventory) {
                (TrackKind::Midi, Some(inventory)) if midi_seen > inventory.arrange_rows => {
                    let step = (midi_seen - inventory.arrange_rows) as u32;
                    inventory
                        .max_channel_index
                        .checked_add(step.saturating_mul(LOGIC_SLOT_INDEX_STRIDE))
                        .map(|index| {
                            format!(
                                "；本条需要的槽索引是 {index:#010x}（槽字节 {:#04x}）",
                                (index >> 16) as u8
                            )
                        })
                        .unwrap_or_default()
                }
                _ => String::new(),
            };
            self.loss(
                entity,
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 供体只携带 {} 条编排轨行（`Trak` 记录头 `+0x08 == \
                     0x00040000` 的非 0 载荷 2 条 − 1 条 master 行 = `MetaData.plist NumberOfTracks` \
                     {}）；我们的轨道（kind={:?}，摆放 {} 条）没有可供体插槽 ⇒ 整条不导出 —— \
                     参考实现（§10.6.1）的结论是新增通道会重排整个 `OCuA` 通道块，本切片不做插入{}",
                    LOGIC_DONOR_TRACK_COUNT,
                    LOGIC_DONOR_TRACK_COUNT,
                    track.kind,
                    track.clips.len(),
                    would_be_slot,
                ),
            );
        }
    }

    fn write_track(&mut self, project: &YebanProjectV1, track: &TrackV3) {
        let entity = format!("track:{}#{}", track.name, track.id.to_canonical_string());
        match track.kind {
            TrackKind::Audio => {
                self.loss(
                    entity,
                    format!(
                        "{LOSS_UNMAPPED_PREFIX} 音频轨（TrackKind::Audio）没有 Logic 侧的 region \
                         表示 —— 本切片不写 `Media/`，也不写音频 region（摆放 {} 条）",
                        track.clips.len()
                    ),
                );
                return;
            }
            TrackKind::AuxReturn => {
                self.loss(
                    entity,
                    format!(
                        "{LOSS_UNMAPPED_PREFIX} 辅助返回轨（TrackKind::AuxReturn）没有 Logic 侧的 \
                         region 表示 ⇒ 不导出（摆放 {} 条）",
                        track.clips.len()
                    ),
                );
                return;
            }
            TrackKind::Master => {
                self.loss(
                    entity,
                    format!(
                        "{LOSS_UNMAPPED_PREFIX} 主总线轨（TrackKind::Master）不是 Logic 的 region，\
                         本切片不写混音/输出对象 ⇒ 不导出（工程 master_bus_track_id={}）",
                        project.master_bus_track_id.to_canonical_string()
                    ),
                );
                return;
            }
            TrackKind::Midi => {}
        }

        self.write_track_caveats(&entity, track);
        if track.clips.is_empty() {
            self.loss(
                entity,
                format!("{LOSS_UNMAPPED_PREFIX} MIDI 轨没有任何时间轴摆放 ⇒ 不产出 region"),
            );
            return;
        }
        for placement in track.clips.values() {
            self.write_placement(project, track, placement);
        }
    }

    fn write_placement(
        &mut self,
        project: &YebanProjectV1,
        track: &TrackV3,
        placement: &ClipPlacement,
    ) {
        let placement_entity = format!("clip-placement:{}", placement.id.to_canonical_string());
        let Some(entry) = project.clip_pool.get(&placement.clip_id) else {
            self.loss(
                placement_entity,
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 摆放指向的片段池条目 {} 不存在（悬挂引用）⇒ 该摆放不导出",
                    placement.clip_id.to_canonical_string()
                ),
            );
            return;
        };
        let clip_entity = format!("clip:{}#{}", entry.name, entry.id.to_canonical_string());

        match &entry.content {
            ClipContent::Audio { asset, gain_db, .. } => {
                self.loss(
                    clip_entity,
                    format!(
                        "{LOSS_UNMAPPED_PREFIX} 音频片段（资产 {}，增益 {gain_db} dB）没有 Logic 侧 \
                         region 表示，且本切片不写 `Media/` ⇒ 不导出",
                        asset.as_str()
                    ),
                );
            }
            ClipContent::Midi { notes } => {
                let cluster = self.next_cluster;
                self.next_cluster = self.next_cluster.wrapping_add(1);
                let name = if entry.name.is_empty() {
                    track.name.clone()
                } else {
                    entry.name.clone()
                };

                let mut lines: Vec<WrittenNote> = Vec::with_capacity(notes.len());
                let mut clamped = false;
                let mut attr_mask = 0u8;
                let mut affected = 0usize;
                for note in notes.values() {
                    let absolute = placement
                        .start_tick
                        .checked_add(note.start_tick)
                        .and_then(|ticks| ticks.checked_add(LOGIC_NOTE_ORIGIN_TICKS));
                    let start = match absolute.and_then(|ticks| u32::try_from(ticks).ok()) {
                        Some(value) => value,
                        None => {
                            clamped = true;
                            u32::MAX
                        }
                    };
                    let duration = match u32::try_from(note.duration_ticks) {
                        Ok(value) => value,
                        Err(_) => {
                            clamped = true;
                            u32::MAX
                        }
                    };
                    lines.push(WrittenNote {
                        start,
                        duration,
                        pitch: note.pitch,
                        velocity: note.velocity,
                    });
                    let mut note_mask = 0u8;
                    if note.micro_timing_ticks.is_some() {
                        note_mask |= 1 << 0;
                    }
                    if !note.phonemes.is_empty() {
                        note_mask |= 1 << 1;
                    }
                    if !note.pitch_bend_curve.is_empty() {
                        note_mask |= 1 << 2;
                    }
                    if note.probability.is_some() {
                        note_mask |= 1 << 3;
                    }
                    if note.ratchet.is_some() {
                        note_mask |= 1 << 4;
                    }
                    if note.slide.is_some() {
                        note_mask |= 1 << 5;
                    }
                    if note.syllable.is_some() {
                        note_mask |= 1 << 6;
                    }
                    if note.detune_cents.is_some_and(|c| c.is_finite() && c != 0.0) {
                        note_mask |= 1 << 7;
                    }
                    if note_mask != 0 {
                        attr_mask |= note_mask;
                        affected += 1;
                    }
                }
                if clamped {
                    self.loss(
                        clip_entity.clone(),
                        format!(
                            "{LOSS_NOT_EQUIVALENT_PREFIX} 有音符的 tick 超出 `u32` 能表示的范围\
                             （起始 = 摆放 + 音符 + 38400），已饱和到 u32::MAX ⇒ 相对位置不再可信"
                        ),
                    );
                }

                self.records.push(region_record(cluster, &name));
                self.records.push(note_sequence_record(cluster, &lines));
                self.mapped_regions += 1;
                self.mapped_notes += lines.len();

                if attr_mask != 0 {
                    const ATTR_NAMES: [&str; 8] = [
                        "micro_timing_ticks",
                        "phonemes",
                        "pitch_bend_curve",
                        "probability",
                        "ratchet",
                        "slide",
                        "syllable",
                        "detune_cents",
                    ];
                    let mut attributes = Vec::with_capacity(attr_mask.count_ones() as usize);
                    for (bit, &attr_name) in ATTR_NAMES.iter().enumerate() {
                        if (attr_mask & (1u8 << bit)) != 0 {
                            attributes.push(attr_name);
                        }
                    }
                    self.loss(
                        clip_entity,
                        format!(
                            "{LOSS_UNMAPPED_PREFIX} {affected}/{} 个音符携带本子集无法表达的表现属性\
                             （{}）—— 只导出起始/时值/音高/力度",
                            notes.len(),
                            attributes.join(", ")
                        ),
                    );
                }
            }
        }

        if placement.solo {
            self.loss(
                placement_entity.clone(),
                format!("{LOSS_UNMAPPED_PREFIX} 独奏摆放标记 solo=true 没有 Logic 侧表示 ⇒ 不导出"),
            );
        }
        if placement.muted {
            self.loss(
                placement_entity.clone(),
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 静音摆放标记 muted=true 没有 Logic 侧表示 ⇒ 不导出"
                ),
            );
        }
        let loop_config = placement.loop_config;
        let loop_covers =
            loop_config.start_tick == 0 && loop_config.end_tick == placement.duration_ticks;
        if loop_config.enabled && !loop_covers {
            self.loss(
                placement_entity,
                format!(
                    "{LOSS_UNMAPPED_PREFIX} 循环区间 {}..{} tick 与摆放跨度 0..{} tick 不同 ⇒ \
                     重复播放会丢",
                    loop_config.start_tick, loop_config.end_tick, placement.duration_ticks
                ),
            );
        }
    }
}

/// 工程级实体的稳定寻址。
fn project_entity(project: &YebanProjectV1) -> String {
    format!("project:{}", project.id.to_canonical_string())
}

/// `gnoS`：速度写在两个固定槽里（`round(bpm × 10000)`，`u32` 小端）。
fn song_record(bpm: f64) -> Vec<u8> {
    let ticks = tempo_ticks(bpm);
    let mut body = vec![0u8; LOGIC_SONG_TEMPO_SLOT_AUTHORITATIVE - LOGIC_RECORD_HEADER + 4];
    body[..4].copy_from_slice(&LOGIC_ROOT_MAGIC);
    put_u16_le(&mut body, 4, LOGIC_FORMAT_VERSION_CODE);
    body[6..10].copy_from_slice(&LOGIC_SONG_SUBFRAME_SUFFIX);
    put_u32_le(
        &mut body,
        LOGIC_SONG_TEMPO_SLOT_AUTHORITATIVE - LOGIC_RECORD_HEADER,
        ticks,
    );
    put_u32_le(
        &mut body,
        LOGIC_SONG_TEMPO_SLOT_FALLBACK - LOGIC_RECORD_HEADER,
        ticks,
    );
    let mut out = record(
        LOGIC_SONG_TAG,
        LOGIC_SONG_KIND,
        LOGIC_SONG_SUBTYPE,
        0,
        &body,
    );
    for byte in &mut out[LOGIC_RECORD_CLUSTER_OFFSET..0x16] {
        *byte = 0xFF;
    }
    out
}

/// 拍号 `qSvE` 载荷**没有**拍号变化时的 80 字节头（**实测字面量**，`0x0b`/`0x0c` 由调用方写入）。
const LOGIC_METER_HEADER_NO_CHANGE: [u8; LOGIC_METER_BODY_LEN] = [
    0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x04, 0x00, 0x00, 0x80,
    0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x88, 0xF6, 0xFF, 0x00, 0x00, 0x00, 0x96, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x88, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x32, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x88, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

/// 拍号记录：**实测/参考实现**的 `80 + 48*changes + 16` 字节载荷。
fn meter_record(project: &YebanProjectV1, header: Option<&[u8]>) -> Vec<u8> {
    let changes = &project.time_signature_map;
    let mut body = Vec::with_capacity(
        LOGIC_METER_BODY_LEN
            + changes.len() * LOGIC_METER_CHANGE_LEN
            + LOGIC_EVENT_SEQUENCE_TAIL.len(),
    );
    match header {
        Some(bytes) if bytes.len() >= LOGIC_METER_BODY_LEN => {
            body.extend_from_slice(&bytes[..LOGIC_METER_BODY_LEN]);
        }
        _ => body.extend_from_slice(&LOGIC_METER_HEADER_NO_CHANGE),
    }
    body[LOGIC_METER_DENOMINATOR_EXPONENT_OFFSET] =
        project.time_signature.denominator.trailing_zeros() as u8;
    body[LOGIC_METER_NUMERATOR_OFFSET] = project.time_signature.numerator;
    body[LOGIC_METER_FLAG_OFFSET] = if changes.is_empty() {
        LOGIC_METER_NO_CHANGE_FLAG
    } else {
        0
    };
    for (index, (&tick, signature)) in changes.iter().enumerate() {
        let mut event = [0u8; LOGIC_METER_CHANGE_LEN];
        put_u32_le(&mut event, 0, LOGIC_METER_MARKER);
        let position =
            u32::try_from(LOGIC_TEMPO_POSITION_TICKS.saturating_add(tick)).unwrap_or(u32::MAX);
        put_u32_le(&mut event, LOGIC_METER_CHANGE_POSITION_OFFSET, position);
        event[LOGIC_METER_DENOMINATOR_EXPONENT_OFFSET] =
            signature.denominator.trailing_zeros() as u8;
        event[LOGIC_METER_NUMERATOR_OFFSET] = signature.numerator;
        event[LOGIC_METER_FLAG_OFFSET] = if index + 1 == changes.len() {
            LOGIC_METER_NO_CHANGE_FLAG
        } else {
            0
        };
        put_u32_le(
            &mut event,
            LOGIC_METER_CHANGE_CONST_10_OFFSET,
            LOGIC_METER_MARKER,
        );
        event[LOGIC_METER_CHANGE_CONST_17_OFFSET] = LOGIC_METER_CHANGE_CONST_17;
        put_u32_le(
            &mut event,
            LOGIC_METER_CHANGE_SECIDX_OFFSET,
            (2 * index as u32) + 1,
        );
        put_u32_le(
            &mut event,
            LOGIC_METER_CHANGE_REPEATED_POSITION_OFFSET,
            position,
        );
        event[LOGIC_METER_CHANGE_CONST_27_OFFSET] = LOGIC_METER_CHANGE_CONST_17;
        body.extend_from_slice(&event);
    }
    body.extend_from_slice(&LOGIC_EVENT_SEQUENCE_TAIL);
    record(
        LOGIC_SEQUENCE_TAG,
        LOGIC_SEQUENCE_KIND,
        LOGIC_METER_SUBTYPE,
        0,
        &body,
    )
}

/// 速度事件序列：**实测/参考实现**的 48 字节载荷 = 一条 32 字节事件 + 16 字节尾。
fn tempo_record(project: &YebanProjectV1, header: Option<&[u8]>) -> Vec<u8> {
    let mut body = Vec::with_capacity(
        LOGIC_TEMPO_EVENT_LEN
            + project.tempo_map.len() * LOGIC_TEMPO_EVENT_LEN
            + LOGIC_EVENT_SEQUENCE_TAIL.len(),
    );
    if let Some(bytes) = header.filter(|bytes| bytes.len() >= LOGIC_TEMPO_EVENT_LEN) {
        body.extend_from_slice(&bytes[..LOGIC_TEMPO_EVENT_LEN]);
    } else {
        body.resize(LOGIC_TEMPO_EVENT_LEN, 0);
    }
    put_u32_le(&mut body, 0, LOGIC_TEMPO_MARKER);
    body[0x04..0x0c].copy_from_slice(&LOGIC_TEMPO_POSITION_TICKS.to_le_bytes());
    body[0x0c] = 0x7F;
    body[0x0f] = LOGIC_TEMPO_FLAG_FIRST;
    put_u32_le(
        &mut body,
        LOGIC_TEMPO_VALUE_OFFSET,
        tempo_ticks(project.bpm),
    );
    body[0x14..0x18].copy_from_slice(&LOGIC_TEMPO_EVENT_CONST_14);
    put_u32_le(&mut body, 0x18, LOGIC_TEMPO_ALT_POSITION_BASE);
    let mut seconds = 0.0f64;
    let mut cursor = 0u64;
    let mut cur_bpm = project.bpm;
    for (&tick, &bpm) in &project.tempo_map {
        seconds += (tick - cursor) as f64 * 60.0 / (cur_bpm * LOGIC_TICKS_PER_QUARTER as f64);
        cursor = tick;
        cur_bpm = bpm;
        let units = (seconds * 2000.0).round();
        let alt_position = u64::from(LOGIC_TEMPO_ALT_POSITION_BASE)
            .checked_add(units as u64)
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(u32::MAX);
        let mut event = [0u8; LOGIC_TEMPO_EVENT_LEN];
        put_u32_le(&mut event, 0, LOGIC_TEMPO_MARKER);
        let position =
            u32::try_from(LOGIC_TEMPO_POSITION_TICKS.saturating_add(tick)).unwrap_or(u32::MAX);
        event[0x04..0x0c].copy_from_slice(&u64::from(position).to_le_bytes());
        event[0x0c] = 0x7F;
        event[0x0f] = LOGIC_TEMPO_FLAG_CHANGE;
        put_u32_le(&mut event, LOGIC_TEMPO_VALUE_OFFSET, tempo_ticks(bpm));
        event[0x14..0x18].copy_from_slice(&LOGIC_TEMPO_EVENT_CONST_14);
        put_u32_le(&mut event, 0x18, alt_position);
        body.extend_from_slice(&event);
    }
    body.extend_from_slice(&LOGIC_EVENT_SEQUENCE_TAIL);
    record(
        LOGIC_SEQUENCE_TAG,
        LOGIC_SEQUENCE_KIND,
        LOGIC_TEMPO_SUBTYPE,
        0,
        &body,
    )
}

/// 速度的落盘整数形态：`u32` 小端 `round(bpm × 10000)`；写不下（非有限 / 越界）时写 0。
fn tempo_ticks(bpm: f64) -> u32 {
    let raw = (bpm * 10_000.0).round();
    if raw.is_finite() && (0.0..=f64::from(u32::MAX)).contains(&raw) {
        raw as u32
    } else {
        0
    }
}

/// region 记录：载荷 `+0x10` = `u16` 小端**字节数**，`+0x12` 起 UTF-8 名字，名字后 4 字节 0
fn region_record(cluster: u32, name: &str) -> Vec<u8> {
    let name_in_body = LOGIC_REGION_NAME_PAYLOAD_OFFSET;
    let name_bytes = utf8_prefix(name, usize::from(u16::MAX)).as_bytes();
    let mut body = vec![0u8; name_in_body + 2 + name_bytes.len() + 4];
    body[name_in_body..name_in_body + 2].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    body[name_in_body + 2..name_in_body + 2 + name_bytes.len()].copy_from_slice(name_bytes);
    put_u32_le(&mut body, name_in_body + 2 + name_bytes.len(), 0);
    record(LOGIC_REGION_TAG, LOGIC_REGION_KIND, 0, cluster, &body)
}

/// 一个待写入的音符（tick 已换算成绝对位置 + 原点偏移）。
struct WrittenNote {
    start: u32,
    duration: u32,
    pitch: u8,
    velocity: u8,
}

/// 音符事件里**首个** 16 字节行的 `+0x0f` 标志：`0x01`（实测，参考实现 §8.5）。
pub const LOGIC_NOTE_FLAG: u8 = 0x01;

/// 音符事件里**最后一条**音符的 `+0x0f` 标志：`0x01 | 0x80`。
pub const LOGIC_NOTE_FLAG_LAST: u8 = 0x81;

/// 音符事件 `+0x10`（= 第二条 16 字节续行的首字节）本写入器写的字节：`0x40`。
pub const LOGIC_NOTE_CONST_10: u8 = 0x40;

/// 音符事件第二条 16 字节行的第 7 字节（事件内 `+0x17`）：实测 `0x89`。
pub const LOGIC_NOTE_CONST_17: u8 = 0x89;

/// 音符序列载荷字节数：`32 * N + 16`。
#[inline]
const fn note_lines_len(note_count: usize) -> usize {
    note_count * LOGIC_EVENT_LINE_SIZE * 2 + LOGIC_EVENT_SEQUENCE_TAIL.len()
}

/// 把音符序列直接写入已清零的目标载荷切片（长度须为 [`note_lines_len`]），避免二次分配与拷贝。
fn write_note_lines_into(notes: &[WrittenNote], body: &mut [u8]) {
    let last = notes.len().saturating_sub(1);
    for (index, note) in notes.iter().enumerate() {
        let head = index * LOGIC_EVENT_LINE_SIZE * 2;
        let continuation = head + LOGIC_EVENT_LINE_SIZE;
        body[head] = LOGIC_NOTE_STATUS;
        put_u32_le(body, head + 4, note.start);
        body[head + 0x0b] = note.velocity.clamp(1, 127);
        body[head + 0x0c] = note.pitch;
        body[head + 0x0f] = if index == last {
            LOGIC_NOTE_FLAG_LAST
        } else {
            LOGIC_NOTE_FLAG
        };
        body[head + 0x10] = LOGIC_NOTE_CONST_10;
        body[continuation + 7] = LOGIC_NOTE_CONST_17;
        put_u32_le(body, continuation + 0x0c, note.duration.max(1));
    }
    let tail_at = notes.len() * LOGIC_EVENT_LINE_SIZE * 2;
    body[tail_at..tail_at + LOGIC_EVENT_SEQUENCE_TAIL.len()]
        .copy_from_slice(&LOGIC_EVENT_SEQUENCE_TAIL);
}

/// 单次分配构造完整的 `qSvE` 音符序列记录（36 字节头 + `32 * N` 字节音符 + 16 字节尾）。
fn note_sequence_record(cluster: u32, notes: &[WrittenNote]) -> Vec<u8> {
    let body_len = note_lines_len(notes.len());
    let mut out = vec![0u8; LOGIC_RECORD_HEADER + body_len];
    out[..4].copy_from_slice(&LOGIC_SEQUENCE_TAG);
    put_u16_le(&mut out, LOGIC_RECORD_KIND_OFFSET, LOGIC_SEQUENCE_KIND);
    put_u16_le(&mut out, LOGIC_RECORD_SUBTYPE_OFFSET, 0);
    put_u32_le(&mut out, LOGIC_RECORD_CLUSTER_OFFSET, cluster);
    put_u16_le(&mut out, 0x16, LOGIC_RECORD_FIELD_16);
    put_u16_le(&mut out, 0x18, LOGIC_RECORD_FIELD_18);
    put_u16_le(&mut out, 0x1a, LOGIC_RECORD_FIELD_1A);
    put_u32_le(&mut out, LOGIC_RECORD_SIZE_OFFSET, body_len as u32);
    write_note_lines_into(notes, &mut out[LOGIC_RECORD_HEADER..]);
    out
}

/// 36 字节记录头 + 载荷：名字在 +0，kind 在 +4，subtype 在 +6，cluster 在 +8，
fn record(tag: [u8; 4], kind: u16, subtype: u16, cluster: u32, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; LOGIC_RECORD_HEADER + body.len()];
    out[..4].copy_from_slice(&tag);
    put_u16_le(&mut out, LOGIC_RECORD_KIND_OFFSET, kind);
    put_u16_le(&mut out, LOGIC_RECORD_SUBTYPE_OFFSET, subtype);
    put_u32_le(&mut out, LOGIC_RECORD_CLUSTER_OFFSET, cluster);
    put_u16_le(&mut out, 0x16, LOGIC_RECORD_FIELD_16);
    put_u16_le(&mut out, 0x18, LOGIC_RECORD_FIELD_18);
    put_u16_le(&mut out, 0x1a, LOGIC_RECORD_FIELD_1A);
    put_u32_le(&mut out, LOGIC_RECORD_SIZE_OFFSET, body.len() as u32);
    out[LOGIC_RECORD_HEADER..].copy_from_slice(body);
    out
}

/// 把记录串成完整的 `ProjectData`：根头 0x18 字节 + 记录流。
fn root_document(records: &[Vec<u8>]) -> Vec<u8> {
    let payload: usize = records.iter().map(Vec::len).sum();
    let mut out = vec![0u8; LOGIC_ROOT_HEADER + payload];
    out[..4].copy_from_slice(&LOGIC_ROOT_MAGIC);
    put_u16_le(
        &mut out,
        LOGIC_FORMAT_VERSION_OFFSET,
        LOGIC_FORMAT_VERSION_CODE,
    );
    out[LOGIC_ROOT_STABLE_OFFSET..LOGIC_ROOT_STABLE_OFFSET + LOGIC_ROOT_STABLE_FIELDS.len()]
        .copy_from_slice(&LOGIC_ROOT_STABLE_FIELDS);
    put_u32_le(&mut out, LOGIC_DECLARED_LENGTH_OFFSET, payload as u32);
    let mut at = LOGIC_ROOT_HEADER;
    for entry in records {
        out[at..at + entry.len()].copy_from_slice(entry);
        at += entry.len();
    }
    out
}

/// `u16` 小端写到 `out[at..at+2]`。
fn put_u16_le(out: &mut [u8], at: usize, value: u16) {
    out[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

/// `u32` 小端写到 `out[at..at+4]`。
fn put_u32_le(out: &mut [u8], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// 最长不超过 `max` 字节的 UTF-8 前缀（不切进一个字符的中间）。
fn utf8_prefix(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// alternative 编号：`0..=999` 的十进制整数。
fn alternative_index(alternative: &str) -> Option<u32> {
    let trimmed = alternative.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    match trimmed.parse::<u32>() {
        Ok(value) if value <= 999 => Some(value),
        _ => None,
    }
}

/* ------------------------------------------------------------------ *
 * 最小二进制 plist (bplist00) 编码器
 * ------------------------------------------------------------------ */

/// plist 的取值子集（本模块用到的全部形态）。
#[derive(Clone, Debug, PartialEq)]
enum PlistValue {
    Bool(bool),
    Integer(i64),
    Real(f64),
    Text(String),
    Array(Vec<PlistValue>),
    Dict(Vec<(String, PlistValue)>),
}

/// 一个已分配、但还没编码的 plist 对象。
enum PlistNode {
    Bool(bool),
    Integer(i64),
    Real(f64),
    Text(String),
    Array(Vec<u32>),
    Dict(Vec<(u32, u32)>),
}

/// 两趟式编码：第一趟分配对象并收集引用，第二趟在知道 `objectRefSize` 之后编码。
#[derive(Default)]
struct PlistWriter {
    nodes: Vec<PlistNode>,
}

impl PlistWriter {
    fn alloc(&mut self, value: &PlistValue) -> u32 {
        let index = self.nodes.len() as u32;
        self.nodes.push(PlistNode::Bool(false));
        let node = match value {
            PlistValue::Bool(flag) => PlistNode::Bool(*flag),
            PlistValue::Integer(number) => PlistNode::Integer(*number),
            PlistValue::Real(number) => PlistNode::Real(*number),
            PlistValue::Text(text) => PlistNode::Text(text.clone()),
            PlistValue::Array(items) => {
                let mut refs = Vec::with_capacity(items.len());
                for item in items {
                    refs.push(self.alloc(item));
                }
                PlistNode::Array(refs)
            }
            PlistValue::Dict(entries) => {
                let mut sorted: Vec<&(String, PlistValue)> = entries.iter().collect();
                sorted.sort_by(|left, right| left.0.cmp(&right.0));
                let mut pairs = Vec::with_capacity(sorted.len());
                for (key, item) in sorted {
                    let key_ref = self.alloc(&PlistValue::Text(key.clone()));
                    let value_ref = self.alloc(item);
                    pairs.push((key_ref, value_ref));
                }
                PlistNode::Dict(pairs)
            }
        };
        self.nodes[index as usize] = node;
        index
    }
}

/// 把 plist 值编码成标准 `bplist00` 字节（确定性：对象顺序 = 分配顺序，无时间戳）。
fn encode_binary_plist(value: &PlistValue) -> Vec<u8> {
    let mut writer = PlistWriter::default();
    let top = writer.alloc(value);
    debug_assert_eq!(top, 0, "根对象必须是 0 号对象");
    let object_count = writer.nodes.len();
    let object_ref_size = width(object_count as u64);

    let mut body: Vec<u8> = Vec::new();
    let mut offsets: Vec<u64> = Vec::with_capacity(object_count);
    for node in &writer.nodes {
        offsets.push(8 + body.len() as u64);
        encode_node(node, object_ref_size, &mut body);
    }

    let offset_table_offset = 8 + body.len() as u64;
    let offset_int_size = width(offset_table_offset.max(offsets.last().copied().unwrap_or(0) + 1));

    let mut out =
        Vec::with_capacity(offset_table_offset as usize + object_count * offset_int_size + 32);
    out.extend_from_slice(b"bplist00");
    out.extend_from_slice(&body);
    for offset in &offsets {
        push_be_bytes(&mut out, *offset, offset_int_size);
    }
    let mut trailer = [0u8; 32];
    trailer[6] = offset_int_size as u8;
    trailer[7] = object_ref_size as u8;
    trailer[8..16].copy_from_slice(&(object_count as u64).to_be_bytes());
    trailer[16..24].copy_from_slice(&0u64.to_be_bytes());
    trailer[24..32].copy_from_slice(&offset_table_offset.to_be_bytes());
    out.extend_from_slice(&trailer);
    out
}

/// 编码一个对象（引用宽度已定）。
fn encode_node(node: &PlistNode, ref_size: usize, out: &mut Vec<u8>) {
    match node {
        PlistNode::Bool(true) => out.push(0x09),
        PlistNode::Bool(false) => out.push(0x08),
        PlistNode::Integer(value) => push_int(out, *value),
        PlistNode::Real(value) => {
            out.push(0x23);
            out.extend_from_slice(&value.to_bits().to_be_bytes());
        }
        PlistNode::Text(text) => push_string(out, text),
        PlistNode::Array(refs) => {
            push_length(out, 0xA0, refs.len());
            for reference in refs {
                push_be_bytes(out, u64::from(*reference), ref_size);
            }
        }
        PlistNode::Dict(pairs) => {
            push_length(out, 0xD0, pairs.len());
            for (key, _) in pairs {
                push_be_bytes(out, u64::from(*key), ref_size);
            }
            for (_, value) in pairs {
                push_be_bytes(out, u64::from(*value), ref_size);
            }
        }
    }
}

/// 容器/字符串的长度标记；≥ 15 时按规范接一个整型对象。
fn push_length(out: &mut Vec<u8>, base: u8, count: usize) {
    if count < 15 {
        out.push(base | (count as u8));
    } else {
        out.push(base | 0x0f);
        push_int(out, count as i64);
    }
}

/// 内联整型对象（1/2/4/8 字节，大端）。
fn push_int(out: &mut Vec<u8>, value: i64) {
    if value >= 0 {
        let raw = value as u64;
        let (marker, size) = if raw <= u64::from(u8::MAX) {
            (0x10u8, 1usize)
        } else if raw <= u64::from(u16::MAX) {
            (0x11, 2)
        } else if raw <= u64::from(u32::MAX) {
            (0x12, 4)
        } else {
            (0x13, 8)
        };
        out.push(marker);
        push_be_bytes(out, raw, size);
    } else {
        out.push(0x13);
        out.extend_from_slice(&(value as u64).to_be_bytes());
    }
}

/// ASCII → `0x5x`，其余 → UTF-16BE 的 `0x6x`（plist 的两种字符串形态）。
fn push_string(out: &mut Vec<u8>, text: &str) {
    if text.is_ascii() {
        push_length(out, 0x50, text.len());
        out.extend_from_slice(text.as_bytes());
    } else {
        let units: Vec<u16> = text.encode_utf16().collect();
        push_length(out, 0x60, units.len());
        for unit in units {
            out.extend_from_slice(&unit.to_be_bytes());
        }
    }
}

/// 大端定宽编码（`value` 的低 `size` 字节），零堆分配直接写入目标缓冲。
#[inline]
fn push_be_bytes(out: &mut Vec<u8>, value: u64, size: usize) {
    out.extend_from_slice(&value.to_be_bytes()[8 - size..]);
}

/// 表示 `value` 需要几个字节。
fn width(value: u64) -> usize {
    if value <= u64::from(u8::MAX) {
        1
    } else if value <= u64::from(u16::MAX) {
        2
    } else if value <= u64::from(u32::MAX) {
        4
    } else {
        8
    }
}

/* ------------------------------------------------------------------ *
 * 判据
 * ------------------------------------------------------------------ */

#[cfg(all(test, feature = "experimental-logic-export"))]
mod tests {
    fn format_losses(losses: &[LogicLoss]) -> String {
        losses
            .iter()
            .map(|loss| format!("{}: {}", loss.entity, loss.reason))
            .collect::<Vec<_>>()
            .join("\n")
    }

    use super::*;
    use std::str::FromStr as _;
    use yeban_model::MidiNote;

    /// 稳定的夹具身份（与 `yeban_model::samples` 的 fixture 同款 ULID 前缀）。
    fn test_id(index: u128) -> EntityId {
        EntityId::from_str(&format!("01J8ZQ{index:020}")).expect("canonical fixture ulid")
    }

    /// 一个音符一个音高的小夹具：两条 `Midi` 轨（第二轨有一个非零摆放起点）。
    fn fixture_project() -> YebanProjectV1 {
        let mut project = YebanProjectV1 {
            title: "Logic Fixture".to_owned(),
            bpm: 128.0,
            time_signature: yeban_model::TimeSignature {
                numerator: 3,
                denominator: 4,
            },
            ..YebanProjectV1::default()
        };

        let first_clip = test_id(10);
        let mut clip = yeban_model::ClipPoolEntry {
            id: first_clip,
            name: "Piano".to_owned(),
            content: ClipContent::default(),
        };
        if let Some(notes) = clip.content.notes_mut() {
            for (index, (start, pitch, velocity)) in
                [(0_u64, 60_u8, 100_u8), (960, 64, 90), (1920, 67, 80)]
                    .into_iter()
                    .enumerate()
            {
                let note_id = test_id(100 + index as u128);
                let mut note = MidiNote::new(note_id, start, pitch, 480);
                note.velocity = velocity;
                notes.insert(note_id, note);
            }
        }
        project.clip_pool.insert(first_clip, clip);

        let placement = test_id(50);
        let mut lead = TrackV3 {
            id: test_id(1),
            name: "Lead".to_owned(),
            ..TrackV3::default()
        };
        lead.clips.insert(
            placement,
            ClipPlacement {
                id: placement,
                clip_id: first_clip,
                start_tick: 3_840,
                duration_ticks: 3_840,
                loop_config: yeban_model::LoopConfig::default(),
                muted: false,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        project.tracks.insert(lead.id, lead);
        project
    }

    /// 一个含**不可映射构造**的工程：音频轨、辅助返回轨、主总线、设备链、自动化、音频片段。
    fn unmappable_project() -> YebanProjectV1 {
        let mut project = fixture_project();

        let audio_clip = test_id(11);
        project.clip_pool.insert(
            audio_clip,
            yeban_model::ClipPoolEntry {
                id: audio_clip,
                name: "Kick".to_owned(),
                content: ClipContent::Audio {
                    asset: yeban_model::AssetHash::of_bytes(b"kick"),
                    gain_db: -1.5,
                    stretch_ratio: 1.0,
                    pitch_shift_cents: 0.0,
                    reverse: false,
                    pan: 0.0,
                    send_db: -60.0,
                },
            },
        );
        let audio_placement = test_id(51);
        let mut audio = TrackV3 {
            id: test_id(2),
            name: "Bass".to_owned(),
            kind: TrackKind::Audio,
            ..TrackV3::default()
        };
        audio.clips.insert(
            audio_placement,
            ClipPlacement {
                id: audio_placement,
                clip_id: audio_clip,
                start_tick: 0,
                duration_ticks: 960,
                loop_config: yeban_model::LoopConfig::default(),
                muted: true,
                solo: false,
                offset_samples: None,
                fade_in_ticks: None,
                fade_out_ticks: None,
                source_start_samples: None,
            },
        );
        project.tracks.insert(audio.id, audio);

        let aux = TrackV3 {
            id: test_id(3),
            name: "Aux".to_owned(),
            kind: TrackKind::AuxReturn,
            ..TrackV3::default()
        };
        project.tracks.insert(aux.id, aux);

        if let Some(lead) = project.tracks.get_mut(&test_id(1)) {
            lead.automation_lanes.insert(
                yeban_model::AutomationTarget::TrackVolume { track_id: lead.id },
                yeban_model::AutomationLane::implicit(yeban_model::AutomationTarget::TrackVolume {
                    track_id: lead.id,
                }),
            );
        }
        project
    }

    /// 第 `index`（1 起）条轨道的内容：`(起始 tick, 音高, 时值, 力度)`。
    fn midi_spec_for_track(index: usize) -> Vec<(u64, u8, u64, u8)> {
        match index {
            1 => vec![
                (0, 72, 240, 100),
                (240, 74, 240, 100),
                (480, 76, 240, 100),
                (960, 77, 240, 96),
                (1200, 79, 240, 96),
                (1440, 81, 240, 96),
            ],
            2 => vec![
                (0, 36, 800, 80),
                (960, 43, 800, 80),
                (1920, 36, 800, 80),
                (2880, 38, 1600, 80),
            ],
            other => vec![
                (0, 48 + other as u8, 480, 90),
                (480, 50 + other as u8, 480, 90),
            ],
        }
    }

    /// 一个有 `count` 条**都带 MIDI 摆放**的 `TrackKind::Midi` 轨的工程。
    fn project_with_midi_tracks(count: usize) -> YebanProjectV1 {
        let mut project = YebanProjectV1 {
            title: "Logic Multi".to_owned(),
            bpm: 96.0,
            time_signature: yeban_model::TimeSignature {
                numerator: 6,
                denominator: 8,
            },
            ..YebanProjectV1::default()
        };
        for index in 1..=count {
            let clip_id = test_id(1_000 + index as u128);
            let mut clip = yeban_model::ClipPoolEntry {
                id: clip_id,
                name: format!("Clip {index}"),
                content: ClipContent::default(),
            };
            if let Some(notes) = clip.content.notes_mut() {
                for (step, (start, pitch, duration, velocity)) in
                    midi_spec_for_track(index).into_iter().enumerate()
                {
                    let note_id = test_id(10_000 + index as u128 * 16 + step as u128);
                    let mut note = MidiNote::new(note_id, start, pitch, duration);
                    note.velocity = velocity;
                    notes.insert(note_id, note);
                }
            }
            project.clip_pool.insert(clip_id, clip);
            let placement = test_id(2_000 + index as u128);
            let mut track = TrackV3 {
                id: test_id(index as u128),
                name: format!("Track {index}"),
                ..TrackV3::default()
            };
            track.clips.insert(
                placement,
                ClipPlacement {
                    id: placement,
                    clip_id,
                    start_tick: 0,
                    duration_ticks: 3_840,
                    loop_config: yeban_model::LoopConfig::default(),
                    muted: false,
                    solo: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            );
            project.tracks.insert(track.id, track);
        }
        project
    }

    /// 测试用的最小音符事件读取器：**按实测布局**（参考实现 §8.5 + 本轮对负责人供体的复核）
    fn read_note_events(payload: &[u8]) -> Vec<(u32, u8, u8, u32)> {
        assert_eq!(
            payload.len() % 32,
            16,
            "音符载荷必须是 32·N + 16（实测形状）"
        );
        assert_eq!(
            &payload[payload.len() - LOGIC_EVENT_SEQUENCE_TAIL.len()..],
            LOGIC_EVENT_SEQUENCE_TAIL,
            "音符载荷必须以实测的 16 字节尾结束"
        );
        let mut out = Vec::new();
        let body = &payload[..payload.len() - LOGIC_EVENT_SEQUENCE_TAIL.len()];
        let (events, rest) = body.as_chunks::<32>();
        assert!(rest.is_empty(), "音符载荷必须由整 32 字节事件组成");
        for event in events {
            assert_eq!(event[0], LOGIC_NOTE_STATUS, "音符头行的首字节");
            let start = u32::from_le_bytes([event[4], event[5], event[6], event[7]]);
            let velocity = event[0x0b];
            let pitch = event[0x0c];
            let duration = u32::from_le_bytes([event[0x1c], event[0x1d], event[0x1e], event[0x1f]]);
            out.push((start, pitch, velocity, duration));
        }
        out
    }

    struct Record {
        tag: [u8; 4],
        cluster: u32,
        body: Vec<u8>,
    }

    fn u32_le(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    }

    fn u16_le(bytes: &[u8], at: usize) -> u16 {
        u16::from_le_bytes([bytes[at], bytes[at + 1]])
    }

    fn u64_le(bytes: &[u8], at: usize) -> u64 {
        u64::from_le_bytes([
            bytes[at],
            bytes[at + 1],
            bytes[at + 2],
            bytes[at + 3],
            bytes[at + 4],
            bytes[at + 5],
            bytes[at + 6],
            bytes[at + 7],
        ])
    }

    /// 所有记录的 `(偏移, tag)`，**只由载荷长度驱动**走完整个 chunk 流。
    fn record_offsets(bytes: &[u8]) -> Vec<(usize, [u8; 4])> {
        let mut out = Vec::new();
        let mut at = LOGIC_ROOT_HEADER;
        while at + LOGIC_RECORD_HEADER <= bytes.len() {
            let tag = [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
            let size = u32_le(bytes, at + LOGIC_RECORD_SIZE_OFFSET) as usize;
            out.push((at, tag));
            at += LOGIC_RECORD_HEADER + size;
        }
        out
    }

    fn read_records(bytes: &[u8]) -> Vec<Record> {
        assert_eq!(bytes[..4], LOGIC_ROOT_MAGIC, "根魔数");
        assert_eq!(
            u32_le(bytes, LOGIC_DECLARED_LENGTH_OFFSET) as usize,
            bytes.len() - LOGIC_ROOT_HEADER,
            "声明载荷长度必须等于 文件长度 − 0x18"
        );
        let mut records = Vec::new();
        let mut at = LOGIC_ROOT_HEADER;
        while at + LOGIC_RECORD_HEADER <= bytes.len() {
            let tag = [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
            let size = u32_le(bytes, at + LOGIC_RECORD_SIZE_OFFSET) as usize;
            let cluster = u32_le(bytes, at + LOGIC_RECORD_CLUSTER_OFFSET);
            let body = bytes[at + LOGIC_RECORD_HEADER..at + LOGIC_RECORD_HEADER + size].to_vec();
            records.push(Record { tag, cluster, body });
            at += LOGIC_RECORD_HEADER + size;
        }
        assert_eq!(at, bytes.len(), "记录流必须恰好铺满声明载荷");
        records
    }

    fn read_song_tempo(records: &[Record]) -> Option<f64> {
        let song = records.iter().find(|record| record.tag == LOGIC_SONG_TAG)?;
        for slot in [
            LOGIC_SONG_TEMPO_SLOT_AUTHORITATIVE,
            LOGIC_SONG_TEMPO_SLOT_FALLBACK,
        ] {
            if slot + 4 <= song.body.len() + LOGIC_RECORD_HEADER {
                let at = slot - LOGIC_RECORD_HEADER;
                if at + 4 <= song.body.len() {
                    let raw = u32_le(&song.body, at);
                    if raw > 0 && raw < 100_000_000 {
                        return Some(f64::from(raw) / 10_000.0);
                    }
                }
            }
        }
        None
    }

    fn read_meter(records: &[Record]) -> Option<(u8, u8)> {
        let meter = records.iter().find(|record| {
            record.tag == LOGIC_SEQUENCE_TAG
                && record.body.len() >= LOGIC_METER_BODY_LEN
                && u32_le(&record.body, 0) == LOGIC_METER_MARKER
        })?;
        let exponent = meter.body[0x0b];
        let numerator = meter.body[0x0c];
        Some((numerator, 1u8 << exponent))
    }

    fn read_region_name(record: &Record) -> String {
        let at = LOGIC_REGION_NAME_PAYLOAD_OFFSET;
        let length = usize::from(u16::from_le_bytes([record.body[at], record.body[at + 1]]));
        String::from_utf8(record.body[at + 2..at + 2 + length].to_vec()).expect("UTF-8")
    }

    #[derive(Debug, PartialEq)]
    enum TestPlist {
        Bool(bool),
        Integer(i64),
        Real(f64),
        Text(String),
        Array(Vec<TestPlist>),
        Dict(BTreeMap<String, TestPlist>),
    }

    fn read_bplist(bytes: &[u8]) -> TestPlist {
        assert_eq!(&bytes[..8], b"bplist00", "二进制 plist 魔数");
        let trailer = &bytes[bytes.len() - 32..];
        let offset_int_size = usize::from(trailer[6]);
        let object_ref_size = usize::from(trailer[7]);
        let object_count = be_uint(&trailer[8..16], 8) as usize;
        let top = be_uint(&trailer[16..24], 8) as usize;
        let table = be_uint(&trailer[24..32], 8) as usize;
        let offsets: Vec<usize> = (0..object_count)
            .map(|index| {
                be_uint(&bytes[table + index * offset_int_size..], offset_int_size) as usize
            })
            .collect();
        read_object(bytes, &offsets, object_ref_size, top)
    }

    fn be_uint(bytes: &[u8], size: usize) -> u64 {
        let mut value = 0u64;
        for byte in bytes.iter().take(size) {
            value = (value << 8) | u64::from(*byte);
        }
        value
    }

    fn plist_length(bytes: &[u8], marker: u8, at: usize) -> (usize, usize) {
        let info = usize::from(marker & 0x0f);
        if info != 0x0f {
            return (info, at);
        }
        let int_marker = bytes[at];
        assert_eq!(int_marker >> 4, 1, "长度前缀必须是整型对象");
        let size = 1usize << (int_marker & 0x0f);
        (be_uint(&bytes[at + 1..], size) as usize, at + 1 + size)
    }

    fn read_object(bytes: &[u8], offsets: &[usize], ref_size: usize, index: usize) -> TestPlist {
        let mut at = offsets[index];
        let marker = bytes[at];
        at += 1;
        match marker >> 4 {
            0x0 => match marker {
                0x08 => TestPlist::Bool(false),
                0x09 => TestPlist::Bool(true),
                other => panic!("未知的简单标记 {other:#x}"),
            },
            0x1 => {
                let size = 1usize << (marker & 0x0f);
                TestPlist::Integer(be_uint(&bytes[at..], size) as i64)
            }
            0x2 => TestPlist::Real(f64::from_bits(be_uint(&bytes[at..], 8))),
            0x5 => {
                let (count, at) = plist_length(bytes, marker, at);
                TestPlist::Text(String::from_utf8(bytes[at..at + count].to_vec()).expect("ASCII"))
            }
            0x6 => {
                let (count, mut at) = plist_length(bytes, marker, at);
                let mut units = Vec::with_capacity(count);
                for _ in 0..count {
                    units.push(u16::from_be_bytes([bytes[at], bytes[at + 1]]));
                    at += 2;
                }
                TestPlist::Text(String::from_utf16(&units).expect("UTF-16"))
            }
            0xA => {
                let (count, mut at) = plist_length(bytes, marker, at);
                let mut items = Vec::with_capacity(count);
                for _ in 0..count {
                    items.push(read_object(
                        bytes,
                        offsets,
                        ref_size,
                        be_uint(&bytes[at..], ref_size) as usize,
                    ));
                    at += ref_size;
                }
                TestPlist::Array(items)
            }
            0xD => {
                let (count, mut at) = plist_length(bytes, marker, at);
                let mut keys = Vec::with_capacity(count);
                for _ in 0..count {
                    keys.push(be_uint(&bytes[at..], ref_size) as usize);
                    at += ref_size;
                }
                let mut dict = BTreeMap::new();
                for key in keys {
                    let value = read_object(
                        bytes,
                        offsets,
                        ref_size,
                        be_uint(&bytes[at..], ref_size) as usize,
                    );
                    at += ref_size;
                    let TestPlist::Text(name) = read_object(bytes, offsets, ref_size, key) else {
                        panic!("plist 字典的键必须是字符串");
                    };
                    dict.insert(name, value);
                }
                TestPlist::Dict(dict)
            }
            other => panic!("未知的 plist 标记族 {other:#x}"),
        }
    }

    fn dict_of(value: &TestPlist) -> &BTreeMap<String, TestPlist> {
        match value {
            TestPlist::Dict(dict) => dict,
            other => panic!("期望字典，得到 {other:?}"),
        }
    }

    /// 判据 (a)：产物根头与 chunk 名与实测布局一致，且 chunk 名是**字节反序**的。
    #[test]
    fn project_data_header_and_chunk_ids_match_the_measured_layout() {
        let bundle = build_bundle(&fixture_project(), "004", "Fixture");
        let data = &bundle.files["Alternatives/004/ProjectData"];

        assert_eq!(
            data.len(),
            0x18 + u32_le(data, 0x10) as usize,
            "声明载荷长度（u32 小端 @0x10）必须等于 文件长度 − 0x18"
        );
        assert_eq!(&data[..4], &[0x23, 0x47, 0xC0, 0xAB], "根魔数");
        assert_eq!(
            &data[0x18..0x1c],
            &[0x67, 0x6e, 0x6f, 0x53],
            "实测第一个 chunk 名在 0x18，且是小端的 `gnoS`"
        );
        assert_ne!(&data[0x18..0x1c], b"Song", "chunk 名不是正序的 `Song`");
        assert_eq!(LOGIC_SONG_TAG, {
            let mut reversed = *LOGIC_SONG_NAME;
            reversed.reverse();
            reversed
        });

        let records = read_records(data);
        assert_eq!(records[0].tag, LOGIC_SONG_TAG);
        let tags: Vec<[u8; 4]> = records.iter().map(|record| record.tag).collect();
        assert!(tags.contains(&LOGIC_SEQUENCE_TAG), "必须有拍号/速度序列");
        assert!(tags.contains(&LOGIC_REGION_TAG), "必须有 region");
        assert_eq!(read_meter(&records), Some((3, 4)), "3/4 拍号必须回读");
        assert_eq!(read_song_tempo(&records), Some(128.0), "速度必须回读");
    }

    /// 判据：容器头写的是**本机实测的现代取值** —— 逐字段用**实测字面量**钉住。
    #[test]
    fn container_header_fields_carry_the_measured_modern_values() {
        let bundle = build_bundle(&fixture_project(), "000", "Header");
        let data = &bundle.files["Alternatives/000/ProjectData"];

        assert_eq!(
            &data[0x04..0x10],
            &[
                0xD0, 0x09, 0x03, 0x00, 0x04, 0x00, 0x00, 0x00, 0x01, 0x00, 0x08, 0x00
            ],
            "根头 +0x04 必须是实测的最新版本码 0x09D0（Logic Pro 12.0.1），\
             且 0x06..0x0f 是实测的十个恒定字节（写 0 = Logic 把它读成 Logic 4）"
        );

        assert_eq!(&data[0x18..0x1c], b"gnoS", "第一条记录必须是 gnoS");
        let song = 0x18;
        assert_eq!(
            u16_le(data, song + 0x04),
            6,
            "gnoS 记录头 +4（kind）实测 2512 = 6"
        );
        assert_eq!(
            u16_le(data, song + 0x06),
            0xFFFF,
            "gnoS 记录头 +6（subtype）实测恒为 0xFFFF"
        );
        assert_eq!(
            &data[song + 0x08..song + 0x16],
            &[0xFF; 14],
            "gnoS 记录头 +0x08..+0x16 实测是 14 字节 0xFF 填充"
        );
        assert_eq!(u16_le(data, song + 0x16), 2, "记录头 +0x16 实测恒为 2");
        assert_eq!(u16_le(data, song + 0x18), 0, "记录头 +0x18 实测恒为 0");
        assert_eq!(
            u16_le(data, song + 0x1a),
            2,
            "记录头 +0x1a 实测格式版本码 >= 2509 恒为 2"
        );
        assert_eq!(
            &data[0x3c..0x3c + 10],
            &[0x23, 0x47, 0xC0, 0xAB, 0xD0, 0x09, 0x18, 0x00, 0x11, 0x00],
            "gnoS 载荷必须以实测的 #G 子帧前缀（#G + 版本码 + 18 00 11 00）开头"
        );

        let mut meter = None;
        let mut tempo = None;
        let mut region = None;
        for (at, tag) in record_offsets(data) {
            let body = at + LOGIC_RECORD_HEADER;
            if tag == *b"qSvE" && data[body..body + 4] == 0x30_u32.to_le_bytes() {
                meter = Some(at);
            }
            if tag == *b"qSvE" && data[body..body + 4] == 0x60_u32.to_le_bytes() {
                tempo = Some(at);
            }
            if tag == *b"qeSM" && region.is_none() {
                region = Some(at);
            }
        }
        let meter = meter.expect("必须有拍号 qSvE（载荷第一个字 0x30）");
        let tempo = tempo.expect("必须有速度 qSvE（载荷第一个字 0x60）");
        let region = region.expect("必须有 region qeSM");
        assert_eq!(
            (u16_le(data, meter + 4), u16_le(data, meter + 6)),
            (1, 1),
            "拍号 qSvE 的 kind/subtype 实测为 (1, 1)"
        );
        assert_eq!(
            (u16_le(data, tempo + 4), u16_le(data, tempo + 6)),
            (1, 3),
            "速度 qSvE 的 kind/subtype 实测为 (1, 3)"
        );
        assert_eq!(
            u16_le(data, region + 4),
            5,
            "region qeSM 的 kind 实测 2509+ 为 5"
        );
        for at in [meter, tempo, region] {
            assert_eq!(u16_le(data, at + 0x16), 2, "记录头 +0x16 实测恒为 2");
            assert_eq!(
                u16_le(data, at + 0x1a),
                2,
                "记录头 +0x1a 实测格式版本码 >= 2509 恒为 2"
            );
        }
    }

    /// 判据：拍号 / 速度 / 音符三条 `qSvE` 的**载荷逐字节**等于实测与 MIT 参考实现记录的形状。
    #[test]
    fn event_sequence_payloads_carry_the_measured_bytes() {
        let bundle = build_bundle(&fixture_project(), "000", "Sequences");
        let data = &bundle.files["Alternatives/000/ProjectData"];
        let records = read_records(data);

        let tail: [u8; 16] = [
            0xF1, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x3F, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00,
        ];

        let meter = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG && record.body[..4] == 0x30_u32.to_le_bytes()
            })
            .expect("必须有拍号 qSvE");
        assert_eq!(
            meter.body.len(),
            96,
            "拍号载荷实测 96 = 80 字节头 + 16 字节尾"
        );
        #[rustfmt::skip]
        let expected_meter: Vec<u8> = vec![
            0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x80,
            0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x88, 0xF6, 0xFF, 0x00, 0x00, 0x00, 0x96, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x88, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x32, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x88, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xF1, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x3F, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(
            meter.body, expected_meter,
            "拍号载荷必须逐字节等于实测的 96 字节（80 字节头 + 16 字节尾）"
        );

        let tempo = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG && record.body[..4] == 0x60_u32.to_le_bytes()
            })
            .expect("必须有速度 qSvE");
        assert_eq!(
            tempo.body.len(),
            48,
            "速度载荷实测 48 = 32 字节事件 + 16 字节尾"
        );
        #[rustfmt::skip]
        let expected_tempo: Vec<u8> = vec![
            0x60, 0x00, 0x00, 0x00, 0x00, 0x96, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7F, 0x00, 0x00, 0x00,
            0x00, 0x88, 0x13, 0x00, 0x00, 0x00, 0x40, 0x88, 0x00, 0xDD, 0x6D, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xF1, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x3F, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(
            tempo.body, expected_tempo,
            "速度载荷必须逐字节等于实测的 48 字节：位置 38400、速度 round(bpm×10000)、\
             +0x14 = 00 00 40 88、+0x18 = 7,200,000，后接 16 字节尾"
        );

        let note = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG
                    && record
                        .body
                        .first()
                        .is_some_and(|byte| *byte == LOGIC_NOTE_STATUS)
            })
            .expect("必须有音符 qSvE");
        assert_eq!(
            note.body.len(),
            3 * 32 + 16,
            "音符载荷实测 = 32 × 音符数 + 16 字节尾（参考实现 §8.5）"
        );
        assert_eq!(
            &note.body[note.body.len() - 16..],
            &tail,
            "音符载荷必须以实测的 16 字节尾结束"
        );
    }

    /// 判据：音符事件的**四个常量字节** —— 供体实测与本写入器形态两段都钉死（第 419 轮登记的覆盖空洞）。
    #[test]
    fn note_event_constant_bytes_match_the_measured_donors_and_the_registered_write_form() {
        /// 一条供体 `ProjectData` 里所有**带音符事件**的 `qSvE` 载荷（原样字节）。
        fn donor_note_payloads(bytes: &[u8]) -> Vec<Vec<u8>> {
            let mut payloads = Vec::new();
            for record in read_records(bytes) {
                if record.tag != LOGIC_SEQUENCE_TAG {
                    continue;
                }
                let mut has_note = false;
                let mut at = 0usize;
                while at + LOGIC_EVENT_LINE_SIZE <= record.body.len() {
                    if record.body[at] & 0xF0 == 0x90
                        && record.body[at + 7] & LOGIC_CONTINUATION_FLAG == 0
                    {
                        has_note = true;
                        break;
                    }
                    at += LOGIC_EVENT_LINE_SIZE;
                }
                if has_note {
                    payloads.push(record.body);
                }
            }
            payloads
        }

        /// 一条音符载荷里每个音符事件的 `(头行 +0x0f, 事件 +0x10, 事件 +0x17)`，按行序。
        fn event_triples(payload: &[u8]) -> Vec<(u8, u8, u8)> {
            let mut out = Vec::new();
            let mut at = 0usize;
            while at + 2 * LOGIC_EVENT_LINE_SIZE <= payload.len() {
                if payload[at] & 0xF0 == 0x90 && payload[at + 7] & LOGIC_CONTINUATION_FLAG == 0 {
                    out.push((payload[at + 0x0f], payload[at + 0x10], payload[at + 0x17]));
                }
                at += LOGIC_EVENT_LINE_SIZE;
            }
            out
        }

        let one = donor_note_payloads(LOGIC_OWNER_DONOR_1T_PROJECT_DATA);
        let two = donor_note_payloads(LOGIC_OWNER_DONOR_2T_PROJECT_DATA);
        assert_eq!(one.len(), 1, "1 轨供体恰有 1 条带音符的 `qSvE`（条）");
        assert_eq!(two.len(), 2, "2 轨供体恰有 2 条带音符的 `qSvE`（条）");
        assert_eq!(one[0].len(), 16_592, "1 轨供体音符载荷字节数（字节）");
        assert_eq!(
            two[0].len(),
            16_592,
            "2 轨供体第 1 条音符载荷字节数（字节）"
        );
        assert_eq!(
            two[1].len(),
            12_448,
            "2 轨供体第 2 条音符载荷字节数（字节）"
        );
        assert_eq!(
            one[0], two[0],
            "两份供体里 16,592 字节的音符载荷必须逐字节相同（互异事件 = 905 的依据）"
        );

        let mut readings = 0usize;
        for (index, (payload, expected)) in [(&one[0], 517usize), (&two[0], 517), (&two[1], 388)]
            .into_iter()
            .enumerate()
        {
            let events = event_triples(payload);
            assert_eq!(
                events.len(),
                expected,
                "第 {} 条载荷的音符事件读数（个）",
                index + 1
            );
            readings += events.len();
            for (flag, const_10, const_17) in &events {
                assert_eq!(
                    *flag,
                    0x01,
                    "供体音符事件头行 +0x0f 的实测字面量（第 {} 条）",
                    index + 1
                );
                assert_eq!(
                    *const_10,
                    0x80,
                    "供体音符事件 +0x10 的实测字面量（第 {} 条）",
                    index + 1
                );
                assert_eq!(
                    *const_17,
                    0x89,
                    "供体音符事件 +0x17 的实测字面量（第 {} 条）",
                    index + 1
                );
            }
            assert_eq!(
                events.last().map(|event| event.0),
                Some(0x01),
                "供体末条音符的标志也是 0x01 —— 供体里读不到 0x81（第 {} 条）",
                index + 1
            );
        }
        assert_eq!(readings, 1_422, "三条载荷合计的事件读数（个）");
        assert!(
            donor_note_payloads(LOGIC_DONOR_PROJECT_DATA).is_empty(),
            "MIT 夹具的音符事件数 = 0 ⇒ 这四个字节没有任何来自它的证据"
        );

        let data = project_data_from_donor(&fixture_project());
        let records = read_records(&data.bytes);
        let notes = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG && record.cluster == LOGIC_DONOR_REGION_CLUSTER
            })
            .expect("MIT 供体路线被摆放 region 的音符 `qSvE`");
        assert_eq!(notes.body.len(), 3 * 32 + 16, "3 个音符 ⇒ 32·3 + 16 字节");
        let (events, rest) = notes.body[..3 * 32].as_chunks::<32>();
        assert!(rest.is_empty(), "3 个音符必须恰好切成 3 个 32 字节事件");
        assert_eq!(
            events.iter().map(|event| event[0x0f]).collect::<Vec<u8>>(),
            vec![0x01, 0x01, 0x81],
            "写入器头行 +0x0f：前两条 0x01、末条带 0x80 位（写 0x81）"
        );
        assert_eq!(
            events.iter().map(|event| event[0x10]).collect::<Vec<u8>>(),
            vec![0x40; 3],
            "写入器 +0x10 恒 0x40（MIT 参考形态；供体实测 0x80，差异见第三段）"
        );
        assert_eq!(
            events.iter().map(|event| event[0x17]).collect::<Vec<u8>>(),
            vec![0x89; 3],
            "写入器 +0x17 恒 0x89（与供体逐事件一致）"
        );

        let text = format_losses(&data.losses);
        assert!(
            text.contains(NOTE_EVENT_SHAPE_CAVEAT),
            "音符序列形状的差异必须作为损失条目出现"
        );
        for needle in ["+0x10", "0x81", "末条", "1,422"] {
            assert!(
                text.contains(needle),
                "登记文本必须写下音符事件差异 `{needle}`（供体 1,422 个事件读数）"
            );
        }
    }

    /// 判据 (b)：空工程产出最小但合法的文档（只有速度/拍号/速度事件三个记录）。
    #[test]
    fn empty_project_produces_a_minimal_valid_document() {
        let bundle = build_bundle(&YebanProjectV1::default(), "000", "Empty");
        let data = &bundle.files["Alternatives/000/ProjectData"];
        let records = read_records(data);
        assert_eq!(records.len(), 3, "空工程 = gnoS + 拍号 + 速度事件");
        assert_eq!(records[0].tag, LOGIC_SONG_TAG);
        assert!(records.iter().all(|record| record.tag != LOGIC_REGION_TAG));
        assert_eq!(read_song_tempo(&records), Some(120.0));
        assert_eq!(read_meter(&records), Some((4, 4)));
        assert_eq!(bundle.mapped_regions, 0);
        assert_eq!(bundle.mapped_notes, 0);

        assert_eq!(bundle.files.len(), 4);
        for (path, bytes) in &bundle.files {
            assert!(!bytes.is_empty(), "{path} 不得为空");
        }
        let meta = &bundle.files["Alternatives/000/MetaData.plist"];
        let parsed = read_bplist(meta);
        let dict = dict_of(&parsed);
        assert_eq!(dict["NumberOfTracks"], TestPlist::Integer(0));
        assert_eq!(dict["BeatsPerMinute"], TestPlist::Real(120.0));
        assert_eq!(dict["SongSignatureNumerator"], TestPlist::Integer(4));
    }

    /// 判据 (c)：同一工程两次导出逐字节相同（含二进制 plist）。
    #[test]
    fn filled_project_bundle_is_byte_deterministic() {
        let project = yeban_model::samples::filled_project();
        let first = build_bundle(&project, "000", "Arrangement");
        let second = build_bundle(&project, "000", "Arrangement");
        assert_eq!(first.files.len(), second.files.len());
        for (path, bytes) in &first.files {
            assert_eq!(Some(bytes), second.files.get(path), "{path} 必须逐字节相同");
        }
        assert_eq!(first.losses, second.losses);
    }

    /// 判据 (d)：含不可映射构造的工程有**非空**损失表，两个前缀都出现，且表写进了文件。
    #[test]
    fn a_project_with_unmappable_features_has_a_non_vacuous_loss_table() {
        let empty = build_bundle(&YebanProjectV1::default(), "000", "Empty");
        let rich = build_bundle(&unmappable_project(), "000", "Rich");

        assert!(
            !rich.losses.is_empty(),
            "R125: 含不可映射构造的工程必须有损失条目（空表 ⇒ 下面的量词全部真空）"
        );
        assert!(
            !empty.losses.is_empty(),
            "实测: 默认工程也有损失条目 ⇒ 它的域同样必须钉住（⛔ 不能假设为空）"
        );

        assert!(
            rich.losses
                .iter()
                .any(|loss| loss.reason.starts_with(LOSS_UNMAPPED_PREFIX)),
            "必须有 `未映射:` 条目"
        );
        assert!(
            rich.losses
                .iter()
                .any(|loss| loss.reason.starts_with(LOSS_NOT_EQUIVALENT_PREFIX)),
            "必须有 `非等价:` 条目"
        );
        assert!(
            !empty
                .losses
                .iter()
                .any(|loss| loss.reason.contains("音频轨")),
            "空工程不得有音频轨条目"
        );
        assert!(
            rich.losses
                .iter()
                .any(|loss| loss.reason.contains("音频轨")),
            "音频轨必须被点名"
        );
        assert!(
            rich.losses
                .iter()
                .any(|loss| loss.reason.contains("辅助返回轨")),
            "辅助返回轨必须被点名"
        );
        assert!(
            rich.losses
                .iter()
                .any(|loss| loss.reason.contains("自动化泳道")),
            "自动化泳道必须被点名"
        );

        let embedded: Vec<String> = rich
            .losses
            .iter()
            .map(|loss| format!("{}: {}", loss.entity, loss.reason))
            .collect();
        let parsed = read_bplist(&rich.files["Alternatives/000/MetaData.plist"]);
        let dict = dict_of(&parsed);
        let Some(TestPlist::Array(items)) = dict.get(META_DATA_LOSS_KEY) else {
            panic!("MetaData.plist 必须带 {META_DATA_LOSS_KEY}");
        };
        let written: Vec<String> = items
            .iter()
            .map(|item| match item {
                TestPlist::Text(text) => text.clone(),
                other => panic!("损失条目必须是字符串，得到 {other:?}"),
            })
            .collect();
        assert_eq!(written, embedded, "文件里的损失表必须与返回的逐条相同");
    }

    /// 判据 (e)：**报告出来的**损失表与 `MetaData.plist` 里**落盘的**那张表逐条相同。
    #[test]
    fn reported_loss_table_equals_the_embedded_plist_table_entry_for_entry() {
        assert_plist_matches_losses(&build_bundle(&unmappable_project(), "000", "Reported"));
        assert_plist_matches_losses(&build_bundle_from_donor(
            &unmappable_project(),
            "000",
            "Reported",
        ));
    }

    /// 落盘的 [`META_DATA_LOSS_KEY`] 与 `bundle.losses` 逐条（条数 / 顺序 / 全文 / 分类）相同。
    fn assert_plist_matches_losses(bundle: &LogicBundle) {
        assert!(
            !bundle.losses.is_empty(),
            "判据不得空转：含不可映射构造的工程必须至少有一条损失"
        );
        assert!(
            bundle
                .losses
                .iter()
                .any(|loss| loss.reason.starts_with(LOSS_UNMAPPED_PREFIX)),
            "表里必须有 `未映射:` 条目，否则分类对账是空转"
        );
        assert!(
            bundle
                .losses
                .iter()
                .any(|loss| loss.reason.starts_with(LOSS_NOT_EQUIVALENT_PREFIX)),
            "表里必须有 `非等价:` 条目，否则分类对账是空转"
        );

        let parsed = read_bplist(&bundle.files["Alternatives/000/MetaData.plist"]);
        let dict = dict_of(&parsed);
        let Some(TestPlist::Array(items)) = dict.get(META_DATA_LOSS_KEY) else {
            panic!("MetaData.plist 必须带 {META_DATA_LOSS_KEY} 且是字符串数组");
        };
        assert_eq!(
            items.len(),
            bundle.losses.len(),
            "落盘表条数必须等于报告表条数"
        );

        for (index, (item, loss)) in items.iter().zip(&bundle.losses).enumerate() {
            let TestPlist::Text(entry) = item else {
                panic!("第 {index} 条落盘损失必须是字符串，得到 {item:?}");
            };
            let (entity, reason) = entry
                .split_once(": ")
                .expect("落盘损失必须形如 `<entity>: <reason>`");
            assert_eq!(
                entity, loss.entity,
                "第 {index} 条落盘损失的 entity 与报告表不同（落盘 `{entity}` / 报告 `{}`）",
                loss.entity
            );
            assert_eq!(
                reason, loss.reason,
                "第 {index} 条落盘损失的 reason 与报告表不同（落盘 `{reason}` / 报告 `{}`）",
                loss.reason
            );
            let classified = if loss.reason.starts_with(LOSS_UNMAPPED_PREFIX) {
                "未映射"
            } else if loss.reason.starts_with(LOSS_NOT_EQUIVALENT_PREFIX) {
                "非等价"
            } else {
                panic!("第 {index} 条报告的损失没有可分类的前缀：`{entry}`");
            };
            assert_eq!(
                classified == "未映射",
                reason.starts_with(LOSS_UNMAPPED_PREFIX),
                "第 {index} 条（`{entry}`）的分类与报告表不同：报告是 `{classified}`，\
                 落盘的 reason 里没有对应的前缀"
            );
            assert_eq!(
                entry,
                &format!("{}: {}", loss.entity, loss.reason),
                "第 {index} 条落盘损失的内容与报告表不同"
            );
        }
    }

    /// 往返：写入的音符经"实测布局的读取器"读回（音高/力度/起点/时值）。
    #[test]
    fn written_notes_round_trip_through_the_measured_layout() {
        let bundle = build_bundle(&fixture_project(), "000", "Fixture");
        let data = &bundle.files["Alternatives/000/ProjectData"];
        let records = read_records(data);

        let region = records
            .iter()
            .find(|record| record.tag == LOGIC_REGION_TAG)
            .expect("必须有一个 region");
        assert_eq!(read_region_name(region), "Piano");
        let sequence = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG
                    && record.cluster == region.cluster
                    && record
                        .body
                        .first()
                        .is_some_and(|byte| *byte == LOGIC_NOTE_STATUS)
            })
            .expect("region 必须有音符序列");
        let notes = decode_note_lines(&sequence.body);
        assert_eq!(
            notes,
            vec![
                (3_840, 480, 60, 100),
                (4_800, 480, 64, 90),
                (5_760, 480, 67, 80),
            ],
            "摆放起点 (3840) + 音符内起点，时值 480，音高/力度逐条相同"
        );
        assert_eq!(bundle.mapped_regions, 1);
        assert_eq!(bundle.mapped_notes, 3);
    }

    /// 判据：region 名写在**实测的载荷偏移**上 —— 长度 `u16` 小端**字节数** @ 载荷 `+0x10`、
    #[test]
    fn region_name_field_sits_at_the_measured_payload_offsets() {
        let mut project = fixture_project();
        let clip_id = test_id(10);
        project
            .clip_pool
            .get_mut(&clip_id)
            .expect("夹具必须有片段池条目")
            .name = "夜半".to_owned();

        let bundle = build_bundle(&project, "000", "RegionName");
        let data = &bundle.files["Alternatives/000/ProjectData"];
        let records = read_records(data);
        let region = records
            .iter()
            .find(|record| record.tag == LOGIC_REGION_TAG)
            .expect("必须有 region qeSM");

        assert_eq!(
            &region.body[0x10..0x12],
            &[0x06, 0x00],
            "region 载荷 +0x10 必须是实测的 u16 小端**字节数**（夜半 = 6 字节）"
        );
        assert_eq!(
            &region.body[0x12..0x18],
            &[0xE5, 0xA4, 0x9C, 0xE5, 0x8D, 0x8A],
            "region 载荷 +0x12 起必须是名字的 UTF-8 字节"
        );
        assert_eq!(
            &region.body[0x18..0x1c],
            &[0, 0, 0, 0],
            "名字之后的 4 个字节实测全为 0"
        );
        assert_eq!(
            LOGIC_RECORD_HEADER + LOGIC_REGION_NAME_PAYLOAD_OFFSET,
            0x34,
            "实测的记录内偏移是 0x34"
        );
        assert_eq!(read_region_name(region), "夜半");
    }

    /// **可选**判据：本机存在 Apple 演示工程时，用它核对同一套头部读数；不存在就跳过。
    #[test]
    fn local_demo_projects_match_the_measured_header_layout_when_present() {
        let demos = [
            "/Library/Application Support/Logic/Logic Pro X Demosongs/Swing!.logicx/Alternatives/004/ProjectData",
            "/Library/Application Support/Logic/Logic Pro X Demosongs/ocean eyes.logicx/Alternatives/001/ProjectData",
        ];
        let present = demos
            .iter()
            .filter(|demo| std::path::Path::new(demo).exists())
            .count();
        assert!(
            present == 0 || present == demos.len(),
            "演示工程必须全在或全不在: 现在 {present}/{}",
            demos.len()
        );
        if present == 0 {
            eprintln!(
                "SKIP(vacuous): 0/{} 个 Logic 演示工程存在 ⇒ 本判据未做任何核对",
                demos.len()
            );
            return;
        }
        let mut checked = 0usize;
        for demo in demos {
            let bytes = ok_or_continue!(std::fs::read(demo));
            assert_eq!(&bytes[..4], &LOGIC_ROOT_MAGIC, "{demo}");
            assert_eq!(
                u32_le(&bytes, LOGIC_DECLARED_LENGTH_OFFSET) as usize,
                bytes.len() - LOGIC_ROOT_HEADER,
                "{demo} 的声明长度"
            );
            assert_eq!(
                &bytes[LOGIC_FIRST_RECORD_OFFSET..LOGIC_FIRST_RECORD_OFFSET + 4],
                &LOGIC_SONG_TAG,
                "{demo} 的第一个 chunk 必须是 gnoS"
            );
            let version = u16_le(&bytes, LOGIC_FORMAT_VERSION_OFFSET);
            assert!(
                (0x06DC..=0x09D0).contains(&version),
                "{demo} 的根头版本码必须落在实测区间内，实测 {version:#06x}"
            );
            assert_eq!(
                &bytes[LOGIC_ROOT_STABLE_OFFSET..LOGIC_ROOT_STABLE_OFFSET + 10],
                &LOGIC_ROOT_STABLE_FIELDS,
                "{demo} 的根头 0x06..0x0f 必须是那十个恒定字节"
            );
            for (at, tag) in record_offsets(&bytes) {
                assert_eq!(
                    u16_le(&bytes, at + 0x16),
                    2,
                    "{demo} 的 {:?} 记录 +0x16 实测恒为 2",
                    String::from_utf8_lossy(&tag)
                );
                assert_eq!(
                    u16_le(&bytes, at + 0x18),
                    0,
                    "{demo} 的记录头 +0x18 实测恒为 0"
                );
            }
            checked += 1;
        }
        assert_eq!(checked, demos.len(), "存在就该全部核对过（下界 = 夹具数）");
        eprintln!("可选演示工程核对：{checked}/{} 个文件核对通过", demos.len());
    }

    /// **可选**判据：本机存在 Apple 演示工程时，逐条核对**全部** `qeSM` 记录的名字字段就是
    #[test]
    fn real_demo_qesm_records_use_the_measured_name_field_when_present() {
        let demos = [
            "/Library/Application Support/Logic/Logic Pro X Demosongs/Swing!.logicx/Alternatives/004/ProjectData",
            "/Library/Application Support/Logic/Logic Pro X Demosongs/ocean eyes.logicx/Alternatives/001/ProjectData",
        ];
        let present = demos
            .iter()
            .filter(|demo| std::path::Path::new(demo).exists())
            .count();
        assert!(
            present == 0 || present == demos.len(),
            "演示工程必须全在或全不在: 现在 {present}/{}",
            demos.len()
        );
        if present == 0 {
            eprintln!(
                "SKIP(vacuous): 0/{} 个 Logic 演示工程存在 ⇒ 本判据未做任何核对",
                demos.len()
            );
            return;
        }
        let mut present = 0usize;
        for demo in demos {
            let bytes = ok_or_continue!(std::fs::read(demo));
            present += 1;
            let mut regions = 0usize;
            for (at, tag, size, _cluster) in walk_chunk_run(&bytes, LOGIC_ROOT_HEADER, bytes.len())
            {
                if tag != LOGIC_REGION_TAG {
                    continue;
                }
                let payload = &bytes[at + LOGIC_RECORD_HEADER..at + LOGIC_RECORD_HEADER + size];
                assert!(
                    payload.len() >= 0x16,
                    "{demo} 的 qeSM 载荷只有 {} 字节，放不下 +0x10 的字段",
                    payload.len()
                );
                let length = usize::from(u16_le(payload, 0x10));
                assert!(
                    0x12 + length + 4 <= payload.len(),
                    "{demo} 的 qeSM 载荷 +0x10 长度字段 {length} 超出载荷（{} 字节）",
                    payload.len()
                );
                let name =
                    std::str::from_utf8(&payload[0x12..0x12 + length]).unwrap_or_else(|_| {
                        panic!("{demo} 的 qeSM 载荷 +0x12 起 {length} 字节不是合法 UTF-8")
                    });
                assert_eq!(
                    &payload[0x12 + length..0x12 + length + 4],
                    &[0, 0, 0, 0],
                    "{demo} 的名字 `{name}` 之后 4 字节实测必须全为 0"
                );
                regions += 1;
            }
            assert!(regions > 0, "{demo} 必须至少有 1 条 qeSM");
            eprintln!(
                "可选 qeSM 名字布局核对：{demo} —— {regions} 条记录，载荷 +0x10 = u16 小端字节数、\
                 +0x12 起 UTF-8 名字、其后 4 字节 0"
            );
        }
        assert_eq!(present, demos.len(), "走到这里说明都在（下界 = 夹具数）");
        eprintln!("可选演示工程核对完成：{present}/{}", demos.len());
    }

    /// 走完一段 chunk 流（从 `base` 到 `limit`），返回 `(偏移, tag, size, cluster)`。
    fn walk_chunk_run(
        bytes: &[u8],
        base: usize,
        limit: usize,
    ) -> Vec<(usize, [u8; 4], usize, u32)> {
        let mut out = Vec::new();
        let mut at = base;
        while at + LOGIC_RECORD_HEADER <= limit {
            let tag = [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
            let size = u32_le(bytes, at + LOGIC_RECORD_SIZE_OFFSET) as usize;
            let cluster = u32_le(bytes, at + LOGIC_RECORD_CLUSTER_OFFSET);
            out.push((at, tag, size, cluster));
            let end = at + LOGIC_RECORD_HEADER + size;
            if end > limit {
                break;
            }
            at = end;
        }
        out
    }

    /// 一段 chunk 流里**嵌套**的 chunk 家族（从"载荷以根魔数开头"的地方按同一套记录头再走一层）。
    fn nested_chunk_families(bytes: &[u8], base: usize, limit: usize) -> Vec<String> {
        let mut found = Vec::new();
        for (at, _tag, size, _cluster) in walk_chunk_run(bytes, base, limit) {
            let body = at + LOGIC_RECORD_HEADER;
            let end = body + size;
            if size < LOGIC_ROOT_HEADER
                || end > bytes.len()
                || bytes[body..body + 4] != LOGIC_ROOT_MAGIC
            {
                continue;
            }
            for (nested_at, nested_tag, nested_size, _nested_cluster) in
                walk_chunk_run(bytes, body + LOGIC_ROOT_HEADER, end)
            {
                let fits = nested_at + LOGIC_RECORD_HEADER + nested_size <= end;
                if fits && nested_tag.iter().all(u8::is_ascii_graphic) {
                    found.push(decode_chunk_tag(&nested_tag));
                }
            }
        }
        found
    }

    /// 一份 `ProjectData` 实际写出的 chunk 家族（解码后可读名）。
    fn emitted_chunk_families(bytes: &[u8]) -> BTreeSet<String> {
        walk_chunk_run(bytes, LOGIC_ROOT_HEADER, bytes.len())
            .into_iter()
            .map(|(_at, tag, _size, _cluster)| decode_chunk_tag(&tag))
            .collect()
    }

    /// 解码：落盘字节 → 可读名（`gnoS` ⇒ `Song`）。
    #[test]
    fn chunk_tags_decode_by_reversing_their_stored_bytes() {
        assert_eq!(decode_chunk_tag(b"gnoS"), "Song");
        assert_eq!(decode_chunk_tag(b"qSvE"), "EvSq");
        assert_eq!(decode_chunk_tag(b"qeSM"), "MSeq");
        assert_eq!(decode_chunk_tag(&LOGIC_SONG_TAG), "Song");
        assert_eq!(stored_chunk_tag("Song"), "gnoS");
    }

    /// **无头确定性判据**：产物写出的 chunk 家族**只能是** [`WRITTEN_CHUNK_FAMILIES`]
    #[test]
    fn emitted_chunk_families_are_exactly_the_declared_written_set() {
        let declared: BTreeSet<&str> = WRITTEN_CHUNK_FAMILIES.into_iter().collect();
        for (project, alternative, expect_all) in [
            (YebanProjectV1::default(), "000", false),
            (fixture_project(), "000", true),
            (unmappable_project(), "001", true),
        ] {
            let bundle = build_bundle(&project, alternative, "Chunks");
            let data = &bundle.files[&format!("Alternatives/{alternative}/ProjectData")];
            let emitted = emitted_chunk_families(data);
            let emitted_refs: BTreeSet<&str> = emitted.iter().map(String::as_str).collect();
            let undeclared: Vec<&&str> = emitted_refs.difference(&declared).collect();
            assert!(
                undeclared.is_empty(),
                "{alternative}: 产物写出了未声明的 chunk 家族 {undeclared:?}"
            );
            if expect_all {
                assert_eq!(
                    emitted_refs, declared,
                    "{alternative}: 有 region 的工程必须写满声明的三个家族"
                );
            }
            assert!(
                nested_chunk_families(data, LOGIC_ROOT_HEADER, data.len()).is_empty(),
                "{alternative}: 产物里不得出现嵌套 chunk 标识符"
            );
        }
    }

    /// **无头确定性判据**：实测差集 `真实 − 产物` **恰好**等于 [`MISSING_CHUNK_FAMILIES`]，
    #[test]
    fn every_missing_chunk_family_is_registered_in_the_loss_table() {
        let real: BTreeSet<&str> = MEASURED_REAL_CHUNK_FAMILIES.into_iter().collect();
        let written: BTreeSet<&str> = WRITTEN_CHUNK_FAMILIES.into_iter().collect();
        assert_eq!(
            real.len(),
            MEASURED_REAL_CHUNK_FAMILIES.len(),
            "实测家族列表不得重复"
        );
        assert_eq!(
            written.len(),
            WRITTEN_CHUNK_FAMILIES.len(),
            "写入家族列表不得重复"
        );
        let difference: BTreeSet<&str> = real.difference(&written).copied().collect();
        let declared: BTreeSet<&str> = MISSING_CHUNK_FAMILIES
            .iter()
            .map(|(name, _role)| *name)
            .collect();
        assert_eq!(
            declared.len(),
            MISSING_CHUNK_FAMILIES.len(),
            "缺失清单不得重复"
        );
        assert_eq!(declared, difference, "缺失清单必须恰好等于实测差集");

        let bundle = build_bundle(&fixture_project(), "000", "Losses");
        assert!(
            !bundle.losses.is_empty(),
            "R125: 空的 `bundle.losses` 会让下面的量词真空通过"
        );
        let data = &bundle.files["Alternatives/000/ProjectData"];
        let emitted = emitted_chunk_families(data);
        for (name, _role) in MISSING_CHUNK_FAMILIES {
            assert!(
                !emitted.contains(name),
                "{name} 是缺失家族，不该出现在产物里"
            );
            assert!(
                bundle.losses.iter().any(|loss| {
                    loss.reason.starts_with(LOSS_UNMAPPED_PREFIX) && loss.reason.contains(name)
                }),
                "缺失家族 {name} 必须有一条点名它的 `未映射:` 条目"
            );
        }
        assert!(
            bundle
                .losses
                .iter()
                .any(|loss| loss.reason == CONTAINER_HEADER_CAVEAT),
            "容器头的实测偏差必须登记为损失"
        );
        assert!(
            bundle
                .losses
                .iter()
                .any(|loss| loss.reason == REGION_PAYLOAD_CAVEAT),
            "region 载荷除名字字段以外的实测偏差必须登记为损失"
        );
    }

    /// **诊断判据（路径驱动：两个本机 Apple 演示工程都存在时才跑，否则干净 skip）**：
    #[test]
    fn logic_chunk_families_compare_side_by_side_when_the_demos_are_present() {
        let demos = [
            "/Library/Application Support/Logic/Logic Pro X Demosongs/Swing!.logicx/Alternatives/004/ProjectData",
            "/Library/Application Support/Logic/Logic Pro X Demosongs/ocean eyes.logicx/Alternatives/001/ProjectData",
        ];

        let bundle = build_bundle(&yeban_model::samples::filled_project(), "000", "Chunks");
        let ours_bytes = &bundle.files["Alternatives/000/ProjectData"];
        let ours = emitted_chunk_families(ours_bytes);
        let ours_nested = nested_chunk_families(ours_bytes, LOGIC_ROOT_HEADER, ours_bytes.len());
        eprintln!(
            "ours  Alternatives/000/ProjectData ({} B): {}",
            ours_bytes.len(),
            ours.iter().cloned().collect::<Vec<_>>().join(", ")
        );
        assert_eq!(
            ours.iter().map(String::as_str).collect::<BTreeSet<_>>(),
            WRITTEN_CHUNK_FAMILIES.into_iter().collect::<BTreeSet<_>>()
        );

        let mut measured: BTreeSet<String> = BTreeSet::new();
        let mut real_nested: BTreeSet<String> = BTreeSet::new();
        let mut present = 0usize;
        for demo in demos {
            let bytes = ok_or_continue!(std::fs::read(demo));
            present += 1;
            let records = walk_chunk_run(&bytes, LOGIC_ROOT_HEADER, bytes.len());
            let families: BTreeSet<String> = records
                .iter()
                .map(|(_at, tag, _size, _cluster)| decode_chunk_tag(tag))
                .collect();
            real_nested.extend(nested_chunk_families(
                &bytes,
                LOGIC_ROOT_HEADER,
                bytes.len(),
            ));
            measured.extend(families.iter().cloned());
            eprintln!(
                "real  {} ({} B, {} chunk records): {}",
                demo.split('/').nth(5).unwrap_or(demo),
                bytes.len(),
                records.len(),
                families.iter().cloned().collect::<Vec<_>>().join(", ")
            );
        }
        if present == 0 {
            eprintln!("skip: 本机没有 Apple 演示工程（CI 上不存在 ⇒ 本判据不跑、绝不红）");
            return;
        }
        eprintln!(
            "nested chunk identifiers — ours: [{}] ; real: [{}]",
            ours_nested.join(", "),
            real_nested.iter().cloned().collect::<Vec<_>>().join(", ")
        );

        let measured_refs: BTreeSet<&str> = measured.iter().map(String::as_str).collect();
        let declared: BTreeSet<&str> = MEASURED_REAL_CHUNK_FAMILIES.into_iter().collect();
        let unrecorded: Vec<&&str> = measured_refs.difference(&declared).collect();
        assert!(
            unrecorded.is_empty(),
            "实测到未登记的 chunk 家族（必须补进 MEASURED_REAL_CHUNK_FAMILIES）: {unrecorded:?}"
        );
        assert!(
            present == 0 || present == demos.len(),
            "演示工程必须全在或全不在: 现在 {present}/{}",
            demos.len()
        );
        if present == 0 {
            eprintln!(
                "SKIP(vacuous): 0/{} 个 Logic 演示工程存在 ⇒ 本判据未做任何家族对账",
                demos.len()
            );
            return;
        }
        assert_eq!(present, demos.len(), "走到这里说明都在");
        assert_eq!(
            measured_refs, declared,
            "演示工程都在时，实测并集必须逐族等于声明的 27 个家族"
        );
        let written: BTreeSet<&str> = WRITTEN_CHUNK_FAMILIES.into_iter().collect();
        let difference: BTreeSet<&str> = measured_refs.difference(&written).copied().collect();
        eprintln!(
            "set difference (real has, ours does not): {} families: {}",
            difference.len(),
            difference.iter().copied().collect::<Vec<_>>().join(", ")
        );
    }

    /// **无头确定性判据（有牙）**：本切片**刻意不写** `Trak` 轨道家族，并把这一省略**点名登记**
    #[test]
    fn track_family_is_measured_but_deliberately_unwritten() {
        const STORED_TRACK_TAG: [u8; 4] = [0x6b, 0x61, 0x72, 0x54];
        for (project, alternative) in [(fixture_project(), "000"), (unmappable_project(), "001")] {
            let bundle = build_bundle(&project, alternative, "Tracks");
            let data = &bundle.files[&format!("Alternatives/{alternative}/ProjectData")];
            let strays: Vec<usize> = read_records(data)
                .iter()
                .enumerate()
                .filter(|(_index, record)| record.tag == STORED_TRACK_TAG)
                .map(|(index, _record)| index)
                .collect();
            assert!(
                strays.is_empty(),
                "{alternative}: 产物里不得出现落盘 `karT` 记录 —— 参考实现（MIT）说轨道不能凭空合成，\
                 只能克隆 Logic 存过的 donor 的通道簇，而**自研**路线不引入这种 donor\
                 （donor 路线是另一条：`build_bundle_from_donor`）；\
                 实测多出的记录下标 {strays:?}"
            );
            assert!(
                !emitted_chunk_families(data).contains("Trak"),
                "{alternative}: `Trak` 不得进入写出家族集合"
            );
            let loss = bundle
                .losses
                .iter()
                .find(|loss| {
                    loss.reason.starts_with(LOSS_UNMAPPED_PREFIX)
                        && loss.reason.contains("Trak")
                        && loss.reason.contains("karT")
                })
                .unwrap_or_else(|| {
                    panic!("{alternative}: `Trak` 必须有一条点名它的 `未映射:` 损失条目")
                });
            for needle in [
                "0x00040000",
                "0x00080000",
                "2−1=1",
                "77−1=76",
                "43−1=42",
                "11−1=10",
                "35−1=34",
                "0x50",
                "subtype 恒 23",
                "jonkubis/logicproformatwriter",
            ] {
                assert!(
                    loss.reason.contains(needle),
                    "{alternative}: `Trak` 的损失条目必须写出实测读数 {needle:?}，\
                     实际登记文本为：{}",
                    loss.reason
                );
            }
        }
    }

    /// **路径驱动判据（两个本机 Apple 演示工程都存在时才跑，否则干净 skip）**：
    #[test]
    fn real_demo_track_family_shape_matches_the_measurement_when_present() {
        let demos = [
            (
                "/Library/Application Support/Logic/Logic Pro X Demosongs/Swing!.logicx/Alternatives/004/ProjectData",
                5_648_035u64,
                4_626usize,
                799usize,
                545usize,
                254usize,
                57u32,
                5u16,
                76u64,
                77usize,
                173usize,
            ),
            (
                "/Library/Application Support/Logic/Logic Pro X Demosongs/ocean eyes.logicx/Alternatives/001/ProjectData",
                4_075_622u64,
                4_094usize,
                753usize,
                245usize,
                508usize,
                56u32,
                4u16,
                42u64,
                43usize,
                104usize,
            ),
        ];
        const STORED_TRACK_TAG: [u8; 4] = [0x6b, 0x61, 0x72, 0x54];
        const FORWARD_KART: [u8; 4] = [0x54, 0x72, 0x61, 0x6b];

        let present = demos
            .iter()
            .filter(|entry| std::path::Path::new(entry.0).exists())
            .count();
        assert!(
            present == 0 || present == demos.len(),
            "演示工程必须全在或全不在: 现在 {present}/{}",
            demos.len()
        );
        if present == 0 {
            eprintln!(
                "SKIP(vacuous): 0/{} 个 Logic 演示工程存在 ⇒ 本判据未做任何核对",
                demos.len()
            );
            return;
        }
        let mut present = 0usize;
        for (
            path,
            size,
            record_count,
            trak_total,
            trak_empty,
            trak_filled,
            filled_len,
            kind,
            plist_tracks,
            arrange_filled,
            slot_objects_filled,
        ) in demos
        {
            let bytes = ok_or_continue!(std::fs::read(path));
            present += 1;
            assert_eq!(bytes.len() as u64, size, "{path}: ProjectData 字节数");
            let offsets = record_offsets(&bytes);
            assert_eq!(offsets.len(), record_count, "{path}: 全文件记录条数");
            let end = offsets.last().map_or(LOGIC_ROOT_HEADER, |(at, _tag)| {
                *at + LOGIC_RECORD_HEADER + u32_le(&bytes, *at + LOGIC_RECORD_SIZE_OFFSET) as usize
            });
            assert_eq!(end, bytes.len(), "{path}: 记录流必须恰好铺满声明载荷");

            let trak: Vec<usize> = offsets
                .iter()
                .filter(|(_at, tag)| *tag == STORED_TRACK_TAG)
                .map(|(at, _tag)| *at)
                .collect();
            assert_eq!(trak.len(), trak_total, "{path}: Trak 记录条数");
            let empty = trak
                .iter()
                .filter(|at| u32_le(&bytes, *at + LOGIC_RECORD_SIZE_OFFSET) == 0)
                .count();
            let filled: Vec<usize> = trak
                .iter()
                .copied()
                .filter(|at| u32_le(&bytes, *at + LOGIC_RECORD_SIZE_OFFSET) != 0)
                .collect();
            assert_eq!(empty, trak_empty, "{path}: Trak 空载荷条数");
            assert_eq!(filled.len(), trak_filled, "{path}: Trak 非 0 载荷条数");
            assert!(
                filled
                    .iter()
                    .all(|at| u32_le(&bytes, *at + LOGIC_RECORD_SIZE_OFFSET) == filled_len),
                "{path}: Trak 非 0 载荷长度必须恒为实测的 {filled_len}"
            );
            assert!(
                trak.iter().all(|at| u16_le(&bytes, at + 4) == kind),
                "{path}: Trak 记录头 kind（+0x04）必须恒为实测的 {kind}"
            );
            assert!(
                trak.iter().all(|at| u16_le(&bytes, at + 6) == 23),
                "{path}: Trak 记录头 subtype（+0x06）实测恒为 23"
            );

            assert_eq!(
                occurrences(&bytes, &FORWARD_KART),
                0,
                "{path}: 实测没有嵌套的 `karT`（正序四字节 0 次）"
            );
            assert_eq!(
                occurrences(&bytes, &STORED_TRACK_TAG),
                trak_total,
                "{path}: 落盘 `karT` 四字节的出现次数必须恰好等于 Trak 记录条数（没有第二处）"
            );

            for at in &filled {
                let len = u32_le(&bytes, *at + LOGIC_RECORD_SIZE_OFFSET) as usize;
                let body = &bytes[*at + LOGIC_RECORD_HEADER..*at + LOGIC_RECORD_HEADER + len];
                if let Some(name) = printable_name_shaped_field(body) {
                    panic!(
                        "{path}: 实测 Trak 载荷里**没有**名字字段，但在偏移 {at} 的载荷里读到 {name:?}"
                    );
                }
            }

            let meta = path.replace("ProjectData", "MetaData.plist");
            let meta_bytes = std::fs::read(&meta).expect("演示工程的 MetaData.plist 必须可读");
            let plist = read_bplist(&meta_bytes);
            assert_eq!(
                dict_of(&plist).get("NumberOfTracks"),
                Some(&TestPlist::Integer(plist_tracks as i64)),
                "{path}: MetaData.plist 的 NumberOfTracks"
            );
            assert!(
                (trak_filled as u64) > plist_tracks,
                "{path}: 非 0 Trak 条数（{trak_filled}）必须严格大于轨道数（{plist_tracks}）—— \
                 因为这一族不是一张表，而是记录头 +0x08 分出的三个子群"
            );

            let cluster_of = |at: usize| u32_le(&bytes, at + LOGIC_RECORD_CLUSTER_OFFSET);
            let body_first = |at: usize| bytes[at + LOGIC_RECORD_HEADER];
            let body_word8 = |at: usize| u32_le(&bytes, at + LOGIC_RECORD_HEADER + 8);
            let rank_at = |at: usize| bytes[at + 0x12];

            let arrange: Vec<usize> = filled
                .iter()
                .copied()
                .filter(|at| cluster_of(*at) == 0x0004_0000)
                .collect();
            let slots: Vec<usize> = filled
                .iter()
                .copied()
                .filter(|at| cluster_of(*at) == 0x0008_0000)
                .collect();
            assert_eq!(
                arrange.len(),
                arrange_filled,
                "{path}: `+0x08 == 0x00040000` 组（编排轨行）的非 0 载荷条数"
            );
            assert_eq!(
                slots.len(),
                slot_objects_filled,
                "{path}: `+0x08 == 0x00080000` 组（每个预分配混音槽一条）的非 0 载荷条数"
            );
            assert_eq!(
                arrange.len() as u64 - 1,
                plist_tracks,
                "{path}: 编排轨行非 0 条数 − 1 必须**恰好等于** MetaData.plist 的 NumberOfTracks\
                 （多出来的那条是 master 行）—— 这是本轮从 MIT 参考实现读到、在真实字节上复核的语义"
            );
            let masters: Vec<usize> = arrange
                .iter()
                .copied()
                .filter(|at| body_first(*at) == 3)
                .collect();
            assert_eq!(
                masters.len(),
                1,
                "{path}: 编排轨行里必须**恰好一条** master 行（载荷 +0x00 == 3）"
            );
            assert_eq!(
                body_word8(masters[0]),
                0x50,
                "{path}: master 行的载荷 +0x08 必须指向实测的通道槽 0x50"
            );
            assert!(
                arrange
                    .iter()
                    .filter(|at| body_first(**at) != 3)
                    .all(|at| body_first(*at) == 1),
                "{path}: 非 master 的编排轨行载荷 +0x00 实测恒为 1"
            );
            let mut ranks: Vec<u8> = arrange.iter().map(|at| rank_at(*at)).collect();
            ranks.sort_unstable();
            assert_eq!(
                ranks,
                (0..=plist_tracks as u8).collect::<Vec<u8>>(),
                "{path}: 编排轨行的记录头 +0x12 单字节序号必须恰好是 0..=NumberOfTracks"
            );
            let mut slot_numbers: Vec<u32> = slots.iter().map(|at| body_word8(*at)).collect();
            let distinct = {
                slot_numbers.sort_unstable();
                slot_numbers.dedup();
                slot_numbers.len()
            };
            assert_eq!(
                distinct,
                slots.len(),
                "{path}: `+0x08 == 0x00080000` 组的载荷 +0x08 槽号必须互不相同"
            );

            eprintln!(
                "可选 Trak 家族核对：{path} —— {trak_total} 条（{trak_empty} 空 + {trak_filled} 非 0，\
                 长 {filled_len}），kind {kind}，subtype 23，NumberOfTracks {plist_tracks}"
            );
        }
        assert_eq!(present, demos.len(), "走到这里说明都在（下界 = 夹具数）");
        eprintln!("可选演示工程核对完成：{present}/{}", demos.len());
    }

    /// 一段字节里 `needle` 作为子串出现的次数（用来证明"某四个字节在本族里出现多少次"）。
    fn occurrences(haystack: &[u8], needle: &[u8]) -> usize {
        if needle.is_empty() || haystack.len() < needle.len() {
            return 0;
        }
        haystack
            .windows(needle.len())
            .filter(|window| *window == needle)
            .count()
    }

    /// 实测定义下的"名字形态字段"：`u16` 小端长度（`2..=96`）+ 全可打印 ASCII + `\0`。
    fn printable_name_shaped_field(body: &[u8]) -> Option<String> {
        if body.len() < 3 {
            return None;
        }
        for at in 0..=body.len() - 3 {
            let length = usize::from(u16_le(body, at));
            if !(2..=96).contains(&length) || at + 2 + length > body.len() {
                continue;
            }
            if body[at + 2 + length - 1] != 0 {
                continue;
            }
            let text = &body[at + 2..at + 2 + length - 1];
            if text.is_empty() || !text.iter().all(|byte| (0x20..=0x7e).contains(byte)) {
                continue;
            }
            return Some(String::from_utf8_lossy(text).into_owned());
        }
        None
    }

    /* -------------------------------------------------------------- *
     * 供体（donor）路线
     * -------------------------------------------------------------- */

    /// 按 36 字节记录头的载荷长度把整个 chunk 流切成**整条记录**的切片。
    fn record_slices(bytes: &[u8]) -> Vec<&[u8]> {
        let mut out = Vec::new();
        let mut at = LOGIC_ROOT_HEADER;
        while at + LOGIC_RECORD_HEADER <= bytes.len() {
            let size = u32_le(bytes, at + LOGIC_RECORD_SIZE_OFFSET) as usize;
            assert!(
                at + LOGIC_RECORD_HEADER + size <= bytes.len(),
                "记录越过 EOF（偏移 {at:#x}）"
            );
            out.push(&bytes[at..at + LOGIC_RECORD_HEADER + size]);
            at += LOGIC_RECORD_HEADER + size;
        }
        assert_eq!(at, bytes.len(), "记录流必须恰好铺满文件");
        out
    }

    /// 一条记录的可读 tag（把落盘的四个字节反序）。
    fn readable_tag(record: &[u8]) -> String {
        let mut bytes = [record[0], record[1], record[2], record[3]];
        bytes.reverse();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// 供体路线**允许**与供体不同的那 4 条记录的下标。
    fn patched_record_indices(records: &[&[u8]]) -> Vec<usize> {
        let mut out = Vec::new();
        for (index, record) in records.iter().enumerate() {
            let tag = [record[0], record[1], record[2], record[3]];
            let cluster = u32_le(record, LOGIC_RECORD_CLUSTER_OFFSET);
            let first = record.get(LOGIC_RECORD_HEADER).copied();
            let meter = tag == LOGIC_SEQUENCE_TAG
                && cluster == 0
                && first == Some(LOGIC_METER_MARKER as u8);
            let tempo = tag == LOGIC_SEQUENCE_TAG
                && cluster == 0
                && first == Some(LOGIC_TEMPO_MARKER as u8);
            let region = tag == LOGIC_REGION_TAG && cluster == LOGIC_DONOR_REGION_CLUSTER;
            let notes = tag == LOGIC_SEQUENCE_TAG && cluster == LOGIC_DONOR_REGION_CLUSTER;
            if meter || tempo || region || notes {
                out.push(index);
            }
        }
        out
    }

    /// **判据（有牙）**：产物里供体的通道簇逐字节原样，且**只有** 4 条记录与供体不同。
    #[test]
    fn donor_cluster_is_carried_byte_for_byte_and_only_four_records_change() {
        let donor = record_slices(LOGIC_DONOR_PROJECT_DATA);
        let data = project_data_from_donor(&fixture_project());
        let output = record_slices(&data.bytes);

        assert_eq!(donor.len(), LOGIC_DONOR_RECORD_COUNT, "供体的实测记录条数");
        assert_eq!(
            output.len(),
            LOGIC_DONOR_RECORD_COUNT,
            "供体路线必须保留供体的记录条数"
        );
        assert_eq!(
            u16_le(&data.bytes, LOGIC_FORMAT_VERSION_OFFSET),
            LOGIC_DONOR_VERSION_CODE,
            "供体路线保留供体自己的根头版本码"
        );

        let patched = patched_record_indices(&donor);
        assert_eq!(
            patched.len(),
            LOGIC_DONOR_PATCHED_RECORDS,
            "只允许这 4 条记录不同，实测定位到 {patched:?}"
        );
        let changed: Vec<usize> = (0..donor.len())
            .filter(|index| donor[*index] != output[*index])
            .collect();
        assert_eq!(changed, patched, "**只有**这 4 条记录可以与供体不同");

        let mut seen: Vec<(&str, usize)> = Vec::new();
        for name in [
            "Envi", "AuCO", "GenM", "Trak", "InSt", "Layr", "ScSt", "SngO", "CorM", "Hypr", "Styl",
            "TxSt", "AuCn", "AuCU", "Vide",
        ] {
            let donor_rows: Vec<&[u8]> = donor
                .iter()
                .copied()
                .filter(|record| readable_tag(record) == name)
                .collect();
            let output_rows: Vec<&[u8]> = output
                .iter()
                .copied()
                .filter(|record| readable_tag(record) == name)
                .collect();
            assert_eq!(donor_rows.len(), output_rows.len(), "家族 `{name}` 的条数");
            for (left, right) in donor_rows.iter().zip(output_rows.iter()) {
                assert_eq!(left, right, "家族 `{name}` 必须逐字节等于供体");
            }
            seen.push((name, donor_rows.len()));
        }
        for (name, count) in LOGIC_DONOR_CHUNK_FAMILIES {
            let measured = seen
                .iter()
                .find(|(family, _)| *family == name)
                .map(|(_, count)| *count);
            if measured.is_some() {
                assert_eq!(measured, Some(count), "家族 `{name}` 的实测条数");
            }
        }
        assert!(seen.contains(&("AuCO", 376)), "OCuA 混音条 376 条");
        assert!(seen.contains(&("Envi", 12)), "ivnE 环境对象 12 条");
        assert!(seen.contains(&("GenM", 1)), "MneG 1 条");
        assert!(seen.contains(&("Trak", 22)), "karT 轨道家族 22 条");
    }

    /// **判据（有牙）**：我们的拍号 / 速度 / region 名 / 音符真的出现在产物里。
    #[test]
    fn donor_splice_writes_our_tempo_meter_region_name_and_notes() {
        let project = fixture_project();
        assert_eq!(
            project.tracks.len(),
            LOGIC_DONOR_TRACK_COUNT,
            "夹具必须与供体的编排轨容量一致，否则本条判据问的不是同一个问题"
        );
        let data = project_data_from_donor(&project);
        let records = read_records(&data.bytes);

        let tempo = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG
                    && record.cluster == 0
                    && u32_le(&record.body, 0) == LOGIC_TEMPO_MARKER
            })
            .expect("速度 qSvE");
        assert_eq!(
            u32_le(&tempo.body, LOGIC_TEMPO_VALUE_OFFSET),
            1_280_000,
            "速度字必须是 round(128 × 10000)"
        );
        assert_eq!(read_meter(&records), Some((3, 4)), "拍号必须是 3/4");

        let region = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_REGION_TAG && record.cluster == LOGIC_DONOR_REGION_CLUSTER
            })
            .expect("被摆放的 region qeSM");
        assert_eq!(read_region_name(region), "Piano", "region 名必须是我们的");

        let notes = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG && record.cluster == LOGIC_DONOR_REGION_CLUSTER
            })
            .expect("region 的音符 qSvE");
        assert_eq!(notes.body.len(), 3 * 32 + 16, "载荷 = 32·N + 16");
        assert_eq!(
            decode_note_lines(&notes.body),
            vec![
                (3_840, 480, 60, 100),
                (4_800, 480, 64, 90),
                (5_760, 480, 67, 80)
            ],
            "三个音符必须逐字段读回（起始/时值/音高/力度）"
        );
        assert_eq!(data.mapped_regions, 1);
        assert_eq!(data.mapped_notes, 3);

        let bundle = build_bundle_from_donor(&project, "000", "Fixture");
        let meta = read_bplist(
            bundle
                .files
                .get("Alternatives/000/MetaData.plist")
                .expect("MetaData.plist"),
        );
        assert_eq!(
            dict_of(&meta).get("NumberOfTracks"),
            Some(&TestPlist::Integer(1)),
            "NumberOfTracks 必须是映射数"
        );
    }

    /// **判据（有牙）**：供体路线也逐字节确定性（两次导出相同）。
    #[test]
    fn donor_splice_is_byte_deterministic() {
        let project = fixture_project();
        let first = project_data_from_donor(&project);
        let second = project_data_from_donor(&project);
        assert_eq!(
            first.bytes, second.bytes,
            "两次 `ProjectData` 必须逐字节相同"
        );
        assert_eq!(first.losses, second.losses, "损失表必须相同");
        let left = build_bundle_from_donor(&project, "000", "Fixture");
        let right = build_bundle_from_donor(&project, "000", "Fixture");
        assert_eq!(left.files, right.files, "四个文件必须逐字节相同");
    }

    /// **判据（有牙）**：仓库里的供体与 `include_bytes!` 的字节完全相同，且许可与出处随文件走。
    #[test]
    fn vendored_donor_matches_the_embedded_bytes_and_carries_its_licence() {
        let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/logic-donor");
        let on_disk =
            std::fs::read(base.join("Alternatives/000/ProjectData")).expect("仓库里的供体文件");
        assert_eq!(on_disk.len(), LOGIC_DONOR_PROJECT_DATA_BYTES, "供体字节数");
        assert_eq!(
            on_disk, LOGIC_DONOR_PROJECT_DATA,
            "仓库里的供体必须与 include_bytes! 的逐字节相同"
        );
        let licence = std::fs::read_to_string(base.join("LICENSE")).expect("上游 LICENSE");
        assert!(licence.contains("MIT License"), "上游许可是 MIT 全文");
        assert!(
            licence.contains("Copyright (c) 2026 Jon Kubis"),
            "必须保留上游版权行"
        );
        let note = std::fs::read_to_string(base.join("README.md")).expect("出处说明");
        assert!(
            note.contains("jonkubis/logicproformatwriter"),
            "必须点名上游仓库"
        );
        assert!(note.contains(LOGIC_DONOR_SHA256), "必须写下供体的 sha256");
        assert!(note.contains("MIT"), "必须写明许可");
    }

    /// **判据（有牙）**：供体路线的损失表**逐族**登记了哪些记录仍是供体的。
    #[test]
    fn donor_losses_register_what_remains_the_donors() {
        let data = project_data_from_donor(&fixture_project());
        assert!(
            !data.losses.is_empty(),
            "R125: 空的 `data.losses` 会让下面的量词真空通过"
        );
        let text = format_losses(&data.losses);
        assert!(text.contains(LOGIC_DONOR_SHA256), "必须点名供体的 sha256");
        assert!(
            text.contains(&LOGIC_DONOR_PROJECT_DATA_BYTES.to_string()),
            "必须写下供体的字节数"
        );
        assert!(
            text.contains(&format!("{:#06x}", LOGIC_DONOR_VERSION_CODE)),
            "必须写下供体的根头版本码"
        );
        for (name, count) in LOGIC_DONOR_CHUNK_FAMILIES {
            assert!(text.contains(&format!("`{name}`")), "逐族点名 `{name}`");
            assert!(
                text.contains(&format!("**原样携带** {count} 条")),
                "家族 `{name}` 必须写出实测条数 {count}"
            );
        }
        assert!(text.contains("Inst 1"), "必须点名供体携带的那条轨道");
        assert!(
            text.contains("1,200,000"),
            "必须点名 `gnoS` 里没改的供体速度"
        );
        assert!(
            data.losses
                .iter()
                .any(|loss| loss.reason.starts_with(LOSS_NOT_EQUIVALENT_PREFIX)),
            "`非等价:` 必须出现"
        );
        assert!(
            data.losses
                .iter()
                .any(|loss| loss.reason.starts_with(LOSS_UNMAPPED_PREFIX)),
            "`未映射:` 必须出现"
        );
        assert!(
            !text.contains("没有写入"),
            "供体路线不得再声称这些 chunk 家族没有写入"
        );
    }

    /// **判据（有牙）**：两条**都带 MIDI 摆放**的 MIDI 轨 ⇒ 走负责人的 2 轨供体，
    #[test]
    fn donor_splice_registers_tracks_it_cannot_carry() {
        let project = project_with_midi_tracks(2);
        assert_eq!(midi_track_count(&project), 2, "输入必须是 2 条 MIDI 轨");
        let data = project_data_from_donor(&project);
        let records = record_slices(&data.bytes);
        assert_eq!(
            records.len(),
            LOGIC_OWNER_DONOR_2T_RECORDS,
            "2 条 MIDI 轨必须走负责人 2 轨供体的 507 条记录"
        );
        assert_eq!(data.mapped_regions, 2, "两条轨道各映射一个 region");
        assert_eq!(
            data.mapped_notes,
            midi_spec_for_track(1).len() + midi_spec_for_track(2).len(),
            "两条轨道的音符条数之和（夹具第 1 条 3 个、第 2 条 2 个 ⇒ 刻意不同，便于分辨）"
        );
        let text = format_losses(&data.losses);
        assert!(
            !text.contains(LOGIC_ACTIVATION_UNMAPPED),
            "容量之内不得出现槽激活未映射条目"
        );

        let bundle = build_bundle_from_donor(&project, "000", "Fixture");
        let meta = read_bplist(
            bundle
                .files
                .get("Alternatives/000/MetaData.plist")
                .expect("MetaData.plist"),
        );
        assert_eq!(
            dict_of(&meta).get("NumberOfTracks"),
            Some(&TestPlist::Integer(2)),
            "NumberOfTracks 必须是**映射数** 2"
        );
    }

    /// **判据（有牙）**：5 条 MIDI 轨全部有 region、全部进编排摆放，`NumberOfTracks` = 5；
    #[test]
    fn five_midi_tracks_all_map_and_clone_slots_are_loudly_registered() {
        let project = project_with_midi_tracks(5);
        let data = project_data_from_donor(&project);
        assert_eq!(data.mapped_regions, 5, "5 条 MIDI 轨必须映射 5 个 region");
        assert_eq!(
            data.mapped_notes,
            (1..=5)
                .map(|index| midi_spec_for_track(index).len())
                .sum::<usize>(),
            "5 条轨道的音符条数之和"
        );
        assert_eq!(
            record_slices(&data.bytes).len(),
            LOGIC_OWNER_DONOR_3T_RECORDS + 2 * 5,
            "每条多出来的轨道补 5 条记录（region/音符/每槽 Track/编排轨行/通道对象）"
        );

        let text = format_losses(&data.losses);
        assert!(
            !text.contains(LOGIC_ACTIVATION_UNMAPPED),
            "5 条全部映射后不得再登记槽激活未映射：{text}"
        );
        assert!(
            text.contains(LOGIC_DYNAMIC_SLOT_CAVEAT),
            "第 4 条起用了克隆槽，必须响亮登记未经 Logic 实测：{text}"
        );
        assert!(
            text.contains("本次映射 5 条，其中 2 条使用克隆槽"),
            "登记必须点名本次有多少条走克隆槽：{text}"
        );

        let bundle = build_bundle_from_donor(&project, "000", "Fixture");
        let meta = read_bplist(
            bundle
                .files
                .get("Alternatives/000/MetaData.plist")
                .expect("MetaData.plist"),
        );
        assert_eq!(
            dict_of(&meta).get("NumberOfTracks"),
            Some(&TestPlist::Integer(5)),
            "NumberOfTracks 必须是实际映射数 5"
        );

        let records = read_records(&data.bytes);
        let mut clusters = Vec::new();
        for index in 1..=5 {
            let region = records
                .iter()
                .find(|record| {
                    record.tag == LOGIC_REGION_TAG
                        && read_region_name(record) == format!("Clip {index}")
                })
                .unwrap_or_else(|| panic!("第 {index} 条轨道必须有 region"));
            clusters.push(region.cluster);
        }
        clusters.sort_unstable();
        clusters.dedup();
        assert_eq!(clusters.len(), 5, "5 条轨道的 region 对象号必须互不相同");

        let placements = read_placements(&data.bytes);
        assert!(
            placements.len() >= 5,
            "5 条轨道都必须有编排摆放：{placements:?}"
        );
        let arrangement = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG
                    && record.cluster == LOGIC_ARRANGE_CLUSTER
                    && record.body.len() > LOGIC_ARRANGE_EVENT_LEN
            })
            .expect("编排区 `qSvE`");
        assert_eq!(
            (arrangement.body.len() - LOGIC_EVENT_SEQUENCE_TAIL.len()) / LOGIC_ARRANGE_EVENT_LEN,
            5,
            "5 条轨道必须在编排区各有一条摆放事件"
        );
    }

    /// **判据（有牙，#194 的核心）**：3 条 MIDI 轨走 3 轨供体（515 条记录），
    #[test]
    fn three_midi_tracks_use_the_three_track_donor_and_fill_the_third_slot() {
        let project = project_with_midi_tracks(3);
        let data = project_data_from_donor(&project);
        assert_eq!(
            record_slices(&data.bytes).len(),
            LOGIC_OWNER_DONOR_3T_RECORDS,
            "3 条 MIDI 轨必须走负责人 3 轨供体的 515 条记录"
        );
        assert_eq!(
            u16_le(&data.bytes, LOGIC_FORMAT_VERSION_OFFSET),
            LOGIC_OWNER_DONOR_VERSION_CODE,
            "保留供体自己的根头版本码 0x09D0"
        );
        assert_eq!(data.mapped_regions, 3, "三条轨道各映射一个 region");
        assert_eq!(
            data.mapped_notes,
            (1..=3)
                .map(|index| midi_spec_for_track(index).len())
                .sum::<usize>(),
            "三条轨道的音符条数之和"
        );

        let text = format_losses(&data.losses);
        assert!(
            !text.contains(LOGIC_ACTIVATION_UNMAPPED),
            "容量（3）之内不得出现槽激活未映射条目"
        );
        assert!(
            text.contains(LOGIC_OPEN_SCOPE_CAVEAT_OWNER_DONOR_3T),
            "3 轨产物必须登记**它自己的**打开范围（`#200`：负责人 2026-10-18 验过播放）"
        );
        assert!(
            !text.contains(LOGIC_OPEN_SCOPE_CAVEAT_OWNER_DONOR),
            "3 轨产物不得冒充 2 轨那份的打开结论"
        );
        assert!(
            text.contains(LOGIC_OWNER_DONOR_3T_SHA256),
            "损失表必须点名 3 轨供体的 sha256"
        );

        let records = read_records(&data.bytes);
        let placements = read_placements(&data.bytes);
        let arrangement = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG
                    && record.cluster == LOGIC_ARRANGE_CLUSTER
                    && record.body.len() > LOGIC_ARRANGE_EVENT_LEN
            })
            .expect("编排区 `qSvE`");
        assert_eq!(
            (arrangement.body.len() - LOGIC_EVENT_SEQUENCE_TAIL.len()) / LOGIC_ARRANGE_EVENT_LEN,
            3,
            "3 轨供体自带三条**编排**摆放事件"
        );
        assert!(placements.len() >= 3, "摆放读取器至少看到三条");
        for (index, (cluster, payload_bytes, donor_rest_start, _)) in
            LOGIC_OWNER_DONOR_3T_TRACK_REGIONS.iter().enumerate()
        {
            let region = records
                .iter()
                .find(|record| record.tag == LOGIC_REGION_TAG && record.cluster == *cluster)
                .unwrap_or_else(|| panic!("第 {} 个槽的 `qeSM`", index + 1));
            assert_eq!(
                read_region_name(region),
                format!("Clip {}", index + 1),
                "第 {} 个槽的 region 名",
                index + 1
            );
            let name_len = usize::from(u16_le(&region.body, LOGIC_REGION_NAME_PAYLOAD_OFFSET));
            let rest = region_rest_start(name_len);
            assert_eq!(
                region.body.len(),
                rest + (payload_bytes - donor_rest_start),
                "第 {} 个槽的载荷长 = 新 rest 起点 + 供体 rest 长度",
                index + 1
            );

            let seq = records
                .iter()
                .find(|record| record.tag == LOGIC_SEQUENCE_TAG && record.cluster == *cluster)
                .unwrap_or_else(|| panic!("第 {} 个槽的配对 `qSvE`", index + 1));
            let mut ours: Vec<(u32, u8, u8, u32)> = read_note_events(&seq.body)
                .into_iter()
                .map(|(start, pitch, velocity, duration)| {
                    (
                        start - LOGIC_NOTE_ORIGIN_TICKS as u32,
                        pitch,
                        velocity,
                        duration,
                    )
                })
                .collect();
            let mut want: Vec<(u32, u8, u8, u32)> = midi_spec_for_track(index + 1)
                .into_iter()
                .map(|(start, pitch, duration, velocity)| {
                    (start as u32, pitch, velocity, duration as u32)
                })
                .collect();
            ours.sort_unstable();
            want.sort_unstable();
            assert_eq!(
                ours,
                want,
                "第 {} 个槽的音符（起始/音高/力度/时值）",
                index + 1
            );

            let link = u32_le(&region.body, rest + LOGIC_REGION_LINK_ID_FROM_REST);
            let placement = placements
                .iter()
                .find(|placement| placement.0 == link)
                .unwrap_or_else(|| panic!("第 {} 个槽的链接 id {link:#x} 没有摆放事件", index + 1));
            assert_eq!(
                placement.1,
                LOGIC_OWNER_DONOR_3T_PLACEMENT_TRACKS[index],
                "第 {} 个槽被供体绑到哪条轨道行（实测：槽 3 绑到 track 1）",
                index + 1
            );
            assert_eq!(placement.3, *cluster >> 16, "摆放事件的 region 槽字节");
        }

        let bundle = build_bundle_from_donor(&project, "000", "Fixture");
        let meta = read_bplist(
            bundle
                .files
                .get("Alternatives/000/MetaData.plist")
                .expect("MetaData.plist"),
        );
        assert_eq!(
            dict_of(&meta).get("NumberOfTracks"),
            Some(&TestPlist::Integer(3)),
            "NumberOfTracks 必须是映射数 3"
        );
    }

    /// ⭐ **判据（`#200`）**：3 轨产物的打开范围**升级了人类验收那一层，且只升级那一层**；
    #[test]
    fn three_track_open_scope_upgrades_only_the_human_verification_line() {
        let text = LOGIC_OPEN_SCOPE_CAVEAT_OWNER_DONOR_3T;

        assert!(
            text.contains(
                "**已由负责人在真机 Logic Pro 12.2 上验证（2026-10-18）：三条轨正常播放**"
            ),
            "必须逐字点名验证者、日期与结论: {text}"
        );
        assert!(
            text.contains("「**logic 3轨道播放正常**」"),
            "必须逐字保留负责人原话: {text}"
        );

        assert!(text.contains("`Studio Grand`"), "第 1/2 轨的音色: {text}");
        assert!(
            text.contains("`Epic Cloud Formation`"),
            "第 3 轨的音色（⛔ 不许退化成与第 1/2 轨相同）: {text}"
        );
        assert!(
            text.contains("**第 3 个槽能承载并发出它自己的乐器**成立"),
            "音色验收的结论必须写清: {text}"
        );

        assert!(
            text.contains("不是用户工程的设备链"),
            "必须写明音色不是用户工程的设备链: {text}"
        );
        assert!(
            text.contains("由供体**原样携带**"),
            "必须点名通道条是供体原样携带的: {text}"
        );
        assert!(
            text.contains("音色永远是**供体**那三个"),
            "必须写明音色永远是供体那三个: {text}"
        );
        assert!(
            text.contains("**用户工程里挂的 EQ / 混响 / 采样器一个都不会出现在"),
            "必须写明用户设备链不导出: {text}"
        );

        assert!(
            text.contains("③c **仍未验证**"),
            "第 3 槽 region 长度的裁剪风险仍未测: {text}"
        );
        assert!(
            text.contains("`3,840` tick"),
            "③c 必须点名供体的长度字段: {text}"
        );
        assert!(
            text.contains("**超过 1 小节的音符可能被 region 边界裁掉（未测）**"),
            "③c 的后果必须写清: {text}"
        );
        assert!(
            text.contains("③d **仍未验证**"),
            "其它 Logic 版本/机器仍未验: {text}"
        );
        assert!(
            text.contains("③e **仍未验证（结构差异、语义未反推）**"),
            "`b0`/`b1` 的 16 字节结构仍未反推（但已不再「阻塞音色」）: {text}"
        );
        assert!(
            text.contains("**16 字节的结构**"),
            "③e 必须点名结构差异在哪: {text}"
        );

        assert!(
            !text.contains("全部未验证"),
            "升级后不得再留「全部未验证」: {text}"
        );
        assert!(
            !text.contains("**没有**任何 Logic/人读过"),
            "升级后不得再留「没有任何 Logic/人读过」: {text}"
        );
        assert!(
            !text.contains("播放通道/音色路由仍未验证"),
            "音色已验 ⇒ 旧的那句必须消失: {text}"
        );

        assert!(
            text.starts_with(LOSS_NOT_EQUIVALENT_PREFIX),
            "损失条目的两分法前缀必须保留: {text}"
        );
        assert!(
            text.contains("Scope **没有**放宽"),
            "范围声明必须保留: {text}"
        );
    }

    /// **判据（有牙）**：3 条 MIDI 轨的产物 = 3 轨供体的 **515** 条记录，除**声明的那 8 条**外
    #[test]
    fn owner_donor_three_track_output_reproduces_the_owners_record_stream() {
        let project = project_with_midi_tracks(3);
        let data = project_data_from_donor(&project);
        let donor = record_slices(LOGIC_OWNER_DONOR_3T_PROJECT_DATA);
        let output = record_slices(&data.bytes);
        assert_eq!(donor.len(), LOGIC_OWNER_DONOR_3T_RECORDS, "供体记录条数");
        assert_eq!(output.len(), donor.len(), "记录条数必须与供体相同");

        let meter_first = LOGIC_METER_MARKER as u8;
        let tempo_first = LOGIC_TEMPO_MARKER as u8;
        let mut allowed: Vec<usize> = Vec::new();
        for (index, record) in donor.iter().enumerate() {
            let tag = [record[0], record[1], record[2], record[3]];
            let cluster = u32_le(record, LOGIC_RECORD_CLUSTER_OFFSET);
            let first = record.get(LOGIC_RECORD_HEADER).copied();
            if (tag == LOGIC_SEQUENCE_TAG && cluster == 0 && first == Some(meter_first))
                || (tag == LOGIC_SEQUENCE_TAG && cluster == 0 && first == Some(tempo_first))
            {
                allowed.push(index);
                continue;
            }
            if LOGIC_OWNER_DONOR_3T_TRACK_REGIONS
                .iter()
                .any(|(region_cluster, _, _, _)| {
                    *region_cluster == cluster
                        && (tag == LOGIC_REGION_TAG || tag == LOGIC_SEQUENCE_TAG)
                })
            {
                allowed.push(index);
            }
        }
        assert_eq!(
            allowed.len(),
            LOGIC_OWNER_DONOR_3T_TEMPLATE.patched_records,
            "允许不同的记录条数必须等于钉住的 patched_records（8）"
        );
        let changed: Vec<usize> = (0..donor.len())
            .filter(|index| donor[*index] != output[*index])
            .collect();
        assert_eq!(changed, allowed, "**只有**这 8 条记录可以与 3 轨供体不同");

        for (name, count) in LOGIC_OWNER_DONOR_3T_CHUNK_FAMILIES {
            let measured = output
                .iter()
                .filter(|record| readable_tag(record) == name)
                .count();
            assert_eq!(measured, count, "家族 `{name}` 的条数（条）");
        }
        let records = read_records(&data.bytes);
        let names: Vec<String> = LOGIC_OWNER_DONOR_3T_TRACK_REGIONS
            .iter()
            .map(|(cluster, _, _, _)| {
                let region = records
                    .iter()
                    .find(|record| record.tag == LOGIC_REGION_TAG && record.cluster == *cluster)
                    .expect("产物 region");
                read_region_name(region)
            })
            .collect();
        assert_eq!(names, vec!["Clip 1", "Clip 2", "Clip 3"], "三个槽的轨名");

        let text = format_losses(&data.losses);
        assert!(
            text.contains(LOGIC_OWNER_DONOR_3T_SHA256),
            "损失表必须点名 3 轨供体"
        );
        assert!(
            text.contains("55218"),
            "损失表必须写下 2→3 的字节差（55218）"
        );
        assert!(text.contains("49960"), "损失表必须写下结构增量（49960）");
    }

    /// **差分判据（有牙，离线可跑）**：从**2 轨 / 3 轨两份供体的字节本身**重新量出第 3 个槽
    #[test]
    fn owner_donor_three_track_differential_matches_the_measured_recipe() {
        let diff = owner_donor_three_track_differential().expect("2↔3 差分必须能从字节量出来");
        assert_eq!(diff.records_2tracks, LOGIC_OWNER_DONOR_2T_RECORDS);
        assert_eq!(diff.records_3tracks, LOGIC_OWNER_DONOR_3T_RECORDS);
        assert_eq!(diff.bytes_2tracks, LOGIC_OWNER_DONOR_2T_BYTES);
        assert_eq!(diff.bytes_3tracks, LOGIC_OWNER_DONOR_3T_BYTES);
        assert_eq!(
            diff.gained_records(),
            LOGIC_OWNER_DONOR_3T_ACTIVATION_RECORDS,
            "2→3 的记录差（条）"
        );
        assert_eq!(
            diff.gained_bytes(),
            LOGIC_OWNER_DONOR_3T_ACTIVATION_BYTES,
            "2→3 的字节差（字节）"
        );
        assert_eq!(
            diff.gained_families(),
            vec![
                ("AuCU".to_owned(), 3),
                ("Envi".to_owned(), 1),
                ("EvSq".to_owned(), 1),
                ("MSeq".to_owned(), 1),
                ("Trak".to_owned(), 2),
            ],
            "2→3 的家族条数差"
        );
        assert_eq!(
            diff.gained_family_bytes(),
            vec![
                ("AuCO".to_owned(), 16),
                ("AuCU".to_owned(), 54_211),
                ("Envi".to_owned(), 519),
                ("EvSq".to_owned(), 292),
                ("GenM".to_owned(), -343),
                ("MSeq".to_owned(), 353),
                ("Song".to_owned(), 40),
                ("Trak".to_owned(), 130),
            ],
            "2→3 的逐家族字节差"
        );
        assert_eq!(
            diff.content_only_families(),
            vec![
                ("AuCO".to_owned(), 16),
                ("GenM".to_owned(), -343),
                ("Song".to_owned(), 40),
            ],
            "内容差异家族"
        );

        let two = read_records(LOGIC_OWNER_DONOR_2T_PROJECT_DATA);
        let three = read_records(LOGIC_OWNER_DONOR_3T_PROJECT_DATA);
        for (index, (cluster, _, _, _)) in LOGIC_OWNER_DONOR_3T_TRACK_REGIONS
            .iter()
            .take(2)
            .enumerate()
        {
            let a = two
                .iter()
                .find(|record| record.tag == LOGIC_SEQUENCE_TAG && record.cluster == *cluster)
                .expect("2 轨供体的 region 音符");
            let b = three
                .iter()
                .find(|record| record.tag == LOGIC_SEQUENCE_TAG && record.cluster == *cluster)
                .expect("3 轨供体的 region 音符");
            assert_eq!(
                a.body.len(),
                [16_592usize, 12_448][index],
                "供体 region 音符载荷长（up: / down: 的实测值）"
            );
            assert_eq!(
                a.body, b.body,
                "两份供体在槽 {cluster:#010x} 的音符必须逐字节相同"
            );
        }

        assert_eq!(
            130 + 519 + 292 + 347 + 48_672,
            LOGIC_OWNER_DONOR_3T_GATE_BYTES,
            "结构增量逐条字节合计（含 36 字节记录头）"
        );
        assert_eq!(
            LOGIC_OWNER_DONOR_3T_GATE_BYTES + 5_258,
            LOGIC_OWNER_DONOR_3T_ACTIVATION_BYTES,
            "结构增量 + 内容差异 = 总字节差（内容：Song 40、GenM −343、工程名 6、AuCO 16、\
             既有 AuCU 漂移 5,539）"
        );

        for (name, count) in LOGIC_OWNER_DONOR_3T_CHUNK_FAMILIES {
            let measured = diff
                .families_3tracks
                .iter()
                .find(|(other, _)| other == name)
                .map_or(0, |(_, count)| *count);
            assert_eq!(measured, count, "3 轨供体家族 `{name}` 的条数（条）");
        }
    }

    /// **判据**：vendeored 的 3 轨供体字节 / `.mid` 与常量逐项一致，且出处文件点名它。
    #[test]
    fn vendored_three_track_donor_matches_the_embedded_bytes_and_carries_its_provenance() {
        assert_eq!(
            LOGIC_OWNER_DONOR_3T_PROJECT_DATA.len(),
            LOGIC_OWNER_DONOR_3T_BYTES,
            "3 轨供体字节数"
        );
        assert_eq!(
            sha256_hex(LOGIC_OWNER_DONOR_3T_PROJECT_DATA),
            LOGIC_OWNER_DONOR_3T_SHA256,
            "3 轨供体 sha256"
        );
        assert_eq!(
            record_slices(LOGIC_OWNER_DONOR_3T_PROJECT_DATA).len(),
            LOGIC_OWNER_DONOR_3T_RECORDS,
            "3 轨供体记录条数"
        );
        assert_eq!(
            u16_le(
                LOGIC_OWNER_DONOR_3T_PROJECT_DATA,
                LOGIC_FORMAT_VERSION_OFFSET
            ),
            LOGIC_OWNER_DONOR_VERSION_CODE,
            "3 轨供体的根头版本码（与 1/2 轨那份同为 0x09D0）"
        );
        assert_eq!(
            LOGIC_OWNER_DONOR_3T_EXPORT_MID.len(),
            LOGIC_OWNER_DONOR_3T_MID_BYTES,
            "3 轨参考 .mid 字节数"
        );
        assert_eq!(
            sha256_hex(LOGIC_OWNER_DONOR_3T_EXPORT_MID),
            LOGIC_OWNER_DONOR_3T_MID_SHA256,
            "3 轨参考 .mid sha256"
        );

        let mid = read_reference_midi(LOGIC_OWNER_DONOR_3T_EXPORT_MID);
        assert_eq!(mid.format, LOGIC_OWNER_DONOR_3T_MID_FORMAT, ".mid 格式");
        assert_eq!(mid.division, LOGIC_OWNER_DONOR_3T_MID_DIVISION, ".mid PPQ");
        assert_eq!(
            usize::from(mid.declared_tracks),
            LOGIC_OWNER_DONOR_3T_MID_CHUNKS,
            ".mid 声明的轨道数"
        );
        assert_eq!(
            mid.tracks.len(),
            LOGIC_OWNER_DONOR_3T_MID_CHUNKS,
            ".mid 实际 MTrk 块数"
        );
        let named: Vec<&ReferenceTrack> = mid
            .tracks
            .iter()
            .filter(|track| track.name.is_some())
            .collect();
        assert_eq!(named.len(), 3, "命名轨条数");
        for (index, name) in LOGIC_OWNER_DONOR_3T_MID_TRACK_NAMES.iter().enumerate() {
            assert_eq!(
                named[index].name.as_deref(),
                Some(*name),
                "第 {} 条命名轨",
                index + 1
            );
            assert_eq!(
                named[index].notes.len(),
                LOGIC_OWNER_DONOR_3T_MID_TRACK_NOTE_ONS[index],
                "第 {} 条命名轨的 note-on 条数",
                index + 1
            );
        }

        let records = read_records(LOGIC_OWNER_DONOR_3T_PROJECT_DATA);
        for (cluster, payload_bytes, rest_start, first_other) in LOGIC_OWNER_DONOR_3T_TRACK_REGIONS
        {
            let region = records
                .iter()
                .find(|record| record.tag == LOGIC_REGION_TAG && record.cluster == cluster)
                .unwrap_or_else(|| panic!("供体 region {cluster:#010x}"));
            assert_eq!(
                region.body.len(),
                payload_bytes,
                "槽 {cluster:#010x} 载荷长"
            );
            let name_len = usize::from(u16_le(&region.body, LOGIC_REGION_NAME_PAYLOAD_OFFSET));
            assert_eq!(
                region_rest_start(name_len),
                rest_start,
                "槽 {cluster:#010x} 的 rest 起点"
            );
            assert!(
                region.body[rest_start..first_other]
                    .iter()
                    .all(|byte| *byte == 0),
                "槽 {cluster:#010x} 的 rest..first_other 必须全 0"
            );
            let seq = records
                .iter()
                .find(|record| record.tag == LOGIC_SEQUENCE_TAG && record.cluster == cluster)
                .unwrap_or_else(|| panic!("供体配对 qSvE {cluster:#010x}"));
            assert!(!seq.body.is_empty(), "供体配对 qSvE 不得为空");
        }
        let third = records
            .iter()
            .find(|record| record.tag == LOGIC_REGION_TAG && record.cluster == 0x001C_0000)
            .expect("第 3 个槽");
        assert_eq!(
            read_region_name(third),
            "control track",
            "第 3 个槽在供体里的名字（逐字）"
        );

        let provenance = include_str!("../assets/logic-donor-owner/PROVENANCE.md");
        assert!(
            provenance.contains("track3-3tracks/ProjectData"),
            "PROVENANCE.md 必须点名路径"
        );
        assert!(
            provenance.contains("282,527"),
            "PROVENANCE.md 必须登记字节数"
        );
        assert!(
            provenance.contains("control track"),
            "PROVENANCE.md 必须写下第 3 条轨道是 control track"
        );
    }

    /// **交叉核对（有牙，离线可跑）**：把 Logic **自己**导出的 `track3.mid` 的三条命名轨
    #[test]
    fn owner_donor_three_track_mid_cross_check() {
        let reference = read_reference_midi(LOGIC_OWNER_DONOR_3T_EXPORT_MID);
        let named: Vec<&ReferenceTrack> = reference
            .tracks
            .iter()
            .filter(|track| track.name.is_some())
            .collect();
        assert_eq!(named.len(), 3, "`.mid` 的三条命名轨");
        for (index, name) in LOGIC_OWNER_DONOR_3T_MID_TRACK_NAMES.iter().enumerate() {
            assert_eq!(named[index].name.as_deref(), Some(*name));
            assert_eq!(
                named[index].notes.len(),
                LOGIC_OWNER_DONOR_3T_MID_TRACK_NOTE_ONS[index]
            );
        }

        let project = project_from_reference_tracks(&named);
        let data = project_data_from_donor(&project);
        assert_eq!(data.mapped_regions, 3, "三条轨各映射一个槽");
        assert_eq!(
            data.mapped_notes,
            LOGIC_OWNER_DONOR_3T_MID_TRACK_NOTE_ONS
                .iter()
                .sum::<usize>(),
            "出口报告的映射音符总数（个）"
        );
        let records = read_records(&data.bytes);
        let ratio = LOGIC_TICKS_PER_QUARTER / u64::from(reference.division);
        assert_eq!(ratio, 2, "960 / 480");
        for (index, (cluster, _, _, _)) in LOGIC_OWNER_DONOR_3T_TRACK_REGIONS.iter().enumerate() {
            let seq = records
                .iter()
                .find(|record| record.tag == LOGIC_SEQUENCE_TAG && record.cluster == *cluster)
                .unwrap_or_else(|| panic!("第 {} 个槽的产物音符", index + 1));
            let ours = read_note_events(&seq.body);
            assert_eq!(
                ours.len(),
                LOGIC_OWNER_DONOR_3T_MID_TRACK_NOTE_ONS[index],
                "第 {} 个槽的 note 条数",
                index + 1
            );
            let mut ours_pitches: Vec<u8> = ours.iter().map(|note| note.1).collect();
            let mut reference_pitches: Vec<u8> =
                named[index].notes.iter().map(|note| note.1).collect();
            ours_pitches.sort_unstable();
            reference_pitches.sort_unstable();
            assert_eq!(
                ours_pitches,
                reference_pitches,
                "第 {} 个槽的音高多重集必须等于 Logic 自己在 `.mid` 里写的那条轨",
                index + 1
            );
            let mut ours_ticks: Vec<u32> = ours.iter().map(|note| note.0).collect();
            let mut reference_ticks: Vec<u32> = named[index]
                .notes
                .iter()
                .map(|(start, _, _, _)| (LOGIC_NOTE_ORIGIN_TICKS + start * ratio) as u32)
                .collect();
            ours_ticks.sort_unstable();
            reference_ticks.sort_unstable();
            assert_eq!(
                ours_ticks,
                reference_ticks,
                "第 {} 个槽的起始 tick 多重集必须等于 38,400 + 2 × .mid tick",
                index + 1
            );
        }

        let third = records
            .iter()
            .find(|record| record.tag == LOGIC_SEQUENCE_TAG && record.cluster == 0x001C_0000)
            .expect("第 3 个槽的产物音符");
        assert_eq!(
            read_note_events(&third.body).len(),
            LOGIC_OWNER_DONOR_3T_MID_TRACK_NOTE_ONS[2],
            "第 3 个槽在被我们写入后必须带第 3 条轨的音符（388）"
        );
    }

    /// **差分判据（有牙，离线可跑）**：从**负责人供体对的两份字节本身**重新量出"多一条轨道"
    #[test]
    fn owner_donor_differential_matches_the_measured_recipe() {
        assert_eq!(
            record_slices(LOGIC_OWNER_DONOR_1T_PROJECT_DATA).len(),
            LOGIC_OWNER_DONOR_1T_RECORDS,
            "1 轨供体的记录条数"
        );
        assert_eq!(
            record_slices(LOGIC_OWNER_DONOR_2T_PROJECT_DATA).len(),
            LOGIC_OWNER_DONOR_2T_RECORDS,
            "2 轨供体的记录条数"
        );
        assert_eq!(
            LOGIC_OWNER_DONOR_1T_PROJECT_DATA.len(),
            LOGIC_OWNER_DONOR_1T_BYTES,
            "1 轨供体的字节数"
        );
        assert_eq!(
            LOGIC_OWNER_DONOR_2T_PROJECT_DATA.len(),
            LOGIC_OWNER_DONOR_2T_BYTES,
            "2 轨供体的字节数"
        );
        for (label, bytes) in [
            ("1 轨", LOGIC_OWNER_DONOR_1T_PROJECT_DATA),
            ("2 轨", LOGIC_OWNER_DONOR_2T_PROJECT_DATA),
        ] {
            assert_eq!(
                u16_le(bytes, LOGIC_FORMAT_VERSION_OFFSET),
                LOGIC_OWNER_DONOR_VERSION_CODE,
                "{label}供体的根头 +0x04 版本码"
            );
            assert_eq!(&bytes[..4], &LOGIC_ROOT_MAGIC, "{label}供体的根魔数");
            assert_eq!(
                u32_le(bytes, LOGIC_DECLARED_LENGTH_OFFSET) as usize,
                bytes.len() - LOGIC_ROOT_HEADER,
                "{label}供体的声明载荷长度 @0x10"
            );
            assert_eq!(
                &bytes[LOGIC_FIRST_RECORD_OFFSET..LOGIC_FIRST_RECORD_OFFSET + 4],
                b"gnoS",
                "{label}供体的第一个 record 必须是 gnoS"
            );
        }

        let diff = owner_donor_differential().expect("两份供体的形状必须与本模块钉住的一致");
        assert_eq!(diff.records_1track, 494, "1 轨记录条数");
        assert_eq!(diff.records_2tracks, 507, "2 轨记录条数");
        assert_eq!(diff.gained_records(), 13, "记录差");
        assert_eq!(diff.bytes_1track, 181_105, "1 轨字节数");
        assert_eq!(diff.bytes_2tracks, 227_309, "2 轨字节数");
        assert_eq!(diff.gained_bytes(), 46_204, "字节差");
        assert_eq!(
            diff.gained_bytes(),
            LOGIC_OWNER_DONOR_ACTIVATION_BYTES,
            "字节差必须等于钉住的常量"
        );
        assert_eq!(
            diff.gained_records(),
            LOGIC_OWNER_DONOR_ACTIVATION_RECORDS,
            "记录差必须等于钉住的常量"
        );
        assert_eq!(
            diff.gained_families(),
            vec![
                ("AuCU".to_owned(), 8),
                ("Envi".to_owned(), 1),
                ("EvSq".to_owned(), 1),
                ("MSeq".to_owned(), 1),
                ("Trak".to_owned(), 2),
            ],
            "获得记录的家族与条数差"
        );
        for (label, measured, pinned) in [
            (
                "1 轨",
                &diff.families_1track,
                &LOGIC_OWNER_DONOR_1T_CHUNK_FAMILIES,
            ),
            (
                "2 轨",
                &diff.families_2tracks,
                &LOGIC_OWNER_DONOR_2T_CHUNK_FAMILIES,
            ),
        ] {
            let expected: Vec<(String, usize)> = pinned
                .iter()
                .map(|(name, count)| ((*name).to_owned(), *count))
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .collect();
            assert_eq!(*measured, expected, "{label}供体逐族条数");
        }

        let au_cu_payloads = [24_432usize, 432, 340, 540, 192, 3_191, 1_434, 1_436];
        assert_eq!(au_cu_payloads.len(), 8, "实测新增的 AuCU 条数（条）");
        let itemised = LOGIC_OWNER_DONOR_ACTIVATION_TAIL_BYTES
            + au_cu_payloads.len() * LOGIC_RECORD_HEADER
            + au_cu_payloads.iter().sum::<usize>()
            + LOGIC_RECORD_HEADER
            + 475
            + LOGIC_RECORD_HEADER
            + 58
            - 20
            + 80
            + 3 * LOGIC_RECORD_HEADER
            + 303
            + 12_448
            + 343;
        assert_eq!(itemised, 46_204, "逐项字节算术必须等于实测的 46,204 字节差");
        let new_records = LOGIC_OWNER_DONOR_ACTIVATION_AUCU_RECORDS
            + LOGIC_OWNER_DONOR_ACTIVATION_ENVI_RECORDS
            + 2
            + 2;
        assert_eq!(
            new_records, LOGIC_OWNER_DONOR_ACTIVATION_RECORDS,
            "逐族点名的条数必须等于记录差 13（条）"
        );
        assert_eq!(
            new_records * LOGIC_RECORD_HEADER,
            13 * 36,
            "13 条新记录各带一个 36 字节记录头（字节）"
        );
    }

    /// **交叉核对判据（有牙，离线可跑）**：负责人**自己**从这两份工程导出的 `.mid` 独立确认
    #[test]
    fn owner_donor_mid_exports_cross_check_the_two_track_delta() {
        /// 走一个标准 MIDI 文件：返回 (MTrk 块数, 音轨名, note-on 事件数)。
        fn walk_midi(bytes: &[u8]) -> (usize, Vec<String>, usize) {
            assert_eq!(&bytes[..4], b"MThd", "SMF 头");
            let mut at = 14usize;
            let mut chunks = 0usize;
            let mut names = Vec::new();
            let mut note_ons = 0usize;
            while at + 8 <= bytes.len() {
                assert_eq!(&bytes[at..at + 4], b"MTrk", "SMF 块头");
                let len = u32::from_be_bytes([
                    bytes[at + 4],
                    bytes[at + 5],
                    bytes[at + 6],
                    bytes[at + 7],
                ]) as usize;
                let body = &bytes[at + 8..at + 8 + len];
                let mut index = 0usize;
                let mut running = 0u8;
                while index < body.len() {
                    while index < body.len() && body[index] & 0x80 != 0 {
                        index += 1;
                    }
                    index += 1;
                    if index >= body.len() {
                        break;
                    }
                    let mut status = body[index];
                    if status < 0x80 {
                        status = running;
                    } else {
                        index += 1;
                        if status < 0xf0 {
                            running = status;
                        }
                    }
                    match status {
                        0xff => {
                            let kind = body[index];
                            index += 1;
                            let mut size = 0usize;
                            while index < body.len() {
                                let byte = body[index];
                                index += 1;
                                size = (size << 7) | usize::from(byte & 0x7f);
                                if byte & 0x80 == 0 {
                                    break;
                                }
                            }
                            if kind == 0x03 {
                                names.push(
                                    String::from_utf8_lossy(&body[index..index + size])
                                        .into_owned(),
                                );
                            }
                            index += size;
                        }
                        0xf0 | 0xf7 => {
                            let mut size = 0usize;
                            while index < body.len() {
                                let byte = body[index];
                                index += 1;
                                size = (size << 7) | usize::from(byte & 0x7f);
                                if byte & 0x80 == 0 {
                                    break;
                                }
                            }
                            index += size;
                        }
                        _ => {
                            let high = status & 0xf0;
                            let width = if high == 0xc0 || high == 0xd0 { 1 } else { 2 };
                            if high == 0x90 && body[index + 1] > 0 {
                                note_ons += 1;
                            }
                            index += width;
                        }
                    }
                }
                chunks += 1;
                at += 8 + len;
            }
            assert_eq!(at, bytes.len(), "SMF 必须恰好铺满");
            (chunks, names, note_ons)
        }

        let (chunks_one, names_one, notes_one) = walk_midi(LOGIC_OWNER_DONOR_1T_EXPORT_MID);
        assert_eq!(chunks_one, 1, "1 轨工程导出的 MTrk 块数（块）");
        assert_eq!(names_one, vec!["up:".to_owned()], "1 轨工程的轨道名");
        assert_eq!(notes_one, 517, "1 轨工程的 note-on 事件数（个）");

        let (chunks_two, names_two, notes_two) = walk_midi(LOGIC_OWNER_DONOR_2T_EXPORT_MID);
        assert_eq!(
            chunks_two, 3,
            "2 轨工程导出的 MTrk 块数（块，含 1 条纯 meta 的指挥轨）"
        );
        assert_eq!(
            names_two,
            vec!["up:".to_owned(), "down:".to_owned()],
            "2 轨工程的两条有名字的轨道"
        );
        assert_eq!(notes_two, 517 + 388, "2 轨工程的 note-on 事件数（个）");
        assert_eq!(
            notes_two - notes_one,
            388,
            "多出来的那一条轨道带 388 个 note-on —— 不是空通道条"
        );
        for (label, bytes, expected) in [
            (
                "1 轨 .mid",
                LOGIC_OWNER_DONOR_1T_EXPORT_MID,
                LOGIC_OWNER_DONOR_1T_MID_SHA256,
            ),
            (
                "2 轨 .mid",
                LOGIC_OWNER_DONOR_2T_EXPORT_MID,
                LOGIC_OWNER_DONOR_2T_MID_SHA256,
            ),
        ] {
            assert_eq!(
                bytes.len(),
                if label.starts_with('1') { 3_822 } else { 6_687 },
                "{label} 字节数"
            );
            assert!(!expected.is_empty(), "{label} 必须钉住 sha256");
        }
    }

    /// `sha256` 的小写十六进制，用来把参考 `.mid` 的字节钉成常量。
    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        use std::fmt::Write as _;
        let digest = Sha256::digest(bytes);
        let mut out = String::with_capacity(64);
        for byte in digest {
            write!(out, "{byte:02x}").expect("写入 String 不会失败");
        }
        out
    }

    /// 参考 `.mid` 里的一条音符：`(起始 tick, 音高, 力度, 时值)`。
    type ReferenceNote = (u64, u8, u8, u64);

    /// 参考 `.mid` 里的一条 `MTrk`（只保留与对账有关的两项）。
    struct ReferenceTrack {
        /// meta `0x03` 轨道名（没有就是 `None`）。
        name: Option<String>,
        /// 按 tick 排序后的音符（解析时按"后开先关"配对 note-on / note-off）。
        notes: Vec<ReferenceNote>,
    }

    /// 参考 `.mid` 的整体读数。
    struct ReferenceMidi {
        format: u8,
        division: u16,
        declared_tracks: u16,
        tracks: Vec<ReferenceTrack>,
    }

    /// 用 `midly`（本 crate 既有的 SMF 依赖，见 `Cargo.toml`）解析 Logic 自己导出的 `.mid`。
    fn read_reference_midi(bytes: &[u8]) -> ReferenceMidi {
        use midly::{Format, MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};

        assert_eq!(&bytes[..4], b"MThd", "参考文件必须是标准 MIDI 文件");
        let declared_tracks = u16::from_be_bytes([bytes[10], bytes[11]]);
        let smf = Smf::parse(bytes).expect("Logic 自己导出的 .mid 必须能被 midly 解析");
        let format = match smf.header.format {
            Format::SingleTrack => LOGIC_OWNER_DONOR_MID_1T_FORMAT,
            Format::Parallel => LOGIC_OWNER_DONOR_MID_2T_FORMAT,
            Format::Sequential => panic!("参考文件实测不是 SMF 格式 2"),
        };
        let division = match smf.header.timing {
            Timing::Metrical(division) => division.as_int(),
            Timing::Timecode(..) => panic!("参考文件实测是 Metrical（480 PPQ）"),
        };

        let mut tracks = Vec::with_capacity(smf.tracks.len());
        for track in &smf.tracks {
            let mut tick = 0u64;
            let mut open: Vec<(u8, u8, u64, u8)> = Vec::new();
            let mut notes = Vec::new();
            let mut name = None;
            for event in track {
                tick += u64::from(event.delta.as_int());
                match event.kind {
                    TrackEventKind::Midi { channel, message } => {
                        let channel = channel.as_int();
                        match message {
                            MidiMessage::NoteOn { key, vel } => {
                                let key = key.as_int();
                                let velocity = vel.as_int();
                                if velocity == 0 {
                                    close_reference_note(&mut open, &mut notes, channel, key, tick);
                                } else {
                                    open.push((channel, key, tick, velocity));
                                }
                            }
                            MidiMessage::NoteOff { key, .. } => {
                                close_reference_note(
                                    &mut open,
                                    &mut notes,
                                    channel,
                                    key.as_int(),
                                    tick,
                                );
                            }
                            _ => {}
                        }
                    }
                    TrackEventKind::Meta(MetaMessage::TrackName(raw)) => {
                        name = Some(String::from_utf8_lossy(raw).into_owned());
                    }
                    _ => {}
                }
            }
            assert!(
                open.is_empty(),
                "参考文件里每个 note-on 都必须被 note-off 关闭（未关闭 {} 个）",
                open.len()
            );
            notes.sort_unstable();
            tracks.push(ReferenceTrack { name, notes });
        }
        ReferenceMidi {
            format,
            division,
            declared_tracks,
            tracks,
        }
    }

    /// 关掉一条参考音符（后开先关），供 [`read_reference_midi`] 使用。
    fn close_reference_note(
        open: &mut Vec<(u8, u8, u64, u8)>,
        notes: &mut Vec<ReferenceNote>,
        channel: u8,
        key: u8,
        tick: u64,
    ) {
        let Some(index) = open.iter().rposition(|&(open_channel, open_key, _, _)| {
            open_channel == channel && open_key == key
        }) else {
            panic!("参考文件里 note-off 没有配对的 note-on：tick {tick} key {key}");
        };
        let (_, _, start, velocity) = open.remove(index);
        notes.push((start, key, velocity, tick - start));
    }

    /// 读**供体**（Logic 自己存过的 `ProjectData`）region 的音符载荷，返回 `(音符, 非音符 16 字节行数)`。
    fn read_donor_note_payload(payload: &[u8]) -> (Vec<(u32, u8, u8, u32)>, usize) {
        assert_eq!(payload.len() % 16, 0, "供体事件行必须是 16 字节的整数倍");
        let mut notes = Vec::new();
        let mut other = 0usize;
        let mut at = 0usize;
        while at + 16 <= payload.len() {
            let row = &payload[at..at + 16];
            if row[0] & 0xF0 != 0x90 {
                other += 1;
                at += 16;
                continue;
            }
            let start = u32::from_le_bytes([row[4], row[5], row[6], row[7]]);
            let mut next = at + 16;
            let mut duration = 0u32;
            let mut taken = false;
            while next + 16 <= payload.len() && payload[next + 7] & 0x80 != 0 {
                if !taken {
                    duration = u32::from_le_bytes([
                        payload[next + 0x0c],
                        payload[next + 0x0d],
                        payload[next + 0x0e],
                        payload[next + 0x0f],
                    ]);
                    taken = true;
                }
                next += 16;
            }
            notes.push((start, row[0x0c], row[0x0b], duration));
            at = next;
        }
        (notes, other)
    }

    /// 参考 `.mid` 里**有音符的**轨道（按文件顺序）。
    fn played_reference_tracks(reference: &ReferenceMidi) -> Vec<&ReferenceTrack> {
        reference
            .tracks
            .iter()
            .filter(|track| !track.notes.is_empty())
            .collect()
    }

    /// 把参考 `.mid` 的材料装进一个工程：每条**有音符的** `MTrk` = 一条 MIDI 轨。
    fn project_from_reference_tracks(tracks: &[&ReferenceTrack]) -> YebanProjectV1 {
        let ratio = LOGIC_TICKS_PER_QUARTER / u64::from(LOGIC_OWNER_DONOR_MID_DIVISION);
        let mut project = YebanProjectV1 {
            title: "Logic MIDI reference".to_owned(),
            ..YebanProjectV1::default()
        };
        for (index, track) in tracks.iter().enumerate() {
            let clip_id = test_id(1_000 + index as u128);
            let mut clip = yeban_model::ClipPoolEntry {
                id: clip_id,
                name: format!("ref-track-{}", index + 1),
                content: ClipContent::default(),
            };
            let end = track
                .notes
                .iter()
                .map(|(start, _, _, duration)| (start + duration) * ratio)
                .max()
                .unwrap_or(0);
            if let Some(notes) = clip.content.notes_mut() {
                for (step, (start, pitch, velocity, duration)) in track.notes.iter().enumerate() {
                    let note_id = test_id(10_000 + (index * 1_000 + step) as u128);
                    let mut note = MidiNote::new(note_id, start * ratio, *pitch, duration * ratio);
                    note.velocity = *velocity;
                    notes.insert(note_id, note);
                }
            }
            project.clip_pool.insert(clip_id, clip);
            let placement = test_id(2_000 + index as u128);
            let mut model_track = TrackV3 {
                id: test_id(index as u128 + 1),
                name: format!("Track {}", index + 1),
                ..TrackV3::default()
            };
            model_track.clips.insert(
                placement,
                ClipPlacement {
                    id: placement,
                    clip_id,
                    start_tick: 0,
                    duration_ticks: end.max(3_840),
                    loop_config: yeban_model::LoopConfig::default(),
                    muted: false,
                    solo: false,
                    offset_samples: None,
                    fade_in_ticks: None,
                    fade_out_ticks: None,
                    source_start_samples: None,
                },
            );
            project.tracks.insert(model_track.id, model_track);
        }
        project
    }

    /// 参考对账的公共体：`.mid` → 工程 → **正常出口** → 用实测偏移表读回来逐项对账。
    fn cross_check_export_against_reference(label: &str, mid: &[u8], expected_note_ons: &[usize]) {
        let reference = read_reference_midi(mid);
        assert_eq!(
            reference.division, LOGIC_OWNER_DONOR_MID_DIVISION,
            "{label}：.mid 的 division（PPQ）"
        );
        let ratio = LOGIC_TICKS_PER_QUARTER / u64::from(reference.division);
        assert_eq!(
            ratio, 2,
            "{label}：960 / 480 的整数比（本模块 tick / .mid tick）"
        );
        let played = played_reference_tracks(&reference);
        assert_eq!(
            played.len(),
            expected_note_ons.len(),
            "{label}：有音符的轨道条数（条）"
        );
        for (index, count) in expected_note_ons.iter().enumerate() {
            assert_eq!(
                played[index].notes.len(),
                *count,
                "{label}：第 {} 条轨道的 note-on 条数（个）",
                index + 1
            );
        }

        let project = project_from_reference_tracks(&played);
        let data = project_data_from_donor(&project);
        assert_eq!(
            data.mapped_notes,
            expected_note_ons.iter().sum::<usize>(),
            "{label}：出口报告的映射音符总数（个）"
        );
        let records = read_records(&data.bytes);
        let template = donor_template_for(&project);
        assert_eq!(
            template.regions.len(),
            played.len(),
            "{label}：供体可映射的 region 条数（条）"
        );

        for (index, ((cluster, _, _, _), track)) in
            template.regions.iter().zip(played.iter()).enumerate()
        {
            let seq = records
                .iter()
                .find(|record| record.tag == LOGIC_SEQUENCE_TAG && record.cluster == *cluster)
                .unwrap_or_else(|| panic!("{label}：第 {} 条 region 的配对 qSvE", index + 1));
            let mut ours: Vec<ReferenceNote> = read_note_events(&seq.body)
                .into_iter()
                .map(|(start, pitch, velocity, duration)| {
                    (u64::from(start), pitch, velocity, u64::from(duration))
                })
                .collect();
            let mut mapped: Vec<ReferenceNote> = track
                .notes
                .iter()
                .map(|(start, pitch, velocity, duration)| {
                    (
                        LOGIC_NOTE_ORIGIN_TICKS + start * ratio,
                        *pitch,
                        *velocity,
                        duration * ratio,
                    )
                })
                .collect();

            assert_eq!(
                ours.len(),
                mapped.len(),
                "{label}：第 {} 条轨道的 note 条数（个）",
                index + 1
            );
            let mut ours_pitches: Vec<u8> = ours.iter().map(|note| note.1).collect();
            let mut mapped_pitches: Vec<u8> = mapped.iter().map(|note| note.1).collect();
            ours_pitches.sort_unstable();
            mapped_pitches.sort_unstable();
            assert_eq!(
                ours_pitches,
                mapped_pitches,
                "{label}：第 {} 条轨道的音高多重集",
                index + 1
            );
            let mut ours_velocity: Vec<u8> = ours.iter().map(|note| note.2).collect();
            let mut mapped_velocity: Vec<u8> = mapped.iter().map(|note| note.2).collect();
            ours_velocity.sort_unstable();
            mapped_velocity.sort_unstable();
            assert_eq!(
                ours_velocity,
                mapped_velocity,
                "{label}：第 {} 条轨道的力度多重集",
                index + 1
            );
            let mut ours_ticks: Vec<u64> = ours.iter().map(|note| note.0).collect();
            let mut mapped_ticks: Vec<u64> = mapped.iter().map(|note| note.0).collect();
            ours_ticks.sort_unstable();
            mapped_ticks.sort_unstable();
            assert_eq!(
                ours_ticks,
                mapped_ticks,
                "{label}：第 {} 条轨道的起始 tick 多重集必须等于 38,400 + 2 × .mid tick",
                index + 1
            );
            ours.sort_unstable();
            mapped.sort_unstable();
            assert_eq!(
                ours,
                mapped,
                "{label}：第 {} 条轨道的 (起始 tick, 音高, 力度, 时值) 必须逐条等于 Logic 自己导出的 .mid 在同一单位下的映射",
                index + 1
            );
        }
    }

    /// **参考文件级判据（有牙，离线可跑）**：`.mid`（Logic **自己**导出，480 PPQ）↔ **他自己**存的
    #[test]
    fn donor_mid_reference_pins_the_logicx_to_midi_unit_mapping() {
        assert_eq!(
            sha256_hex(LOGIC_OWNER_DONOR_1T_EXPORT_MID),
            LOGIC_OWNER_DONOR_1T_MID_SHA256,
            "1 轨参考 .mid 的字节必须就是钉住的那一份"
        );
        assert_eq!(
            sha256_hex(LOGIC_OWNER_DONOR_2T_EXPORT_MID),
            LOGIC_OWNER_DONOR_2T_MID_SHA256,
            "2 轨参考 .mid 的字节必须就是钉住的那一份"
        );

        let one = read_reference_midi(LOGIC_OWNER_DONOR_1T_EXPORT_MID);
        assert_eq!(
            one.format, LOGIC_OWNER_DONOR_MID_1T_FORMAT,
            "1 轨 .mid 的 SMF 格式"
        );
        assert_eq!(
            one.division, LOGIC_OWNER_DONOR_MID_DIVISION,
            "1 轨 .mid 的 division（PPQ）"
        );
        assert_eq!(
            usize::from(one.declared_tracks),
            LOGIC_OWNER_DONOR_MID_1T_CHUNKS,
            "1 轨 .mid 声明的 MTrk 数（块）"
        );
        assert_eq!(
            one.tracks.len(),
            LOGIC_OWNER_DONOR_MID_1T_CHUNKS,
            "1 轨 .mid 实际的 MTrk 块数（块）"
        );
        assert_eq!(
            one.tracks[0].name.as_deref(),
            Some("up:"),
            "1 轨 .mid 的轨道名"
        );
        assert_eq!(
            one.tracks[0].notes.len(),
            LOGIC_OWNER_DONOR_MID_1T_NOTE_ONS,
            "1 轨 .mid 的 note-on 条数（个）"
        );

        let two = read_reference_midi(LOGIC_OWNER_DONOR_2T_EXPORT_MID);
        assert_eq!(
            two.format, LOGIC_OWNER_DONOR_MID_2T_FORMAT,
            "2 轨 .mid 的 SMF 格式"
        );
        assert_eq!(
            two.division, LOGIC_OWNER_DONOR_MID_DIVISION,
            "2 轨 .mid 的 division（PPQ）"
        );
        assert_eq!(
            usize::from(two.declared_tracks),
            LOGIC_OWNER_DONOR_MID_2T_CHUNKS,
            "2 轨 .mid 声明的 MTrk 数（块）"
        );
        assert_eq!(
            two.tracks.len(),
            LOGIC_OWNER_DONOR_MID_2T_CHUNKS,
            "2 轨 .mid 实际的 MTrk 块数（块）"
        );
        assert!(
            two.tracks[0].notes.is_empty(),
            "2 轨 .mid 的第 1 块是纯 meta 的指挥轨"
        );
        assert_eq!(
            two.tracks[1].name.as_deref(),
            Some("up:"),
            "2 轨 .mid 第 2 块的名字"
        );
        assert_eq!(
            two.tracks[2].name.as_deref(),
            Some("down:"),
            "2 轨 .mid 第 3 块的名字"
        );
        assert_eq!(
            [two.tracks[1].notes.len(), two.tracks[2].notes.len()],
            LOGIC_OWNER_DONOR_MID_2T_TRACK_NOTE_ONS,
            "2 轨 .mid 两条有音符轨道的 note-on 条数（个）"
        );
        assert_eq!(two.tracks[2].notes[0].0, 960, "down: 的首个 note-on tick");

        let ratio = LOGIC_TICKS_PER_QUARTER / u64::from(two.division);
        assert_eq!(ratio, 2, "960 / 480 的整数比（本模块 tick / .mid tick）");
        let records = read_records(LOGIC_OWNER_DONOR_2T_PROJECT_DATA);
        for (index, (cluster, _, _, _)) in LOGIC_OWNER_DONOR_TRACK_REGIONS.iter().enumerate() {
            let seq = records
                .iter()
                .find(|record| record.tag == LOGIC_SEQUENCE_TAG && record.cluster == *cluster)
                .unwrap_or_else(|| panic!("供体第 {} 条 region 的配对 qSvE", index + 1));
            let (donor, other_rows) = read_donor_note_payload(&seq.body);
            let midi = &two.tracks[index + 1].notes;
            assert_eq!(
                donor.len(),
                midi.len(),
                "第 {} 条 region：两种编码的 note 条数（个）",
                index + 1
            );
            assert_eq!(
                donor.len(),
                LOGIC_OWNER_DONOR_MID_2T_TRACK_NOTE_ONS[index],
                "第 {} 条 region：note 条数必须等于钉住的实测值（个）",
                index + 1
            );
            let mut donor_pitches: Vec<u8> = donor.iter().map(|note| note.1).collect();
            let mut midi_pitches: Vec<u8> = midi.iter().map(|note| note.1).collect();
            donor_pitches.sort_unstable();
            midi_pitches.sort_unstable();
            assert_eq!(
                donor_pitches,
                midi_pitches,
                "第 {} 条 region：音高多重集必须等于 .mid",
                index + 1
            );
            let mut donor_velocity: Vec<u8> = donor.iter().map(|note| note.2).collect();
            let mut midi_velocity: Vec<u8> = midi.iter().map(|note| note.2).collect();
            donor_velocity.sort_unstable();
            midi_velocity.sort_unstable();
            assert_eq!(
                donor_velocity,
                midi_velocity,
                "第 {} 条 region：力度多重集必须等于 .mid",
                index + 1
            );

            let mut ours: Vec<(u64, u8, u8)> = donor
                .iter()
                .map(|note| (u64::from(note.0), note.1, note.2))
                .collect();
            let mut mapped: Vec<(u64, u8, u8)> = midi
                .iter()
                .map(|note| (LOGIC_NOTE_ORIGIN_TICKS + note.0 * ratio, note.1, note.2))
                .collect();
            ours.sort_unstable();
            mapped.sort_unstable();
            let off_by_one = ours.iter().zip(&mapped).filter(|(a, b)| a != b).count();
            assert_eq!(
                off_by_one,
                if index == 0 {
                    LOGIC_OWNER_DONOR_PAIR_START_TICK_OFF_BY_ONE
                } else {
                    0
                },
                "第 {} 条 region：除钉住的那几条之外，(起始 tick, 音高, 力度) 必须逐条成 2 倍",
                index + 1
            );
            if index == 0 {
                assert!(
                    ours.contains(&(72_905, 69, 62)),
                    "实测的 off-by-one 起始 tick 72905（.logicx 侧）"
                );
                assert!(
                    mapped.contains(&(72_906, 69, 62)),
                    "映射后的 72906（.mid 17253 × 2 + 38400）"
                );
                assert!(
                    !ours.contains(&(72_906, 69, 62)),
                    "那一条不在 72906 —— 1 tick 的量化差是 Logic 自己的"
                );
            }
            let mut donor_durations: Vec<u64> =
                donor.iter().map(|note| u64::from(note.3)).collect();
            donor_durations.sort_unstable();
            let mut mapped_durations: Vec<u64> = midi.iter().map(|note| note.3 * ratio).collect();
            mapped_durations.sort_unstable();
            let duration_off = donor_durations
                .iter()
                .zip(&mapped_durations)
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(
                duration_off,
                if index == 0 {
                    LOGIC_OWNER_DONOR_PAIR_DURATION_OFF_BY_ONE
                } else {
                    0
                },
                "第 {} 条 region：除钉住的那 1 条之外，时值必须逐条成 2 倍",
                index + 1
            );
            if index == 0 {
                assert!(donor_durations.contains(&25), "实测的 off-by-one 时值 25");
                assert!(mapped_durations.contains(&26), "映射后的 26（.mid 13 × 2）");
            }
            assert!(
                other_rows >= 1,
                "第 {} 条 region：载荷里至少有一行非音符（b0/b1 行或 16 字节尾）",
                index + 1
            );
        }
    }

    /// **参考文件级判据（有牙，离线可跑）**：我们的 `.logicx` 出口对**同一批材料**写出的音符，
    #[test]
    fn exported_notes_cross_check_logics_own_mid_export_not_a_round_trip() {
        cross_check_export_against_reference(
            "1 轨材料（Logic 自己的 furelise-1track/export.mid）",
            LOGIC_OWNER_DONOR_1T_EXPORT_MID,
            &[LOGIC_OWNER_DONOR_MID_1T_NOTE_ONS],
        );
        cross_check_export_against_reference(
            "2 轨材料（Logic 自己的 furelise-2tracks/export.mid）",
            LOGIC_OWNER_DONOR_2T_EXPORT_MID,
            &LOGIC_OWNER_DONOR_MID_2T_TRACK_NOTE_ONS,
        );
    }

    /// **结构判据（有牙）**：2 条 MIDI 轨的产物 = 负责人 2 轨供体的 **507** 条记录，
    #[test]
    fn owner_donor_two_track_output_reproduces_the_owners_record_stream() {
        let project = project_with_midi_tracks(2);
        let data = project_data_from_donor(&project);
        let donor = record_slices(LOGIC_OWNER_DONOR_2T_PROJECT_DATA);
        let output = record_slices(&data.bytes);
        assert_eq!(donor.len(), LOGIC_OWNER_DONOR_2T_RECORDS, "供体记录条数");
        assert_eq!(output.len(), donor.len(), "记录条数必须与供体相同");
        assert_eq!(
            u16_le(&data.bytes, LOGIC_FORMAT_VERSION_OFFSET),
            LOGIC_OWNER_DONOR_VERSION_CODE,
            "保留供体自己的根头版本码 0x09D0"
        );

        let meter_first = LOGIC_METER_MARKER as u8;
        let tempo_first = LOGIC_TEMPO_MARKER as u8;
        let mut allowed: Vec<usize> = Vec::new();
        for (index, record) in donor.iter().enumerate() {
            let tag = [record[0], record[1], record[2], record[3]];
            let cluster = u32_le(record, LOGIC_RECORD_CLUSTER_OFFSET);
            let first = record.get(LOGIC_RECORD_HEADER).copied();
            if (tag == LOGIC_SEQUENCE_TAG && cluster == 0 && first == Some(meter_first))
                || (tag == LOGIC_SEQUENCE_TAG && cluster == 0 && first == Some(tempo_first))
            {
                allowed.push(index);
                continue;
            }
            if LOGIC_OWNER_DONOR_TRACK_REGIONS
                .iter()
                .any(|(region_cluster, _, _, _)| {
                    *region_cluster == cluster
                        && (tag == LOGIC_REGION_TAG || tag == LOGIC_SEQUENCE_TAG)
                })
            {
                allowed.push(index);
            }
        }
        assert_eq!(
            allowed.len(),
            LOGIC_OWNER_DONOR_TEMPLATE.patched_records,
            "允许不同的记录条数必须等于钉住的 patched_records"
        );
        let text = format_losses(&data.losses);
        assert!(
            text.contains(LOGIC_OPEN_SCOPE_CAVEAT_OWNER_DONOR),
            "2 轨产物必须登记负责人供体版本的打开范围"
        );
        assert!(
            text.contains("低音轨是 C2 G2 C2 D2  高音轨 C5 D5 E5 F5 G5 A5"),
            "必须逐字写下负责人 2026-10-06 在 Logic Pro 12.2 上读回的音符内容"
        );
        assert!(
            !text.contains("尚未被任何 Logic 打开"),
            "修复后的产物已经被打开过 —— 不得再写'尚未被任何 Logic 打开'"
        );
        assert!(
            text.contains("两条轨道，第一条有音符，第二条没有"),
            "必须保留负责人 2026-10-06 在 Logic Pro 12.2 上量到的**修复前**现象"
        );
        let changed: Vec<usize> = (0..donor.len())
            .filter(|index| donor[*index] != output[*index])
            .collect();
        assert_eq!(changed, allowed, "**只有**这些记录可以与负责人供体不同");

        for (name, count) in LOGIC_OWNER_DONOR_2T_CHUNK_FAMILIES {
            let measured = output
                .iter()
                .filter(|record| readable_tag(record) == name)
                .count();
            assert_eq!(measured, count, "家族 `{name}` 的条数（条）");
        }
        for (index, (cluster, _, _, _)) in LOGIC_OWNER_DONOR_TRACK_REGIONS.iter().enumerate() {
            let record = read_records(&data.bytes)
                .into_iter()
                .find(|record| record.tag == LOGIC_REGION_TAG && record.cluster == *cluster)
                .expect("region `qeSM`");
            assert_eq!(
                read_region_name(&record),
                format!("Clip {}", index + 1),
                "第 {} 条 region 的名字必须是我们那条轨道的片段名",
                index + 1
            );
        }
    }

    /// 编排区摆放事件的读取器：返回**所有**能解析成摆放列表的记录里的
    fn read_placements(bytes: &[u8]) -> Vec<(u32, u32, u32, u32)> {
        let mut out = Vec::new();
        for record in read_records(bytes) {
            if record.tag != LOGIC_SEQUENCE_TAG
                || record.body.len() < LOGIC_ARRANGE_EVENT_LEN + LOGIC_EVENT_SEQUENCE_TAIL.len()
                || u32_le(&record.body, 0) != LOGIC_ARRANGE_MIDI_MARKER
                || !record.body.ends_with(&LOGIC_EVENT_SEQUENCE_TAIL)
                || !(record.body.len() - LOGIC_EVENT_SEQUENCE_TAIL.len())
                    .is_multiple_of(LOGIC_ARRANGE_EVENT_LEN)
            {
                continue;
            }
            let events = &record.body[..record.body.len() - LOGIC_EVENT_SEQUENCE_TAIL.len()];
            let (events, _tail) = events.as_chunks::<LOGIC_ARRANGE_EVENT_LEN>();
            for event in events {
                if u32_le(event, 0) != LOGIC_ARRANGE_MIDI_MARKER {
                    break;
                }
                out.push((
                    u32_le(event, LOGIC_PLACEMENT_LINK_ID_OFFSET),
                    u32::from(event[LOGIC_PLACEMENT_TRACK_OFFSET]),
                    u32_le(event, LOGIC_PLACEMENT_POSITION_OFFSET),
                    u32_le(event, LOGIC_PLACEMENT_REGION_OFFSET),
                ));
            }
        }
        out
    }

    /// **判据（有牙）**：region（`qeSM`）的名字是**变长字段**，名字之后的 `rest` 紧随其后
    #[test]
    fn region_rest_follows_the_variable_length_name_and_keeps_the_placement_link() {
        let donor_records = read_records(LOGIC_OWNER_DONOR_2T_PROJECT_DATA);
        for (cluster, payload_bytes, rest_start, first_other) in LOGIC_OWNER_DONOR_TRACK_REGIONS {
            let donor = donor_records
                .iter()
                .find(|record| record.tag == LOGIC_REGION_TAG && record.cluster == cluster)
                .expect("供体 region `qeSM`");
            let name_len = usize::from(u16_le(&donor.body, LOGIC_REGION_NAME_PAYLOAD_OFFSET));
            assert_eq!(
                region_rest_start(name_len),
                rest_start,
                "供体 region `{cluster:#010x}` 的 rest 起点（名字 {name_len} 字节）"
            );
            assert_eq!(donor.body.len(), payload_bytes, "供体 region 载荷长");
            assert!(rest_start < first_other, "rest 必须落在第一个非零字段之前");
        }

        let project = project_with_midi_tracks(2);
        let data = project_data_from_donor(&project);
        let records = read_records(&data.bytes);
        let placements = read_placements(&data.bytes);
        assert!(
            placements.len() >= 2,
            "产物里至少有两条摆放事件，实测 {}",
            placements.len()
        );

        for (index, (cluster, _, donor_rest_start, _)) in
            LOGIC_OWNER_DONOR_TRACK_REGIONS.iter().enumerate()
        {
            let region = records
                .iter()
                .find(|record| record.tag == LOGIC_REGION_TAG && record.cluster == *cluster)
                .expect("产物 region `qeSM`");
            let name = read_region_name(region);
            assert_eq!(name, format!("Clip {}", index + 1), "region 名");
            let name_len = usize::from(u16_le(&region.body, LOGIC_REGION_NAME_PAYLOAD_OFFSET));
            assert_eq!(name_len, name.len(), "名字长度字段 = 字节数");
            let rest_start = region_rest_start(name_len);
            assert_eq!(
                region.body.len(),
                rest_start + (LOGIC_OWNER_DONOR_TRACK_REGIONS[index].1 - donor_rest_start),
                "重建后的 region 载荷长 = 新 rest 起点 + 供体 rest 长度"
            );
            assert_eq!(
                region.body.len() - rest_start,
                LOGIC_OWNER_DONOR_TRACK_REGIONS[index].1 - donor_rest_start,
                "供体 rest 的**字节数**一个没变（只整体平移）"
            );
            let donor_region = donor_records
                .iter()
                .find(|record| record.tag == LOGIC_REGION_TAG && record.cluster == *cluster)
                .expect("供体 region `qeSM`");
            assert_eq!(
                &region.body[rest_start..],
                &donor_region.body[*donor_rest_start..],
                "第 {} 条 region 的 rest 必须逐字节等于供体的（只整体平移）",
                index + 1
            );

            let link = u32_le(&region.body, rest_start + LOGIC_REGION_LINK_ID_FROM_REST);
            let placement = placements
                .iter()
                .find(|placement| placement.0 == link)
                .unwrap_or_else(|| {
                    panic!(
                        "第 {} 条 region 的链接 id {link:#x} 在 {} 条摆放事件里找不到（这正是修复前的失败形态）",
                        index + 1,
                        placements.len()
                    )
                });
            assert_eq!(
                placement.1,
                index as u32 + 1,
                "第 {} 条 region 对应的摆放事件的 1 起轨道号",
                index + 1
            );
            assert_eq!(
                placement.3,
                cluster >> 16,
                "第 {} 条摆放事件指向的 region 槽字节",
                index + 1
            );
            assert_eq!(
                u32_le(&region.body, rest_start + LOGIC_REGION_LENGTH_FROM_REST),
                u32_le(
                    &donor_records
                        .iter()
                        .find(|record| record.tag == LOGIC_REGION_TAG && record.cluster == *cluster)
                        .expect("供体 region")
                        .body,
                    donor_rest_start + LOGIC_REGION_LENGTH_FROM_REST
                ),
                "第 {} 条 region 的自身长度必须与供体相同",
                index + 1
            );
            assert_ne!(
                u32_le(&region.body, rest_start + LOGIC_REGION_LENGTH_FROM_REST),
                0,
                "region 自身长度不得为 0（修复前第二条 region 正是被读成 0）"
            );
        }
    }

    /// **判据（有牙）**：把产物**读回来**，逐条核对每条被映射轨道的音符**内容** ——
    #[test]
    fn exported_note_payloads_carry_the_source_notes_for_every_mapped_track() {
        let expected_per_track: [&[(u32, u8, u8, u32)]; 2] = [
            &[
                (38_400, 72, 100, 240),
                (38_640, 74, 100, 240),
                (38_880, 76, 100, 240),
                (39_360, 77, 96, 240),
                (39_600, 79, 96, 240),
                (39_840, 81, 96, 240),
            ],
            &[
                (38_400, 36, 80, 800),
                (39_360, 43, 80, 800),
                (40_320, 36, 80, 800),
                (41_280, 38, 80, 1_600),
            ],
        ];

        let project = project_with_midi_tracks(2);
        let data = project_data_from_donor(&project);
        let records = read_records(&data.bytes);

        let mut per_track: Vec<Vec<(u32, u8, u8, u32)>> = Vec::new();
        for (index, (cluster, _, _, _)) in LOGIC_OWNER_DONOR_TRACK_REGIONS.iter().enumerate() {
            let notes = records
                .iter()
                .find(|record| record.tag == LOGIC_SEQUENCE_TAG && record.cluster == *cluster)
                .expect("被映射 region 的配对 `qSvE`");
            let decoded = read_note_events(&notes.body);
            assert_eq!(
                decoded,
                expected_per_track[index].to_vec(),
                "第 {} 条轨道的音符内容（起始 tick, 音高, 力度, 时值）必须逐条等于源工程",
                index + 1
            );
            per_track.push(decoded);
        }

        for (index, expected) in expected_per_track.iter().enumerate() {
            let declared: Vec<(u32, u8, u8, u32)> = midi_spec_for_track(index + 1)
                .into_iter()
                .map(|(start, pitch, duration, velocity)| {
                    (
                        u32::try_from(start + LOGIC_NOTE_ORIGIN_TICKS).expect("tick"),
                        pitch,
                        velocity,
                        u32::try_from(duration).expect("duration"),
                    )
                })
                .collect();
            assert_eq!(
                declared,
                expected.to_vec(),
                "夹具第 {} 条轨道的声明内容必须等于判据钉住的字面量",
                index + 1
            );
        }

        assert_ne!(
            per_track[0].len(),
            per_track[1].len(),
            "两条轨道的音符**条数**必须不同"
        );
        let pitches = |track: &Vec<(u32, u8, u8, u32)>| {
            let mut set: Vec<u8> = track.iter().map(|(_, pitch, _, _)| *pitch).collect();
            set.sort_unstable();
            set.dedup();
            set
        };
        assert_ne!(
            pitches(&per_track[0]),
            pitches(&per_track[1]),
            "两条轨道的**音高集合**必须不同"
        );
        assert!(
            per_track[0].iter().all(|(_, pitch, _, _)| *pitch >= 60),
            "第 1 条轨道是高音区"
        );
        assert!(
            per_track[1].iter().all(|(_, pitch, _, _)| *pitch < 60),
            "第 2 条轨道是低音区"
        );
    }

    /// **判据（有牙）**：供体选择只由 **MIDI 轨条数**决定 —— 1 轨（及 0 轨）仍走 MIT 那份
    #[test]
    fn donor_selection_switches_at_two_midi_tracks() {
        for (count, expected_records, expected_code) in [
            (0usize, LOGIC_DONOR_RECORD_COUNT, LOGIC_DONOR_VERSION_CODE),
            (1, LOGIC_DONOR_RECORD_COUNT, LOGIC_DONOR_VERSION_CODE),
            (
                2,
                LOGIC_OWNER_DONOR_2T_RECORDS,
                LOGIC_OWNER_DONOR_VERSION_CODE,
            ),
            (
                3,
                LOGIC_OWNER_DONOR_3T_RECORDS,
                LOGIC_OWNER_DONOR_VERSION_CODE,
            ),
            (
                4,
                LOGIC_OWNER_DONOR_3T_RECORDS + 5,
                LOGIC_OWNER_DONOR_VERSION_CODE,
            ),
            (
                5,
                LOGIC_OWNER_DONOR_3T_RECORDS + 10,
                LOGIC_OWNER_DONOR_VERSION_CODE,
            ),
        ] {
            let data = project_data_from_donor(&project_with_midi_tracks(count));
            assert_eq!(
                record_slices(&data.bytes).len(),
                expected_records,
                "{count} 条 MIDI 轨应走 {} 条记录的那份供体",
                expected_records
            );
            assert_eq!(
                u16_le(&data.bytes, LOGIC_FORMAT_VERSION_OFFSET),
                expected_code,
                "{count} 条 MIDI 轨的根头版本码"
            );
        }
    }

    /// **判据（有牙，`HD-52` 新增）**：2 轨出口**逐字节**等于改动前 `main` 的基线。
    #[test]
    fn two_track_output_is_byte_identical_to_the_pre_change_main_baseline() {
        let project = project_with_midi_tracks(2);
        let data = project_data_from_donor(&project);
        assert_eq!(
            data.bytes.len(),
            198_623,
            "2 轨 ProjectData 字节数（改前基线）"
        );
        assert_eq!(
            sha256_hex(&data.bytes),
            "a10722cff195005ba5872f33859047cd15c63799025c6e25b96a7b911dcf2004",
            "2 轨 `ProjectData` 的 sha256 必须与改前 `main` 逐字节相同"
        );
        assert_eq!(data.mapped_regions, 2, "2 轨仍映射 2 个槽");
        assert_eq!(data.mapped_notes, 10, "2 轨仍映射 10 个音符");

        let bundle = build_bundle_from_donor(&project, "000", "Fixture");
        for (path, expected) in [
            (
                "Alternatives/000/ProjectData",
                "a10722cff195005ba5872f33859047cd15c63799025c6e25b96a7b911dcf2004",
            ),
            (
                "Alternatives/000/MetaData.plist",
                "104df2a326ffdd779aabd651d6bd138586e3a5690d68cc93bef5202daf9342e8",
            ),
            (
                "Alternatives/000/DisplayState.plist",
                "2659ca9f518b7fa72fa7b9adfc9846b2d46dd9a4c0b6532e522bd83f2fee3d8c",
            ),
            (
                "Resources/ProjectInformation.plist",
                "fa276ea02f4d8c755fdd4af9480f116e3778eae25e70d90f14218a2fd0ee5f99",
            ),
        ] {
            assert_eq!(
                sha256_hex(&bundle.files[path]),
                expected,
                "2 轨 bundle 的 `{path}` 必须与改前 `main` 逐字节相同"
            );
        }
        let text = format_losses(&data.losses);
        assert_eq!(
            sha256_hex(text.as_bytes()),
            "fc77a811df36c903bfd46357590ec8fb25c597f603cc1c80b27ac4f1533d5ae8",
            "2 轨产物的损失表文本必须与改前 `main` 逐字节相同"
        );
    }

    /// **读回判据（有牙，走生产读取器）**：我们导出的 3 轨 `ProjectData` 能被
    #[cfg(feature = "experimental-logic-import")]
    #[test]
    fn three_track_export_reads_back_through_the_production_reader() {
        use crate::logic_read::{import_bundle, inspect_bundle};

        let project = project_with_midi_tracks(3);
        let bundle = build_bundle_from_donor(&project, "000", "Fixture");
        let dir = tempfile::tempdir().expect("tempdir");
        for (path, bytes) in &bundle.files {
            if path.ends_with("MetaData.plist") {
                continue;
            }
            let target = dir.path().join(path);
            std::fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
            std::fs::write(&target, bytes).expect("write");
        }
        std::fs::write(
            dir.path().join("Alternatives/000/MetaData.plist"),
            LOGIC_OWNER_DONOR_3T_META_DATA,
        )
        .expect("write donor metadata");

        let inspection = inspect_bundle(dir.path()).expect("生产读取器必须读得动 3 轨产物");
        assert_eq!(inspection.alternative, "000");
        assert_eq!(inspection.declared_tracks, 3);
        assert_eq!(inspection.tracks, 3, "轨道数（`karT` `payload[0]==1`）");
        assert_eq!(inspection.master_tracks, 1, "master 行");
        assert_eq!(inspection.regions_all, 19, "所有 `qeSM` 条数");
        assert_eq!(inspection.internal_regions, 5, "内部区域条数");
        assert_eq!(inspection.regions, 14, "非内部区域条数");
        assert_eq!(inspection.notes, 12, "我们三条轨的音符总数");
        assert_eq!(inspection.region_placements, 19, "成功读出摆放字段的条数");

        let imported = import_bundle(dir.path()).expect("导入读取器必须读得动 3 轨产物");
        assert_eq!(imported.tracks, 3);
        assert_eq!(imported.notes, 12);
        for (name, notes, track) in [("Clip 1", 6usize, 2u32), ("Clip 2", 4, 3), ("Clip 3", 2, 1)] {
            let region = imported
                .imported_regions
                .iter()
                .find(|region| region.name == name)
                .unwrap_or_else(|| {
                    panic!(
                        "从产物里必须读回 `{name}`；实际区域名 = {:?}",
                        imported
                            .imported_regions
                            .iter()
                            .map(|region| region.name.as_str())
                            .collect::<Vec<_>>()
                    )
                });
            assert_eq!(region.notes.len(), notes, "`{name}` 从槽里读回的音符数");
            assert_eq!(
                region.track_1based,
                Some(track),
                "`{name}` 的实测轨道绑定（供体的摆放事件，1 起）"
            );
        }
    }

    /// 用**入库的** 3 轨供体三份文件组装一个临时 `.logicx`（`ProjectData` 一个字节不换，
    #[cfg(feature = "experimental-logic-import")]
    fn vendored_three_track_bundle() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("Alternatives/000")).expect("mkdir");
        std::fs::create_dir_all(dir.path().join("Resources")).expect("mkdir");
        std::fs::write(
            dir.path().join("Alternatives/000/ProjectData"),
            LOGIC_OWNER_DONOR_3T_PROJECT_DATA,
        )
        .expect("write ProjectData");
        std::fs::write(
            dir.path().join("Alternatives/000/MetaData.plist"),
            LOGIC_OWNER_DONOR_3T_META_DATA,
        )
        .expect("write MetaData");
        std::fs::write(
            dir.path().join("Resources/ProjectInformation.plist"),
            LOGIC_OWNER_DONOR_3T_PROJECT_INFORMATION,
        )
        .expect("write ProjectInformation");
        dir
    }

    /// **判据（有牙，`#194` 第一条）**：读得动负责人的 3 轨工程（用**入库的三份供体字节**
    #[cfg(feature = "experimental-logic-import")]
    #[test]
    fn logic_read_inspects_the_vendored_three_track_bundle() {
        use crate::logic_read::{import_bundle, inspect_bundle};

        let dir = vendored_three_track_bundle();

        let inspection = inspect_bundle(dir.path()).expect("3 轨供体必须读得动");
        assert_eq!(
            inspection.alternative, "000",
            "active_alternative（ActiveVariant 缺失 ⇒ 目录唯一性回退）"
        );
        assert_eq!(
            inspection.declared_tracks, 3,
            "`MetaData.plist NumberOfTracks`"
        );
        assert_eq!(inspection.tracks, 3, "实测轨道数（`karT` `payload[0]==1`）");
        assert_eq!(inspection.master_tracks, 1, "master 行");
        assert_eq!(inspection.regions_all, 19, "所有 `qeSM` 条数");
        assert_eq!(inspection.internal_regions, 5, "内部区域条数");
        assert_eq!(inspection.regions, 14, "非内部区域条数");
        assert_eq!(
            inspection.notes, 905,
            "生产读取器的音符数（#289：0x9? 全通道；517 + 388）"
        );
        assert_eq!(inspection.region_placements, 19, "成功读出摆放字段的条数");
        assert_eq!(inspection.sample_rate, 48_000);
        assert_eq!(inspection.bpm, 72.0);
        assert_eq!(inspection.numerator, 3);
        assert_eq!(inspection.denominator, 8);
        assert_eq!(inspection.song_key, "C");
        assert_eq!(inspection.version, 3);

        let records = read_records(LOGIC_OWNER_DONOR_3T_PROJECT_DATA);
        let down = records
            .iter()
            .find(|record| record.tag == LOGIC_SEQUENCE_TAG && record.cluster == 0x0024_0000)
            .expect("`down:` 的 `qSvE`");
        assert_eq!(down.body[0], 0xB1, "`down:` 头行的状态字节（实测 0xB1）");
        let down_note_lines = down
            .body
            .as_chunks::<16>()
            .0
            .iter()
            .filter(|line| line[0] & 0xF0 == 0x90)
            .count();
        assert_eq!(
            down_note_lines, 388,
            "`down:` 的 0x9? 音符行条数（实测 388）"
        );
        let reference = read_reference_midi(LOGIC_OWNER_DONOR_3T_EXPORT_MID);
        let mid_down = reference
            .tracks
            .iter()
            .find(|track| track.name.as_deref() == Some("down:"))
            .expect("`.mid` 的 `down:`");
        assert_eq!(
            mid_down.notes.len(),
            down_note_lines,
            "Logic 自己的 `.mid` 与 `.logicx` 在 `down:` 上必须同为 388 条"
        );

        let imported = import_bundle(dir.path()).expect("3 轨供体必须读得动");
        assert_eq!(imported.tracks, 3);
        assert_eq!(imported.notes, 905, "导入读取器按 `0x9?` 全通道解码");
        for (name, notes, track) in [
            ("control track", 0usize, 1u32),
            ("up:", 517, 2),
            ("down:", 388, 3),
        ] {
            let region = imported
                .imported_regions
                .iter()
                .find(|region| region.name == name)
                .unwrap_or_else(|| panic!("供体里必须有 `{name}`"));
            assert_eq!(region.notes.len(), notes, "`{name}` 的音符数");
            assert_eq!(
                region.track_1based,
                Some(track),
                "`{name}` 的轨道绑定（摆放事件 +0x14，1 起）"
            );
        }
    }

    /// **判据（有牙，`#289`）**：**导入的音符数必须等于 Logic 自己在 `.mid` 里写下的 note-on
    #[cfg(feature = "experimental-logic-import")]
    #[test]
    fn imported_note_count_matches_the_logic_export_midi_on_every_channel() {
        use crate::logic_read::{import_bundle, inspect_bundle};

        let dir = vendored_three_track_bundle();
        let reference = read_reference_midi(LOGIC_OWNER_DONOR_3T_EXPORT_MID);
        let midi_note_ons: usize = reference.tracks.iter().map(|track| track.notes.len()).sum();
        assert_eq!(
            midi_note_ons, 905,
            "Logic 自己的 `.mid`（meta 0 + control track 0 + up: 517 + down: 388）"
        );

        let inspection = inspect_bundle(dir.path()).expect("3 轨供体必须读得动");
        let imported = import_bundle(dir.path()).expect("3 轨供体必须读得动");
        assert_eq!(
            inspection.notes, midi_note_ons,
            "探针的音符数必须等于 `.mid` 的 note-on 总数（含通道 ≠ 0）"
        );
        assert_eq!(
            imported.notes, midi_note_ons,
            "导入的音符数必须等于 `.mid` 的 note-on 总数（含通道 ≠ 0）"
        );

        for (name, notes) in [("control track", 0usize), ("up:", 517), ("down:", 388)] {
            let region = imported
                .imported_regions
                .iter()
                .find(|region| region.name == name)
                .unwrap_or_else(|| panic!("供体里必须有 `{name}`"));
            assert_eq!(
                region.notes.len(),
                notes,
                "`{name}` 的音符数（按通道解码；改前 `down:` 是 0）"
            );
        }

        let one_track: usize = read_records(LOGIC_OWNER_DONOR_1T_PROJECT_DATA)
            .into_iter()
            .filter(|record| record.tag == LOGIC_SEQUENCE_TAG)
            .map(|record| decode_note_lines(&record.body).len())
            .sum();
        assert_eq!(
            one_track, 517,
            "通道 0 的 1 轨供体（`up:`）读数不得被泛化放大"
        );
    }

    /// **判据（有牙，最重要的一条）**：单 MIDI 轨工程仍然逐字节产出于 **Logic Pro 12.2 打开过**
    #[test]
    fn single_track_output_is_still_the_artifact_logic_opened() {
        let data = project_data_from_donor(&fixture_project());
        assert_eq!(
            record_slices(&data.bytes).len(),
            LOGIC_DONOR_RECORD_COUNT,
            "单轨仍走 MIT 供体的 527 条记录"
        );
        assert_eq!(
            LOGIC_OPENED_SINGLE_TRACK_SHA256,
            "aa5db6c99f5766b1b04b242bda5faf52162ed9ae0eec0c2c7911c2f6ff02fe57",
            "打开结论针对的那份字节的 sha256"
        );
        assert_eq!(
            midi_track_count(&fixture_project()),
            1,
            "夹具必须仍是单 MIDI 轨，否则本条判据问的不是同一个问题"
        );
        assert_eq!(
            data.losses
                .iter()
                .filter(|loss| loss.reason.contains(LOGIC_OWNER_DONOR_2T_SHA256))
                .count(),
            0,
            "单轨产物里不得出现负责人 2 轨供体的 sha256"
        );

        let region = read_records(&data.bytes)
            .into_iter()
            .find(|record| {
                record.tag == LOGIC_REGION_TAG && record.cluster == LOGIC_DONOR_REGION_CLUSTER
            })
            .expect("MIT 供体的 region `qeSM`");
        assert_eq!(
            region.body.len(),
            LOGIC_DONOR_REGION_PAYLOAD_BYTES,
            "MIT 那条 region 的载荷长必须保持供体的 305 字节（字节冻结：它是唯一被 Logic 打开过的骨架）"
        );
        assert_eq!(
            read_region_name(&region),
            "Piano",
            "名字仍是原地写在载荷 +0x12"
        );
        assert_eq!(
            region_rest_start(5),
            0x18,
            "本例名字 5 字节补齐到 0x18，与供体 `Untitled`（8 字节）的 0x1a **不同** —— \
             这正是两条路线必须分开处理的原因"
        );
        assert_ne!(
            region_rest_start(5),
            LOGIC_DONOR_REGION_REST_START,
            "供体 rest 起点与本例补齐后的起点必须不同，否则本判据问的不是同一个问题"
        );
    }

    /// **判据（有牙）**：仓库里的负责人供体对与 `include_bytes!` 的字节逐字节相同，
    #[test]
    fn vendored_owner_donor_pair_matches_the_embedded_bytes_and_carries_its_provenance() {
        let base =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/logic-donor-owner");
        for (relative, embedded, bytes, sha256) in [
            (
                "furelise-1track/ProjectData",
                LOGIC_OWNER_DONOR_1T_PROJECT_DATA,
                LOGIC_OWNER_DONOR_1T_BYTES,
                LOGIC_OWNER_DONOR_1T_SHA256,
            ),
            (
                "furelise-2tracks/ProjectData",
                LOGIC_OWNER_DONOR_2T_PROJECT_DATA,
                LOGIC_OWNER_DONOR_2T_BYTES,
                LOGIC_OWNER_DONOR_2T_SHA256,
            ),
            (
                "furelise-1track/export.mid",
                LOGIC_OWNER_DONOR_1T_EXPORT_MID,
                3_822,
                LOGIC_OWNER_DONOR_1T_MID_SHA256,
            ),
            (
                "furelise-2tracks/export.mid",
                LOGIC_OWNER_DONOR_2T_EXPORT_MID,
                6_687,
                LOGIC_OWNER_DONOR_2T_MID_SHA256,
            ),
        ] {
            let on_disk = std::fs::read(base.join(relative)).expect("仓库里的负责人供体文件");
            assert_eq!(on_disk.len(), bytes, "{relative} 的字节数");
            assert_eq!(
                on_disk, embedded,
                "{relative} 必须与 include_bytes! 的逐字节相同"
            );
            assert!(!sha256.is_empty(), "{relative} 必须钉住 sha256");
        }
        let note = std::fs::read_to_string(base.join("PROVENANCE.md")).expect("出处说明");
        assert!(note.contains("2026-10-06"), "必须写下生成日期");
        assert!(note.contains("Logic Pro 12.2"), "必须写下生成工具与版本");
        assert!(note.contains("负责人"), "必须写下生成者是负责人");
        assert!(
            note.contains(LOGIC_OWNER_DONOR_1T_SHA256),
            "必须写下 1 轨那份的 sha256"
        );
        assert!(
            note.contains(LOGIC_OWNER_DONOR_2T_SHA256),
            "必须写下 2 轨那份的 sha256"
        );
        assert!(note.contains("46,204"), "必须写下实测的字节差");
        // 负责人供体**不是**第三方材料 ⇒ 本目录里不附上游 LICENSE。
        assert!(
            !base.join("LICENSE").exists(),
            "负责人供体不是 MIT 材料，不应有上游 LICENSE"
        );
    }

    /// 供体通道清单：用**实测字面量**逐项钉住，因此常量抄错、或对供体的解读一错就会红。
    #[test]
    fn donor_channel_inventory_matches_the_measured_activation_layout() {
        let inventory = donor_inventory().expect("供体的形状必须与本模块钉住的一致");
        assert_eq!(inventory.records, 527, "按记录头走完供体的记录条数");
        assert_eq!(inventory.channel_records, 12, "`ivnE` 通道记录条数");
        assert_eq!(
            inventory.mixer_strips, 363,
            "长到能装下 `@0xbd` 那 16 字节的 `OCuA` 混音条数"
        );
        assert_eq!(
            inventory.zero_uuid_strips, 0,
            "`@0xbd` 16 字节全 0 的混音条数（参考实现 §10.6.3(c) 的“空闲条”判据）"
        );
        assert_eq!(
            inventory.max_channel_index, 0x0058_0000,
            "`gnoS @0x80` 的索引部分（`Inst 1` 的槽）"
        );
        assert_eq!(inventory.track_count_field, 1, "`gnoS @0xf4 >> 16`");
        assert_eq!(inventory.arrange_rows, 1, "非 master 的编排轨行条数");
        assert_eq!(
            inventory.per_slot_track_objects, 5,
            "`karT` 对象号 `0x0008_0000` 的非空行条数（每个预分配槽一条）"
        );
        assert_eq!(
            inventory.session_const_a,
            [0x5b, 0x12, 0x11, 0xf1],
            "`gnoS @0x1e14` 的会话 UUID 中段"
        );
        assert_eq!(
            inventory.registry_table_1_rows, 7,
            "注册表 Table 1 连续段行数"
        );
        assert_eq!(
            inventory.registry_table_1_markers,
            vec![0x17, 0x19, 0x1e, 0x21],
            "那段行的 marker 取值（参考实现记的是固定 `0x14`）"
        );
        assert_eq!(
            inventory.registry_tables_2_and_3_present,
            (false, false),
            "参考实现点名的 Table 2/3 是否落在 compact `gnoS` 载荷内"
        );

        let mut project = fixture_project();
        for (index, name) in [(2_u128, "Second"), (3, "Third")] {
            let track = TrackV3 {
                id: test_id(index),
                name: name.to_owned(),
                ..TrackV3::default()
            };
            project.tracks.insert(track.id, track);
        }
        let plan = donor_slot_plan(&project).expect("槽计划");
        assert_eq!(plan.midi_tracks, 3, "工程里的 MIDI 轨条数");
        assert_eq!(plan.capacity, 1, "供体自带的编排轨容量");
        assert_eq!(plan.slots_to_activate, 2, "还差几个槽");
        assert_eq!(
            plan.new_channel_indices,
            vec![0x005c_0000, 0x0060_0000],
            "待激活槽的对象号"
        );
        assert_eq!(plan.new_slot_bytes, vec![0x5c, 0x60], "待激活槽的槽字节");
        assert_eq!(plan.zero_uuid_strips, 0, "计划里也必须带上这个实测读数");

        let single = donor_slot_plan(&fixture_project()).expect("槽计划");
        assert_eq!(single.midi_tracks, 1);
        assert_eq!(single.slots_to_activate, 0);
        assert!(single.new_channel_indices.is_empty(), "单轨不得列出任何槽");
    }

    /// 容量边界：2/3 条走供体自带槽，**不**新增激活登记；4 条起用同形克隆槽，全部映射，
    #[test]
    fn donor_capacity_boundary_keeps_three_track_bytes_and_maps_four_and_five() {
        let single = project_data_from_donor(&fixture_project());
        let single_text = format_losses(&single.losses);
        assert!(
            !single_text.contains(LOGIC_ACTIVATION_UNMAPPED),
            "单 MIDI 轨工程不得出现槽激活条目"
        );
        assert!(
            !single_text.contains(LOGIC_OWNER_DONOR_2T_SHA256),
            "单 MIDI 轨工程不得走负责人 2 轨供体"
        );

        let two = project_data_from_donor(&project_with_midi_tracks(2));
        assert!(!two.losses.is_empty(), "R125: 空损失表会让量词真空通过");
        assert!(
            !two.losses
                .iter()
                .any(|loss| loss.reason.contains(LOGIC_ACTIVATION_UNMAPPED)),
            "2 条在容量之内"
        );

        let three = project_data_from_donor(&project_with_midi_tracks(3));
        assert!(!three.losses.is_empty(), "R125: 空损失表会让量词真空通过");
        assert!(
            !three
                .losses
                .iter()
                .any(|loss| loss.reason.contains(LOGIC_ACTIVATION_UNMAPPED)),
            "3 条在容量之内"
        );
        assert!(
            three
                .losses
                .iter()
                .any(|loss| loss.reason.contains(LOGIC_OPEN_SCOPE_CAVEAT_OWNER_DONOR_3T)),
            "3 条必须走 3 轨供体的打开范围登记"
        );
        assert_eq!(
            record_slices(&three.bytes).len(),
            LOGIC_OWNER_DONOR_3T_RECORDS,
            "3 条必须走 3 轨供体的 515 条记录"
        );

        let four = project_data_from_donor(&project_with_midi_tracks(4));
        let text = format_losses(&four.losses);
        assert_eq!(four.mapped_regions, 4, "第 4 条必须有槽");
        assert!(
            !text.contains(LOGIC_ACTIVATION_UNMAPPED),
            "第 4 条已映射，不得再登记槽激活未映射：{text}"
        );
        assert!(
            text.contains("本次映射 4 条，其中 1 条使用克隆槽"),
            "必须点名克隆槽条数：{text}"
        );
        assert_eq!(
            record_slices(&four.bytes).len(),
            LOGIC_OWNER_DONOR_3T_RECORDS + 5,
            "每条克隆槽补 5 条记录"
        );
        assert_eq!(
            u16_le(&four.bytes, LOGIC_FORMAT_VERSION_OFFSET),
            LOGIC_OWNER_DONOR_VERSION_CODE,
            "仍保留供体自己的根头版本码"
        );
    }

    /// **R84 的形态**: 按**路径描述**在文档表里定位那一行, 再从**那一行**取 sha256。
    fn documented_sha256(doc: &str, row_label: &str) -> Option<String> {
        doc.lines()
            .filter(|line| line.contains(row_label))
            .find_map(|row| {
                row.split('|')
                    .map(|cell| cell.trim().trim_matches('`').trim())
                    .find(|cell| cell.len() == 64 && cell.chars().all(|c| c.is_ascii_hexdigit()))
                    .map(str::to_owned)
            })
    }

    /// 判据 (**R70② 第三种处理**: 上游定输入字节 ⇒ **必须重算哈希**):
    #[test]
    fn every_embedded_donor_byte_block_matches_its_recorded_sha256() {
        let provenance = include_str!("../assets/logic-donor-owner/PROVENANCE.md");
        let readme = include_str!("../assets/logic-donor/README.md");
        /// 一行夹具: (标签, 嵌入字节, 记录的 sha256, 期望字节数, 文档正文, 表里的路径描述)。
        type Case<'a> = (&'a str, &'a [u8], &'a str, usize, &'a str, &'a str);
        let cases: [Case<'_>; 9] = [
            (
                "MIT 供体 ProjectData",
                LOGIC_DONOR_PROJECT_DATA,
                LOGIC_DONOR_SHA256,
                LOGIC_DONOR_PROJECT_DATA_BYTES,
                readme,
                "Alternatives/000/ProjectData",
            ),
            (
                "1 轨 ProjectData",
                LOGIC_OWNER_DONOR_1T_PROJECT_DATA,
                LOGIC_OWNER_DONOR_1T_SHA256,
                LOGIC_OWNER_DONOR_1T_BYTES,
                provenance,
                "furelise-1track/ProjectData",
            ),
            (
                "2 轨 ProjectData",
                LOGIC_OWNER_DONOR_2T_PROJECT_DATA,
                LOGIC_OWNER_DONOR_2T_SHA256,
                LOGIC_OWNER_DONOR_2T_BYTES,
                provenance,
                "furelise-2tracks/ProjectData",
            ),
            (
                "1 轨 export.mid",
                LOGIC_OWNER_DONOR_1T_EXPORT_MID,
                LOGIC_OWNER_DONOR_1T_MID_SHA256,
                3_822,
                provenance,
                "furelise-1track/export.mid",
            ),
            (
                "2 轨 export.mid",
                LOGIC_OWNER_DONOR_2T_EXPORT_MID,
                LOGIC_OWNER_DONOR_2T_MID_SHA256,
                6_687,
                provenance,
                "furelise-2tracks/export.mid",
            ),
            (
                "3 轨 ProjectData",
                LOGIC_OWNER_DONOR_3T_PROJECT_DATA,
                LOGIC_OWNER_DONOR_3T_SHA256,
                LOGIC_OWNER_DONOR_3T_BYTES,
                provenance,
                "track3-3tracks/ProjectData",
            ),
            (
                "3 轨 export.mid",
                LOGIC_OWNER_DONOR_3T_EXPORT_MID,
                LOGIC_OWNER_DONOR_3T_MID_SHA256,
                LOGIC_OWNER_DONOR_3T_MID_BYTES,
                provenance,
                "track3-3tracks/export.mid",
            ),
            (
                "3 轨 MetaData.plist",
                LOGIC_OWNER_DONOR_3T_META_DATA,
                LOGIC_OWNER_DONOR_3T_META_DATA_SHA256,
                LOGIC_OWNER_DONOR_3T_META_DATA_BYTES,
                provenance,
                "track3-3tracks/MetaData.plist",
            ),
            (
                "3 轨 ProjectInformation.plist",
                LOGIC_OWNER_DONOR_3T_PROJECT_INFORMATION,
                LOGIC_OWNER_DONOR_3T_PROJECT_INFORMATION_SHA256,
                LOGIC_OWNER_DONOR_3T_PROJECT_INFORMATION_BYTES,
                provenance,
                "track3-3tracks/ProjectInformation.plist",
            ),
        ];
        let mut digests: Vec<(&str, String)> = Vec::new();
        for (label, bytes, recorded, expected_len, doc, row_label) in cases {
            assert_eq!(bytes.len(), expected_len, "{label}: 字节数");
            let digest = sha256_hex(bytes);
            assert_eq!(
                digest, recorded,
                "{label}: 嵌入字节必须等于代码常量（①字节契约）"
            );
            assert_eq!(
                documented_sha256(doc, row_label),
                Some(recorded.to_owned()),
                "{label}: 文档表里 **`{row_label}` 那一行** 的 sha256 必须等于代码常量"
            );
            digests.push((label, digest));
        }
        assert_eq!(digests.len(), 9, "9 份嵌入字节");
        for (index, (left_label, left)) in digests.iter().enumerate() {
            for (right_label, right) in &digests[index + 1..] {
                assert_ne!(
                    left, right,
                    "{left_label} 与 {right_label} 的摘要必须不同（否则摘要没在读字节）"
                );
            }
        }
        let original: Vec<u8> = LOGIC_OWNER_DONOR_1T_PROJECT_DATA.to_vec();
        let mut flipped = original.clone();
        let victim = flipped.len() / 2;
        flipped[victim] ^= 0x01;
        assert_ne!(
            flipped, original,
            "翻转必须真的改变副本（否则后面的摘要比较是空的）"
        );
        assert_eq!(flipped.len(), original.len(), "只翻转一个字节, 长度不变");
        assert_eq!(
            flipped
                .iter()
                .zip(&original)
                .filter(|(a, b)| a != b)
                .count(),
            1,
            "必须恰好一个字节不同"
        );
        assert_ne!(
            sha256_hex(&flipped),
            LOGIC_OWNER_DONOR_1T_SHA256,
            "翻转一个字节后摘要必须变 ⇒ 本判据的摘要真的读了全部字节"
        );
        let located = cases
            .iter()
            .filter(|(_, _, _, _, doc, row_label)| documented_sha256(doc, row_label).is_some())
            .count();
        assert_eq!(located, 9, "九条路径都必须能在文档表里定位到唯一一行");
    }

    /// 判据：速度 / 拍号变化点必须写成 Logic 的多事件形态，而不是只写顶层值。
    #[test]
    fn tempo_and_meter_maps_are_written_as_change_events() {
        let mut project = fixture_project();
        project.bpm = 120.0;
        project.time_signature = yeban_model::TimeSignature {
            numerator: 4,
            denominator: 4,
        };
        project.tempo_map.insert(960, 240.0);
        project.time_signature_map.insert(
            1_920,
            yeban_model::TimeSignature {
                numerator: 5,
                denominator: 8,
            },
        );
        let bundle = build_bundle(&project, "000", "Sequences");
        let records = read_records(&bundle.files["Alternatives/000/ProjectData"]);

        let tempo = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG
                    && record.body.len() >= LOGIC_TEMPO_PAYLOAD_LEN
                    && u32_le(&record.body, 0) == LOGIC_TEMPO_MARKER
            })
            .expect("速度记录");
        assert_eq!(
            tempo.body.len(),
            2 * LOGIC_TEMPO_EVENT_LEN + LOGIC_EVENT_SEQUENCE_TAIL.len(),
            "两条速度事件 + 16 字节尾"
        );
        assert_eq!(
            u64_le(&tempo.body, 0x04),
            LOGIC_TEMPO_POSITION_TICKS,
            "首事件位置 = 原点"
        );
        assert_eq!(u32_le(&tempo.body, LOGIC_TEMPO_VALUE_OFFSET), 1_200_000);
        assert_eq!(tempo.body[0x0f], LOGIC_TEMPO_FLAG_FIRST);
        let change = &tempo.body[LOGIC_TEMPO_EVENT_LEN..2 * LOGIC_TEMPO_EVENT_LEN];
        assert_eq!(
            u64_le(change, 0x04),
            LOGIC_TEMPO_POSITION_TICKS + 960,
            "变化点位置 = 38400 + tick"
        );
        assert_eq!(u32_le(change, LOGIC_TEMPO_VALUE_OFFSET), 2_400_000);
        assert_eq!(change[0x0f], LOGIC_TEMPO_FLAG_CHANGE);
        assert_eq!(
            u32_le(change, 0x18),
            LOGIC_TEMPO_ALT_POSITION_BASE + 1_000,
            "altpos 必须按分段积分累计"
        );

        let meter = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG
                    && record.body.len() >= LOGIC_METER_BODY_LEN
                    && u32_le(&record.body, 0) == LOGIC_METER_MARKER
            })
            .expect("拍号记录");
        assert_eq!(
            meter.body.len(),
            LOGIC_METER_BODY_LEN + LOGIC_METER_CHANGE_LEN + LOGIC_EVENT_SEQUENCE_TAIL.len(),
            "80 字节头 + 一条 48 字节变化 + 16 字节尾"
        );
        assert_eq!(meter.body[LOGIC_METER_FLAG_OFFSET], 0, "有变化时头标志为 0");
        let change =
            &meter.body[LOGIC_METER_BODY_LEN..LOGIC_METER_BODY_LEN + LOGIC_METER_CHANGE_LEN];
        assert_eq!(
            u32_le(change, LOGIC_METER_CHANGE_POSITION_OFFSET),
            (LOGIC_TEMPO_POSITION_TICKS + 1_920) as u32
        );
        assert_eq!(change[LOGIC_METER_DENOMINATOR_EXPONENT_OFFSET], 3);
        assert_eq!(change[LOGIC_METER_NUMERATOR_OFFSET], 5);
        assert_eq!(
            change[LOGIC_METER_FLAG_OFFSET], LOGIC_METER_NO_CHANGE_FLAG,
            "最后一条变化带 0x80"
        );
        assert_eq!(u32_le(change, LOGIC_METER_CHANGE_SECIDX_OFFSET), 1);
        assert_eq!(
            u32_le(change, LOGIC_METER_CHANGE_REPEATED_POSITION_OFFSET),
            (LOGIC_TEMPO_POSITION_TICKS + 1_920) as u32
        );
    }

    /// 判据：供体路线（`--export-logic` 实际走的路径）同样写变化点。
    #[test]
    fn donor_export_writes_tempo_and_meter_maps() {
        let mut project = fixture_project();
        project.tempo_map.insert(960, 240.0);
        project.time_signature_map.insert(
            1_920,
            yeban_model::TimeSignature {
                numerator: 5,
                denominator: 8,
            },
        );
        let bundle = build_bundle_from_donor(&project, "000", "Sequences");
        let records = read_records(&bundle.files["Alternatives/000/ProjectData"]);
        let tempo = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG
                    && record.body.len() >= LOGIC_TEMPO_PAYLOAD_LEN
                    && u32_le(&record.body, 0) == LOGIC_TEMPO_MARKER
            })
            .expect("供体速度记录");
        assert_eq!(
            tempo.body.len(),
            2 * LOGIC_TEMPO_EVENT_LEN + LOGIC_EVENT_SEQUENCE_TAIL.len()
        );
        assert_eq!(
            u64_le(&tempo.body[LOGIC_TEMPO_EVENT_LEN..], 0x04),
            LOGIC_TEMPO_POSITION_TICKS + 960
        );
        let meter = records
            .iter()
            .find(|record| {
                record.tag == LOGIC_SEQUENCE_TAG
                    && record.body.len() >= LOGIC_METER_BODY_LEN
                    && u32_le(&record.body, 0) == LOGIC_METER_MARKER
            })
            .expect("供体拍号记录");
        assert_eq!(
            meter.body.len(),
            LOGIC_METER_BODY_LEN + LOGIC_METER_CHANGE_LEN + LOGIC_EVENT_SEQUENCE_TAIL.len()
        );
        assert_eq!(
            meter.body[LOGIC_METER_BODY_LEN + LOGIC_METER_NUMERATOR_OFFSET],
            5
        );
    }
}
