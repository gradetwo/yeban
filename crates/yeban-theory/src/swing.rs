//! 摇摆 (swing) 量化：把**平直的 tick 网格**折成**摇摆网格**。
//!
//! ## 为什么需要这个模块
//!
//! [`crate::genre::GenreRule::swing`] 登记了每个流派的摇摆比例，但在本模块出现
//! 之前**没有任何函数消费它**（见 `docs/ledger/theory-core-notes.md:304` 的
//! `pending 6`：'没有"按 swing 比例把八分音符对量化"的函数'）。
//! 只登记不应用的数据不是能力，只是注释。本模块把那条 `pending` 变成可调用的原语。
//!
//! ## 语义：比例是**一对之内**的切分点
//!
//! 摇摆只改变**一对**网格单位内部的边界位置，不改变每一对的起点：
//!
//! ```text
//! 网格单位 = 480 tick (960 PPQ 下的八分音符)
//! 平直 (500 千分比):   [ 前半 = 240 ][ 后半 = 240 ]
//! 摇摆 (660 千分比):   [ 前半 = 316 ][ 后半 = 164 ]
//! ```
//!
//! - **500** = 平直。前半 = 后半（奇数长度时前半向下取整）。
//! - **>500** = 摇摆。前半变长、后半变短。对内的第二个槽位被**推迟**。
//! - **1000** = 附点。前半 = `pair_ticks`、后半 = 0。
//!
//! 因此每对的起点始终落在平直网格上。调用方只需给出**一个网格单位**的长度
//! （八分音符 = [`crate::progression::PPQ`] / 2 = 480，十六分音符 = 240）。
//!
//! ## 表示：千分比整数，不是浮点
//!
//! 输入用 `u16` 千分比（`500` = 50.0%，`667` ≈ 三连音摇摆）。
//! [`crate::genre::GenreRule::swing`] 存的 `f32` 百分数在
//! [`crate::genre::GenreRule::swing_permille`] 一处转换，转换后**全部是整数运算**。
//!
//! 理由与 [ARCH-DET-001] 一致：本 crate 的判定路径不含浮点比较，
//! 整数除法在任何平台、任何编译器上得到同一位模式，因此摇摆结果逐位一致。
//!
//! ## 算术（唯一一处除法，方向已固定）
//!
//! ```text
//! 前半 = pair_ticks * permille / 1000       (整除, 向下取整)
//! 后半 = pair_ticks - 前半
//! 摇摆偏移 = 前半 - pair_ticks / 2          (正数向右 = 推迟)
//! ```
//!
//! 例（网格单位 = 480 tick）：`480 * 667 / 1000 = 320160 / 1000 = 320`（整除，
//! 与三连音的 2/3 相差不到 0.3%）；`480 * 660 / 1000 = 316`（登记表的 66%）。
//!
//! ## 实时音频适用性 [AGENTS.md 红线 7]
//!
//! 本模块的每个函数都是**纯整数运算**：无堆分配、无锁、无 I/O、无日志。
//! 结果类型是 `Copy`。因此可以在逐样本 / 逐事件路径上直接调用。
//! 本模块不使用 `HashMap` / `HashSet` [MODEL-AST-003]。

use crate::error::TheoryError;

/// 平直比例（千分比）。`500` = 50.0%，此时摇摆不改变任何 tick。
pub const SWING_PERMILLE_STRAIGHT: u16 = 500;

/// 摇摆比例的合法上限（千分比）。`1000` = 100%，即附点八分。
pub const SWING_PERMILLE_MAX: u16 = 1000;

/// 一对网格单位内的两个半段长度（tick，整数）。
///
/// 不变量：`first + second == pair_ticks`（见 `swung_pair_span` 的测试）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SwingPair {
    /// 该对**前半**的 tick 数（摇摆时变长）。
    pub first: u64,
    /// 该对**后半**的 tick 数（摇摆时变短）。`first + second` 恒等于整对长度。
    pub second: u64,
}

impl SwingPair {
    /// 该对的整段长度（tick）。
    #[must_use]
    pub const fn total(self) -> u64 {
        self.first + self.second
    }

    /// 后半段的起点相对该对起点的偏移（tick）。摇摆时这个值大于平直的 `pair / 2`。
    #[must_use]
    pub const fn offbeat_offset(self) -> u64 {
        self.first
    }
}

/// 检查摇摆比例的合法区间 `500..=1000`。
///
/// # Errors
///
/// `permille` 不在 `500..=1000` 时返回 [`TheoryError::SwingOutOfRange`]。
/// 越界值**不**被静默钳制：静默钳制会让"MCP 传了 0.5（本意 50%）"
/// 变成"平直"而不是可观测的错误。
pub const fn validate_swing_permille(permille: u16) -> Result<(), TheoryError> {
    if permille < SWING_PERMILLE_STRAIGHT || permille > SWING_PERMILLE_MAX {
        return Err(TheoryError::SwingOutOfRange { value: permille });
    }
    Ok(())
}

/// 求一对网格单位内部的摇摆偏移（tick，带符号）。
///
/// 正值 = 后半的起点**向右**移动（推迟），负值 = 向左。平直时返回 `0`。
///
/// `permille` 合法时前半恒不短于一半（`permille >= 500`），因此真实偏移恒非负；
/// 在 `i128` 上相减，只有"偏移本身装不进 `i64`"（`pair_ticks` 大于 `i64::MAX`）
/// 时才饱和到 `i64::MAX` —— 返回类型装不下更大的值，这里不 panic。
///
/// # Errors
///
/// `permille` 越界时返回 [`TheoryError::SwingOutOfRange`]；
/// `pair_ticks` 为 0 时返回 [`TheoryError::ZeroBars`]（0 长度的一对没有可切分的内容）。
pub fn swung_onset_offset(pair_ticks: u64, permille: u16) -> Result<i64, TheoryError> {
    validate_swing_permille(permille)?;
    if pair_ticks == 0 {
        return Err(TheoryError::ZeroBars);
    }
    let half = pair_ticks / 2;
    let first = swung_first(pair_ticks, permille);
    let offset = i128::from(first) - i128::from(half);
    Ok(i64::try_from(offset).unwrap_or(i64::MAX))
}

/// 把一对网格单位按摇摆比例切成两段。
///
/// # Errors
///
/// `permille` 越界时返回 [`TheoryError::SwingOutOfRange`]；
/// `pair_ticks` 为 0 时返回 [`TheoryError::ZeroBars`]。
pub fn swung_pair_span(pair_ticks: u64, permille: u16) -> Result<SwingPair, TheoryError> {
    validate_swing_permille(permille)?;
    if pair_ticks == 0 {
        return Err(TheoryError::ZeroBars);
    }
    let first = swung_first(pair_ticks, permille);
    Ok(SwingPair {
        first,
        second: pair_ticks - first,
    })
}

/// 把一个 onset 量化到**所在那一对**的摇摆网格上。
///
/// 一对的两个槽位是 `对起点` 与 `对起点 + 前半`。取**较近**的槽位；
/// 正中间（`2 * in_pair == 前半`）取**前一个**槽位（ties go early），
/// 与降号侧口径同类：确定性且不引入随机。
///
/// 结果被钳制在**本对**之内：输入的 onset 不会跨到相邻的一对。
/// 钳制是必需的，不是装饰：`permille == 1000` 时后半长度为 0，
/// 第二个槽位会与**下一对的起点**重合，于是本对末尾的 onset 会被它吸走。
/// 这种情况把第二个槽位退回本对最后一个 tick（`pair_ticks - 1`）。
/// 该函数因此在全部合法比例上都是幂等的
/// （见测试 `quantizing_twice_changes_nothing` 与 `maximum_swing_keeps_an_onset_inside_its_pair`）。
///
/// # Errors
///
/// `permille` 越界时返回 [`TheoryError::SwingOutOfRange`]；
/// `pair_ticks` 为 0 时返回 [`TheoryError::ZeroBars`]。
pub fn quantize_onset(
    onset_ticks: u64,
    pair_ticks: u64,
    permille: u16,
) -> Result<u64, TheoryError> {
    validate_swing_permille(permille)?;
    if pair_ticks == 0 {
        return Err(TheoryError::ZeroBars);
    }
    let in_pair = onset_ticks % pair_ticks;
    let first = swung_first(pair_ticks, permille);
    // 第二个槽位不得等于 `pair_ticks`（那是下一对的起点）。
    let second_slot = first.min(pair_ticks - 1);
    // 正中间归前半：`2 * in_pair <= first` 时取槽位 0。比较在 `u128` 上做：
    // `in_pair` 可以大于 `u64::MAX / 2`（极长的对），`2 * in_pair` 在 `u64` 上会
    // 溢出（debug 下 panic，release 下回绕后把后半误判成前半）。
    let slot = if u128::from(in_pair) * 2 <= u128::from(first) {
        0
    } else {
        second_slot
    };
    // `onset_ticks - in_pair` 是本对起点（不会下溢）；对尾超出 `u64` 值域时
    // （`onset_ticks` 逼近 `u64::MAX`）饱和到 `u64::MAX`，不 panic。
    Ok((onset_ticks - in_pair).saturating_add(slot))
}

/// 前半段长度（tick）。**唯一**的除法就在这一行。
///
/// `pair_ticks` 已经是 `u64`；用 `u128` 乘以免在极大的对数上溢出。
/// 调用方必须先验 `permille` 与 `pair_ticks`（两个公开入口都已验）。
fn swung_first(pair_ticks: u64, permille: u16) -> u64 {
    let scaled = u128::from(pair_ticks) * u128::from(permille) / 1000;
    // `permille <= 1000` ⇒ 前半 <= pair_ticks，`u64::try_from` 永不失败。
    u64::try_from(scaled).unwrap_or(pair_ticks)
}
