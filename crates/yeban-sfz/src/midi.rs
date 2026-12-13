//! SFZ `<midi>` 头：ARIA 的 MIDI 预处理器声明（**定义段**）。

use std::borrow::Cow;

/// `<midi>` 段里的一个 opcode，**原样**登记（本 crate 不解释它的语义）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiOpcode<'a> {
    name: Cow<'a, str>,
    value: Cow<'a, str>,
    line: usize,
}

impl<'a> MidiOpcode<'a> {
    /// 转为 `'static` 所有权形式。
    #[must_use]
    pub fn into_owned(self) -> MidiOpcode<'static> {
        MidiOpcode {
            name: Cow::Owned(self.name.into_owned()),
            value: Cow::Owned(self.value.into_owned()),
            line: self.line,
        }
    }

    /// 登记一个 opcode（解析器内部使用）。
    pub(crate) fn new(name: Cow<'a, str>, value: Cow<'a, str>, line: usize) -> Self {
        Self { name, value, line }
    }

    /// opcode 名（原样，大小写保留；已做宏替换）。
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// opcode 取值（已去引号、去首尾空白；已做宏替换）。
    #[must_use]
    pub fn value(&self) -> &str {
        &self.value
    }

    /// 该 opcode 所在行的 1-based 行号（**不是**段头行）。
    #[must_use]
    pub fn line(&self) -> usize {
        self.line
    }
}

/// 一条 `<midi>` 段头定义的 MIDI 预处理器声明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiSection<'a> {
    line: usize,
    opcodes: Vec<MidiOpcode<'a>>,
}

impl<'a> MidiSection<'a> {
    /// 转为 `'static` 所有权形式。
    #[must_use]
    pub fn into_owned(self) -> MidiSection<'static> {
        MidiSection {
            line: self.line,
            opcodes: self
                .opcodes
                .into_iter()
                .map(MidiOpcode::into_owned)
                .collect(),
        }
    }

    /// 用段头行号与已收集的 opcode 构造一条声明（解析器内部使用）。
    pub(crate) fn new(line: usize, opcodes: Vec<MidiOpcode<'a>>) -> Self {
        Self { line, opcodes }
    }

    /// `<midi>` 段头所在行的 1-based 行号。
    #[must_use]
    pub fn line(&self) -> usize {
        self.line
    }

    /// 段内 opcode，按文件出现顺序（确定性；重复名字**全部保留**，不做「后者胜」归并：
    #[must_use]
    pub fn opcodes(&self) -> &[MidiOpcode<'a>] {
        &self.opcodes
    }

    /// 段内 opcode 条数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.opcodes.len()
    }

    /// 这一段是否没有任何 opcode（**仍然是**一条已登记的声明，见模块文档）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.opcodes.is_empty()
    }

    /// 按名字取**第一个**匹配的取值（线性扫描，零分配、大小写敏感）。
    #[must_use]
    pub fn opcode(&self, name: &str) -> Option<&str> {
        self.opcodes
            .iter()
            .find(|opcode| opcode.name() == name)
            .map(MidiOpcode::value)
    }
}
