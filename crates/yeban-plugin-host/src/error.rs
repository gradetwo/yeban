//! 宿主错误（手写 `Display`，本 crate 零第三方依赖，故不用 `thiserror`）。

use std::fmt;

use crate::types::PluginKind;

/// 一个类实例化失败的**结构化记录**（类名／CID／category／tresult／原因）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstantiationFailure {
    /// 类名（`PClassInfo.name`）。
    pub class_name: String,
    /// 类 CID 的 32 位十六进制文本。
    pub class_id: String,
    /// 类 category（通常 `Audio Module Class`）。
    pub category: String,
    /// 工厂 `createInstance`／初始化链返回的 `tresult`（非 COM 失败时为 `None`）。
    pub tresult: Option<i32>,
    /// 宿主侧的完整原因文本（与 `Display` 一致）。
    pub reason: String,
}

/// 一个可实例化类在探针后观察到的 kind（用于区分“kind 不匹配”与“实例化失败”）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClassKindObservation {
    /// 类名。
    pub class_name: String,
    /// 类 CID 的 32 位十六进制文本。
    pub class_id: String,
    /// 实例化后由总线探针得到的 kind。
    pub kind: PluginKind,
}

/// 插件宿主操作可能失败的方式。
#[derive(Debug)]
pub enum HostError {
    /// 动态库打不开（`dlopen`／`LoadLibrary` 失败，含系统错误文本）。
    LibraryLoad(String),
    /// 动态库里没有要找的导出符号。
    SymbolMissing(&'static str),
    /// 动态库没有 `GetPluginFactory` 导出（不是 VST3 模块）。
    FactoryMissing,
    /// 工厂里没有请求的类（`plugin_id` 指名失败，或没有任何类）。
    ClassNotFound(String),
    /// 类存在但不是乐器（无事件输入总线，或有音频输入总线）。
    NotAnInstrument(String),
    /// 类存在但不是效果器（无音频输入总线）。
    NotAnEffect(String),
    /// 逐个类实例化探针后，**没有任何目标 kind 类**，且至少一个类实例化失败。
    ///
    /// `failures` 与 `kind_mismatches` 是结构化根因：前者是 `createInstance`／
    /// `initialize`／总线探针的失败（含 `tresult`），后者是成功打开但 kind 不符的类。
    /// ⛔ 不得退化成“模块没有乐器类”的单句。
    InstantiationFailed {
        /// 模块路径。
        path: String,
        /// 请求的 kind。
        wanted: PluginKind,
        /// 工厂登记的类总数。
        total_classes: usize,
        /// 实例化失败记录（每个失败类一条）。
        failures: Vec<InstantiationFailure>,
        /// 成功实例化但 kind 不匹配的记录。
        kind_mismatches: Vec<ClassKindObservation>,
        /// 控制器／兼容类跳过数（VST3 正常现象，不是失败）。
        skipped_non_component: usize,
    },
    /// 插件没有实现一期必需的接口（`IComponent`／`IAudioProcessor`）。
    InterfaceMissing(&'static str),
    /// 插件不支持 32 位或 64 位浮点处理（`canProcessSampleSize` 均返回非真）。
    SampleSizeUnsupported,
    /// 插件输出总线不是立体声（一期只接立体声输出）。
    OutputNotStereo,
    /// 插件输入总线不是立体声（效果器线一期只接立体声输入）。
    InputNotStereo,
    /// 某次 COM 调用返回负值（`tresult` 错误码）。
    ///
    /// ⚠ `tresult` 的约定与 C 布尔惯例相反：`kResultTrue == kResultOk == 0`、
    /// `kResultFalse == 1`；因此“非负”才是通用成功；只有 `queryInterface`
    /// 要求严格等于 `kResultOk`（见 `vst3.rs`）。
    CallFailed {
        /// 调用的方法名（诊断用，不含插件私有信息）。
        method: &'static str,
        /// 插件返回的 `tresult`。
        code: i32,
    },
    /// 实例未激活就被要求渲染（`process` 之前必须先 `activate`）。
    NotActivated,
    /// 激活态直设参数被拒（参数变化须走每块参数变化通道；停用后可直设）。
    SetParameterWhileActive,
    /// 插件路径非法（空串、或既非文件又非 `.vst3` 包）。
    InvalidPluginPath(String),
    /// 状态容器损坏（magic／版本／长度对不上）。
    StateCorrupt(String),
    /// 循环次数超过上限（T-FIX-351：`loopIterations` 在任何分配前先判）。
    LoopIterationsTooLarge {
        /// 用户请求的循环次数。
        requested: usize,
        /// 允许的上限（[`crate::ara::MAX_LOOP_ITERATIONS`]）。
        max: usize,
    },
    /// 进程外隔离不可用（探针二进制缺失 / 平台不支持共享内存）。
    /// ⛔ 调用方必须把本错误响亮上抛，不许静默回退进程内路径（phase 2 纪律）。
    IsolationUnavailable(String),
    /// 隔离子进程崩溃 / 超时被看门狗 kill：渲染期插件失效，拒绝回退进程内。
    IsolationChildFailed(String),
    /// 其他宿主侧失败（含系统 I/O 文本）。
    Other(String),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LibraryLoad(detail) => write!(f, "插件动态库打不开: {detail}"),
            Self::SymbolMissing(symbol) => write!(f, "插件动态库没有导出符号 `{symbol}`"),
            Self::FactoryMissing => write!(f, "动态库没有 `GetPluginFactory` 导出，不是 VST3 模块"),
            Self::ClassNotFound(detail) => write!(f, "插件类找不到: {detail}"),
            Self::NotAnInstrument(detail) => write!(f, "插件类不是乐器: {detail}"),
            Self::NotAnEffect(detail) => write!(f, "插件类不是效果器: {detail}"),
            Self::InstantiationFailed {
                path,
                wanted,
                total_classes,
                failures,
                kind_mismatches,
                skipped_non_component,
            } => {
                write!(
                    f,
                    "插件实例化失败: 模块 `{path}` 请求 {wanted:?}，共 {total_classes} 个类，\
                     {} 个类实例化失败",
                    failures.len()
                )?;
                for failure in failures.iter().take(5) {
                    write!(
                        f,
                        "；类 `{}`（{}）：{}",
                        failure.class_name, failure.class_id, failure.reason
                    )?;
                    if let Some(code) = failure.tresult {
                        write!(f, "（tresult = {code}）")?;
                    }
                }
                if failures.len() > 5 {
                    write!(f, "；另有 {} 个失败类未展开", failures.len() - 5)?;
                }
                if !kind_mismatches.is_empty() {
                    write!(
                        f,
                        "；另有 {} 个类成功实例化但 kind 不匹配",
                        kind_mismatches.len()
                    )?;
                }
                if *skipped_non_component != 0 {
                    write!(f, "；跳过 {skipped_non_component} 个控制器／兼容类")?;
                }
                Ok(())
            }
            Self::InterfaceMissing(interface) => {
                write!(f, "插件没有实现一期必需的接口 `{interface}`")
            }
            Self::SampleSizeUnsupported => write!(f, "插件不支持 32 位或 64 位浮点处理"),
            Self::OutputNotStereo => write!(f, "插件输出总线不是立体声（一期只接立体声输出）"),
            Self::InputNotStereo => {
                write!(f, "插件输入总线不是立体声（效果器线一期只接立体声输入）")
            }
            Self::CallFailed { method, code } => {
                write!(f, "插件调用 `{method}` 失败（tresult = {code}）")
            }
            Self::NotActivated => write!(f, "插件实例未激活就被要求渲染（须先 activate）"),
            Self::SetParameterWhileActive => write!(
                f,
                "激活态直设参数被拒：参数变化须走每块参数变化通道（停用后可直设）"
            ),
            Self::InvalidPluginPath(detail) => write!(f, "插件路径非法: {detail}"),
            Self::LoopIterationsTooLarge { requested, max } => {
                write!(f, "循环次数 {requested} 超过上限 {max}")
            }
            Self::StateCorrupt(detail) => write!(f, "插件状态容器损坏: {detail}"),
            Self::IsolationUnavailable(detail) => write!(
                f,
                "插件进程外隔离不可用: {detail}（⛔ 不允许静默回退进程内）"
            ),
            Self::IsolationChildFailed(detail) => write!(
                f,
                "插件隔离进程崩溃 / 超时被终止: {detail}（插件失效，未回退进程内）"
            ),
            Self::Other(detail) => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for HostError {}
