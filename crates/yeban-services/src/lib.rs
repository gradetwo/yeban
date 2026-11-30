//! # yeban-services — 外部协同服务（v1.1.0）
//!
//! **状态（2026-11-30）**：仅实现 v1.1.0 后续线第 1 项「热重载**提示**」。
//! 本 crate 检测资产/采样/SFZ/预置四类目录下的外部文件变化，生成需要用户确认的提示；
//! ⛔ 不自动重载工程或音频、不替换 Take、不监听任意工程文件。
//! RX 联动与 MLS Ping 校准仍未实现，也不声称支持。
//!
//! 规范来源（仅作规划，不是实现声明）：
//! `docs/YEBAN_ARCHITECTURE_AND_SYSTEM_DESIGN.md` §9.2/§9.3（`ARCH-EXT-*`）。
//!
//! ## 版本裁决（Wang，2026-11-29）
//!
//! v1.1.0 **不实现**以下三项：RX 外部软件联动、文件热重载**自动执行**、MLS Ping 校准。
//! 本实现只做"变化 ⇒ 提示"，确认与重载的落点由调用方在用户明确同意后另行完成；
//! 本 crate 不持有工程状态，因此没有任何可直接触发重载的接口。
//!
//! ## 后续线（按顺序，前一条未完成不得开工后一条）
//!
//! 1. ✅ **热重载提示（第一优先）**：本 crate 的 [`FileWatcher`] / [`ReloadPrompt`]。
//!    范围仅限资产、采样、SFZ 与预置目录；外部文件发生变化时只提示用户，用户确认后才重载。
//! 2. **通用外部编辑器交接（第二）**：未实现。
//! 3. **MLS Ping 校准（最后）**：未实现。
#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// 热重载提示允许监听的四类目录（v1.1.0 口径，⛔ 不监听任意工程文件）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WatchKind {
    /// 资产目录（`assets/`）。
    Assets,
    /// 采样目录（`assets/samples/`）。
    Samples,
    /// SFZ 程序文件（`assets/samples/` 下扩展名为 `.sfz` 的文件）。
    Sfz,
    /// 预置目录（`assets/presets/`）。
    Presets,
}

impl WatchKind {
    /// 四类目录的完整列表（顺序稳定，便于诊断文案逐项核对）。
    pub const ALL: [WatchKind; 4] = [
        WatchKind::Assets,
        WatchKind::Samples,
        WatchKind::Sfz,
        WatchKind::Presets,
    ];

    /// 该类在工程根下的相对路径字符串。
    #[must_use]
    pub const fn relative_path(self) -> &'static str {
        match self {
            WatchKind::Assets | WatchKind::Sfz => "assets",
            WatchKind::Samples => "assets/samples",
            WatchKind::Presets => "assets/presets",
        }
    }

    /// 该类是否接受给定文件（SFZ 只看 `.sfz`，其余接受目录下普通文件）。
    #[must_use]
    pub fn accepts(self, path: &Path) -> bool {
        if self == WatchKind::Sfz {
            return path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("sfz"));
        }
        true
    }
}

/// 一次变化的可定位描述（路径 + 变化种类）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// 发生变化的文件（工程根相对路径，确定性排序）。
    pub path: PathBuf,
    /// 变化种类。
    pub kind: ChangeKind,
}

/// 变化种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// 新文件出现。
    Added,
    /// 文件内容元数据（大小或修改时间）变化。
    Modified,
    /// 文件消失。
    Removed,
}

/// 文件元数据快照：`路径 → (字节数, 修改时间)`。
type Snapshot = BTreeMap<PathBuf, (u64, Option<SystemTime>)>;

/// 只盯四类目录的文件变化检测器（轮询 `metadata`，⛔ 不引入后台自动重载）。
#[derive(Debug)]
pub struct FileWatcher {
    project_root: PathBuf,
    snapshot: Snapshot,
    initialized: bool,
}

impl FileWatcher {
    /// 为工程根建一个空检测器（尚未采样，第一次 [`Self::poll`] 只建立基线）。
    #[must_use]
    pub fn new(project_root: impl Into<PathBuf>) -> Self {
        Self {
            project_root: project_root.into(),
            snapshot: Snapshot::new(),
            initialized: false,
        }
    }

    /// 采样一次四类目录，返回相对上次的变化；第一次调用返回空（建立基线）。
    ///
    /// 返回项按路径字典序排列；只覆盖 [`WatchKind::ALL`]，⛔ 不扫描工程文件本身。
    pub fn poll(&mut self) -> Vec<FileChange> {
        let next = self.scan();
        if !self.initialized {
            self.snapshot = next;
            self.initialized = true;
            return Vec::new();
        }
        let mut changes = Vec::new();
        for (path, meta) in &next {
            match self.snapshot.get(path) {
                None => changes.push(FileChange {
                    path: path.clone(),
                    kind: ChangeKind::Added,
                }),
                Some(previous) if previous != meta => changes.push(FileChange {
                    path: path.clone(),
                    kind: ChangeKind::Modified,
                }),
                Some(_) => {}
            }
        }
        for path in self.snapshot.keys() {
            if !next.contains_key(path) {
                changes.push(FileChange {
                    path: path.clone(),
                    kind: ChangeKind::Removed,
                });
            }
        }
        self.snapshot = next;
        changes
    }

    fn scan(&self) -> Snapshot {
        let mut out = Snapshot::new();
        for kind in WatchKind::ALL {
            let root = self.project_root.join(Path::new(kind.relative_path()));
            let Ok(entries) = std::fs::read_dir(&root) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if !file_type.is_file() {
                    continue;
                }
                let path = entry.path();
                if !kind.accepts(&path) {
                    continue;
                }
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                let relative = path
                    .strip_prefix(&self.project_root)
                    .map_or(path.clone(), Path::to_path_buf);
                out.insert(relative, (metadata.len(), metadata.modified().ok()));
            }
        }
        out
    }
}

/// 需要用户确认的重载提示（只描述，不执行任何重载）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadPrompt {
    /// 触发提示的变化清单。
    pub changes: Vec<FileChange>,
}

impl ReloadPrompt {
    /// 由变化清单造提示；空清单不产生提示。
    #[must_use]
    pub fn new(changes: Vec<FileChange>) -> Option<Self> {
        (!changes.is_empty()).then_some(Self { changes })
    }

    /// 人读文案：点名具体路径，并明确"需要用户确认、不会自动重载"。
    #[must_use]
    pub fn message(&self) -> String {
        let paths: Vec<String> = self
            .changes
            .iter()
            .map(|change| format!("{} ({:?})", change.path.display(), change.kind))
            .collect();
        format!(
            "检测到 {} 处外部文件变化：{}。需要用户确认后才重载；本程序不会自动重载工程或采样字节，也不会替换 Take。",
            self.changes.len(),
            paths.join("、")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("yeban-services-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for kind in WatchKind::ALL {
                std::fs::create_dir_all(dir.join(Path::new(kind.relative_path()))).expect("mkdir");
            }
            Self(dir)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_the_four_scoped_directories_are_watched() {
        let scratch = Scratch::new("scope");
        std::fs::write(scratch.0.join("project.yeban"), b"{}").expect("project file");
        std::fs::write(scratch.0.join("assets/presets/p.json"), b"{}").expect("preset");
        std::fs::write(scratch.0.join("assets/samples/kick.wav"), b"wav").expect("sample");
        std::fs::write(scratch.0.join("assets/samples/kit.sfz"), b"sfz").expect("sfz");
        let mut watcher = FileWatcher::new(&scratch.0);
        assert!(watcher.poll().is_empty(), "第一次只建立基线");
        let changes = watcher.poll();
        assert!(changes.is_empty(), "基线后无变化不应报变化");
        // 只改工程文件：四类目录之外，必须零命中。
        std::fs::write(scratch.0.join("project.yeban"), b"{\"changed\":true}").expect("rewrite");
        assert!(watcher.poll().is_empty(), "不得监听任意工程文件");
        // SFZ 类只接受 .sfz； Samples 类仍覆盖采样字节，两者都不越界。
        assert!(!WatchKind::Sfz.accepts(Path::new("kit.wav")));
        assert!(WatchKind::Sfz.accepts(Path::new("KIT.SFZ")));
        let sfz = PathBuf::from("assets/samples/kit.sfz");
        let wav = PathBuf::from("assets/samples/kick.wav");
        std::fs::write(scratch.0.join(&wav), b"wav2").expect("rewrite wav");
        let changes = watcher.poll();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, wav);
        std::fs::write(scratch.0.join(&sfz), b"sfz2").expect("rewrite sfz");
        let changes = watcher.poll();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, sfz);
        assert_eq!(changes[0].kind, ChangeKind::Modified);
    }

    #[test]
    fn added_and_removed_are_located_and_prompt_requires_confirmation() {
        let scratch = Scratch::new("changes");
        let mut watcher = FileWatcher::new(&scratch.0);
        watcher.poll();
        let target = scratch.0.join("assets/presets/new.json");
        std::fs::write(&target, b"{}").expect("add");
        let change = watcher.poll();
        assert_eq!(change.len(), 1);
        assert_eq!(change[0].kind, ChangeKind::Added);
        let prompt = ReloadPrompt::new(change.clone()).expect("prompt");
        let message = prompt.message();
        assert!(message.contains("assets/presets/new.json"), "{message}");
        assert!(message.contains("确认"), "{message}");
        assert!(message.contains("不会自动重载"), "{message}");
        assert!(message.contains("不会替换 Take"), "{message}");
        std::fs::remove_file(&target).expect("remove");
        let change = watcher.poll();
        assert_eq!(change.len(), 1);
        assert_eq!(change[0].kind, ChangeKind::Removed);
        assert!(ReloadPrompt::new(Vec::new()).is_none());
    }
}
