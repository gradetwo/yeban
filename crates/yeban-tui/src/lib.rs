//! 夜半 TUI（`yeban-tui`）：夜半的终端界面（ratatui + crossterm），与 Slint GUI 共用同一份
//! 引擎宿主、工程读写与快捷键策略表，只换呈现层。

pub mod alignment;
pub mod app;
pub mod keymap;
pub mod sound;
pub mod theme;
pub mod ui;
