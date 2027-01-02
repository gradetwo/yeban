//! AI 提案抽屉的**读面与写面** —— 界面侧提案唯一的出入口 (`[UI-A11Y-004]` / §10 Musical PR)。

#[cfg(feature = "in-process-mcp")]
use crate::mcp_mount::ProjectAuthorityHandle;
#[cfg(feature = "in-process-mcp")]
use yeban_mcp::domain::error::Fault;
use yeban_model::YebanProjectV1;

use crate::cli::Language;

/// 一条提案在抽屉里要画的那四格（**唯一**的界面侧提案形状）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalRowView {
    /// 提案身份的 canonical ULID 原文 —— 写面唯一能接受的凭据（⛔ 界面不许自造）。
    pub id: String,
    /// 提案类别（`section` / `notes` / `macro`）—— 领域记录的原文。
    pub kind: String,
    /// 一句话标题 —— 领域记录的原文（展示时由 `drawer_values_in` 按界面语言
    /// 走词表本地化；此处保留领域原文，界面不拼第二份业务文案）。
    pub title: String,
    /// 本提案携带的 op 条数（> 0；一次提案是一个 op 批次）。
    pub op_count: usize,
}

/// 界面上一次"要处理哪条提案"的**完整**陈述 —— 只有两条臂, 各自只带身份。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProposalDecision {
    /// 采纳：把这条提案的 op 批次合进主线（领域产出**多父**合并提交）。
    Merge {
        /// 要合的那条提案的 `proposalId` —— canonical ULID 原文（⛔ 不是行下标）。
        id: String,
    },
    /// 放弃：只翻转记录, **绝不**删除, 也不产生提交。
    Reject {
        /// 要放弃的那条提案的 `proposalId` —— 与 `Merge` 同一格的凭据。
        id: String,
    },
}

impl ProposalDecision {
    /// 这次决定作用在哪条提案上。
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Merge { id } | Self::Reject { id } => id,
        }
    }
}

/// 抽屉的**来源**：有进程内权威时是那句柄, 没有时**什么都没有**。
#[derive(Clone, Debug, Default)]
pub struct ProposalSource {
    #[cfg(feature = "in-process-mcp")]
    authority: Option<ProjectAuthorityHandle>,
}

/// 领域侧的一行 → 界面侧的一行（**唯一**的转换点）。
#[cfg(feature = "in-process-mcp")]
fn row_view_of(row: yeban_mcp::domain::proposal::ProposalRow) -> ProposalRowView {
    ProposalRowView {
        id: row.id,
        kind: row.kind.to_owned(),
        title: row.title,
        op_count: row.op_count,
    }
}

/// 领域 `Fault` → 界面上那一句**逐字**原因。
#[cfg(feature = "in-process-mcp")]
fn fault_message(fault: &Fault) -> String {
    match fault {
        Fault::Domain { message, .. } => message.clone(),
        Fault::Impl { error } => format!("{error:?}"),
    }
}

impl ProposalSource {
    /// **没有**来源（默认构建、判据装配、没挂控制面的产品运行）。
    #[must_use]
    pub fn none() -> Self {
        Self {
            #[cfg(feature = "in-process-mcp")]
            authority: None,
        }
    }

    /// 接在唯一可变权威上。
    #[cfg(feature = "in-process-mcp")]
    #[must_use]
    pub fn from_authority(authority: &ProjectAuthorityHandle) -> Self {
        Self {
            authority: Some(authority.clone()),
        }
    }

    /// 进程内权威句柄（装配层刷新保存状态用；没有来源即无句柄）。
    #[cfg(feature = "in-process-mcp")]
    #[must_use]
    pub fn authority(&self) -> Option<&ProjectAuthorityHandle> {
        self.authority.as_ref()
    }

    /// 当前**未合并**的提案清单（权威顺序；没有来源 ⇒ 空）。
    #[must_use]
    pub fn rows(&self) -> Vec<ProposalRowView> {
        #[cfg(feature = "in-process-mcp")]
        {
            self.authority
                .as_ref()
                .map(|authority| {
                    authority
                        .open_proposal_rows()
                        .into_iter()
                        .map(row_view_of)
                        .collect()
                })
                .unwrap_or_default()
        }
        #[cfg(not(feature = "in-process-mcp"))]
        {
            Vec::new()
        }
    }

    /// 这个装配**有没有**提案的来源（决定空态该说哪句话, 也决定按钮画不画）。
    #[must_use]
    pub fn has_source(&self) -> bool {
        #[cfg(feature = "in-process-mcp")]
        {
            self.authority.is_some()
        }
        #[cfg(not(feature = "in-process-mcp"))]
        {
            false
        }
    }

    /// **写面**：把一次采纳 / 放弃交给唯一可变权威。
    #[cfg(feature = "in-process-mcp")]
    pub fn resolve(&self, decision: &ProposalDecision) -> Result<(), String> {
        use yeban_mcp::domain::HostAction;

        let authority = some_or_return!(
            self.authority.as_ref(),
            Err(NO_WRITE_SOURCE_REASON.to_owned())
        );
        let action = match decision {
            ProposalDecision::Merge { id } => HostAction::MergeProposal {
                proposal_id: id.clone(),
                commit_message: None,
            },
            ProposalDecision::Reject { id } => HostAction::RejectProposal {
                proposal_id: id.clone(),
                reason: None,
            },
        };
        match authority.apply_host(action) {
            Ok(_) => Ok(()),
            Err(fault) => Err(fault_message(&fault)),
        }
    }

    /// 没有来源的装配**永远**拒绝写入（默认构建的腿）。
    #[cfg(not(feature = "in-process-mcp"))]
    pub fn resolve(&self, _decision: &ProposalDecision) -> Result<(), String> {
        Err(NO_WRITE_SOURCE_REASON.to_owned())
    }

    /// **beat 文件导入**（T-FIX-2019680）：走工具面 `yeban_import_beats` 的规划与提案，
    /// 成功返回一行摘要（提案标题）；坏文件返回 `Err(一句话 + hint)`，工程一位不动。
    ///
    /// ⛔ 这里**不**建提案、也**不**写速度图：提案由工具面建成，用户再用「采纳/放弃」处置。
    #[cfg(feature = "in-process-mcp")]
    pub fn import_beats(&self, path: &std::path::Path) -> Result<String, String> {
        let authority = some_or_return!(
            self.authority.as_ref(),
            Err(NO_WRITE_SOURCE_REASON.to_owned())
        );
        let result = authority.import_beats(path)?;
        // 提案身份来自工具面（`data.proposal.proposalId`）：这里只回一句给人看的话。
        let named = result
            .get("data")
            .and_then(|data| data.get("proposal"))
            .and_then(|proposal| proposal.get("proposalId"))
            .and_then(serde_json::Value::as_str)
            .is_some();
        let file = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Ok(if named {
            crate::trf!("已按 {} 建成待审提案：到提案抽屉「采纳」后才写速度图", file)
        } else {
            crate::trf!("已按 {} 规划 beat 速度图，但工具面没有返回提案身份", file)
        })
    }

    /// 没有权威的装配：beat 导入同样拒绝（与 [`Self::resolve`] 同一句理由）。
    #[cfg(not(feature = "in-process-mcp"))]
    pub fn import_beats(&self, _path: &std::path::Path) -> Result<String, String> {
        Err(NO_WRITE_SOURCE_REASON.to_owned())
    }

    /// **盲听分支的读面**（T-FIX-259）：把 `selected_id` 那条提案的
    pub fn audition_branch(&self, selected_id: &str) -> AuditionBranchSource {
        #[cfg(feature = "in-process-mcp")]
        {
            let authority = some_or_return!(self.authority.as_ref(), AuditionBranchSource::Empty);
            if selected_id.is_empty() {
                return AuditionBranchSource::Empty;
            }
            let row = some_or_return!(
                authority
                    .open_proposal_rows()
                    .into_iter()
                    .find(|row| row.id == selected_id),
                AuditionBranchSource::Empty
            );
            let main = some_or_return!(authority.project(), AuditionBranchSource::Empty);
            match authority.proposal_project_after(selected_id) {
                Ok(Some(proposal)) => AuditionBranchSource::Ready {
                    main: Box::new(main),
                    proposal: Box::new(proposal),
                    title: row.title,
                },
                Ok(None) => AuditionBranchSource::Empty,
                Err(fault) => AuditionBranchSource::Fault(fault_message(&fault)),
            }
        }
        #[cfg(not(feature = "in-process-mcp"))]
        {
            let _ = selected_id;
            AuditionBranchSource::Empty
        }
    }

    /// ⭐ T-FIX-287：**主线工程**（权威此刻的活跃工程），供"默认提案 = 上次保存状态"
    #[must_use]
    pub fn current_project(&self) -> Option<YebanProjectV1> {
        #[cfg(feature = "in-process-mcp")]
        {
            self.authority
                .as_ref()
                .and_then(|authority| authority.project())
        }
        #[cfg(not(feature = "in-process-mcp"))]
        {
            None
        }
    }
}

/// [`ProposalSource::audition_branch`] 的结果（**只读**；两份工程都齐才算 `Ready`）。
pub enum AuditionBranchSource {
    /// 主线（权威活跃工程）＋ 提案分支（干跑合并形态）＋ 提案标题（toast 用原文）。
    Ready {
        /// 主线工程（引擎主线槽发布的那一份）。
        main: Box<YebanProjectV1>,
        /// 提案分支工程（干跑模拟的产物）。
        proposal: Box<YebanProjectV1>,
        /// 提案标题原文（来自权威未合并清单）。
        title: String,
    },
    /// 空态：没有来源 / 没有选中 / 选中已陈旧 / 提案不含工程改动。
    Empty,
    /// 权威的逐字拒绝原文（提案不存在 / op 施加冲突…）。
    Fault(String),
}

/// 空态文案①：**没有来源**（默认构建 / 没挂控制面）。
pub const NO_SOURCE_REASON: &str = "这个装配没有接进程内的提案来源，因此界面看不到 AI 提案。";

/// 空态文案②：**有来源, 但此刻没有未合并的提案**。
pub const NO_OPEN_PROPOSAL_REASON: &str = "控制面此刻没有未合并的 AI 提案。";

/// 写面**用不了**的原因①：这个装配没有能改领域的门。
pub const NO_WRITE_SOURCE_REASON: &str =
    "这个装配没有接进程内的提案来源，界面上没有采纳 / 放弃的写入口。";

/// 写面**用不了**的原因②：有来源, 但还没点选要处理哪一行。
pub const NO_SELECTION_REASON: &str =
    "先点选一行提案，「采纳 / 放弃」才会亮起：领域的合并与拒绝都要一个明确的 proposalId。";

/// 把领域生成的提案标题（MCP 目前用中文模板拼好的原文）按界面语言走词表
/// 重排为九语显示串。只认领域已生成的固定形态；其他标题原样返回。所有模板
/// 各只定义在这一处，供 `drawer_values_in` 唯一调用。
#[must_use]
pub(crate) fn localized_proposal_title_in(lang: Language, title: &str) -> String {
    const EDIT_SUMMARIES: [(&str, &str); 7] = [
        ("音符编辑: ", "音符编辑: {} 步"),
        ("音轨级编辑: ", "音轨级编辑: {} 步"),
        ("音轨实体级编辑: ", "音轨实体级编辑: {} 步"),
        ("设备链编辑: ", "设备链编辑: {} 步"),
        ("路由级编辑: ", "路由级编辑: {} 步"),
        ("段落级编辑: ", "段落级编辑: {} 步"),
        ("场景级编辑: ", "场景级编辑: {} 步"),
    ];
    for (prefix, msgid) in EDIT_SUMMARIES {
        if let Some(rest) = title.strip_prefix(prefix)
            && let Some(count) = rest.strip_suffix(" 步")
            && !count.is_empty()
        {
            return crate::i18n::trf_in(lang, msgid, &[count.to_owned()]);
        }
    }
    if let Some(rest) = title.strip_prefix("章节骨架: ")
        && let Some((name, tail)) = rest.rsplit_once(" (")
        && let Some((style, bars_and_tail)) = tail.rsplit_once(", ")
        && let Some(bars) = bars_and_tail.strip_suffix(" 小节)")
    {
        return if bars == "1" {
            crate::i18n::trf_in(
                lang,
                "章节骨架: {} ({}, 1 小节)",
                &[name.to_owned(), style.to_owned()],
            )
        } else {
            crate::i18n::trf_in(
                lang,
                "章节骨架: {} ({}, {} 小节)",
                &[name.to_owned(), style.to_owned(), bars.to_owned()],
            )
        };
    }
    if let Some(rest) = title.strip_prefix("移轨：音轨 ")
        && let Some((track, rest)) = rest.split_once(" 从位置 ")
        && let Some((old, new)) = rest.split_once(" → ")
    {
        return crate::i18n::trf_in(
            lang,
            "移轨：音轨 {} 从位置 {} → {}",
            &[track.to_owned(), old.to_owned(), new.to_owned()],
        );
    }
    if let Some(rest) = title.strip_prefix("生成鼓型：")
        && let Some((preset, track)) = rest.split_once(" → 音轨 ")
    {
        return crate::i18n::trf_in(
            lang,
            "生成鼓型：{} → 音轨 {}",
            &[preset.to_owned(), track.to_owned()],
        );
    }
    if let Some(track) = title.strip_prefix("冻结音轨 ") {
        return crate::i18n::trf_in(lang, "冻结音轨 {}", &[track.to_owned()]);
    }
    if let Some(track) = title.strip_prefix("解冻音轨 ") {
        return crate::i18n::trf_in(lang, "解冻音轨 {}", &[track.to_owned()]);
    }
    if let Some(rest) = title.strip_prefix("宏调整: 音轨 ")
        && let Some((track, rest)) = rest.split_once(" 宏 #")
        && let Some((index, value)) = rest.split_once(" → ")
    {
        return crate::i18n::trf_in(
            lang,
            "宏调整: 音轨 {} 宏 #{} → {}",
            &[track.to_owned(), index.to_owned(), value.to_owned()],
        );
    }
    if let Some(job) = title.strip_prefix("音高校正 ") {
        return crate::i18n::trf_in(lang, "音高校正 {}", &[job.to_owned()]);
    }
    if let Some(source) = title.strip_prefix("导入 beat 速度图 ") {
        return crate::i18n::trf_in(lang, "导入 beat 速度图 {}", &[source.to_owned()]);
    }
    title.to_owned()
}

/// 抽屉空态/指导语词表查询（常量是唯一 msgid 来源，这里只按语言取词）。
fn localized_reason_in(lang: Language, msgid: &str) -> String {
    crate::i18n::tr_in(lang, msgid)
}

/// 一次注入的**结果**：抽屉数据面九个属性的值, 从清单 + 选中 + 上一次拒绝算出来。
/// 展示层按当前界面语言本地化条目标题与空态/指导语。
#[must_use]
pub fn drawer_values(
    rows: &[ProposalRowView],
    has_source: bool,
    selection: &str,
    refusal: Option<&str>,
) -> DrawerValues {
    drawer_values_in(
        crate::host::current_language(),
        rows,
        has_source,
        selection,
        refusal,
    )
}

/// 指定界面的抽屉读数（判据可直接喂语言，不碰全局态）。
#[must_use]
pub fn drawer_values_in(
    lang: Language,
    rows: &[ProposalRowView],
    has_source: bool,
    selection: &str,
    refusal: Option<&str>,
) -> DrawerValues {
    let selected = if rows.iter().any(|row| row.id == selection) {
        selection.to_owned()
    } else {
        String::new()
    };
    let resolve_available = has_source && !selected.is_empty() && refusal.is_none();
    let resolve_reason = match refusal {
        Some(message) => message.to_owned(),
        None if !has_source => localized_reason_in(lang, NO_WRITE_SOURCE_REASON),
        None if selected.is_empty() => localized_reason_in(lang, NO_SELECTION_REASON),
        None => String::new(),
    };
    DrawerValues {
        count: i32::try_from(rows.len()).unwrap_or(i32::MAX),
        ids: rows.iter().map(|row| row.id.clone()).collect(),
        kinds: rows.iter().map(|row| row.kind.clone()).collect(),
        titles: rows
            .iter()
            .map(|row| localized_proposal_title_in(lang, &row.title))
            .collect(),
        op_counts: rows.iter().map(|row| i32_from(row.op_count)).collect(),
        selected,
        empty_reason: localized_reason_in(
            lang,
            if has_source {
                NO_OPEN_PROPOSAL_REASON
            } else {
                NO_SOURCE_REASON
            },
        ),
        resolve_available,
        resolve_reason,
    }
}

/// `usize → i32` 的**唯一**夹紧点（Slint 的数组模型用 `i32` 长度）。
#[must_use]
fn i32_from(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

/// 抽屉数据面的一次完整读数（宿主**唯一**的写者拿它写九个属性）。
#[derive(Clone, Debug)]
pub struct DrawerValues {
    /// 提案条数（= 下面四个数组的长度）。
    pub count: i32,
    /// 每条的身份（canonical ULID）—— 写面唯一接受的 `proposalId` 的来源。
    pub ids: Vec<String>,
    /// 每条的类别。
    pub kinds: Vec<String>,
    /// 每条的标题。
    pub titles: Vec<String>,
    /// 每条携带的 op 条数（与上面三个数组**等长**）。
    pub op_counts: Vec<i32>,
    /// 夹紧后的选中身份（不在当前清单里 ⇒ 空串, ⛔ 不保留陈旧身份）。
    pub selected: String,
    /// 空态那句话（`has_source` 决定是哪一句）。
    pub empty_reason: String,
    /// 「采纳 / 放弃」此刻**能不能**用（有来源 ∧ 有选中 ∧ 上一次没被拒）。
    pub resolve_available: bool,
    /// 不能用时**逐字**写出的原因（可用时界面上不画它）。
    pub resolve_reason: String,
}
