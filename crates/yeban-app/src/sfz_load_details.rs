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

#[cfg(test)]
mod tests {
    use super::*;

    const SUCCESS: &str = "module:action=load-sfz:outcome=ok:path=/tmp/strings.sfz:bytes=99:regions=42:sample_source=in-memory-sine(440Hz):probe=60:100:1024:0.500000:wired_to_export=yes:samples_checked=yes:samples_missing=2:samples_missing_first=\"a.wav;b.wav\":includeIssues=1:includeIssueList=\"12:missing.inc\":includeIssuesTruncated=no:includeIssuesKept=1 includeIssuesDropped=0:warnings=0";

    fn row<'a>(details: &'a Details, label: &str) -> &'a DetailRow {
        details
            .rows
            .iter()
            .find(|row| row.label == label)
            .unwrap_or_else(|| panic!("missing row: {label}"))
    }

    #[test]
    fn success_receipt_expands_all_five_rows() {
        let details = from_receipt(SUCCESS).expect("load-sfz success");
        assert_eq!(details.outcome, "ok");
        assert_eq!(details.rows.len(), 5);
        assert_eq!(row(&details, "regions 数量").value, "42 个");
        assert_eq!(row(&details, "样本来源").value, "in-memory-sine(440Hz)");
        assert_eq!(row(&details, "缺失样本").value, "2 个：a.wav;b.wav");
        assert_eq!(row(&details, "#include").value, "1 个：12:missing.inc");
        assert_eq!(
            row(&details, "probe").value,
            "音 60 · 力度 100 · 帧数 1024 · 能量 0.500000"
        );
    }

    #[test]
    fn clean_success_shows_zero_missing_and_zero_include() {
        let receipt = "module:action=load-sfz:outcome=ok:regions=3:sample_source=file.wav:probe=60:1:512:0.25:wired_to_export=yes:samples_checked=yes:samples_missing=0:includeIssues=0:includeIssueList=\"-\"";
        let details = from_receipt(receipt).expect("load-sfz success");
        assert_eq!(row(&details, "缺失样本").value, "0 个");
        assert!(!row(&details, "缺失样本").warn);
        assert_eq!(row(&details, "#include").value, "0 个");
        assert!(!row(&details, "#include").warn);
    }

    #[test]
    fn failed_receipt_keeps_missing_list_and_marks_rest_unavailable() {
        let receipt = "module:action=load-sfz:outcome=error:error=sfz-missing-samples:message=\"缺样本\":missing_samples=3:missing_sample_files=\"a.wav;b.wav;c.wav\"";
        let details = from_receipt(receipt).expect("load-sfz error");
        assert_eq!(details.outcome, "error");
        assert_eq!(row(&details, "regions 数量").value, "不可用（装载未成功）");
        assert_eq!(row(&details, "样本来源").value, "不可用（装载未成功）");
        assert_eq!(row(&details, "缺失样本").value, "3 个：a.wav;b.wav;c.wav");
        assert!(row(&details, "缺失样本").warn);
        assert_eq!(row(&details, "#include").value, "不可用（装载未成功）");
        assert_eq!(row(&details, "probe").value, "不可用（装载未成功）");
    }

    // T-FIX-2005478：失败态首行必须写清解析错误原文（P2），缺样本行必须带
    // 每条原因与 os error（P3）。红对照：删掉「失败原因」行 / 缺样本原因分支，
    // 下面两条判据即红。
    #[test]
    fn failed_receipt_shows_failure_reason_first() {
        let receipt = "module:action=load-sfz:outcome=error:error=sfz-load:message=\"SFZ 非法: line 3: `lovel` value 99999 out of range 0..=127\"";
        let details = from_receipt(receipt).expect("load-sfz error");
        assert_eq!(details.outcome, "error");
        assert_eq!(details.rows.len(), 6);
        assert_eq!(details.rows[0].label, "失败原因");
        assert!(
            details.rows[0].value.contains("lovel"),
            "失败原因行必须带解析错误原文: {}",
            details.rows[0].value
        );
        assert!(details.rows[0].warn);
        assert_eq!(row(&details, "regions 数量").value, "不可用（装载未成功）");
    }

    #[test]
    fn failed_receipt_without_message_says_unprovided() {
        let receipt = "module:action=load-sfz:outcome=error:error=sfz-load";
        let details = from_receipt(receipt).expect("load-sfz error");
        assert_eq!(
            row(&details, "失败原因").value,
            "未提供（回执无 message 字段）"
        );
        assert!(row(&details, "失败原因").warn);
    }

    #[test]
    fn missing_sample_reasons_surface_os_error() {
        let receipt = "module:action=load-sfz:outcome=error:error=sfz-missing-samples:message=\"SFZ 样本不全\":missing_samples=2:missing_sample_files=\"missing.wav;also_gone.wav\":missing_sample_reasons=\"/tmp/x/missing.wav：文件不存在 [not_found] `/tmp/x/missing.wav`: hound 失败: No such file or directory (os error 2); /tmp/x/also_gone.wav：文件不存在 [not_found] `/tmp/x/also_gone.wav`: hound 失败: No such file or directory (os error 2)\"";
        let details = from_receipt(receipt).expect("load-sfz error");
        let missing = row(&details, "缺失样本");
        assert!(
            missing.value.contains("os error 2"),
            "缺失样本行必须含 os error 文本: {}",
            missing.value
        );
        assert!(
            missing.value.contains("文件不存在"),
            "缺失样本行必须含失败分类: {}",
            missing.value
        );
        assert!(missing.warn);
    }

    #[test]
    fn truncated_lists_are_named_not_silently_short() {
        let receipt = "module:action=load-sfz:outcome=ok:regions=10:sample_source=x:probe=-:samples_checked=yes:samples_missing=10:samples_missing_first=\"a.wav;b.wav\":includeIssues=9:includeIssueList=\"1:a.inc\":includeIssuesTruncated=yes";
        let details = from_receipt(receipt).expect("load-sfz");
        assert!(row(&details, "缺失样本").value.contains("回执只列前 2 个"));
        assert!(row(&details, "#include").value.contains("清单已截断"));
    }

    #[test]
    fn pending_receipt_says_loading_in_every_row() {
        let receipt = "module:action=load-sfz:outcome=pending:path=/tmp/a.sfz";
        let details = from_receipt(receipt).expect("load-sfz pending");
        assert!(!details.rows.is_empty(), "pending 回执必须有行");
        assert!(details.rows.iter().all(|row| row.value == "装载中…"));
    }

    #[test]
    fn unparsed_probe_is_loud_not_guessed() {
        let receipt = "module:action=load-sfz:outcome=ok:probe=broken:wired_to_export=yes";
        let details = from_receipt(receipt).expect("load-sfz");
        assert_eq!(row(&details, "probe").value, "无法解析（probe=broken）");
    }

    #[test]
    fn non_sfz_receipt_has_no_details_panel() {
        assert!(from_receipt("module:action=export-wav:outcome=ok:path=/tmp/a.wav").is_none());
    }

    #[test]
    fn missing_fields_are_explicit_not_blank() {
        let receipt = "module:action=load-sfz:outcome=ok";
        let details = from_receipt(receipt).expect("load-sfz");
        for key in ["regions 数量", "样本来源", "缺失样本", "#include", "probe"] {
            let value = &row(&details, key).value;
            assert!(!value.trim().is_empty(), "{key} must not be blank");
            assert!(
                value.contains("未提供") || value.contains("无法解析"),
                "{key} must say why it is absent, got {value}"
            );
        }
    }

    #[test]
    fn unquoted_sample_source_with_parentheses_is_not_truncated() {
        let receipt = "module:action=load-sfz:outcome=ok:regions=1:sample_source=in-memory-sine(440Hz):probe=60:100:10:0.5:wired_to_export=yes";
        let details = from_receipt(receipt).expect("load-sfz");
        assert_eq!(row(&details, "样本来源").value, "in-memory-sine(440Hz)");
    }
}
