//! ⭐ **控制侧音频片段注入**（任务单 `#136`）：把 `ClipContent::Audio` 的**真实字节**

use std::collections::{BTreeMap, BTreeSet};

use yeban_engine::audio_clip::AudioPcm;
use yeban_model::AssetHash;

/// 资产字节的**只读来源**（产品 = 会话 CAS 池；判据 = 自己的夹具表）。
pub type AudioAssetSource = Box<dyn Fn(&AssetHash) -> Option<Vec<u8>>>;

/// 缓存**条目数**上限（不是素材数：一个素材一个条目）。
pub const MAX_CACHED_ASSETS: usize = 64;

/// 缓存**解码后样本字节数**上限（`4 B / f32`）。
pub const MAX_CACHED_BYTES: u64 = 256 * 1024 * 1024;

/// 解码缓存的读数（控制线程；⛔ 不进实时线程）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioCacheReadings {
    /// **进入"字节 ⇒ PCM"那一步**的次数（缓存未命中且拿到了字节）。
    pub decodes: u64,
    /// 从缓存直接命中的次数（`Ready` 条目）。
    pub hits: u64,
    /// 向 [`AudioAssetSource`] 要字节的次数（只有未命中才会发生）。
    pub fetches: u64,
    /// **控制侧重采样**的次数（素材率 ≠ 快照率且真的转换成功）。
    pub resamples: u64,
    /// 因"当前工程不再引用它"而回收的条目数（失效）。
    pub evicted_stale: u64,
    /// 因条目数/字节数上限而淘汰的条目数（LRU）。
    pub evicted_pressure: u64,
    /// 单份素材**自身**超过 [`MAX_CACHED_BYTES`] ⇒ 本次注入但不缓存 的次数。
    pub oversize_uncached: u64,
    /// 此刻缓存的条目数。
    pub cached_assets: usize,
    /// 此刻缓存的解码后样本字节数。
    pub cached_bytes: u64,
}

/// 一个**真的接上**的素材（每素材一条）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioClipInjection {
    /// 素材哈希。
    pub asset: AssetHash,
    /// **注入 PCM** 的帧数（`samples.len() / channels`；重采样后）。
    pub frames: u64,
    /// 素材声道数（1 或 2）。
    pub channels: u16,
    /// **注入 PCM** 的采样率 (Hz)——必等于快照采样率。
    pub sample_rate: u32,
    /// 素材**容器声明**的采样率 (Hz)——重采样前（`resampled == false` 时与
    pub source_sample_rate: u32,
    /// 重采样**前**的帧数（源率下的帧数；`resampled == false` 时等于 [`Self::frames`]）。
    pub source_frames: u64,
    /// `true` = 本素材在控制侧被重采样到快照率
    pub resampled: bool,
    /// 本次修订里被接上 PCM 的摆放条数。
    pub spans_attached: usize,
    /// `true` = 命中缓存（本次修订**没有**解码／重采样）。
    pub from_cache: bool,
}

/// 一个**被跳过**的素材（逐字原因；⛔ 不静默）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioClipSkip {
    /// 素材哈希（`AssetHash` 的规范文本）。
    pub asset: String,
    /// 逐字原因（含引擎错误原文 / 字节缺失 / SHA-256 不符）。
    pub reason: String,
}

/// 一次修订的**注入报告**（`EngineHost::audio_clip_report()` 交出最近一份）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioClipReport {
    /// 这份报告对应的快照修订号。
    pub revision: u64,
    /// 注入成功的素材数。
    pub injected_assets: usize,
    /// 注入成功的素材里**被重采样**的个数（`decoded.sample_rate != snapshot_rate`）。
    pub resampled_assets: usize,
    /// 接上 PCM 的摆放条数（全快照合计）。
    pub spans_attached: usize,
    /// 逐素材读数。
    pub assets: Vec<AudioClipInjection>,
    /// 逐素材跳过原因。
    pub skipped: Vec<AudioClipSkip>,
    /// 本次修订之后的缓存读数（快照，不是活引用）。
    pub cache: AudioCacheReadings,
}

impl AudioClipReport {
    /// 一行摘要（日志与判据共用同一份文本）。
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "音频片段注入: revision {} 注入 {} 个素材（其中重采样 {} 个）/ {} 条摆放 / 跳过 {} 个；\
             缓存 decodes={} hits={} fetches={} resamples={} cached_assets={} cached_bytes={}",
            self.revision,
            self.injected_assets,
            self.resampled_assets,
            self.spans_attached,
            self.skipped.len(),
            self.cache.decodes,
            self.cache.hits,
            self.cache.fetches,
            self.cache.resamples,
            self.cache.cached_assets,
            self.cache.cached_bytes,
        )
    }

    /// 逐素材的读数行（`frames` / `channels` / `sample_rate` / 重采样前后；日志用）。
    #[must_use]
    pub fn asset_lines(&self) -> Vec<String> {
        self.assets
            .iter()
            .map(|asset| {
                format!(
                    "音频片段注入素材: {} frames={} channels={} sample_rate={} \
                     source_sample_rate={} source_frames={} resampled={} spans={} from_cache={}",
                    asset.asset,
                    asset.frames,
                    asset.channels,
                    asset.sample_rate,
                    asset.source_sample_rate,
                    asset.source_frames,
                    asset.resampled,
                    asset.spans_attached,
                    asset.from_cache,
                )
            })
            .collect()
    }

    /// 什么都没发生（空工程 / 没有音频片段）。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.assets.is_empty() && self.skipped.is_empty()
    }
}

/// 缓存里的**已注入形状**（PCM 的采样率 = 建它时那个工程的目标率）。
struct ReadyAudio {
    /// 引擎形状的 PCM（`Arc` 克隆只在这里发生）。
    pcm: AudioPcm,
    /// 解码出的素材采样率（重采样前）。
    source_rate: u32,
    /// 解码出的帧数（重采样前）。
    source_frames: u64,
    /// 是否在控制侧重采样过。
    resampled: bool,
}

/// 缓存里的值。
enum CachedAudio {
    /// 已建成引擎形状的 PCM（`Arc` 克隆只在这里发生）。
    Ready(ReadyAudio),
    /// **永久形状拒绝**（声道数 ≠ 1,2 / 半帧）：缓存原因文本，不再重复解码。
    Rejected(String),
}

/// 一个缓存条目。
struct CacheEntry {
    value: CachedAudio,
    /// 解码后样本字节数（`Rejected` = 0）。
    bytes: u64,
    /// 最后被使用的修订序号（LRU 键）。
    last_used: u64,
}

/// 一次缓存查询的结果。
pub(crate) struct AudioLookup {
    /// 可注入的 PCM（采样率 = 目标率）。
    pub(crate) pcm: AudioPcm,
    /// `true` = 命中缓存。
    pub(crate) from_cache: bool,
    /// 素材容器声明的采样率（重采样前）。
    pub(crate) source_sample_rate: u32,
    /// 重采样前的帧数。
    pub(crate) source_frames: u64,
    /// 本素材是否被重采样（`source_sample_rate != pcm.sample_rate()`）。
    pub(crate) resampled: bool,
}

/// ⭐ **一份已定形的解码产物**（P0-7：后台线程解码的成功形态，纯数据、`Send`）。
pub struct ShapedAudio {
    /// 引擎形状的 PCM（采样率 = 目标率）。
    pub pcm: AudioPcm,
    /// 解码出的素材采样率（重采样前）。
    pub source_rate: u32,
    /// 解码出的帧数（重采样前）。
    pub source_frames: u64,
    /// 是否被重采样到目标率（`source_rate != target_rate` 且转换成功）。
    pub resampled: bool,
}

/// ⭐ **后台解码的一件结果**（P0-7）：与 `lookup` 未命中段的三种结局一一对应。
pub enum DecodeOutcome {
    /// 解码＋定形成功。
    Ready(ShapedAudio),
    /// **永久形状拒绝**（声道数 ≠ 1,2 ／ PCM 形状非法）：存进缓存的拒绝。
    Rejected {
        /// 逐字原因（与同步路径同一文本）。
        reason: String,
        /// 拒绝前是否已重采样成功。
        resampled: bool,
    },
    /// 解码/重采样失败（**不**缓存，下次重试）：逐字原因。
    Failed(String),
}

/// ⭐ **纯函数：字节 ⇒ 定形结果**（P0-7 时从 `lookup` 的未命中段抽出）。
pub(crate) fn decode_and_shape(hash: &AssetHash, bytes: &[u8], target_rate: u32) -> DecodeOutcome {
    let decoded = match crate::audio_clip::decode_asset_bytes(hash, bytes) {
        Ok(decoded) => decoded,
        Err(reason) => return DecodeOutcome::Failed(format!("解码失败: {reason}")),
    };
    let (mut samples, channels, sample_rate) = decoded.into_parts();
    if channels != 1 && channels != 2 {
        let reason =
            yeban_engine::audio_clip::AudioClipError::UnsupportedChannels(channels).to_string();
        return DecodeOutcome::Rejected {
            reason,
            resampled: false,
        };
    }
    let source_frames = u64::try_from(samples.len() / usize::from(channels)).unwrap_or(u64::MAX);
    let resampled = sample_rate != target_rate;
    if resampled {
        match resample_to_target(&samples, channels, sample_rate, target_rate) {
            Ok(converted) => samples = converted,
            Err(reason) => return DecodeOutcome::Failed(reason),
        }
    }
    match AudioPcm::from_vec(samples, channels, target_rate) {
        Ok(pcm) => DecodeOutcome::Ready(ShapedAudio {
            pcm,
            source_rate: sample_rate,
            source_frames,
            resampled,
        }),
        Err(error) => DecodeOutcome::Rejected {
            reason: error.to_string(),
            resampled,
        },
    }
}

/// [`AudioPcmCache::probe`] 的结果（P0-7 发布预检）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CacheProbe {
    /// 缓存能直接服务（warped 覆盖或同率 Ready）。
    Ready,
    /// 永久形状拒绝已在缓存里（注入会得到逐字原因，不需要解码）。
    Rejected,
    /// 缓存服务不了：需要解码（或异率重定形）。
    Missing,
}

/// 按 `AssetHash` 键控的解码缓存 ＋ 一套可读计数器。
#[derive(Default)]
pub(crate) struct AudioPcmCache {
    entries: BTreeMap<AssetHash, CacheEntry>,
    /// 对齐拉伸后的替代 PCM（[ADR-0067] Pre-Insert warped 缓存，实时路）。
    warped: BTreeMap<AssetHash, ReadyAudio>,
    epoch: u64,
    readings: AudioCacheReadings,
}

impl AudioPcmCache {
    /// 缓存读数（此刻的条目数/字节数也会现读，不靠调用方自己算）。
    pub(crate) fn readings(&self) -> AudioCacheReadings {
        let mut readings = self.readings;
        readings.cached_assets = self.entries.len();
        readings.cached_bytes = self.total_bytes();
        readings
    }

    /// 开始一个新修订（`last_used` 的序号）。
    pub(crate) fn begin_revision(&mut self) {
        self.epoch = self.epoch.saturating_add(1);
    }

    /// **失效**：只保留 `live`（当前工程 `clip_pool` 引用的音频哈希）里的条目。
    pub(crate) fn retain_live(&mut self, live: &BTreeSet<AssetHash>) {
        let before = self.entries.len();
        let mut removed_bytes = 0_u64;
        self.entries.retain(|hash, entry| {
            let keep = live.contains(hash);
            if !keep {
                removed_bytes = removed_bytes.saturating_add(entry.bytes);
            }
            keep
        });
        self.warped.retain(|hash, _| live.contains(hash));
        self.readings.cached_bytes = self.readings.cached_bytes.saturating_sub(removed_bytes);
        self.readings.evicted_stale = self
            .readings
            .evicted_stale
            .saturating_add(u64::try_from(before - self.entries.len()).unwrap_or(0));
    }

    /// 装上对齐拉伸后的替代 PCM（声乐导入管线在 Pre-Insert 阶段调用）。
    #[allow(dead_code)]
    // ADR-0067 §6：Phase 1 只落这个钩子，声乐导入管线在 Pre-Insert 阶段调用它是登记在 §尾声的后续接线（T-FIX-2019675 复核：读路径 lookup/cached_lookup/probe 已接、判据见本文件 tests）
    pub(crate) fn set_warped(
        &mut self,
        hash: AssetHash,
        pcm: AudioPcm,
        source_rate: u32,
        source_frames: u64,
    ) -> Result<(), String> {
        let channels = pcm.channels();
        if channels != 1 && channels != 2 {
            return Err(
                yeban_engine::audio_clip::AudioClipError::UnsupportedChannels(channels).to_string(),
            );
        }
        let resampled = source_rate != pcm.sample_rate();
        self.warped.insert(
            hash,
            ReadyAudio {
                pcm,
                source_rate,
                source_frames,
                resampled,
            },
        );
        Ok(())
    }

    /// 清掉全部 warped 覆盖（下一次 `lookup` 回到原素材）。
    #[allow(dead_code)]
    // ADR-0067 §6：Phase 1 只落这个钩子，声乐导入管线在 Pre-Insert 阶段调用它是登记在 §尾声的后续接线（T-FIX-2019675 复核：读路径 lookup/cached_lookup/probe 已接、判据见本文件 tests）
    pub(crate) fn clear_warped(&mut self) {
        self.warped.clear();
    }

    /// 当前 warped 覆盖条数（可观测性：覆盖是显式状态，不许静默存在）。
    #[allow(dead_code)]
    // ADR-0067 §6：Phase 1 只落这个钩子，声乐导入管线在 Pre-Insert 阶段调用它是登记在 §尾声的后续接线（T-FIX-2019675 复核：读路径 lookup/cached_lookup/probe 已接、判据见本文件 tests）
    pub(crate) fn warped_count(&self) -> usize {
        self.warped.len()
    }

    /// 取一份 PCM：命中 ⇒ `Arc` 克隆；未命中 ⇒ 走**同一条** app 侧解码器，
    pub(crate) fn lookup(
        &mut self,
        hash: &AssetHash,
        source: Option<&AudioAssetSource>,
        target_rate: u32,
    ) -> Result<AudioLookup, String> {
        if let Some(result) = self.cached_lookup(hash, target_rate) {
            return result;
        }
        let Some(source) = source else {
            return Err(
                "引擎宿主没有接上资产字节来源（`EngineHost::set_audio_asset_source` 未被调用）\
                 ⇒ 控制侧拿不到这份素材的字节"
                    .to_owned(),
            );
        };
        let Some(bytes) = source(hash) else {
            return Err(
                "会话资产池里没有这份字节（工程引用了它，但字节没有到引擎宿主）".to_owned(),
            );
        };
        self.readings.fetches = self.readings.fetches.saturating_add(1);
        self.readings.decodes = self.readings.decodes.saturating_add(1);
        let outcome = decode_and_shape(hash, &bytes, target_rate);
        self.absorb(hash, outcome)
    }

    /// ⭐ **先查缓存的那一半**（P0-7 时从 `lookup` 抽出，两条查询路共用）：
    fn cached_lookup(
        &mut self,
        hash: &AssetHash,
        target_rate: u32,
    ) -> Option<Result<AudioLookup, String>> {
        if let Some(warped) = self.warped.get(hash) {
            let lookup = if warped.pcm.sample_rate() == target_rate {
                AudioLookup {
                    pcm: warped.pcm.clone(),
                    from_cache: true,
                    source_sample_rate: warped.source_rate,
                    source_frames: warped.source_frames,
                    resampled: warped.resampled,
                }
            } else {
                let converted = match resample_to_target(
                    warped.pcm.samples(),
                    warped.pcm.channels(),
                    warped.pcm.sample_rate(),
                    target_rate,
                ) {
                    Ok(converted) => converted,
                    Err(reason) => return Some(Err(reason)),
                };
                self.readings.resamples = self.readings.resamples.saturating_add(1);
                let pcm = match AudioPcm::from_vec(converted, warped.pcm.channels(), target_rate) {
                    Ok(pcm) => pcm,
                    Err(error) => return Some(Err(error.to_string())),
                };
                AudioLookup {
                    pcm,
                    from_cache: true,
                    source_sample_rate: warped.source_rate,
                    source_frames: warped.source_frames,
                    resampled: true,
                }
            };
            self.readings.hits = self.readings.hits.saturating_add(1);
            return Some(Ok(lookup));
        }
        if let Some(entry) = self.entries.get(hash) {
            match &entry.value {
                CachedAudio::Rejected(reason) => return Some(Err(reason.clone())),
                CachedAudio::Ready(ready) if ready.pcm.sample_rate() == target_rate => {
                    let lookup = AudioLookup {
                        pcm: ready.pcm.clone(),
                        from_cache: true,
                        source_sample_rate: ready.source_rate,
                        source_frames: ready.source_frames,
                        resampled: ready.resampled,
                    };
                    self.readings.hits = self.readings.hits.saturating_add(1);
                    if let Some(entry) = self.entries.get_mut(hash) {
                        entry.last_used = self.epoch;
                    }
                    return Some(Ok(lookup));
                }
                CachedAudio::Ready(_) => {}
            }
        }
        if let Some(previous) = self.entries.remove(hash) {
            self.readings.cached_bytes = self.readings.cached_bytes.saturating_sub(previous.bytes);
        }
        None
    }

    /// ⭐ **无副作用探针**（P0-7 发布预检）：这份素材在目标率下是否已被缓存服务。
    pub(crate) fn probe(&self, hash: &AssetHash, target_rate: u32) -> CacheProbe {
        if self.warped.contains_key(hash) {
            return CacheProbe::Ready;
        }
        match self.entries.get(hash) {
            Some(entry) => match &entry.value {
                CachedAudio::Rejected(_) => CacheProbe::Rejected,
                CachedAudio::Ready(ready) if ready.pcm.sample_rate() == target_rate => {
                    CacheProbe::Ready
                }
                CachedAudio::Ready(_) => CacheProbe::Missing,
            },
            None => CacheProbe::Missing,
        }
    }

    /// 取一份已经就绪的原始 PCM（只读；供后台弹性变换预渲染取源样本）。
    #[must_use]
    pub(crate) fn ready_pcm(&self, hash: &AssetHash, target_rate: u32) -> Option<AudioPcm> {
        if let Some(ready) = self.warped.get(hash)
            && ready.pcm.sample_rate() == target_rate
        {
            return Some(ready.pcm.clone());
        }
        let entry = self.entries.get(hash)?;
        match &entry.value {
            CachedAudio::Ready(ready) if ready.pcm.sample_rate() == target_rate => {
                Some(ready.pcm.clone())
            }
            _ => None,
        }
    }

    /// ⭐ **吸收一份已解码的结果**（P0-7：后台线程解码 ⇒ 主线程入缓存）。
    pub(crate) fn absorb(
        &mut self,
        hash: &AssetHash,
        outcome: DecodeOutcome,
    ) -> Result<AudioLookup, String> {
        match outcome {
            DecodeOutcome::Ready(shaped) => {
                if shaped.resampled {
                    self.readings.resamples = self.readings.resamples.saturating_add(1);
                }
                let bytes = u64::try_from(shaped.pcm.samples().len())
                    .unwrap_or(u64::MAX)
                    .saturating_mul(4);
                let lookup = AudioLookup {
                    pcm: shaped.pcm.clone(),
                    from_cache: false,
                    source_sample_rate: shaped.source_rate,
                    source_frames: shaped.source_frames,
                    resampled: shaped.resampled,
                };
                self.store(
                    hash.clone(),
                    CachedAudio::Ready(ReadyAudio {
                        pcm: shaped.pcm,
                        source_rate: shaped.source_rate,
                        source_frames: shaped.source_frames,
                        resampled: shaped.resampled,
                    }),
                    bytes,
                );
                Ok(lookup)
            }
            DecodeOutcome::Rejected { reason, resampled } => {
                if resampled {
                    self.readings.resamples = self.readings.resamples.saturating_add(1);
                }
                self.store(hash.clone(), CachedAudio::Rejected(reason.clone()), 0);
                Err(reason)
            }
            DecodeOutcome::Failed(reason) => Err(reason),
        }
    }

    /// ⭐ **先吃后台结果、没有再走 `lookup`**（P0-7 的注入路径）。
    pub(crate) fn lookup_or_outcome(
        &mut self,
        hash: &AssetHash,
        source: Option<&AudioAssetSource>,
        target_rate: u32,
        outcomes: &mut BTreeMap<(AssetHash, u32), DecodeOutcome>,
    ) -> Result<AudioLookup, String> {
        if let Some(result) = self.cached_lookup(hash, target_rate) {
            return result;
        }
        if let Some(outcome) = outcomes.remove(&(hash.clone(), target_rate)) {
            self.readings.fetches = self.readings.fetches.saturating_add(1);
            self.readings.decodes = self.readings.decodes.saturating_add(1);
            return self.absorb(hash, outcome);
        }
        self.lookup(hash, source, target_rate)
    }

    /// 缓存总字节数（现算；条目最多 [`MAX_CACHED_ASSETS`] 个）。
    fn total_bytes(&self) -> u64 {
        self.entries.values().map(|entry| entry.bytes).sum()
    }

    /// 插入一个条目并执行上限淘汰。
    fn store(&mut self, hash: AssetHash, value: CachedAudio, bytes: u64) {
        if bytes > MAX_CACHED_BYTES {
            self.readings.oversize_uncached = self.readings.oversize_uncached.saturating_add(1);
            return;
        }
        if let Some(previous) = self.entries.insert(
            hash,
            CacheEntry {
                value,
                bytes,
                last_used: self.epoch,
            },
        ) {
            self.readings.cached_bytes = self.readings.cached_bytes.saturating_sub(previous.bytes);
        }
        self.readings.cached_bytes = self.readings.cached_bytes.saturating_add(bytes);
        while self.entries.len() > MAX_CACHED_ASSETS || self.total_bytes() > MAX_CACHED_BYTES {
            let Some(victim) = self
                .entries
                .iter()
                .map(|(hash, entry)| (hash.clone(), entry.last_used))
                .min_by(|left, right| left.1.cmp(&right.1).then(left.0.cmp(&right.0)))
                .map(|(hash, _)| hash)
            else {
                break;
            };
            if let Some(entry) = self.entries.remove(&victim) {
                self.readings.cached_bytes = self.readings.cached_bytes.saturating_sub(entry.bytes);
                self.readings.evicted_pressure = self.readings.evicted_pressure.saturating_add(1);
            }
        }
    }
}

/// 把交织 PCM 从 `source_rate` 转到 `target_rate`，并把输出帧数钉到
pub(crate) fn resample_to_target(
    samples: &[f32],
    channels: u16,
    source_rate: u32,
    target_rate: u32,
) -> Result<Vec<f32>, String> {
    let source_frames = samples.len() / usize::from(channels);
    let converted = yeban_decode::resample_interleaved(samples, channels, source_rate, target_rate)
        .map_err(|error| {
            format!(
                "重采样失败（{source_rate} Hz → {target_rate} Hz，{source_frames} 帧）: {error}"
            )
        })?;
    Ok(converted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(channels: u16, rate: u32, frames: usize) -> AudioPcm {
        let samples: Vec<f32> = (0..frames * usize::from(channels))
            .map(|i| (i % 7) as f32 / 8.0)
            .collect();
        AudioPcm::from_vec(samples, channels, rate).expect("夹具 PCM 形状合法")
    }

    fn hash(tag: u8) -> AssetHash {
        AssetHash::of_bytes(&[tag; 8])
    }

    /// **ADR-0067 §6 判据（覆盖优先）**：装了 warped 覆盖后，`lookup` 直接返回 warped 的 PCM，
    /// 不去要原素材字节、也不解码（`fetches`/`decodes` 都不涨）。
    #[test]
    fn warped_override_serves_the_warped_pcm_without_decoding() {
        let mut cache = AudioPcmCache::default();
        let key = hash(1);
        let warped = pcm(1, 48_000, 16);
        let warped_samples = warped.samples().to_vec();
        cache
            .set_warped(key.clone(), warped, 44_100, 16)
            .expect("单声道 warped 覆盖可装");
        assert_eq!(cache.warped_count(), 1);

        let served = cache
            .lookup(&key, None, 48_000)
            .expect("有覆盖时不需要资产字节来源");
        assert!(served.from_cache, "覆盖必须走缓存路");
        assert_eq!(
            served.pcm.samples(),
            warped_samples.as_slice(),
            "逐样本同一份"
        );
        assert_eq!(served.source_sample_rate, 44_100);
        assert_eq!(served.source_frames, 16);
        assert!(served.resampled, "源率 44.1k ≠ 快照率 48k ⇒ 标记已重采样");
        let readings = cache.readings();
        assert_eq!(readings.fetches, 0, "命中覆盖就不该向资产池要字节");
        assert_eq!(readings.decodes, 0, "命中覆盖就不该解码");
    }

    /// **判据（清掉回归）**：`clear_warped` 之后同一次 `lookup` 回到原素材那条路
    /// （没有字节来源 ⇒ 逐字报"没接上资产字节来源"，而不是继续吐 warped 的样本）。
    #[test]
    fn clearing_warped_returns_to_the_original_asset() {
        let mut cache = AudioPcmCache::default();
        let key = hash(2);
        cache
            .set_warped(key.clone(), pcm(2, 48_000, 8), 48_000, 8)
            .expect("立体声 warped 覆盖可装");
        assert_eq!(cache.probe(&key, 48_000), CacheProbe::Ready);

        cache.clear_warped();
        assert_eq!(cache.warped_count(), 0);
        assert_eq!(cache.probe(&key, 48_000), CacheProbe::Missing);
        let error = match cache.lookup(&key, None, 48_000) {
            Ok(_) => panic!("覆盖清掉后必须回到解码路"),
            Err(reason) => reason,
        };
        assert!(error.contains("资产字节来源"), "逐字原因: {error}");
    }

    /// **判据（率不符现转、不污染存储条目）**：目标率 ≠ warped 率时现转一份返回，
    /// 但缓存里存的仍是原 warped 条目 —— 再按原率查回来的仍是原样本。
    #[test]
    fn rate_mismatch_converts_on_the_fly_without_rewriting_the_entry() {
        let mut cache = AudioPcmCache::default();
        let key = hash(3);
        let warped = pcm(1, 44_100, 441);
        let warped_samples = warped.samples().to_vec();
        cache
            .set_warped(key.clone(), warped, 44_100, 441)
            .expect("warped 覆盖可装");

        let converted = cache
            .lookup(&key, None, 48_000)
            .expect("异率要现转而不是丢");
        assert_eq!(converted.pcm.sample_rate(), 48_000, "返回的是目标率那份");
        assert!(converted.resampled);
        assert_eq!(cache.readings().resamples, 1, "现转记一次重采样");
        assert_eq!(cache.warped_count(), 1, "存储条目不许被现转结果改写");

        let back = cache.lookup(&key, None, 44_100).expect("原率仍可命中");
        assert_eq!(back.pcm.sample_rate(), 44_100);
        assert_eq!(
            back.pcm.samples(),
            warped_samples.as_slice(),
            "存储条目仍是原样本"
        );
        assert!(!back.resampled);
    }

    fn plain_wav16(sample_rate: u32, channels: u16, frames: usize) -> Vec<u8> {
        let data_len = u32::try_from(frames * usize::from(channels) * 2).expect("fits u32");
        let mut wav = Vec::with_capacity(44 + data_len as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16_u32.to_le_bytes());
        wav.extend_from_slice(&1_u16.to_le_bytes());
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&(sample_rate * u32::from(channels) * 2).to_le_bytes());
        wav.extend_from_slice(&(channels * 2).to_le_bytes());
        wav.extend_from_slice(&16_u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(44 + data_len as usize, 0);
        wav
    }

    /// 解码失败/不支持格式必须响亮（`Failed` / `Rejected` 带逐字原因），不得静默当成空音频。
    #[test]
    fn decode_and_shape_reports_failures_and_rejections_loudly() {
        let wav = plain_wav16(48_000, 1, 64);
        let hash = AssetHash::of_bytes(&wav);
        let shaped = match decode_and_shape(&hash, &wav, 48_000) {
            DecodeOutcome::Ready(shaped) => shaped,
            other => panic!(
                "合法 WAV 必须 Ready，实际: {}",
                match other {
                    DecodeOutcome::Failed(reason) | DecodeOutcome::Rejected { reason, .. } =>
                        reason,
                    DecodeOutcome::Ready(_) => unreachable!(),
                }
            ),
        };
        assert_eq!(shaped.pcm.frames(), 64);
        assert!(!shaped.resampled);
        assert_eq!(shaped.source_frames, 64);

        let wrong_hash = AssetHash::of_bytes(b"not-the-wav-bytes");
        match decode_and_shape(&wrong_hash, &wav, 48_000) {
            DecodeOutcome::Failed(reason) => {
                assert!(
                    reason.contains("解码失败") && reason.contains("SHA-256"),
                    "原因: {reason}"
                );
            }
            _ => panic!("哈希不符必须 Failed"),
        }

        let garbage = b"not a wav at all";
        let garbage_hash = AssetHash::of_bytes(garbage);
        match decode_and_shape(&garbage_hash, garbage, 48_000) {
            DecodeOutcome::Failed(reason) => assert!(reason.contains("解码失败"), "原因: {reason}"),
            _ => panic!("损坏字节必须 Failed"),
        }
    }

    #[test]
    fn resample_matches_mcp_raw_frame_count_without_silent_pin() {
        let samples = vec![0.125f32; 1000 * 2];
        let raw = yeban_decode::resample_interleaved(&samples, 2, 44_100, 48_000)
            .expect("MCP/离线原样重采样");
        let gui = resample_to_target(&samples, 2, 44_100, 48_000).expect("GUI 导入重采样");
        assert_eq!(
            gui.len(),
            raw.len(),
            "GUI 注入与 MCP 必须同帧数，不得静默截断/补零钉长"
        );
    }
}
