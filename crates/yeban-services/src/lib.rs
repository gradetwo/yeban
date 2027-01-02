//! # yeban-services — 外部协同服务（v1.1.0）

pub mod optional_components;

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
