//! SFZ 装载详情面板的数据面（T-FIX-2005131）。
//!
//! 输入只有**已有的结构化 `module-status` 回执**（`module:action=load-sfz:...`），
//! 输出是面板要显示的行。⛔ 不重读 SFZ、⛔ 不重新探测、⛔ 不另造一份装载报告：
//! 每一行都直接来自回执里装载器/宿主已经写下的字段。
//!
//! 诚实规则：
//! * 回执里没有的字段 ⇒ 明写「未提供（回执无 … 字段）」，⛔ 不留空；
//! * 装载中 / 装载失败 AREA 里的字段本来就不会出现 ⇒ 明写「装载中…」/「不可用」；
//! * 样本从未核对（`samples_checked=no`）⇒ 明写「未核对」，不报 0；
//! * 未知/无法解析的 probe 形态 ⇒ 明写「无法解析」，不猜帧数与能量。

/// 面板里的一行：`label` 固定，`value` 来自回执，`warn` 决定警示色。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetailRow {
    /// 检查项名（regions 数量 / 样本来源 / 缺失样本 / #include / probe；
    /// 失败时首行另加「失败原因」）。
    pub label: &'static str,
    /// 回执里的值，或明确的「未提供 / 不可用 / 未核对 / 无法解析」。
    pub value: String,
    /// 是否需要警示色（缺样本、include 缺口、字段缺失等）。
    pub warn: bool,
}

/// 一次 `load-sfz` 回执展开后的详情。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Details {
    /// 面板标题里的动作状态（ok / pending / error 等）。空 ⇒ 未提供。
    pub outcome: String,
    /// 五行详情，顺序固定；失败时首行另加「失败原因」（回执 `message` 字段原文）。
    pub rows: Vec<DetailRow>,
}

/// 回执是否是 `load-sfz`；是则返回展开详情，不是则 `None`。
///
/// 只认 `module:action=load-sfz:` 前缀的动作；其它模块动作（导出、导入、
/// 录音…）一律 `None`，面板不显示，⛔ 不把别的回执当 SFZ 报告。
#[must_use]
pub fn from_receipt(receipt: &str) -> Option<Details> {
    let action = field(receipt, "action")?;
    if action != "load-sfz" {
        return None;
    }
    let outcome = field(receipt, "outcome").unwrap_or_default();
    let pending = outcome == "pending";
    let failed = outcome == "error";
    let unavailable = |field_name: &str| -> String {
        if pending {
            "装载中…".to_owned()
        } else if failed {
            "不可用（装载未成功）".to_owned()
        } else {
            format!("未提供（回执无 {field_name} 字段）")
        }
    };
    let warn_unavailable = pending || failed;

    let regions = field(receipt, "regions").map_or_else(
        || (unavailable("regions"), warn_unavailable),
        |value| {
            if value.parse::<usize>().is_ok() {
                (format!("{value} 个"), false)
            } else {
                (format!("无法解析（regions={value}）"), true)
            }
        },
    );

    let sample_source = field(receipt, "sample_source").map_or_else(
        || (unavailable("sample_source"), warn_unavailable),
        |value| (value, false),
    );

    let missing = missing_samples(receipt, pending, failed, &unavailable);
    let include = include_issues(receipt, pending, failed, &unavailable);
    let probe = probe_reading(receipt, pending, failed, &unavailable);

    let mut rows = vec![
        DetailRow {
            label: "regions 数量",
            value: regions.0,
            warn: regions.1,
        },
        DetailRow {
            label: "样本来源",
            value: sample_source.0,
            warn: sample_source.1,
        },
        DetailRow {
            label: "缺失样本",
            value: missing.0,
            warn: missing.1,
        },
        DetailRow {
            label: "#include",
            value: include.0,
            warn: include.1,
        },
        DetailRow {
            label: "probe",
            value: probe.0,
            warn: probe.1,
        },
    ];
    // T-FIX-2005478：失败时首行写清**原因**（回执 `message` 字段原文）。
    // 此前失败态五行全是「不可用（装载未成功）」，解析错误原文从不进面板 ——
    // 验证单 T-WIN-VAL-20261204-130 的 P2 正是「空窗 60 秒无解析报错」。
    if failed {
        let reason = field(receipt, "message")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "未提供（回执无 message 字段）".to_owned());
        rows.insert(
            0,
            DetailRow {
                label: "失败原因",
                value: reason,
                warn: true,
            },
        );
    }
    rows.shrink_to_fit();
    Some(Details { outcome, rows })
}

fn missing_samples(
    receipt: &str,
    pending: bool,
    failed: bool,
    unavailable: &impl Fn(&str) -> String,
) -> (String, bool) {
    if pending {
        return ("装载中…".to_owned(), true);
    }
    if field(receipt, "samples_checked").as_deref() == Some("no") {
        return ("未核对（samples_checked=no）".to_owned(), true);
    }
    // 成功回执用 samples_missing + samples_missing_first；
    // 失败回执只有 missing_samples + missing_sample_files。
    // T-FIX-2005478：失败回执另带 missing_sample_reasons（每条缺样本的诊断行，
    // 含失败分类与读取器原文，如 `No such file or directory (os error 2)`）——
    // 有它时行里展示原因，不只列文件名（验证单 P3：原因文本须含 os error）。
    let count = field(receipt, "samples_missing")
        .or_else(|| field(receipt, "missing_samples"))
        .and_then(|value| value.parse::<usize>().ok());
    let count = some_or_return!(count, (unavailable("samples_missing"), failed));
    if count == 0 {
        return ("0 个".to_owned(), false);
    }
    let reasons = field(receipt, "missing_sample_reasons")
        .filter(|value| value != "-")
        .map(|value| value.trim_matches('"').to_owned());
    let names = field(receipt, "samples_missing_first")
        .or_else(|| field(receipt, "missing_sample_files"))
        .filter(|value| value != "-")
        .map(|value| value.trim_matches('"').to_owned());
    let listed = reasons
        .as_ref()
        .map(|reasons| {
            reasons
                .split(';')
                .filter(|part| !part.trim().is_empty())
                .count()
        })
        .or_else(|| {
            names
                .as_ref()
                .map(|names| names.split(';').filter(|name| !name.is_empty()).count())
        });
    let value = match (reasons, names) {
        (Some(reasons), _) => {
            let suffix = match listed {
                Some(listed) if listed < count => {
                    format!("…（回执只列前 {listed} 条原因）")
                }
                _ => String::new(),
            };
            format!("{count} 个：{reasons}{suffix}")
        }
        (None, Some(names)) => {
            let listed = listed.unwrap_or(0);
            let suffix = if listed < count {
                format!("…（回执只列前 {listed} 个）")
            } else {
                String::new()
            };
            format!("{count} 个：{names}{suffix}")
        }
        (None, None) => format!("{count} 个（回执未列文件名）"),
    };
    (value, true)
}

fn include_issues(
    receipt: &str,
    pending: bool,
    failed: bool,
    unavailable: &impl Fn(&str) -> String,
) -> (String, bool) {
    if pending {
        return ("装载中…".to_owned(), true);
    }
    let count = some_or_return!(
        field(receipt, "includeIssues").and_then(|value| value.parse::<usize>().ok()),
        (unavailable("includeIssues"), failed)
    );
    if count == 0 {
        return ("0 个".to_owned(), false);
    }
    let names = field(receipt, "includeIssueList")
        .filter(|value| value != "-")
        .map(|value| value.trim_matches('"').to_owned());
    let truncated = field(receipt, "includeIssuesTruncated").as_deref() == Some("yes");
    let value = names.map_or_else(
        || format!("{count} 个（清单未提供）"),
        |names| {
            let suffix = if truncated {
                "…（清单已截断）"
            } else {
                ""
            };
            format!("{count} 个：{names}{suffix}")
        },
    );
    (value, true)
}

fn probe_reading(
    receipt: &str,
    pending: bool,
    failed: bool,
    unavailable: &impl Fn(&str) -> String,
) -> (String, bool) {
    if pending {
        return ("装载中…".to_owned(), true);
    }
    let raw = some_or_return!(
        raw_field(
            receipt,
            "probe",
            &[
                "wired_to_export",
                "samples_checked",
                "samples_missing",
                "samples_missing_first",
                "samples_fallback",
                "includeIssues",
                "includeIssueList",
                "warnings",
            ],
        ),
        (unavailable("probe"), failed)
    );
    if raw == "-" {
        return ("未提供（本次装载没有探测读数）".to_owned(), true);
    }
    let mut parts = raw.split(':');
    let (Some(note), Some(velocity), Some(frames), Some(energy), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return (format!("无法解析（probe={raw}）"), true);
    };
    (
        format!("音 {note} · 力度 {velocity} · 帧数 {frames} · 能量 {energy}"),
        false,
    )
}

/// 读取一个普通字段（引号值取到闭合引号；非引号值取到下一个 `:`）。
///
/// 字段必须位于 `module:` 之后、前一个字段的 `:` 边界上，⛔ 不用裸 `find`
/// 以免 `samples_missing` 命中 `missing_samples` 之类的尾部子串。
fn field(receipt: &str, key: &str) -> Option<String> {
    let rest = receipt.strip_prefix("module:")?;
    let needle = format!("{key}=");
    let offset = if rest.starts_with(&needle) {
        0
    } else {
        rest.find(&format!(":{needle}"))? + 1
    };
    let tail = &rest[offset + needle.len()..];
    let raw = if let Some(quoted) = tail.strip_prefix('"') {
        let end = quoted.find('"').unwrap_or(quoted.len());
        &quoted[..end]
    } else {
        let end = tail.find(':').unwrap_or(tail.len());
        &tail[..end]
    };
    Some(raw.trim().to_owned())
}

/// 读取一个自身可能含 `:` 的字段（当前只有 `probe=note:velocity:frames:energy`）。
/// 结束边界是下一个已知字段的 `:` 起点。
fn raw_field(receipt: &str, key: &str, following: &[&str]) -> Option<String> {
    let rest = receipt.strip_prefix("module:")?;
    let needle = format!("{key}=");
    let offset = if rest.starts_with(&needle) {
        0
    } else {
        rest.find(&format!(":{needle}"))? + 1
    };
    let tail = &rest[offset + needle.len()..];
    let mut end = tail.len();
    for key in following {
        if let Some(position) = tail.find(&format!(":{key}=")) {
            end = end.min(position);
        }
    }
    Some(tail[..end].trim().to_owned())
}
