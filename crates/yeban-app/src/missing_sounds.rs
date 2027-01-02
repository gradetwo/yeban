//! ⭐ **打开工程时的"音源缺失"引导**（设计原则见 `docs/UX-错误与提醒设计原则.md`）。

use std::path::Path;

use crate::builtin_sounds::{BuiltinSound, builtin_sounds_cached, load_builtin_sounds};
use crate::cli::Language;
use crate::sfz_load::{MissingSample, SampleReadFailure, SfzRoots, missing_sample_expected_path};

/// 一条轨缺的那件音源。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingSound {
    /// 轨道在界面里的顺序（0 起；与 `track-<i>-*` 同一口径）。
    pub track_index: i32,
    /// 轨道名（界面上就是它）。
    pub track_name: String,
    /// 模型里写下的那条路径原文。
    pub path: String,
    /// SFZ 解得开、但其中 `sample=` 指向的样本读不到（逐条原文 ＋ 路径 ＋ 理由）。
    pub missing_samples: Vec<MissingSample>,
    /// 能对上内置清单时：包 id（= 安装后的目录名，也是搜索框直接能筛到的词）。
    pub pack_id: Option<String>,
    /// 能对上内置清单时：显示名。
    pub pack_name: Option<String>,
    /// 能对上内置清单时：原包的全部文件字节数（`BuiltinSound.total_bytes`；
    /// `None` = 对不上清单、`Some(0)` = 清单没登记大小）。
    /// T-FIX-2016042：「下载原音源」按钮要在弹窗里显示这个包的大小。
    pub pack_total_bytes: Option<u64>,
    /// 这条轨**大概是哪种乐器**（按轨名与路径推，见 [`infer_kind`]）。
    pub kind: Kind,
    /// 可以一键换上的同类音源（至多 3 件；空 = 清单里连同类都没有）。
    pub suggestions: Vec<Suggestion>,
}

/// 乐器大类 —— 只用来**挑相近的替代品**，不参与任何音频判定。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 钢琴 / 电钢 / 拇指琴这类键盘音。
    Keys,
    /// 贝斯（含合成贝斯、肉贝斯这类采样贝斯）。
    Bass,
    /// 吉他（含失真、古典、班卓）。
    Guitar,
    /// 鼓组 / 打击乐。
    Drums,
    /// 弦乐（提琴、低音提琴、二胡、竖琴、琵琶）。
    Strings,
    /// 管乐（萨克斯、笛、风笛、手风琴这类"吹"的）。
    Winds,
    /// 人声。
    Vocals,
    /// 风琴。
    Organ,
    /// 认不出来 —— 只做"按体积从轻到重"的兜底推荐。
    Other,
}

impl Kind {
    /// 对应内置清单里的 `category`（`None` = 清单里没有这个大类）。
    #[must_use]
    pub fn category(self) -> Option<&'static str> {
        match self {
            Self::Keys => Some("Acoustic Piano"),
            Self::Bass => Some("Bass"),
            Self::Guitar => Some("Guitar"),
            Self::Drums => Some("Acoustic Drums"),
            Self::Strings => Some("Orchestral"),
            Self::Winds => Some("Winds"),
            Self::Vocals => Some("Vocals"),
            Self::Organ => Some("Organ"),
            Self::Other => None,
        }
    }

    /// 界面上给用户看的大类名（"同类：贝斯"里那个词）。
    #[must_use]
    pub fn label(self) -> &'static str {
        self.label_in(crate::host::current_language())
    }

    /// 在 `lang` 下的大类名。中文态与旧实现逐字相同；其余八语不得残留中文。
    #[allow(clippy::match_same_arms)]
    #[must_use]
    pub fn label_in(self, lang: Language) -> &'static str {
        use Language::{DeDe, EnUs, EsEs, FrFr, JaJp, KoKr, PtBr, RuRu, ZhCn};
        match lang {
            ZhCn => match self {
                Self::Keys => "键盘",
                Self::Bass => "贝斯",
                Self::Guitar => "吉他",
                Self::Drums => "鼓组",
                Self::Strings => "弦乐",
                Self::Winds => "管乐",
                Self::Vocals => "人声",
                Self::Organ => "风琴",
                Self::Other => "乐器",
            },
            EnUs => match self {
                Self::Keys => "Keys",
                Self::Bass => "Bass",
                Self::Guitar => "Guitar",
                Self::Drums => "Drums",
                Self::Strings => "Strings",
                Self::Winds => "Winds",
                Self::Vocals => "Vocals",
                Self::Organ => "Organ",
                Self::Other => "Instrument",
            },
            FrFr => match self {
                Self::Keys => "Clavier",
                Self::Bass => "Basse",
                Self::Guitar => "Guitare",
                Self::Drums => "Batterie",
                Self::Strings => "Cordes",
                Self::Winds => "Vents",
                Self::Vocals => "Voix",
                Self::Organ => "Orgue",
                Self::Other => "Instrument",
            },
            EsEs => match self {
                Self::Keys => "Teclados",
                Self::Bass => "Bajo",
                Self::Guitar => "Guitarra",
                Self::Drums => "Batería",
                Self::Strings => "Cuerdas",
                Self::Winds => "Vientos",
                Self::Vocals => "Voces",
                Self::Organ => "Órgano",
                Self::Other => "Instrumento",
            },
            PtBr => match self {
                Self::Keys => "Teclados",
                Self::Bass => "Baixo",
                Self::Guitar => "Guitarra",
                Self::Drums => "Bateria",
                Self::Strings => "Cordas",
                Self::Winds => "Sopros",
                Self::Vocals => "Vozes",
                Self::Organ => "Órgão",
                Self::Other => "Instrumento",
            },
            JaJp => match self {
                Self::Keys => "キーボード",
                Self::Bass => "ベース",
                Self::Guitar => "ギター",
                Self::Drums => "ドラム",
                Self::Strings => "弦楽器",
                Self::Winds => "管楽器",
                Self::Vocals => "ボーカル",
                Self::Organ => "オルガン",
                Self::Other => "楽器",
            },
            KoKr => match self {
                Self::Keys => "키보드",
                Self::Bass => "베이스",
                Self::Guitar => "기타",
                Self::Drums => "드럼",
                Self::Strings => "현악기",
                Self::Winds => "관악기",
                Self::Vocals => "보컬",
                Self::Organ => "오르간",
                Self::Other => "악기",
            },
            RuRu => match self {
                Self::Keys => "Клавишные",
                Self::Bass => "Бас",
                Self::Guitar => "Гитара",
                Self::Drums => "Барабаны",
                Self::Strings => "Струнные",
                Self::Winds => "Духовые",
                Self::Vocals => "Вокал",
                Self::Organ => "Орган",
                Self::Other => "Инструмент",
            },
            DeDe => match self {
                Self::Keys => "Tasteninstrumente",
                Self::Bass => "Bass",
                Self::Guitar => "Gitarre",
                Self::Drums => "Schlagzeug",
                Self::Strings => "Streicher",
                Self::Winds => "Bläser",
                Self::Vocals => "Gesang",
                Self::Organ => "Orgel",
                Self::Other => "Instrument",
            },
        }
    }
}

/// 一件"可以一键换上去"的候选音源。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    /// 清单里的包 id。
    pub id: String,
    /// 显示名（按钮上就是它）。
    pub name: String,
    /// **可存进工程**的路径（`assets/samples/<目录>/<sfz>`）。
    pub path: String,
    /// 本地是否已经有了（`true` = 点了立刻能响；`false` = 还要先下载）。
    pub installed: bool,
    /// 清单登记的全部文件字节数（`BuiltinSound.total_bytes`；`0` = 未知）。
    /// T-FIX-2016042：下载建议要在弹窗里显示大小，数据从这里来。
    pub total_bytes: u64,
}

/// 按轨名 + 路径猜乐器大类。
#[must_use]
pub fn infer_kind(track_name: &str, path: &str) -> Kind {
    let probe = format!("{track_name} {}", file_stem(path)).to_lowercase();
    const RULES: &[(Kind, &[&str])] = &[
        (Kind::Bass, &["bass", "贝斯", "贝司", "低音吉他"]),
        (
            Kind::Drums,
            &["drum", "kick", "snare", "perc", "鼓", "打击", "军鼓"],
        ),
        (
            Kind::Guitar,
            &["guitar", "banjo", "ganjo", "吉他", "吉它", "班卓"],
        ),
        (
            Kind::Keys,
            &[
                "piano", "keys", "kalimba", "celesta", "琴键", "钢琴", "电钢", "键盘",
            ],
        ),
        (
            Kind::Strings,
            &[
                "cello", "violin", "viola", "bass", "harp", "erhu", "zither", "sitar", "提琴",
                "大提", "小提", "中提", "二胡", "竖琴", "古筝", "琵琶", "弦",
            ],
        ),
        (
            Kind::Winds,
            &[
                "sax",
                "flute",
                "pipe",
                "oboe",
                "clarinet",
                "trumpet",
                "accordion",
                "brass",
                "萨克斯",
                "萨克斯风",
                "笛",
                "管",
                "小号",
                "手风琴",
                "唢呐",
            ],
        ),
        (
            Kind::Vocals,
            &[
                "vocal", "voice", "choir", "sing", "人声", "主唱", "和声", "帮腔", "合唱",
            ],
        ),
        (Kind::Organ, &["organ", "hammond", "风琴", "管风琴"]),
    ];
    for (kind, words) in RULES {
        if words.iter().any(|word| probe.contains(word)) {
            return *kind;
        }
    }
    Kind::Other
}

/// 文件名主干（`samples/bass/ebass_rel.sfz` ⇒ `ebass_rel`）。
fn file_stem(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let name = normalized.rsplit('/').next().unwrap_or_default();
    name.strip_suffix(".sfz").unwrap_or(name).to_owned()
}

struct ScanIndex {
    squashed_dirs: std::collections::BTreeMap<String, Vec<String>>,
    sfz_complete: std::collections::BTreeMap<std::path::PathBuf, bool>,
}

impl ScanIndex {
    fn new(library_root: &Path) -> Self {
        let mut squashed_dirs: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        let builtin_root = crate::sfz_load::repo_root().join("assets/samples");
        for root in [library_root.to_path_buf(), builtin_root] {
            let entries = ok_or_continue!(std::fs::read_dir(&root));
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                squashed_dirs.entry(squashed(&name)).or_default().push(name);
            }
        }
        Self {
            squashed_dirs,
            sfz_complete: std::collections::BTreeMap::new(),
        }
    }

    fn sfz_bytes_complete(&mut self, path: &Path) -> bool {
        if let Some(&cached) = self.sfz_complete.get(path) {
            return cached;
        }
        let ok = sfz_bytes_complete(path);
        self.sfz_complete.insert(path.to_path_buf(), ok);
        ok
    }
}

/// 按"同类优先、已装优先、体积轻优先"挑至多 `limit` 件候选。
#[must_use]
pub fn suggest(
    sounds: &[BuiltinSound],
    kind: Kind,
    roots: SfzRoots<'_>,
    limit: usize,
) -> Vec<Suggestion> {
    let library_root = roots
        .library_root
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(crate::samples::library_root);
    let mut index = ScanIndex::new(&library_root);
    suggest_with_index(sounds, kind, roots, limit, &mut index)
}

fn suggest_with_index(
    sounds: &[BuiltinSound],
    kind: Kind,
    roots: SfzRoots<'_>,
    limit: usize,
    index: &mut ScanIndex,
) -> Vec<Suggestion> {
    let mut candidates: Vec<(Suggestion, u64)> = sounds
        .iter()
        .filter(|sound| match kind.category() {
            Some(category) => sound.category == category,
            None => true,
        })
        .filter_map(|sound| {
            let (path, installed) = candidate_path_indexed(sound, roots, index)?;
            Some((
                Suggestion {
                    id: sound.id.clone(),
                    name: sound.name.clone(),
                    path,
                    installed,
                    total_bytes: sound.total_bytes,
                },
                sound.total_bytes,
            ))
        })
        .collect();
    candidates.sort_by(|left, right| {
        right
            .0
            .installed
            .cmp(&left.0.installed)
            .then(left.1.cmp(&right.1))
            .then(left.0.id.cmp(&right.0.id))
    });
    candidates
        .into_iter()
        .take(limit)
        .map(|(suggestion, _)| suggestion)
        .collect()
}

/// SFZ 解得开**还不够**：里面 `sample=` 引用的字节也得在盘上。
/// #26：进程级去重并限流日志输出（最多打印前 5 条明细 + 1 条汇总），避免 2s 周期扫描刷爆 stderr。
fn sfz_bytes_complete(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    match missing_samples_in(path).as_slice() {
        [] => true,
        [first, ..] => {
            static REPORTED: std::sync::OnceLock<
                std::sync::Mutex<std::collections::BTreeSet<std::path::PathBuf>>,
            > = std::sync::OnceLock::new();
            const MAX_DETAILED: usize = 5;
            if let Ok(mut seen) = REPORTED
                .get_or_init(|| std::sync::Mutex::new(std::collections::BTreeSet::new()))
                .lock()
                && seen.insert(path.to_path_buf())
            {
                let count = seen.len();
                if count <= MAX_DETAILED {
                    eprintln!(
                        "[yeban-app] 音源候选装得不完整：`{}` 缺 `{}`（{}；首个原因）",
                        path.display(),
                        first.sample,
                        first.detail
                    );
                } else if count == MAX_DETAILED + 1 {
                    eprintln!(
                        "[yeban-app] 音源候选缺样本告警已超 {MAX_DETAILED} 条，其余同类候选将静默去重不再刷屏"
                    );
                }
            }
            false
        }
    }
}

fn candidate_path_indexed(
    sound: &BuiltinSound,
    roots: SfzRoots<'_>,
    index: &mut ScanIndex,
) -> Option<(String, bool)> {
    if sound.sfz.trim().is_empty() {
        return None;
    }
    let sfz_norm = sound.sfz.replace('\\', "/");
    let expected = format!("assets/samples/{}/{}", sound.id, sfz_norm);
    if let Ok(resolved) = crate::sfz_load::resolve_sampler_path(&expected, roots) {
        return Some((expected, index.sfz_bytes_complete(&resolved)));
    }
    let key = squashed(&sound.id);
    let names = index.squashed_dirs.get(&key).cloned().unwrap_or_default();
    for name in names {
        let path = format!("assets/samples/{name}/{sfz_norm}");
        if let Ok(resolved) = crate::sfz_load::resolve_sampler_path(&path, roots) {
            return Some((path, index.sfz_bytes_complete(&resolved)));
        }
    }
    Some((expected, false))
}

/// 一件清单条目在**本机**能解析到的路径（`None` = 连解析都过不了，不能推荐）。
fn candidate_path(
    sound: &BuiltinSound,
    library_root: &std::path::Path,
    roots: SfzRoots<'_>,
) -> Option<(String, bool)> {
    let mut index = ScanIndex::new(library_root);
    candidate_path_indexed(sound, roots, &mut index)
}

/// 某个清单包**此刻**在本机能解析到的 `.sfz` 路径（`None` = 还没装 / 装得不完整）。
#[must_use]
pub fn installed_path(pack_id: &str, roots: SfzRoots<'_>) -> Option<String> {
    let sounds = builtin_sounds_cached().ok()?;
    let sound = sounds
        .iter()
        .find(|sound| sound.id == pack_id)
        .or_else(|| {
            let target = squashed(pack_id);
            sounds.iter().find(|sound| squashed(&sound.id) == target)
        })?;
    let library_root = roots
        .library_root
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(crate::samples::library_root);
    match candidate_path(sound, &library_root, roots) {
        Some((path, true)) => Some(path),
        _ => None,
    }
}

struct UsablePacksCache {
    key: (std::path::PathBuf, Option<(u64, u128)>),
    checked_at: std::time::Instant,
    ids: std::sync::Arc<std::collections::HashSet<String>>,
}

static USABLE_PACKS_CACHE: std::sync::Mutex<Option<UsablePacksCache>> = std::sync::Mutex::new(None);
const USABLE_PACKS_TTL: std::time::Duration = std::time::Duration::from_secs(2);
static USABLE_PACKS_REFRESH_IN_FLIGHT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// 后台算完「可用内置包」后的唤醒钩子（T-FIX-2019609）：音源管理面板注册它，
/// 冷缓存先以空标记播出、算完再经排空重播，标记增量填充而不是冻住首帧。
pub type UsablePacksWakeHook = std::sync::Arc<dyn Fn() + Send + Sync>;
static USABLE_PACKS_WAKE: std::sync::Mutex<Option<UsablePacksWakeHook>> =
    std::sync::Mutex::new(None);

/// 注册后台计算完成后的唤醒钩子（后注册者覆盖先注册者；生产只有一个面板）。
pub fn set_usable_packs_wake_hook(hook: UsablePacksWakeHook) {
    let mut guard = USABLE_PACKS_WAKE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = Some(hook);
}

fn wake_usable_packs() {
    let hook = USABLE_PACKS_WAKE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    if let Some(hook) = hook {
        hook();
    }
}

/// 在后台线程重算「可用内置包」并写入缓存（单飞；已在飞时直接返回）。
/// 算完唤醒已注册的面板排空。线程启动失败响亮记日志，绝不静默。
fn spawn_usable_packs_refresh(library_root: std::path::PathBuf) {
    if USABLE_PACKS_REFRESH_IN_FLIGHT
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("yeban-usable-packs".to_owned())
        .spawn(move || {
            struct ResetGuard;
            impl Drop for ResetGuard {
                fn drop(&mut self) {
                    USABLE_PACKS_REFRESH_IN_FLIGHT
                        .store(false, std::sync::atomic::Ordering::Release);
                }
            }
            let _reset = ResetGuard;
            let stamp = crate::samples::stamp_signature();
            let bg_now = std::time::Instant::now();
            let key = (library_root.clone(), stamp);
            {
                let mut guard = USABLE_PACKS_CACHE
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(cached) = guard.as_mut()
                    && cached.key == key
                {
                    cached.checked_at = bg_now;
                    return;
                }
            }
            let fresh = std::sync::Arc::new(compute_usable_builtin_pack_ids(
                &library_root,
                SfzRoots::none(),
            ));
            {
                let mut guard = USABLE_PACKS_CACHE
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *guard = Some(UsablePacksCache {
                    key,
                    checked_at: bg_now,
                    ids: fresh,
                });
            }
            wake_usable_packs();
        });
    if let Err(error) = spawned {
        USABLE_PACKS_REFRESH_IN_FLIGHT.store(false, std::sync::atomic::Ordering::Release);
        crate::etr!("[yeban-app] 可用音源包后台扫描线程启动失败：{}", error);
    }
}

/// 安装或删除音源包后主动清掉“已可用内置包”缓存，保证下一次查询立即反映最新磁盘状态。
pub fn invalidate_usable_pack_cache() {
    let mut guard = USABLE_PACKS_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = None;
}

/// 查询单个内置包是否可用（复用短 TTL 缓存，O(1) 查表，不克隆整张集合，TTL 到期后后台异步刷新）。
#[must_use]
pub fn is_builtin_pack_usable(pack_id: &str) -> bool {
    usable_builtin_pack_ids_shared(SfzRoots::none()).contains(pack_id)
}

/// 一次性批量计算当前本机“已完整可用”的内置包 ID 集合（共享 `Arc` + 短 TTL + 过期后台刷新），
/// 避免在音源搜索框逐字过滤时触发 UI 线程磁盘 `stat`/`read_dir` 或整表 `HashSet<String>` 克隆。
#[must_use]
pub fn usable_builtin_pack_ids_shared(
    roots: SfzRoots<'_>,
) -> std::sync::Arc<std::collections::HashSet<String>> {
    const STAT_TTL: std::time::Duration = USABLE_PACKS_TTL;
    let library_root = roots
        .library_root
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(crate::samples::library_root);
    let now = std::time::Instant::now();
    let use_cache = roots.project_dir.is_none() && roots.library_root.is_none();
    if use_cache {
        let guard = USABLE_PACKS_CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cached) = guard.as_ref()
            && cached.key.0 == library_root
        {
            let ids = std::sync::Arc::clone(&cached.ids);
            let stale = now.duration_since(cached.checked_at) >= STAT_TTL;
            drop(guard);
            if stale {
                spawn_usable_packs_refresh(library_root);
            }
            return ids;
        }
        drop(guard);
        let stamp = crate::samples::stamp_signature();
        let key = (library_root.clone(), stamp);
        let ids = std::sync::Arc::new(compute_usable_builtin_pack_ids(&library_root, roots));
        let mut guard = USABLE_PACKS_CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(UsablePacksCache {
            key,
            checked_at: now,
            ids: std::sync::Arc::clone(&ids),
        });
        return ids;
    }
    std::sync::Arc::new(compute_usable_builtin_pack_ids(&library_root, roots))
}

/// 非阻塞读数（T-FIX-2019609）：给 UI 发布路径用，**绝不在调用线程同步扫描**。
/// 有缓存（新旧皆可）立即返回，过期则后台刷新；冷缓存返回空集并后台计算，
/// 算完经 [`set_usable_packs_wake_hook`] 唤醒面板重播（标记增量填充）。
/// 决策路径（智能下载计划等）仍走 [`usable_builtin_pack_ids_shared`] 的同步语义，
/// 不得拿这里的冷空集误判已装包需要重下。
#[must_use]
pub fn usable_builtin_pack_ids_nonblocking() -> std::sync::Arc<std::collections::HashSet<String>> {
    let library_root = crate::samples::library_root();
    let now = std::time::Instant::now();
    let cached = {
        let guard = USABLE_PACKS_CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .as_ref()
            .filter(|cached| cached.key.0 == library_root)
            .map(|cached| {
                (
                    std::sync::Arc::clone(&cached.ids),
                    now.duration_since(cached.checked_at) >= USABLE_PACKS_TTL,
                )
            })
    };
    match cached {
        Some((ids, stale)) => {
            if stale {
                spawn_usable_packs_refresh(library_root);
            }
            ids
        }
        None => {
            spawn_usable_packs_refresh(library_root);
            std::sync::Arc::new(std::collections::HashSet::new())
        }
    }
}

/// 一次性批量计算当前本机“已完整可用”的内置包 ID 集合（单次 `ScanIndex` + 短 TTL 缓存）。
#[must_use]
pub fn usable_builtin_pack_ids(roots: SfzRoots<'_>) -> std::collections::HashSet<String> {
    if roots.project_dir.is_none() && roots.library_root.is_none() {
        (*usable_builtin_pack_ids_shared(roots)).clone()
    } else {
        let library_root = roots
            .library_root
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(crate::samples::library_root);
        compute_usable_builtin_pack_ids(&library_root, roots)
    }
}

fn compute_usable_builtin_pack_ids(
    library_root: &std::path::Path,
    roots: SfzRoots<'_>,
) -> std::collections::HashSet<String> {
    let Ok(sounds) = builtin_sounds_cached() else {
        return std::collections::HashSet::new();
    };
    let mut index = ScanIndex::new(library_root);
    let mut usable = std::collections::HashSet::new();
    for sound in sounds {
        if matches!(
            candidate_path_indexed(sound, roots, &mut index),
            Some((_, true))
        ) {
            usable.insert(sound.id.clone());
        }
    }
    usable
}

/// 每条轨最多给几个"换成这件"候选（用户在救援面板里一眼扫完的上限）。
pub const SUGGESTION_LIMIT: usize = 3;

/// 一份**解得开的** SFZ 里读不到的样本（逐条 `sample=` 原文 ＋ 路径 ＋ 理由）。
fn missing_samples_in(sfz_path: &Path) -> Vec<MissingSample> {
    let Ok((_, instrument)) = crate::sfz_load::load_sfz_with_instrument(sfz_path, None, 48_000.0)
    else {
        return vec![MissingSample {
            sample: format!("SFZ 解析失败: {}", sfz_path.display()),
            path: sfz_path.display().to_string(),
            reason: SampleReadFailure::Unreadable,
            detail: "SFZ 解析失败（未进入样本解码）".to_owned(),
        }];
    };
    let table = match crate::sfz_load::build_region_samples(&instrument, sfz_path) {
        Ok(table) => table,
        Err(error) => {
            return vec![MissingSample {
                sample: format!("SFZ 样本表装载失败: {error}"),
                path: sfz_path.display().to_string(),
                reason: SampleReadFailure::Unreadable,
                detail: error.to_string(),
            }];
        }
    };
    let mut samples = table.missing_reasons;
    for (sample, reason) in table.missing {
        if !samples.iter().any(|detail| detail.sample == sample) {
            samples.push(MissingSample {
                path: missing_sample_expected_path(sfz_path, &sample),
                sample,
                reason: SampleReadFailure::Unreadable,
                detail: format!("未知原因（上游未提供）：{reason}"),
            });
        }
    }
    samples
}

/// 缺失音源扫描所需的轻量轨道摘要（免去向后台线程深拷贝整份 `YebanProjectV1`）。
#[derive(Clone, Debug)]
pub struct SamplerTrackSpec {
    /// 显示轨序（0-based）。
    pub track_index: i32,
    /// 轨名。
    pub track_name: String,
    /// 采样器 SFZ 路径。
    pub sampler_path: String,
    /// 打开工程时的内嵌 SFZ/样本快照（`None` = 无内嵌能力/未提供）。
    pub embedded: Option<crate::sfz_load::EmbeddedSfzSnapshot>,
}

/// 从工程借用中提取轻量采样器轨道摘要列表。
#[must_use]
pub fn extract_sampler_tracks(project: &yeban_model::YebanProjectV1) -> Vec<SamplerTrackSpec> {
    extract_sampler_tracks_with_snapshot(project, None)
}

/// 带内嵌快照的轨道摘要提取（GUI 打开/切换工程用：内嵌优先于外部磁盘路径）。
#[must_use]
pub fn extract_sampler_tracks_with_snapshot(
    project: &yeban_model::YebanProjectV1,
    snapshot: Option<&crate::sfz_load::EmbeddedSfzSnapshot>,
) -> Vec<SamplerTrackSpec> {
    let mut specs = Vec::new();
    for (index, id) in project.display_track_ids().iter().enumerate() {
        let track = some_or_continue!(project.tracks.get(id));
        let binding = some_or_continue!(track.sampler.as_ref());
        if binding.path.trim().is_empty() {
            continue;
        }
        specs.push(SamplerTrackSpec {
            track_index: i32::try_from(index).unwrap_or(0),
            track_name: track.name.clone(),
            sampler_path: binding.path.clone(),
            embedded: snapshot.cloned(),
        });
    }
    specs
}

/// 「选择本地 SFZ」选定后的可播放性拒绝原因（与 MCP load_sfz 的
/// `sfzNoRegions`/缺样本判定同口径，⛔ 不把 0-region 或样本缺失当成功）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalSfzReject {
    /// SFZ 文本合法但没有可发声的 `<region>`（空文件/垃圾文本/只有头段）。
    NoRegions,
    /// SFZ 引用的样本在磁盘上找不到（逐条 `sample=` 原文展示名）。
    MissingSamples(Vec<String>),
    /// 读取/语法层失败，附原错误。
    Unloadable(String),
}

impl LocalSfzReject {
    /// 当前界面语言下的原因短语（供红色 toast 与测试断言）。
    #[must_use]
    pub fn reason_in(&self, lang: Language) -> String {
        match self {
            Self::NoRegions => {
                crate::l9!(lang; "文件不含任何可发声的 <region>（0 regions）".to_string(); "the file has no playable <region> (0 regions)".to_string(); "le fichier ne contient aucun <region> jouable (0 regions)".to_string(); "el archivo no tiene ningún <region> reproducible (0 regions)".to_string(); "o arquivo não tem nenhum <region> tocável (0 regions)".to_string(); "再生可能な <region> がありません（0 regions）".to_string(); "재생 가능한 <region>이(가) 없습니다(0 regions)".to_string(); "в файле нет ни одного воспроизводимого <region> (0 regions)".to_string(); "die Datei enthält keine spielbare <region> (0 regions)".to_string())
            }
            Self::MissingSamples(samples) => {
                let separator = match lang {
                    Language::ZhCn | Language::JaJp => "、",
                    _ => ", ",
                };
                let names = samples.join(separator);
                crate::l9!(lang; format!("缺少 {} 个引用样本：{names}", samples.len()); format!("{} referenced sample(s) are missing: {names}", samples.len()); format!("{} échantillon(s) référencé(s) manquant(s) : {names}", samples.len()); format!("faltan {} muestra(s) referenciada(s): {names}", samples.len()); format!("{} amostra(s) referenciada(s) ausente(s): {names}", samples.len()); format!("参照サンプルが {} 件欠落しています：{names}", samples.len()); format!("참조 샘플 {}개가 누락되었습니다: {names}", samples.len()); format!("отсутствует {} указанных сэмплов: {names}", samples.len()); format!("{} referenzierte Samples fehlen: {names}", samples.len()))
            }
            Self::Unloadable(detail) => {
                crate::l9!(lang; format!("文件无法装载：{detail}"); format!("the file cannot be loaded: {detail}"); format!("le fichier ne peut pas être chargé : {detail}"); format!("no se puede cargar el archivo: {detail}"); format!("não foi possível carregar o arquivo: {detail}"); format!("ファイルを読み込めません：{detail}"); format!("파일을 불러올 수 없습니다: {detail}"); format!("файл не удаётся загрузить: {detail}"); format!("die Datei kann nicht geladen werden: {detail}"))
            }
        }
    }
}

/// 提交 SFZ 绑定前的唯一可播放性校验入口（「选择本地 SFZ」与音源库
/// 「用到当前轨」共用）：复用权威 `load_sfz_adapted`（与 MCP `load_sfz`
/// 同源的 0-region/语法/包含展开校验）并拒绝引用缺失样本的 SFZ。
pub fn validate_local_sfz(path: &Path) -> Result<(), LocalSfzReject> {
    let (report, _instrument) = match crate::sfz_load::load_sfz_adapted(path, None, 48_000.0, None)
    {
        Ok(loaded) => loaded,
        Err(crate::sfz_load::SfzLoadError::Parse(message)) if message.contains("0 regions") => {
            return Err(LocalSfzReject::NoRegions);
        }
        Err(error) => return Err(LocalSfzReject::Unloadable(error.to_string())),
    };
    let missing: Vec<String> = report
        .missing_samples
        .iter()
        .map(MissingSample::display_name)
        .collect();
    if !missing.is_empty() {
        return Err(LocalSfzReject::MissingSamples(missing));
    }
    Ok(())
}

/// 基于轻量轨道摘要收集"绑了 SFZ 但本地解析不到"的轨道。
#[must_use]
pub fn collect_from_specs(
    specs: &[SamplerTrackSpec],
    project_dir: Option<&Path>,
) -> Vec<MissingSound> {
    if specs.is_empty() {
        return Vec::new();
    }
    let roots = match project_dir {
        Some(dir) => SfzRoots::under_project(dir),
        None => SfzRoots::none(),
    };
    let catalog: Option<Vec<BuiltinSound>> = load_builtin_sounds().ok();
    let library_root = roots
        .library_root
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(crate::samples::library_root);
    let mut scan_index: Option<ScanIndex> = None;
    let mut sfz_samples_cache: std::collections::BTreeMap<std::path::PathBuf, Vec<MissingSample>> =
        std::collections::BTreeMap::new();
    let mut suggestions_cache: std::collections::BTreeMap<u8, Vec<Suggestion>> =
        std::collections::BTreeMap::new();
    let mut missing = Vec::new();
    for spec in specs {
        // 内嵌优先：绑定登记在 embedded_samples 时，只认快照里的 SFZ+样本，
        // 外部原文件改名/缺失不得触发误报；内嵌自身缺失则按同一缺失判定响亮列出。
        let embedded_status = spec
            .embedded
            .as_ref()
            .and_then(|snapshot| snapshot.embedded_status(&spec.sampler_path));
        let missing_samples = match embedded_status {
            Some(crate::sfz_load::EmbeddedSfzStatus::Complete) => continue,
            Some(crate::sfz_load::EmbeddedSfzStatus::Missing(samples)) => samples,
            None => {
                let resolved = crate::sfz_load::resolve_sampler_path(&spec.sampler_path, roots);
                let missing_samples = match &resolved {
                    Ok(sfz_path) if sfz_path.is_file() => sfz_samples_cache
                        .entry(sfz_path.clone())
                        .or_insert_with(|| missing_samples_in(sfz_path))
                        .clone(),
                    Ok(_) | Err(_) => Vec::new(),
                };
                match &resolved {
                    Ok(sfz_path) if sfz_path.is_file() && missing_samples.is_empty() => continue,
                    _ => {}
                }
                missing_samples
            }
        };
        let (pack_id, pack_name, pack_total_bytes) = catalog
            .as_ref()
            .and_then(|sounds| match_by_path(sounds, &spec.sampler_path))
            .map_or((None, None, None), |sound| {
                (
                    Some(sound.id.clone()),
                    Some(sound.name.clone()),
                    Some(sound.total_bytes),
                )
            });
        let kind = infer_kind(&spec.track_name, &spec.sampler_path);
        let suggestions = catalog.as_ref().map_or_else(Vec::new, |sounds| {
            let kind_key = kind as u8;
            if let Some(cached) = suggestions_cache.get(&kind_key) {
                return cached.clone();
            }
            let idx = scan_index.get_or_insert_with(|| ScanIndex::new(&library_root));
            let computed = suggest_with_index(sounds, kind, roots, SUGGESTION_LIMIT, idx);
            suggestions_cache.insert(kind_key, computed.clone());
            computed
        });
        missing.push(MissingSound {
            track_index: spec.track_index,
            track_name: spec.track_name.clone(),
            path: spec.sampler_path.clone(),
            missing_samples,
            pack_id,
            pack_name,
            pack_total_bytes,
            kind,
            suggestions,
        });
    }
    missing
}

/// 收集"绑了 SFZ 但本地解析不到"的轨道。
#[must_use]
pub fn collect(
    project: &yeban_model::YebanProjectV1,
    project_dir: Option<&Path>,
) -> Vec<MissingSound> {
    collect_with_snapshot(project, project_dir, None)
}

/// 带内嵌快照的缺失扫描（`collect` 的内嵌优先版本）。
#[must_use]
pub fn collect_with_snapshot(
    project: &yeban_model::YebanProjectV1,
    project_dir: Option<&Path>,
    snapshot: Option<&crate::sfz_load::EmbeddedSfzSnapshot>,
) -> Vec<MissingSound> {
    let specs = extract_sampler_tracks_with_snapshot(project, snapshot);
    collect_from_specs(&specs, project_dir)
}

/// 路径 ⇒ 清单条目。
#[must_use]
pub fn match_by_path<'a>(sounds: &'a [BuiltinSound], path: &str) -> Option<&'a BuiltinSound> {
    let normalized = path.replace('\\', "/");
    let trimmed = normalized
        .strip_prefix("assets/samples/")
        .unwrap_or(&normalized);
    let first = trimmed.split('/').next().unwrap_or_default();
    if let Some(found) = sounds.iter().find(|sound| sound.id == first) {
        return Some(found);
    }
    for segment in normalized.split('/') {
        if let Some(found) = sounds.iter().find(|sound| sound.id == segment) {
            return Some(found);
        }
    }
    let stem = Path::new(&normalized)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    let stem_key = squashed(stem);
    if stem_key.is_empty() {
        return None;
    }
    sounds.iter().find(|sound| {
        let id_key = squashed(&sound.id);
        let name_key = squashed(&sound.name);
        id_key.contains(&stem_key) || name_key.contains(&stem_key)
    })
}

/// 只留字母数字并转小写：`SalamanderGrandPiano` ⇒ `salamandergrandpiano`，
fn squashed(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// 缺失集合指纹（T-FIX-2019555）：用户点「先不管」后，同一工程只有缺失
/// 集合变化才再弹面板。指纹只由缺失事实决定——每条音源路径与其缺失样本
/// 的期望路径——与轨序、轨名、建议无关；排序后 FNV-1a，跨版本稳定
/// （不用 `DefaultHasher`，其算法不保证跨 Rust 版本不变）。
#[must_use]
pub fn missing_set_fingerprint(items: &[MissingSound]) -> String {
    let mut facts: Vec<String> = Vec::new();
    for item in items {
        facts.push(item.path.clone());
        for sample in &item.missing_samples {
            facts.push(sample.path.clone());
        }
    }
    facts.sort();
    facts.dedup();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for fact in &facts {
        for byte in fact.bytes().chain(std::iter::once(0xff)) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str, samples: &[&str]) -> MissingSound {
        MissingSound {
            track_index: 0,
            track_name: "轨".to_owned(),
            path: path.to_owned(),
            missing_samples: samples
                .iter()
                .map(|sample| MissingSample {
                    sample: (*sample).to_owned(),
                    path: (*sample).to_owned(),
                    reason: SampleReadFailure::NotFound,
                    detail: String::new(),
                })
                .collect(),
            pack_id: None,
            pack_name: None,
            pack_total_bytes: None,
            kind: Kind::Keys,
            suggestions: Vec::new(),
        }
    }

    /// T-FIX-2019555：指纹顺序无关，集合变化（增/减/换样本）指纹必变。
    #[test]
    fn missing_set_fingerprint_is_order_free_and_set_sensitive() {
        let a = item("/sounds/a.sfz", &["/sounds/a1.wav"]);
        let b = item("/sounds/b.sfz", &[]);
        assert_eq!(
            missing_set_fingerprint(&[a.clone(), b.clone()]),
            missing_set_fingerprint(&[b.clone(), a.clone()]),
            "轨序不改变缺失集合，指纹必须相同"
        );
        assert_ne!(
            missing_set_fingerprint(std::slice::from_ref(&a)),
            missing_set_fingerprint(&[a.clone(), b]),
            "多缺一件音源，集合变化，指纹必须变"
        );
        assert_ne!(
            missing_set_fingerprint(&[a]),
            missing_set_fingerprint(&[item("/sounds/a.sfz", &["/sounds/a2.wav"])]),
            "缺失样本变化，集合变化，指纹必须变"
        );
        assert_eq!(
            missing_set_fingerprint(&[]),
            missing_set_fingerprint(&[]),
            "空集指纹稳定"
        );
    }
}
