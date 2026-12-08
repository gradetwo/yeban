//! CPU 浮点环境开关：FTZ (Flush-To-Zero) 与 DAZ (Denormals-Are-Zero)。

/// [`enable_ftz_daz`] 的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FtzDazOutcome {
    /// 已写入本线程的浮点控制寄存器。
    Applied,
    /// 当前平台没有等价的 FTZ/DAZ 控制位——已执行安全空实现。
    Unsupported,
}

/// `true` 表示当前编译目标在**架构层面**保证有 FTZ/DAZ 控制位。
#[must_use]
pub const fn supports_ftz_daz() -> bool {
    cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
}

/// 在本线程上开启 FTZ + DAZ [ARCH-RT-003]。
pub fn enable_ftz_daz() -> FtzDazOutcome {
    imp::enable()
}

/// 关闭 FTZ + DAZ（清位），返回调用前是否处于开启状态。
pub fn disable_ftz_daz() -> bool {
    imp::disable()
}

/// 读取当前线程的 FTZ/DAZ 状态。
#[must_use]
pub fn ftz_daz_enabled() -> Option<bool> {
    imp::enabled()
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
use self::imp_x86 as imp;

#[cfg(target_arch = "aarch64")]
use self::imp_aarch64 as imp;

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
use self::imp_none as imp;

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
mod imp_x86 {
    use super::FtzDazOutcome;

    /// MXCSR 的 FTZ 位（bit 15）。
    pub(super) const FTZ: u32 = 1 << 15;
    /// MXCSR 的 DAZ 位（bit 6）。
    pub(super) const DAZ: u32 = 1 << 6;

    /// 32 位 x86 上 SSE 可选：无 SSE 就没有 MXCSR，执行 `stmxcsr` 会触发非法指令异常。
    #[cfg(target_arch = "x86")]
    fn mxcsr_available() -> bool {
        std::arch::is_x86_feature_detected!("sse")
    }

    #[cfg(target_arch = "x86_64")]
    const fn mxcsr_available() -> bool {
        true
    }

    /// 读 MXCSR（`stmxcsr`）。
    fn read_mxcsr() -> u32 {
        let mut csr: u32 = 0;
        // SAFETY: `stmxcsr [mem]` 把 32 位 MXCSR 写入给定地址。
        // - 目标是我们自己的栈上局部变量 `csr`（`&raw mut` 取地址 ⇒ 编译器会把它落实在内存里，
        //   不会只留在寄存器里）；写入宽度 32 位与 `u32` 完全一致，不越界。
        // - 不声明 `nomem`：该指令**写内存**，必须让编译器知道内存被改过（否则 `csr` 的读取
        //   可能被优化成常量）。
        // - `nostack` 是准确的：汇编本身不压栈/弹栈；`preserves_flags` 也准确 ——
        //   `stmxcsr` 不修改 EFLAGS。
        // - 对 MXCSR 的读写只影响**当前线程**的浮点环境，不产生跨线程别名。
        unsafe {
            core::arch::asm!(
                "stmxcsr [{ptr}]",
                ptr = in(reg) &raw mut csr,
                options(nostack, preserves_flags)
            );
        }
        csr
    }

    /// 写 MXCSR（`ldmxcsr`）。
    fn write_mxcsr(value: u32) {
        // SAFETY: `ldmxcsr [mem]` 从给定地址读 32 位写入 MXCSR。
        // - 源是函数参数 `value` 的地址（`&raw const` ⇒ 编译器会把它落实在内存里）；
        //   读取宽度 32 位与 `u32` 一致。
        // - **故意不声明 `nomem` 也不声明 `readonly`**：这条汇编没有输出操作数，
        //   若把它标记成"无内存副作用"，LLVM 就有权把它当死代码删掉 ——
        //   那会让 FTZ/DAZ 的设置**静默失效**。保留未建模的内存副作用即禁止消除。
        // - `nostack` / `preserves_flags` 是准确的（`ldmxcsr` 不压栈、不改 EFLAGS）。
        // - 只影响当前线程的浮点环境；不动内存所有权、不产生别名。
        unsafe {
            core::arch::asm!(
                "ldmxcsr [{ptr}]",
                ptr = in(reg) &raw const value,
                options(nostack, preserves_flags)
            );
        }
    }

    pub(super) fn enable() -> FtzDazOutcome {
        if !mxcsr_available() {
            return FtzDazOutcome::Unsupported;
        }
        write_mxcsr(read_mxcsr() | FTZ | DAZ);
        FtzDazOutcome::Applied
    }

    pub(super) fn disable() -> bool {
        if !mxcsr_available() {
            return false;
        }
        let csr = read_mxcsr();
        let was_enabled = csr & (FTZ | DAZ) != 0;
        write_mxcsr(csr & !(FTZ | DAZ));
        was_enabled
    }

    pub(super) fn enabled() -> Option<bool> {
        if !mxcsr_available() {
            return None;
        }
        let csr = read_mxcsr();
        Some(csr & (FTZ | DAZ) == (FTZ | DAZ))
    }
}

#[cfg(target_arch = "aarch64")]
mod imp_aarch64 {
    use super::FtzDazOutcome;

    /// FPCR 的 FZ 位（bit 24）。
    const FZ: u64 = 1 << 24;

    /// 读 FPCR。
    fn read_fpcr() -> u64 {
        let fpcr: u64;
        // SAFETY: `mrs <reg>, fpcr` 读取 AArch64 浮点控制寄存器。
        // - `options(nomem, nostack, preserves_flags)` 的声明都是准确的：
        //   不访问内存、不修改栈、不修改 NZCV 条件标志。
        // - 输出是 `u64` 通用寄存器，与 fpcr 的 64 位宽度匹配。
        // - AArch64 上浮点/AdvSIMD 是 ABI 强制要求（AAPCS64 hard-float），
        //   因此该指令不会产生未定义指令异常。
        unsafe {
            core::arch::asm!(
                "mrs {fpcr}, fpcr",
                fpcr = out(reg) fpcr,
                options(nomem, nostack, preserves_flags)
            );
        }
        fpcr
    }

    /// 写 FPCR。
    fn write_fpcr(value: u64) {
        // SAFETY: `msr fpcr, <reg>` 写入 AArch64 浮点控制寄存器。
        // - 参数是通用寄存器里的位模式，不涉及内存；`nomem/nostack/preserves_flags`
        //   的声明准确。
        // - 只按位改写调用方给出的值（本模块只在 FZ 位上做与/或），保留舍入模式
        //   与异常陷阱使能等其它控制位。
        unsafe {
            core::arch::asm!(
                "msr fpcr, {fpcr}",
                fpcr = in(reg) value,
                options(nomem, nostack, preserves_flags)
            );
        }
    }

    pub(super) fn enable() -> FtzDazOutcome {
        write_fpcr(read_fpcr() | FZ);
        FtzDazOutcome::Applied
    }

    pub(super) fn disable() -> bool {
        let fpcr = read_fpcr();
        let was_enabled = fpcr & FZ != 0;
        write_fpcr(fpcr & !FZ);
        was_enabled
    }

    pub(super) fn enabled() -> Option<bool> {
        Some(read_fpcr() & FZ != 0)
    }
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")))]
mod imp_none {
    use super::FtzDazOutcome;

    /// 其它架构：没有等价的 FTZ/DAZ 控制位，安全空实现。
    pub(super) fn enable() -> FtzDazOutcome {
        FtzDazOutcome::Unsupported
    }

    /// 其它架构：什么都没做，因此"此前是否开启"恒为 `false`。
    pub(super) fn disable() -> bool {
        false
    }

    /// 其它架构：无法读取，返回 `None`。
    pub(super) fn enabled() -> Option<bool> {
        None
    }
}
