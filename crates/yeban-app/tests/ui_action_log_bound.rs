//! T-FIX-2003173 定向判据：界面动作日志必须有固定上限。
//!
//! `UiActionRecord` 日志是诊断遥测，不是撤销历史。旧实现每次 `perform` 都
//! 无条件 push，只有打开工程才清空，长会话会线性增长；本判据在旧代码上
//! 必须失败（日志长度 = 实际调用次数 > 固定容量）。

use yeban_app::undo::{ActionOutcome, UiAction, UndoPort, UndoSession};
use yeban_model::samples::filled_project;

const NOW_MS: u64 = 1_760_000_000_000;
const CAPACITY_BOUND: usize = 512;

#[test]
fn display_only_actions_do_not_grow_the_log_without_bound() {
    let port = UndoPort::new(
        UndoSession::open("<判据>", "yeban-app", filled_project(), NOW_MS).expect("打开会话"),
    );

    for _ in 0..(CAPACITY_BOUND * 2 + 17) {
        assert_eq!(
            port.perform(UiAction::ToggleUndoTree),
            ActionOutcome::DisplayOnly,
            "时光机开关必须是 DisplayOnly"
        );
    }

    let records = port.records();
    assert_eq!(
        records.len(),
        CAPACITY_BOUND,
        "动作日志必须有固定上限，实测 {} 条（旧实现无上限）",
        records.len()
    );
    assert!(
        records
            .iter()
            .all(|record| record.action == "toggle-undo-tree"),
        "超过上限后必须从最旧一端丢弃，保留最近的动作"
    );
    assert_eq!(
        records.last().expect("至少一条").action,
        "toggle-undo-tree",
        "最后一条必须仍是最新动作"
    );
}
