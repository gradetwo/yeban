//! 模态框恢复（设计稿 §4.2）：`busy.modalOpen == true` 是失败态。

use serde_json::{Value, json};

use crate::client::OtcpClient;
use crate::error::OtcpError;

/// 对话框（`ui.getState` 的 `dialogs[]` 条目）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dialog {
    /// 对话框种类（如 `message`）。
    pub kind: String,
    /// 关闭时是否提交（`true` ⇒ 驱动停住，报 `otcpDialogCommits`）。
    pub close_commits: bool,
    /// 所属轨道（可空）。
    pub track_id: Option<String>,
}

impl Dialog {
    fn from_value(value: &Value) -> Self {
        Self {
            kind: value
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            close_commits: value
                .get("closeCommits")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            track_id: value
                .get("trackId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        }
    }
}

/// `ui.getState` 的状态快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiState {
    /// 是否有模态框打开。
    pub modal_open: bool,
    /// 对话框（从底到顶）。
    pub dialogs: Vec<Dialog>,
    /// 首跑 onboarding 遮罩是否正在显示。
    pub onboarding_showing: bool,
}

impl UiState {
    fn from_value(value: &Value) -> Self {
        let busy = value.get("busy").cloned().unwrap_or(Value::Null);
        let modal_open = busy
            .get("modalOpen")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let dialogs = value
            .get("dialogs")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().map(Dialog::from_value).collect())
            .unwrap_or_default();
        let onboarding_showing = value
            .get("onboarding")
            .and_then(|o| o.get("showing"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Self {
            modal_open,
            dialogs,
            onboarding_showing,
        }
    }

    /// 是否干净（无模态框、无对话框、无 onboarding 遮罩）。
    #[must_use]
    pub fn is_clear(&self) -> bool {
        !self.modal_open && self.dialogs.is_empty() && !self.onboarding_showing
    }
}

/// 读一次 `ui.getState`。
pub fn get_ui_state(client: &mut OtcpClient, job_id: &str) -> Result<UiState, OtcpError> {
    let state = client.call("ui.getState", json!({}), job_id)?;
    Ok(UiState::from_value(&state))
}

/// 模态框恢复循环。
pub fn recover_modal(
    client: &mut OtcpClient,
    job_id: &str,
    max_rounds: usize,
) -> Result<(), OtcpError> {
    for _ in 0..max_rounds.max(1) {
        let state = get_ui_state(client, job_id)?;
        if state.is_clear() {
            return Ok(());
        }
        if state.dialogs.iter().any(|d| d.close_commits) {
            let kinds: Vec<&str> = state
                .dialogs
                .iter()
                .filter(|d| d.close_commits)
                .map(|d| d.kind.as_str())
                .collect();
            return Err(OtcpError::with_data(
                "otcpDialogCommits",
                format!(
                    "对话框关闭时会提交（{}），须最终用户显式确认；驱动停住，不自行确认",
                    kinds.join(", ")
                ),
                json!({
                    "job_id": job_id,
                    "dialogs": kinds,
                }),
            ));
        }
        if !state.dialogs.is_empty() {
            let dismissed = client.call("ui.dismiss", json!({"target": "dialogs"}), job_id)?;
            let closed = count_closed_dialogs(&dismissed);
            if closed < state.dialogs.len() {
                let rechecked = get_ui_state(client, job_id)?;
                if rechecked.is_clear() {
                    return Ok(());
                }
            }
        }
        let rechecked = get_ui_state(client, job_id)?;
        if rechecked.is_clear() {
            return Ok(());
        }
        if rechecked.onboarding_showing && rechecked.dialogs.is_empty() {
            client.call("ui.dismiss", json!({"target": "onboarding"}), job_id)?;
        }
    }
    let state = get_ui_state(client, job_id)?;
    if state.is_clear() {
        Ok(())
    } else {
        Err(OtcpError::with_data(
            "otcpModalBlocked",
            format!(
                "模态框解散 {} 轮后仍打开（{} 个对话框，onboarding 显示中：{}），写操作停住",
                max_rounds,
                state.dialogs.len(),
                state.onboarding_showing,
            ),
            json!({
                "job_id": job_id,
                "dialogs": state.dialogs.iter().map(|d| d.kind.clone()).collect::<Vec<_>>(),
                "onboarding_showing": state.onboarding_showing,
            }),
        ))
    }
}

/// 数 `ui.dismiss` 结果里列出的已关闭对话框数。
fn count_closed_dialogs(result: &Value) -> usize {
    let closed = result
        .get("sideEffects")
        .and_then(|s| s.get("dialogClosed"));
    match closed {
        Some(Value::Array(arr)) => arr.len(),
        Some(Value::Object(_)) => closed
            .and_then(|c| c.get("dialogs"))
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        _ => 0,
    }
}
