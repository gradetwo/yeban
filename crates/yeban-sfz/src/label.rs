//! SFZ / ARIA 的 **标签（label）族**：把一个可读名字挂到 keyswitch、MIDI CC 与作用域上。

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::error::SfzError;

/// `label_ccN` 里 `N` 的上界（[`u16`] 的容器界）。
pub const MAX_CC_LABEL_INDEX: u16 = u16::MAX;

/// 一个 `<region>` 归约出的标签集合（`*_label` 头族）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Labels<'a> {
    /// `region_label`：`<region>` 段自己的标签。
    pub region_label: Option<Cow<'a, str>>,
    /// `group_label`：`<group>` 段的标签（规范允许写在任何作用域，见模块文档）。
    pub group_label: Option<Cow<'a, str>>,
    /// `master_label`：`<master>` 段的标签。
    pub master_label: Option<Cow<'a, str>>,
    /// `global_label`：`<global>` 段的标签。
    pub global_label: Option<Cow<'a, str>>,
    /// `sw_label`：本 region 要求的 keyswitch（[`crate::Region::sw_last`]）的名字。
    pub keyswitch_label: Option<Cow<'a, str>>,
    /// `label_ccN`：按 CC 下标升序的标签表（确定性；同一 CC 重复给出时后者覆盖前者）。
    pub cc_labels: BTreeMap<u16, Cow<'a, str>>,
}

impl<'a> Labels<'a> {
    /// 转为 `'static` 所有权形式（供 `Instrument::into_owned` 缓存解析结果）。
    #[must_use]
    pub fn into_owned(self) -> Labels<'static> {
        Labels {
            region_label: self.region_label.map(|v| Cow::Owned(v.into_owned())),
            group_label: self.group_label.map(|v| Cow::Owned(v.into_owned())),
            master_label: self.master_label.map(|v| Cow::Owned(v.into_owned())),
            global_label: self.global_label.map(|v| Cow::Owned(v.into_owned())),
            keyswitch_label: self.keyswitch_label.map(|v| Cow::Owned(v.into_owned())),
            cc_labels: self
                .cc_labels
                .into_iter()
                .map(|(k, v)| (k, Cow::Owned(v.into_owned())))
                .collect(),
        }
    }
    /// 生效的**作用域**标签：`region_label` 优先，其次 `group_label`、`master_label`、
    #[must_use]
    pub fn scope_label(&self) -> Option<&str> {
        [
            self.region_label.as_deref(),
            self.group_label.as_deref(),
            self.master_label.as_deref(),
            self.global_label.as_deref(),
        ]
        .into_iter()
        .flatten()
        .next()
    }

    /// 取某个 CC 下标的标签（[`None`] 表示该 CC 没有标签）。
    #[must_use]
    pub fn cc_label(&self, cc: u16) -> Option<&str> {
        self.cc_labels.get(&cc).map(Cow::as_ref)
    }

    /// CC 标签条数。
    #[must_use]
    pub fn cc_label_count(&self) -> usize {
        self.cc_labels.len()
    }

    /// 是否一个标签都没有（五个单值字段都是 [`None`]、CC 表为空）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.region_label.is_none()
            && self.group_label.is_none()
            && self.master_label.is_none()
            && self.global_label.is_none()
            && self.keyswitch_label.is_none()
            && self.cc_labels.is_empty()
    }
}

/// 识别 `label_ccN`，返回 `N` 的**原始数字串**。
#[must_use]
pub fn parse_cc_label_name(name: &str) -> Option<&str> {
    let digits = name.strip_prefix("label_cc")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(digits)
}

/// 把 opcode 名解析成 `label_ccN` 的 CC 下标。
pub(crate) fn cc_label_index(name: &str, line: usize) -> Result<Option<u16>, SfzError> {
    let Some(digits) = parse_cc_label_name(name) else {
        return Ok(None);
    };
    match digits.parse::<u16>() {
        Ok(index) => Ok(Some(index)),
        Err(_) => Err(SfzError::IntegerOutOfRange {
            line,
            opcode: name.to_string(),
            value: digits.parse::<i64>().unwrap_or(i64::MAX),
            min: 0,
            max: i64::from(MAX_CC_LABEL_INDEX),
        }),
    }
}
