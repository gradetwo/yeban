//! ⭐ ⭐ **路径 ⇒ 已摊平 SFZ 的缓存**（任务单 `#80`：把 `#79` 的模型链条接到**实时／GUI** 路径）。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use yeban_engine::sfz_instrument::SfzPlan;
use yeban_model::EntityId;

use crate::sfz_load::SfzLoadError;

/// 一条轨**上一次**是用哪一份 (路径, 采样率) 摊平的 —— **失效判据的载体**。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Binding {
    /// 路径（**逐字**来自 `PendingSfz::path`／`TrackV3.sampler.path`，⛔ 不规范化）。
    path: String,
    /// 摊平用的引擎采样率**位型**（`f32::to_bits`）。比位而不是比 `==`：见模块文档 ①②。
    engine_hz_bits: u32,
}

/// 缓存的**读数**（判据与诊断）。单位：`entries` / `tracks` 是**此刻的条数**，
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SfzCacheReadings {
    /// 此刻缓存着几份摊平表（按**路径**去重）。
    pub entries: usize,
    /// 此刻有绑定记录的轨数（每条轨一条 `(路径, 采样率)`）。
    pub tracks: usize,
    /// 命中次数（复用：**没有**读盘）。
    pub hits: u64,
    /// 未命中次数（重建：读盘一次 ＋ 解码该 SFZ 引用的样本）。
    pub misses: u64,
    /// 被移除的**条目**数（失效条件 ③；⛔ 不是轨数）。
    pub evicted: u64,
}

/// ⭐ **路径 ⇒ 已摊平 SFZ** 的**控制侧**缓存（所有权裁决见模块文档）。
#[derive(Debug, Default)]
pub struct SfzPlanCache {
    /// 摊平表本体，按**路径**存（失效条件 ③ 的回收单位就是这个键）。
    by_path: BTreeMap<String, Arc<SfzPlan>>,
    /// 每条轨**上一次**用的 `(路径, 采样率)` —— 命中判据（按轨绑定，见模块文档）。
    by_track: BTreeMap<EntityId, Binding>,
    hits: u64,
    misses: u64,
    evicted: u64,
}

impl SfzPlanCache {
    /// 空缓存。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// ⭐ 取**这条轨此刻**该用的摊平表：命中 ⇒ 复用（⛔ 不读盘）；未命中 ⇒ `build` 后入缓存。
    pub fn get_or_prepare<F>(
        &mut self,
        track: EntityId,
        path: &str,
        engine_hz: f32,
        build: F,
    ) -> Result<Arc<SfzPlan>, SfzLoadError>
    where
        F: FnOnce(&str, f32) -> Result<SfzPlan, SfzLoadError>,
    {
        let binding = Binding {
            path: path.to_owned(),
            engine_hz_bits: engine_hz.to_bits(),
        };
        if self.by_track.get(&track) == Some(&binding)
            && let Some(plan) = self.by_path.get(path)
        {
            self.hits = self.hits.saturating_add(1);
            return Ok(Arc::clone(plan));
        }
        let plan = build(path, engine_hz)?;
        self.misses = self.misses.saturating_add(1);
        self.by_path.insert(path.to_owned(), Arc::new(plan));
        self.by_track.insert(track, binding);
        self.evict_unreferenced();
        Ok(Arc::clone(
            self.by_path.get(path).expect("刚插入 ⇒ 必然在表里"),
        ))
    }

    /// ⭐ **无副作用探针**（P0-7）：这条轨此刻要用的 (路径, 采样率) 是否已在缓存里。
    #[must_use]
    pub fn probe(&self, track: EntityId, path: &str, engine_hz: f32) -> bool {
        let binding = Binding {
            path: path.to_owned(),
            engine_hz_bits: engine_hz.to_bits(),
        };
        self.by_track.get(&track) == Some(&binding) && self.by_path.contains_key(path)
    }

    /// ⭐ **存入一份已在别处建好的摊平表**（P0-7：后台线程解码完成 ⇒ 主线程入缓存）。
    pub fn store_prepared(&mut self, track: EntityId, path: &str, engine_hz: f32, plan: SfzPlan) {
        self.misses = self.misses.saturating_add(1);
        self.by_path.insert(path.to_owned(), Arc::new(plan));
        self.by_track.insert(
            track,
            Binding {
                path: path.to_owned(),
                engine_hz_bits: engine_hz.to_bits(),
            },
        );
        self.evict_unreferenced();
    }

    /// ⭐ **只保留还有 SFZ 绑定的轨**（失效条件 ③ 的入口）。
    pub fn retain_tracks(&mut self, live: &BTreeSet<EntityId>) {
        let before = self.by_track.len();
        self.by_track.retain(|track, _| live.contains(track));
        if self.by_track.len() != before {
            self.evict_unreferenced();
        }
    }

    /// 丢掉"没有任何轨在用"的摊平表条目，并把**移除的条数**记进 `evicted`。
    fn evict_unreferenced(&mut self) {
        let before = self.by_path.len();
        {
            let live: BTreeSet<&str> = self
                .by_track
                .values()
                .map(|binding| binding.path.as_str())
                .collect();
            self.by_path.retain(|path, _| live.contains(path.as_str()));
        }
        let removed = before.saturating_sub(self.by_path.len());
        self.evicted = self
            .evicted
            .saturating_add(u64::try_from(removed).unwrap_or(u64::MAX));
    }

    /// 此刻的读数（[`SfzCacheReadings`]）。
    #[must_use]
    pub fn readings(&self) -> SfzCacheReadings {
        SfzCacheReadings {
            entries: self.by_path.len(),
            tracks: self.by_track.len(),
            hits: self.hits,
            misses: self.misses,
            evicted: self.evicted,
        }
    }
}
