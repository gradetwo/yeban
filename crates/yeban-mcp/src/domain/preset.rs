//! 夜半原生预制（设计稿 §1/§2/§5）的 MCP 领域面：工厂预制登记、

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde_json::{Map, Value};

use yeban_model::ids::bounded_echo;
use yeban_model::preset::{
    CUSTOM_SFZ_INSTRUMENT_SLUG, PRESET_MAX_BYTES, Preset, PresetConvolution, PresetMix,
    PresetReverb, PresetScope, PresetSend, TrackPresetSnapshot, default_preset_id_for_instrument,
    effect_param_pairs, embedded_entry_name, instrument_sfz_path, legacy_user_preset_library_dir,
    preset_id_from_embedded_entry, slug_for_sfz_path, strip_param_pairs, user_preset_library_dir,
    validate_preset_id,
};
use yeban_model::{
    AutomationTarget, DeviceDefinition, DeviceKind, EntityId, LaneChainDef, MacroMapping,
    MacroParameter, Op, ParameterValue, RoutingKind, TrackPresetState, TrackV3, YebanProjectV1,
};

use super::error::{Fault, from_model};
use super::ids::deterministic_id;
use super::view::ListSort;
use crate::locale::{Locale, Msg};

/// 预制管理的设备名前缀：预制写进设备链的设备一律以此前缀开头，
pub const PRESET_DEVICE_PREFIX: &str = "Preset: ";

/// 六类应用开关（设计稿 §2.5）：`instrument` / `strip` / `effects` / `sends` / `macros` / `mix`。
pub const PRESET_CATEGORIES: [&str; 6] =
    ["instrument", "strip", "effects", "sends", "macros", "mix"];

/// 预制效果段落（名称 + 参数对），供 apply/bypass 共用同一布局口径。
type EffectSection = (&'static str, Option<Vec<(String, f32)>>);

/// 工厂预制已声明的样本路径索引（由 `declared_sample_paths` 对仓库内
/// 预制文件扫描并落盘为静态清单，缺失即报错）。
const DECLARED_PRESET_SAMPLES_JSON: &str = include_str!("../../data/declared-preset-samples.json");

static DECLARED_PRESET_SAMPLES: LazyLock<BTreeMap<String, Vec<String>>> = LazyLock::new(|| {
    serde_json::from_str(DECLARED_PRESET_SAMPLES_JSON)
        .expect("内置 declared-preset-samples.json 必须是合法的 string→string[] 映射")
});

fn embedded_declared_samples(instrument_sfz: &str) -> Option<&'static [String]> {
    DECLARED_PRESET_SAMPLES
        .get(instrument_sfz)
        .map(|samples| samples.as_slice())
}

/// 工厂预制登记：标识 → 仓库 `assets/presets/` 里的 JSON（编译期内嵌；目录与登记的对账见判据 `factory_preset_registry_matches_assets_dir`）。
const FACTORY_PRESETS: [(&str, &str); 279] = [
    // 18 件内置零下载音源（PolySynth x9 + Modal x5 + DrumMachine x4）
    (
        "sys:yeban-synth:warm-analog-pad",
        include_str!("../../../../assets/presets/synth-warm-analog-pad.json"),
    ),
    (
        "sys:yeban-synth:hollow-lead",
        include_str!("../../../../assets/presets/synth-hollow-lead.json"),
    ),
    (
        "sys:yeban-synth:warm-organ",
        include_str!("../../../../assets/presets/synth-warm-organ.json"),
    ),
    (
        "sys:yeban-synth:fm-bell",
        include_str!("../../../../assets/presets/synth-fm-bell.json"),
    ),
    (
        "sys:yeban-synth:glass-pluck",
        include_str!("../../../../assets/presets/synth-glass-pluck.json"),
    ),
    (
        "sys:yeban-synth:sub-bass",
        include_str!("../../../../assets/presets/synth-sub-bass.json"),
    ),
    (
        "sys:yeban-synth:supersaw-lead",
        include_str!("../../../../assets/presets/synth-supersaw-lead.json"),
    ),
    (
        "sys:yeban-synth:acid-bass",
        include_str!("../../../../assets/presets/synth-acid-bass.json"),
    ),
    (
        "sys:yeban-synth:warm-ep",
        include_str!("../../../../assets/presets/synth-warm-ep.json"),
    ),
    (
        "sys:yeban-modal:plucked-string",
        include_str!("../../../../assets/presets/modal-plucked-string.json"),
    ),
    (
        "sys:yeban-modal:marimba-bar",
        include_str!("../../../../assets/presets/modal-marimba-bar.json"),
    ),
    (
        "sys:yeban-modal:concert-timpani",
        include_str!("../../../../assets/presets/modal-concert-timpani.json"),
    ),
    (
        "sys:yeban-modal:glass-plate",
        include_str!("../../../../assets/presets/modal-glass-plate.json"),
    ),
    (
        "sys:yeban-modal:pluck-harp",
        include_str!("../../../../assets/presets/modal-pluck-harp.json"),
    ),
    // 内置合成鼓机（yeban-drums，4 件，零下载开箱即用）
    (
        "sys:yeban-drums:drums-808-trap",
        include_str!("../../../../assets/presets/drums-808-trap.json"),
    ),
    (
        "sys:yeban-drums:drums-909-techno",
        include_str!("../../../../assets/presets/drums-909-techno.json"),
    ),
    (
        "sys:yeban-drums:drums-lofi-dusty",
        include_str!("../../../../assets/presets/drums-lofi-dusty.json"),
    ),
    (
        "sys:yeban-drums:drums-pop-punchy",
        include_str!("../../../../assets/presets/drums-pop-punchy.json"),
    ),
    // 30 件已登记 SFZ 乐器
    (
        "sys:salamander-grand:piano-warm-room",
        include_str!("../../../../assets/presets/piano-warm-room.json"),
    ),
    (
        "sys:karoryfer-bigcat-cello:cello-warm-hall",
        include_str!("../../../../assets/presets/cello-warm-hall.json"),
    ),
    (
        "sys:freepats-spanish-classical-guitar:guitar-warm-room",
        include_str!("../../../../assets/presets/guitar-warm-room.json"),
    ),
    (
        "sys:ixox-flute:flute-airy-hall",
        include_str!("../../../../assets/presets/flute-airy-hall.json"),
    ),
    (
        "sys:karoryfer-bear-sax:sax-warm-room",
        include_str!("../../../../assets/presets/sax-warm-room.json"),
    ),
    (
        "sys:karoryfer-big-rusty-drums:drums-punchy-room",
        include_str!("../../../../assets/presets/drums-punchy-room.json"),
    ),
    (
        "sys:aliexpress-erhu:erhu-silk-hall",
        include_str!("../../../../assets/presets/erhu-silk-hall.json"),
    ),
    (
        "sys:body-percussion:body-perc-tight-room",
        include_str!("../../../../assets/presets/body-perc-tight-room.json"),
    ),
    (
        "sys:cithara-barbarica:cithara-ancient-hall",
        include_str!("../../../../assets/presets/cithara-ancient-hall.json"),
    ),
    (
        "sys:discord-gm-sitar:sitar-shimmer-hall",
        include_str!("../../../../assets/presets/sitar-shimmer-hall.json"),
    ),
    (
        "sys:dsmolken-double-bass:double-bass-warm-hall",
        include_str!("../../../../assets/presets/double-bass-warm-hall.json"),
    ),
    (
        "sys:freepats-button-accordion-hn:accordion-warm-room",
        include_str!("../../../../assets/presets/accordion-warm-room.json"),
    ),
    (
        "sys:freepats-drawbar-organ:drawbar-organ-rotary-room",
        include_str!("../../../../assets/presets/drawbar-organ-rotary-room.json"),
    ),
    (
        "sys:freepats-electric-bass-yr:electric-bass-punchy",
        include_str!("../../../../assets/presets/electric-bass-punchy.json"),
    ),
    (
        "sys:freepats-fsbs-dist2:dist-guitar-crunch-room",
        include_str!("../../../../assets/presets/dist-guitar-crunch-room.json"),
    ),
    (
        "sys:freepats-percussive-organ:percussive-organ-warm-room",
        include_str!("../../../../assets/presets/percussive-organ-warm-room.json"),
    ),
    (
        "sys:ganjo:ganjo-bright-room",
        include_str!("../../../../assets/presets/ganjo-bright-room.json"),
    ),
    (
        "sys:hungarian-zither:zither-airy-hall",
        include_str!("../../../../assets/presets/zither-airy-hall.json"),
    ),
    (
        "sys:karoryfer-272-merry-orks:merry-orks-epic-hall",
        include_str!("../../../../assets/presets/merry-orks-epic-hall.json"),
    ),
    (
        "sys:karoryfer-black-and-blue-basses:black-blue-bass-deep",
        include_str!("../../../../assets/presets/black-blue-bass-deep.json"),
    ),
    (
        "sys:karoryfer-cowsynth:cowsynth-retro-room",
        include_str!("../../../../assets/presets/cowsynth-retro-room.json"),
    ),
    (
        "sys:karoryfer-emilyguitar:emily-guitar-clean-room",
        include_str!("../../../../assets/presets/emily-guitar-clean-room.json"),
    ),
    (
        "sys:karoryfer-meatbass:meatbass-arco-hall",
        include_str!("../../../../assets/presets/meatbass-arco-hall.json"),
    ),
    (
        "sys:karoryfer-pastabass:pastabass-tight-groove",
        include_str!("../../../../assets/presets/pastabass-tight-groove.json"),
    ),
    (
        "sys:karoryfer-squidpipes:squidpipes-highland-hall",
        include_str!("../../../../assets/presets/squidpipes-highland-hall.json"),
    ),
    (
        "sys:karoryfer-string-cyborgs:string-cyborgs-cinematic-hall",
        include_str!("../../../../assets/presets/string-cyborgs-cinematic-hall.json"),
    ),
    (
        "sys:mtg-solo-sax:soprano-sax-silky-room",
        include_str!("../../../../assets/presets/soprano-sax-silky-room.json"),
    ),
    (
        "sys:vcsl:vcsl-orchestral-hall",
        include_str!("../../../../assets/presets/vcsl-orchestral-hall.json"),
    ),
    (
        "sys:virtuosity-drums-basic:virtuosity-drums-studio",
        include_str!("../../../../assets/presets/virtuosity-drums-studio.json"),
    ),
    (
        "sys:vsco2ce:vsco2ce-orchestral-hall",
        include_str!("../../../../assets/presets/vsco2ce-orchestral-hall.json"),
    ),
    // 扩展常用乐器多风格预制（55 件）
    (
        "sys:yeban-drums:drums-808-boombap",
        include_str!("../../../../assets/presets/drums-808-boombap.json"),
    ),
    (
        "sys:yeban-drums:drums-808-drill",
        include_str!("../../../../assets/presets/drums-808-drill.json"),
    ),
    (
        "sys:yeban-drums:drums-808-rnb-smooth",
        include_str!("../../../../assets/presets/drums-808-rnb-smooth.json"),
    ),
    (
        "sys:yeban-drums:drums-808-phonk",
        include_str!("../../../../assets/presets/drums-808-phonk.json"),
    ),
    (
        "sys:yeban-drums:drums-808-electro",
        include_str!("../../../../assets/presets/drums-808-electro.json"),
    ),
    (
        "sys:yeban-drums:drums-909-house",
        include_str!("../../../../assets/presets/drums-909-house.json"),
    ),
    (
        "sys:yeban-drums:drums-909-acid",
        include_str!("../../../../assets/presets/drums-909-acid.json"),
    ),
    (
        "sys:yeban-drums:drums-909-industrial",
        include_str!("../../../../assets/presets/drums-909-industrial.json"),
    ),
    (
        "sys:yeban-drums:drums-909-ukg",
        include_str!("../../../../assets/presets/drums-909-ukg.json"),
    ),
    (
        "sys:yeban-drums:drums-909-trance",
        include_str!("../../../../assets/presets/drums-909-trance.json"),
    ),
    (
        "sys:yeban-synth:reese-bass",
        include_str!("../../../../assets/presets/synth-reese-bass.json"),
    ),
    (
        "sys:yeban-synth:moog-funk-bass",
        include_str!("../../../../assets/presets/synth-moog-funk-bass.json"),
    ),
    (
        "sys:yeban-synth:fm-slap-bass",
        include_str!("../../../../assets/presets/synth-fm-slap-bass.json"),
    ),
    (
        "sys:yeban-synth:ukg-organ-bass",
        include_str!("../../../../assets/presets/synth-ukg-organ-bass.json"),
    ),
    (
        "sys:yeban-synth:wobble-sub-bass",
        include_str!("../../../../assets/presets/synth-wobble-sub-bass.json"),
    ),
    (
        "sys:yeban-synth:lofi-rhodes",
        include_str!("../../../../assets/presets/synth-lofi-rhodes.json"),
    ),
    (
        "sys:yeban-synth:funk-clavinet",
        include_str!("../../../../assets/presets/synth-funk-clavinet.json"),
    ),
    (
        "sys:yeban-synth:analog-brass-stab",
        include_str!("../../../../assets/presets/synth-analog-brass-stab.json"),
    ),
    (
        "sys:yeban-synth:dream-shoegaze-pad",
        include_str!("../../../../assets/presets/synth-dream-shoegaze-pad.json"),
    ),
    (
        "sys:yeban-synth:guitar-chorus-pluck",
        include_str!("../../../../assets/presets/synth-guitar-chorus-pluck.json"),
    ),
    (
        "sys:yeban-modal:acoustic-steel-guitar",
        include_str!("../../../../assets/presets/modal-acoustic-steel-guitar.json"),
    ),
    (
        "sys:yeban-modal:nylon-classical-guitar",
        include_str!("../../../../assets/presets/modal-nylon-classical-guitar.json"),
    ),
    (
        "sys:yeban-modal:electric-guitar-clean",
        include_str!("../../../../assets/presets/modal-electric-guitar-clean.json"),
    ),
    (
        "sys:yeban-modal:electric-guitar-crunch",
        include_str!("../../../../assets/presets/modal-electric-guitar-crunch.json"),
    ),
    (
        "sys:yeban-modal:electric-guitar-ambient",
        include_str!("../../../../assets/presets/modal-electric-guitar-ambient.json"),
    ),
    (
        "sys:yeban-modal:upright-plucked-bass",
        include_str!("../../../../assets/presets/modal-upright-plucked-bass.json"),
    ),
    (
        "sys:yeban-modal:fretless-woody-bass",
        include_str!("../../../../assets/presets/modal-fretless-woody-bass.json"),
    ),
    (
        "sys:yeban-modal:kalimba-warm-tine",
        include_str!("../../../../assets/presets/modal-kalimba-warm-tine.json"),
    ),
    (
        "sys:virtuosity-drums-basic:virtuosity-drums-funk-dry",
        include_str!("../../../../assets/presets/virtuosity-drums-funk-dry.json"),
    ),
    (
        "sys:virtuosity-drums-basic:virtuosity-drums-rock-arena",
        include_str!("../../../../assets/presets/virtuosity-drums-rock-arena.json"),
    ),
    (
        "sys:virtuosity-drums-basic:virtuosity-drums-jazz-warm",
        include_str!("../../../../assets/presets/virtuosity-drums-jazz-warm.json"),
    ),
    (
        "sys:virtuosity-drums-basic:virtuosity-drums-lofi-break",
        include_str!("../../../../assets/presets/virtuosity-drums-lofi-break.json"),
    ),
    (
        "sys:karoryfer-emilyguitar:emily-guitar-jazz-hollow",
        include_str!("../../../../assets/presets/emily-guitar-jazz-hollow.json"),
    ),
    (
        "sys:karoryfer-emilyguitar:emily-guitar-funk-strat",
        include_str!("../../../../assets/presets/emily-guitar-funk-strat.json"),
    ),
    (
        "sys:karoryfer-emilyguitar:emily-guitar-indie-chorus",
        include_str!("../../../../assets/presets/emily-guitar-indie-chorus.json"),
    ),
    (
        "sys:karoryfer-emilyguitar:emily-guitar-blues-edge",
        include_str!("../../../../assets/presets/emily-guitar-blues-edge.json"),
    ),
    (
        "sys:karoryfer-emilyguitar:emily-guitar-ambient-shimmer",
        include_str!("../../../../assets/presets/emily-guitar-ambient-shimmer.json"),
    ),
    (
        "sys:freepats-fsbs-dist2:dist-guitar-blues-overdrive",
        include_str!("../../../../assets/presets/dist-guitar-blues-overdrive.json"),
    ),
    (
        "sys:freepats-fsbs-dist2:dist-guitar-rock-rhythm",
        include_str!("../../../../assets/presets/dist-guitar-rock-rhythm.json"),
    ),
    (
        "sys:freepats-fsbs-dist2:dist-guitar-metal-tight",
        include_str!("../../../../assets/presets/dist-guitar-metal-tight.json"),
    ),
    (
        "sys:freepats-fsbs-dist2:dist-guitar-punk-raw",
        include_str!("../../../../assets/presets/dist-guitar-punk-raw.json"),
    ),
    (
        "sys:freepats-fsbs-dist2:dist-guitar-solo-lead",
        include_str!("../../../../assets/presets/dist-guitar-solo-lead.json"),
    ),
    (
        "sys:freepats-spanish-classical-guitar:guitar-fingerpick-intimate",
        include_str!("../../../../assets/presets/guitar-fingerpick-intimate.json"),
    ),
    (
        "sys:freepats-spanish-classical-guitar:guitar-pop-strum-bright",
        include_str!("../../../../assets/presets/guitar-pop-strum-bright.json"),
    ),
    (
        "sys:freepats-spanish-classical-guitar:guitar-lofi-vintage",
        include_str!("../../../../assets/presets/guitar-lofi-vintage.json"),
    ),
    (
        "sys:freepats-electric-bass-yr:electric-bass-motown-warm",
        include_str!("../../../../assets/presets/electric-bass-motown-warm.json"),
    ),
    (
        "sys:freepats-electric-bass-yr:electric-bass-funk-slap",
        include_str!("../../../../assets/presets/electric-bass-funk-slap.json"),
    ),
    (
        "sys:freepats-electric-bass-yr:electric-bass-rock-pick",
        include_str!("../../../../assets/presets/electric-bass-rock-pick.json"),
    ),
    (
        "sys:karoryfer-pastabass:pastabass-neosoul-muted",
        include_str!("../../../../assets/presets/pastabass-neosoul-muted.json"),
    ),
    (
        "sys:karoryfer-pastabass:pastabass-disco-bright",
        include_str!("../../../../assets/presets/pastabass-disco-bright.json"),
    ),
    (
        "sys:karoryfer-black-and-blue-basses:black-blue-bass-dub-sub",
        include_str!("../../../../assets/presets/black-blue-bass-dub-sub.json"),
    ),
    (
        "sys:karoryfer-black-and-blue-basses:black-blue-bass-fuzz-grit",
        include_str!("../../../../assets/presets/black-blue-bass-fuzz-grit.json"),
    ),
    (
        "sys:dsmolken-double-bass:double-bass-jazz-club",
        include_str!("../../../../assets/presets/double-bass-jazz-club.json"),
    ),
    (
        "sys:salamander-grand:piano-pop-bright",
        include_str!("../../../../assets/presets/piano-pop-bright.json"),
    ),
    (
        "sys:salamander-grand:piano-lofi-felt",
        include_str!("../../../../assets/presets/piano-lofi-felt.json"),
    ),
    (
        "sys:yeban-synth:303-acid-squelch",
        include_str!("../../../../assets/presets/synth-303-acid-squelch.json"),
    ),
    (
        "sys:yeban-synth:303-acid-square",
        include_str!("../../../../assets/presets/synth-303-acid-square.json"),
    ),
    (
        "sys:yeban-synth:303-acid-distorted",
        include_str!("../../../../assets/presets/synth-303-acid-distorted.json"),
    ),
    (
        "sys:yeban-synth:303-acid-liquid",
        include_str!("../../../../assets/presets/synth-303-acid-liquid.json"),
    ),
    (
        "sys:yeban-synth:ep-rhodes-mk1",
        include_str!("../../../../assets/presets/synth-ep-rhodes-mk1.json"),
    ),
    (
        "sys:yeban-synth:ep-wurlitzer-200a",
        include_str!("../../../../assets/presets/synth-ep-wurlitzer-200a.json"),
    ),
    (
        "sys:yeban-synth:ep-dx7-ballad",
        include_str!("../../../../assets/presets/synth-ep-dx7-ballad.json"),
    ),
    (
        "sys:yeban-synth:ep-neosoul-velvet",
        include_str!("../../../../assets/presets/synth-ep-neosoul-velvet.json"),
    ),
    (
        "sys:yeban-synth:ep-cp80-pop",
        include_str!("../../../../assets/presets/synth-ep-cp80-pop.json"),
    ),
    (
        "sys:yeban-synth:juno-106-pad",
        include_str!("../../../../assets/presets/synth-juno-106-pad.json"),
    ),
    (
        "sys:yeban-synth:juno-106-pluck",
        include_str!("../../../../assets/presets/synth-juno-106-pluck.json"),
    ),
    (
        "sys:yeban-synth:prophet-poly-keys",
        include_str!("../../../../assets/presets/synth-prophet-poly-keys.json"),
    ),
    (
        "sys:yeban-synth:obx-jump-brass",
        include_str!("../../../../assets/presets/synth-obx-jump-brass.json"),
    ),
    (
        "sys:yeban-synth:b3-gospel-organ",
        include_str!("../../../../assets/presets/synth-b3-gospel-organ.json"),
    ),
    (
        "sys:yeban-synth:fm-pop-marimba-pluck",
        include_str!("../../../../assets/presets/synth-fm-pop-marimba-pluck.json"),
    ),
    (
        "sys:yeban-synth:80s-synthwave-lead",
        include_str!("../../../../assets/presets/synth-80s-synthwave-lead.json"),
    ),
    (
        "sys:yeban-synth:dreamy-bell-keys",
        include_str!("../../../../assets/presets/synth-dreamy-bell-keys.json"),
    ),
    (
        "sys:yeban-synth:warm-string-machine",
        include_str!("../../../../assets/presets/synth-warm-string-machine.json"),
    ),
    (
        "sys:yeban-synth:minimoog-mono-lead",
        include_str!("../../../../assets/presets/synth-minimoog-mono-lead.json"),
    ),
    (
        "sys:yeban-synth:cs80-blade-brass",
        include_str!("../../../../assets/presets/synth-cs80-blade-brass.json"),
    ),
    (
        "sys:yeban-synth:juno-sub-bass",
        include_str!("../../../../assets/presets/synth-juno-sub-bass.json"),
    ),
    (
        "sys:yeban-synth:house-m1-organ-bass",
        include_str!("../../../../assets/presets/synth-house-m1-organ-bass.json"),
    ),
    (
        "sys:yeban-synth:rave-hoover-lead",
        include_str!("../../../../assets/presets/synth-rave-hoover-lead.json"),
    ),
    (
        "sys:yeban-synth:cyberpunk-arp-bass",
        include_str!("../../../../assets/presets/synth-cyberpunk-arp-bass.json"),
    ),
    (
        "sys:yeban-synth:lo-fi-tape-keys",
        include_str!("../../../../assets/presets/synth-lo-fi-tape-keys.json"),
    ),
    (
        "sys:yeban-synth:future-bass-supersaw",
        include_str!("../../../../assets/presets/synth-future-bass-supersaw.json"),
    ),
    (
        "sys:yeban-drums:drums-linndrum-80s",
        include_str!("../../../../assets/presets/drums-linndrum-80s.json"),
    ),
    (
        "sys:yeban-drums:drums-707-house",
        include_str!("../../../../assets/presets/drums-707-house.json"),
    ),
    (
        "sys:yeban-drums:drums-cr78-vintage",
        include_str!("../../../../assets/presets/drums-cr78-vintage.json"),
    ),
    (
        "sys:yeban-drums:drums-dnb-break",
        include_str!("../../../../assets/presets/drums-dnb-break.json"),
    ),
    (
        "sys:yeban-drums:drums-afrobeats-warm",
        include_str!("../../../../assets/presets/drums-afrobeats-warm.json"),
    ),
    (
        "sys:yeban-modal:guzheng-silk-pluck",
        include_str!("../../../../assets/presets/modal-guzheng-silk-pluck.json"),
    ),
    (
        "sys:yeban-modal:pipa-crisp-pluck",
        include_str!("../../../../assets/presets/modal-pipa-crisp-pluck.json"),
    ),
    (
        "sys:yeban-modal:vibraphone-jazz-warm",
        include_str!("../../../../assets/presets/modal-vibraphone-jazz-warm.json"),
    ),
    (
        "sys:yeban-modal:celesta-music-box",
        include_str!("../../../../assets/presets/modal-celesta-music-box.json"),
    ),
    (
        "sys:yeban-modal:steel-pan-island",
        include_str!("../../../../assets/presets/modal-steel-pan-island.json"),
    ),
    (
        "sys:yeban-synth:erhu-bowed-lead",
        include_str!("../../../../assets/presets/synth-erhu-bowed-lead.json"),
    ),
    (
        "sys:yeban-modal:guqin-deep-silk",
        include_str!("../../../../assets/presets/modal-guqin-deep-silk.json"),
    ),
    (
        "sys:yeban-modal:sitar-jawari-pluck",
        include_str!("../../../../assets/presets/modal-sitar-jawari-pluck.json"),
    ),
    (
        "sys:yeban-modal:djembe-hand-drum",
        include_str!("../../../../assets/presets/modal-djembe-hand-drum.json"),
    ),
    (
        "sys:yeban-modal:yangqin-bamboo-dulcimer",
        include_str!("../../../../assets/presets/modal-yangqin-bamboo-dulcimer.json"),
    ),
    (
        "sys:yeban-modal:bianzhong-bronze-bell",
        include_str!("../../../../assets/presets/modal-bianzhong-bronze-bell.json"),
    ),
    (
        "sys:yeban-modal:shamisen-bachi-pluck",
        include_str!("../../../../assets/presets/modal-shamisen-bachi-pluck.json"),
    ),
    (
        "sys:yeban-modal:gamelan-bronze-bar",
        include_str!("../../../../assets/presets/modal-gamelan-bronze-bar.json"),
    ),
    (
        "sys:yeban-synth:neuro-dnb-bass",
        include_str!("../../../../assets/presets/synth-neuro-dnb-bass.json"),
    ),
    (
        "sys:yeban-synth:modern-pluck-lead",
        include_str!("../../../../assets/presets/synth-modern-pluck-lead.json"),
    ),
    (
        "sys:yeban-synth:uk-drill-808-bass",
        include_str!("../../../../assets/presets/synth-uk-drill-808-bass.json"),
    ),
    (
        "sys:yeban-synth:melodic-techno-lead",
        include_str!("../../../../assets/presets/synth-melodic-techno-lead.json"),
    ),
    (
        "sys:yeban-synth:dubstep-growl-bass",
        include_str!("../../../../assets/presets/synth-dubstep-growl-bass.json"),
    ),
    (
        "sys:yeban-synth:deep-house-chord-stab",
        include_str!("../../../../assets/presets/synth-deep-house-chord-stab.json"),
    ),
    (
        "sys:yeban-synth:hyperpop-glitch-lead",
        include_str!("../../../../assets/presets/synth-hyperpop-glitch-lead.json"),
    ),
    (
        "sys:yeban-synth:ethereal-shimmer-pad",
        include_str!("../../../../assets/presets/synth-ethereal-shimmer-pad.json"),
    ),
    // 影视配乐 / 世界物理建模 / 鼓机流派 / 混音总线链 / SFZ 风格变体（+50 件）
    (
        "sys:karoryfer-bigcat-cello:cello-dark-trailer",
        include_str!("../../../../assets/presets/cello-dark-trailer.json"),
    ),
    (
        "sys:karoryfer-bigcat-cello:cello-dry-solo",
        include_str!("../../../../assets/presets/cello-dry-solo.json"),
    ),
    (
        "sys:freepats-drawbar-organ:drawbar-organ-gospel-drive",
        include_str!("../../../../assets/presets/drawbar-organ-gospel-drive.json"),
    ),
    (
        "sys:freepats-drawbar-organ:drawbar-organ-jazz-warm",
        include_str!("../../../../assets/presets/drawbar-organ-jazz-warm.json"),
    ),
    (
        "sys:yeban-drums:drums-606-minimal",
        include_str!("../../../../assets/presets/drums-606-minimal.json"),
    ),
    (
        "sys:yeban-drums:drums-amapiano-log",
        include_str!("../../../../assets/presets/drums-amapiano-log.json"),
    ),
    (
        "sys:yeban-drums:drums-bossa-latin",
        include_str!("../../../../assets/presets/drums-bossa-latin.json"),
    ),
    (
        "sys:yeban-drums:drums-dmx-hiphop",
        include_str!("../../../../assets/presets/drums-dmx-hiphop.json"),
    ),
    (
        "sys:yeban-drums:drums-reggaeton-dembow",
        include_str!("../../../../assets/presets/drums-reggaeton-dembow.json"),
    ),
    (
        "sys:yeban-drums:drums-rock-metal-tight",
        include_str!("../../../../assets/presets/drums-rock-metal-tight.json"),
    ),
    (
        "sys:yeban-drums:drums-synthwave-gated",
        include_str!("../../../../assets/presets/drums-synthwave-gated.json"),
    ),
    (
        "sys:aliexpress-erhu:erhu-cinematic-wide",
        include_str!("../../../../assets/presets/erhu-cinematic-wide.json"),
    ),
    (
        "sys:aliexpress-erhu:erhu-dry-studio",
        include_str!("../../../../assets/presets/erhu-dry-studio.json"),
    ),
    (
        "sys:ixox-flute:flute-dreamy-lofi",
        include_str!("../../../../assets/presets/flute-dreamy-lofi.json"),
    ),
    (
        "sys:ixox-flute:flute-intimate-dry",
        include_str!("../../../../assets/presets/flute-intimate-dry.json"),
    ),
    (
        "sys:internal:bus-drum-glue",
        include_str!("../../../../assets/presets/mix-bus-drum-glue.json"),
    ),
    (
        "sys:internal:bus-lofi-tape",
        include_str!("../../../../assets/presets/mix-bus-lofi-tape.json"),
    ),
    (
        "sys:internal:master-polish-warm",
        include_str!("../../../../assets/presets/mix-master-polish-warm.json"),
    ),
    (
        "sys:internal:mix-bus-multiband-glue",
        include_str!("../../../../assets/presets/mix-bus-multiband-glue.json"),
    ),
    (
        "sys:internal:mix-master-ms-truepeak",
        include_str!("../../../../assets/presets/mix-master-ms-truepeak.json"),
    ),
    (
        "sys:internal:legacy-master-tanh-2x",
        include_str!("../../../../assets/presets/legacy-master-tanh-2x.json"),
    ),
    (
        "sys:internal:mix-rock-guitar-amp-cab",
        include_str!("../../../../assets/presets/mix-rock-guitar-amp-cab.json"),
    ),
    (
        "sys:internal:mix-shimmer-fdn-space",
        include_str!("../../../../assets/presets/mix-shimmer-fdn-space.json"),
    ),
    (
        "sys:internal:mix-vocal-microshift-deesser",
        include_str!("../../../../assets/presets/mix-vocal-microshift-deesser.json"),
    ),
    (
        "sys:internal:vocal-podcast-clean",
        include_str!("../../../../assets/presets/mix-vocal-podcast-clean.json"),
    ),
    (
        "sys:internal:vocal-pop-bright",
        include_str!("../../../../assets/presets/mix-vocal-pop-bright.json"),
    ),
    (
        "sys:internal:vocal-rap-punchy",
        include_str!("../../../../assets/presets/mix-vocal-rap-punchy.json"),
    ),
    (
        "sys:yeban-modal:banjo-bluegrass-twang",
        include_str!("../../../../assets/presets/modal-banjo-bluegrass-twang.json"),
    ),
    (
        "sys:yeban-modal:cajon-wood-box",
        include_str!("../../../../assets/presets/modal-cajon-wood-box.json"),
    ),
    (
        "sys:yeban-modal:handpan-ambient-shell",
        include_str!("../../../../assets/presets/modal-handpan-ambient-shell.json"),
    ),
    (
        "sys:yeban-modal:koto-silk-pluck",
        include_str!("../../../../assets/presets/modal-koto-silk-pluck.json"),
    ),
    (
        "sys:yeban-modal:oud-arabic-lute",
        include_str!("../../../../assets/presets/modal-oud-arabic-lute.json"),
    ),
    (
        "sys:yeban-modal:tabla-dayan-bayan",
        include_str!("../../../../assets/presets/modal-tabla-dayan-bayan.json"),
    ),
    (
        "sys:yeban-modal:taiko-thunder-drum",
        include_str!("../../../../assets/presets/modal-taiko-thunder-drum.json"),
    ),
    (
        "sys:yeban-modal:tubular-bells-chime",
        include_str!("../../../../assets/presets/modal-tubular-bells-chime.json"),
    ),
    (
        "sys:yeban-modal:ukulele-island-strum",
        include_str!("../../../../assets/presets/modal-ukulele-island-strum.json"),
    ),
    (
        "sys:freepats-percussive-organ:percussive-organ-funk-grit",
        include_str!("../../../../assets/presets/percussive-organ-funk-grit.json"),
    ),
    (
        "sys:freepats-percussive-organ:percussive-organ-reggae-dub",
        include_str!("../../../../assets/presets/percussive-organ-reggae-dub.json"),
    ),
    (
        "sys:salamander-grand:piano-cinematic-hall",
        include_str!("../../../../assets/presets/piano-cinematic-hall.json"),
    ),
    (
        "sys:salamander-grand:piano-jazz-club",
        include_str!("../../../../assets/presets/piano-jazz-club.json"),
    ),
    (
        "sys:karoryfer-bear-sax:sax-citypop-bright",
        include_str!("../../../../assets/presets/sax-citypop-bright.json"),
    ),
    (
        "sys:karoryfer-bear-sax:sax-jazz-club",
        include_str!("../../../../assets/presets/sax-jazz-club.json"),
    ),
    (
        "sys:mtg-solo-sax:soprano-sax-dry-studio",
        include_str!("../../../../assets/presets/soprano-sax-dry-studio.json"),
    ),
    (
        "sys:mtg-solo-sax:soprano-sax-noir-hall",
        include_str!("../../../../assets/presets/soprano-sax-noir-hall.json"),
    ),
    (
        "sys:yeban-synth:bamboo-flute-lead",
        include_str!("../../../../assets/presets/synth-bamboo-flute-lead.json"),
    ),
    (
        "sys:yeban-synth:cinematic-dark-drone",
        include_str!("../../../../assets/presets/synth-cinematic-dark-drone.json"),
    ),
    (
        "sys:yeban-synth:cinematic-sub-drop",
        include_str!("../../../../assets/presets/synth-cinematic-sub-drop.json"),
    ),
    (
        "sys:yeban-synth:dark-bowed-cello",
        include_str!("../../../../assets/presets/synth-dark-bowed-cello.json"),
    ),
    (
        "sys:yeban-synth:epic-braam-brass",
        include_str!("../../../../assets/presets/synth-epic-braam-brass.json"),
    ),
    (
        "sys:yeban-synth:ethereal-vocal-choir",
        include_str!("../../../../assets/presets/synth-ethereal-vocal-choir.json"),
    ),
    (
        "sys:yeban-synth:scifi-tension-arp",
        include_str!("../../../../assets/presets/synth-scifi-tension-arp.json"),
    ),
    (
        "sys:yeban-synth:tension-riser-sweep",
        include_str!("../../../../assets/presets/synth-tension-riser-sweep.json"),
    ),
    (
        "sys:vcsl:vcsl-dry-orchestral",
        include_str!("../../../../assets/presets/vcsl-dry-orchestral.json"),
    ),
    (
        "sys:vcsl:vcsl-epic-trailer",
        include_str!("../../../../assets/presets/vcsl-epic-trailer.json"),
    ),
    (
        "sys:vsco2ce:strings-intimate-dry",
        include_str!("../../../../assets/presets/vsco2ce-strings-intimate-dry.json"),
    ),
    (
        "sys:vsco2ce:strings-lofi-cinema",
        include_str!("../../../../assets/presets/vsco2ce-strings-lofi-cinema.json"),
    ),
    (
        "sys:internal:studio-vocal-lead-chain",
        include_str!("../../../../assets/presets/studio-vocal-lead-chain.json"),
    ),
    (
        "sys:internal:studio-vocal-octave-layer",
        include_str!("../../../../assets/presets/studio-vocal-octave-layer.json"),
    ),
    (
        "sys:internal:studio-guitar-crunch-v30",
        include_str!("../../../../assets/presets/studio-guitar-crunch-v30.json"),
    ),
    (
        "sys:internal:studio-bass-svt-multiband",
        include_str!("../../../../assets/presets/studio-bass-svt-multiband.json"),
    ),
    (
        "sys:yeban-synth:acoustic-grand-piano",
        include_str!("../../../../assets/presets/synth-acoustic-grand-piano.json"),
    ),
    (
        "sys:yeban-synth:solo-violin-bowed",
        include_str!("../../../../assets/presets/synth-solo-violin-bowed.json"),
    ),
    (
        "sys:yeban-synth:warm-viola-strings",
        include_str!("../../../../assets/presets/synth-warm-viola-strings.json"),
    ),
    (
        "sys:yeban-synth:clarinet-warm-wood",
        include_str!("../../../../assets/presets/synth-clarinet-warm-wood.json"),
    ),
    (
        "sys:yeban-synth:oboe-reedy-solo",
        include_str!("../../../../assets/presets/synth-oboe-reedy-solo.json"),
    ),
    (
        "sys:yeban-synth:bassoon-deep-reed",
        include_str!("../../../../assets/presets/synth-bassoon-deep-reed.json"),
    ),
    (
        "sys:yeban-synth:french-horn-warm",
        include_str!("../../../../assets/presets/synth-french-horn-warm.json"),
    ),
    (
        "sys:yeban-synth:alto-sax-warm",
        include_str!("../../../../assets/presets/synth-alto-sax-warm.json"),
    ),
    (
        "sys:yeban-synth:accordion-musette",
        include_str!("../../../../assets/presets/synth-accordion-musette.json"),
    ),
    (
        "sys:yeban-synth:blues-harmonica-reed",
        include_str!("../../../../assets/presets/synth-blues-harmonica-reed.json"),
    ),
    (
        "sys:yeban-synth:cathedral-pipe-organ",
        include_str!("../../../../assets/presets/synth-cathedral-pipe-organ.json"),
    ),
    (
        "sys:yeban-modal:conga-hand-drum",
        include_str!("../../../../assets/presets/modal-conga-hand-drum.json"),
    ),
    (
        "sys:yeban-synth:shaker-percussion",
        include_str!("../../../../assets/presets/synth-shaker-percussion.json"),
    ),
    (
        "sys:yeban-synth:tambourine-jingle",
        include_str!("../../../../assets/presets/synth-tambourine-jingle.json"),
    ),
    (
        "sys:yeban-synth:hand-clap-percussion",
        include_str!("../../../../assets/presets/synth-hand-clap-percussion.json"),
    ),
    (
        "sys:yeban-synth:trombone-warm",
        include_str!("../../../../assets/presets/synth-trombone-warm.json"),
    ),
    (
        "sys:yeban-synth:english-horn-warm",
        include_str!("../../../../assets/presets/synth-english-horn-warm.json"),
    ),
    (
        "sys:yeban-modal:xylophone-bright",
        include_str!("../../../../assets/presets/modal-xylophone-bright.json"),
    ),
    // 46 件耦合物理建模乐器（39 民乐/唐乐 yeban-folk + 7 西方耦合引擎 yeban-modal）
    (
        "sys:yeban-folk:erhu-concert",
        include_str!("../../../../assets/presets/folk-erhu-concert.json"),
    ),
    (
        "sys:yeban-folk:morin-khuur",
        include_str!("../../../../assets/presets/folk-morin-khuur.json"),
    ),
    (
        "sys:yeban-folk:dizi-qudi",
        include_str!("../../../../assets/presets/folk-dizi-qudi.json"),
    ),
    (
        "sys:yeban-folk:xiao-bamboo",
        include_str!("../../../../assets/presets/folk-xiao-bamboo.json"),
    ),
    (
        "sys:yeban-folk:taoxun-vessel",
        include_str!("../../../../assets/presets/folk-taoxun-vessel.json"),
    ),
    (
        "sys:yeban-folk:guqin-silk",
        include_str!("../../../../assets/presets/folk-guqin-silk.json"),
    ),
    (
        "sys:yeban-folk:pipa-lute",
        include_str!("../../../../assets/presets/folk-pipa-lute.json"),
    ),
    (
        "sys:yeban-folk:suona-shawm",
        include_str!("../../../../assets/presets/folk-suona-shawm.json"),
    ),
    (
        "sys:yeban-folk:zhongruan-lute",
        include_str!("../../../../assets/presets/folk-zhongruan-lute.json"),
    ),
    (
        "sys:yeban-folk:sanxian-lute",
        include_str!("../../../../assets/presets/folk-sanxian-lute.json"),
    ),
    (
        "sys:yeban-folk:miao-datongxiao",
        include_str!("../../../../assets/presets/folk-miao-datongxiao.json"),
    ),
    (
        "sys:yeban-folk:lusheng-reedpipe",
        include_str!("../../../../assets/presets/folk-lusheng-reedpipe.json"),
    ),
    (
        "sys:yeban-folk:hulusi-gourd",
        include_str!("../../../../assets/presets/folk-hulusi-gourd.json"),
    ),
    (
        "sys:yeban-folk:bawu-reedpipe",
        include_str!("../../../../assets/presets/folk-bawu-reedpipe.json"),
    ),
    (
        "sys:yeban-folk:bianzhong-bell",
        include_str!("../../../../assets/presets/folk-bianzhong-bell.json"),
    ),
    (
        "sys:yeban-folk:bianqing-chime",
        include_str!("../../../../assets/presets/folk-bianqing-chime.json"),
    ),
    (
        "sys:yeban-folk:guzheng-silk",
        include_str!("../../../../assets/presets/folk-guzheng-silk.json"),
    ),
    (
        "sys:yeban-folk:tang-quxiang-pipa",
        include_str!("../../../../assets/presets/folk-tang-quxiang-pipa.json"),
    ),
    (
        "sys:yeban-folk:tang-wuxian-pipa",
        include_str!("../../../../assets/presets/folk-tang-wuxian-pipa.json"),
    ),
    (
        "sys:yeban-folk:tang-hengdi",
        include_str!("../../../../assets/presets/folk-tang-hengdi.json"),
    ),
    (
        "sys:yeban-folk:tang-paiban",
        include_str!("../../../../assets/presets/folk-tang-paiban.json"),
    ),
    (
        "sys:yeban-folk:tang-geban",
        include_str!("../../../../assets/presets/folk-tang-geban.json"),
    ),
    (
        "sys:yeban-folk:tang-se",
        include_str!("../../../../assets/presets/folk-tang-se.json"),
    ),
    (
        "sys:yeban-folk:tang-konghou",
        include_str!("../../../../assets/presets/folk-tang-konghou.json"),
    ),
    (
        "sys:yeban-folk:tang-bili",
        include_str!("../../../../assets/presets/folk-tang-bili.json"),
    ),
    (
        "sys:yeban-folk:tang-qiangdi",
        include_str!("../../../../assets/presets/folk-tang-qiangdi.json"),
    ),
    (
        "sys:yeban-folk:tang-sheng",
        include_str!("../../../../assets/presets/folk-tang-sheng.json"),
    ),
    (
        "sys:yeban-folk:tang-fangxiang",
        include_str!("../../../../assets/presets/folk-tang-fangxiang.json"),
    ),
    (
        "sys:yeban-folk:tang-jiegu",
        include_str!("../../../../assets/presets/folk-tang-jiegu.json"),
    ),
    (
        "sys:yeban-folk:tang-zheng",
        include_str!("../../../../assets/presets/folk-tang-zheng.json"),
    ),
    (
        "sys:yeban-folk:tang-ruanxian",
        include_str!("../../../../assets/presets/folk-tang-ruanxian.json"),
    ),
    (
        "sys:yeban-folk:tang-paixiao",
        include_str!("../../../../assets/presets/folk-tang-paixiao.json"),
    ),
    (
        "sys:yeban-folk:tang-dongxiao",
        include_str!("../../../../assets/presets/folk-tang-dongxiao.json"),
    ),
    (
        "sys:yeban-folk:tang-tongbo",
        include_str!("../../../../assets/presets/folk-tang-tongbo.json"),
    ),
    (
        "sys:yeban-folk:tang-maoyuangu",
        include_str!("../../../../assets/presets/folk-tang-maoyuangu.json"),
    ),
    (
        "sys:yeban-folk:tang-dutangu",
        include_str!("../../../../assets/presets/folk-tang-dutangu.json"),
    ),
    (
        "sys:yeban-folk:tang-dalagu",
        include_str!("../../../../assets/presets/folk-tang-dalagu.json"),
    ),
    (
        "sys:yeban-folk:tang-jilougu",
        include_str!("../../../../assets/presets/folk-tang-jilougu.json"),
    ),
    (
        "sys:yeban-folk:tang-bei",
        include_str!("../../../../assets/presets/folk-tang-bei.json"),
    ),
    (
        "sys:yeban-modal:coupled-concert-grand",
        include_str!("../../../../assets/presets/modal-coupled-concert-grand.json"),
    ),
    (
        "sys:yeban-modal:coupled-nylon-guitar",
        include_str!("../../../../assets/presets/modal-coupled-nylon-guitar.json"),
    ),
    (
        "sys:yeban-modal:coupled-rosewood-marimba",
        include_str!("../../../../assets/presets/modal-coupled-rosewood-marimba.json"),
    ),
    (
        "sys:yeban-modal:coupled-rhodes-tine",
        include_str!("../../../../assets/presets/modal-coupled-rhodes-tine.json"),
    ),
    (
        "sys:yeban-modal:coupled-chamber-cello",
        include_str!("../../../../assets/presets/modal-coupled-chamber-cello.json"),
    ),
    (
        "sys:yeban-modal:coupled-bronze-bell",
        include_str!("../../../../assets/presets/modal-coupled-bronze-bell.json"),
    ),
    (
        "sys:yeban-modal:coupled-concert-timpani",
        include_str!("../../../../assets/presets/modal-coupled-concert-timpani.json"),
    ),
];

struct FactoryPresetCache {
    presets: Vec<Preset>,
    by_id: std::collections::HashMap<&'static str, usize>,
}

fn factory_preset_cache() -> &'static FactoryPresetCache {
    static CACHE: std::sync::OnceLock<FactoryPresetCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        let mut presets = Vec::with_capacity(FACTORY_PRESETS.len());
        let mut by_id = std::collections::HashMap::with_capacity(FACTORY_PRESETS.len());
        for (known, text) in FACTORY_PRESETS {
            if let Ok(preset) = Preset::parse(text.as_bytes()) {
                let idx = presets.len();
                presets.push(preset);
                by_id.insert(known, idx);
            }
        }
        FactoryPresetCache { presets, by_id }
    })
}

/// 取一份工厂预制（按标识）；未知标识 ⇒ `None`。
#[must_use]
pub fn factory_preset(id: &str) -> Option<Preset> {
    let cache = factory_preset_cache();
    cache.by_id.get(id).map(|&idx| cache.presets[idx].clone())
}

/// 全部工厂预制（按登记顺序）。
#[must_use]
pub fn factory_presets() -> Vec<Preset> {
    factory_preset_cache().presets.clone()
}

/// 预制解析失败 → 契约错误（格式问题是调用方参数问题，不是内部错误）。
fn preset_fault(message: String) -> Fault {
    fault_json!(
        invalid_param,
        message,
        "reason": "invalidPresetRequest",
        "hint": "presetId 需为 `sys:...` 工厂预制或 `user:...` 用户预制；categories 只接受 instrument/strip/effects/sends/macros/mix；先用 yeban_list_presets 查看可用预制",
        "nextStep": {
            "tool": "yeban_list_presets",
            "arguments": {},
            "action": "先列出可用预制（kind 可选）确认 presetId 与类别后再调用 apply_preset；不要原样重放被拒参数"
        }
    )
}

/// 按标识解析一份预制：系统预制查发行表，用户预制先查工程内嵌副本，
pub fn resolve_preset(embedded: &BTreeMap<String, Preset>, id: &str) -> Result<Preset, Fault> {
    let id = if id == "legacy-master-tanh-2x" {
        "sys:internal:legacy-master-tanh-2x"
    } else {
        id
    };
    validate_preset_id(id).map_err(|error| preset_fault(error.to_string()))?;
    if id.starts_with("sys:") {
        return factory_preset(id).ok_or_else(|| {
            fault_json!(
                entity_not_found,
                format!("发行预制表查不到系统预制 `{}`，拒绝静默回干声", bounded_echo(id)),
                "reason": "presetNotFound",
                "presetId": bounded_echo(id),
                "field": "presetId",
                "hint": "用 yeban_list_presets 查看可用系统预制 ID",
                "nextStep": {
                    "tool": "yeban_list_presets",
                    "arguments": {"kind": "system"},
                    "action": "先列出系统预制，换一个存在的 presetId 后重试"
                }
            )
        });
    }
    if let Some(preset) = embedded.get(id) {
        return Ok(preset.clone());
    }
    let path = user_preset_path(id)?;
    let bytes = super::store::read_bounded(
        &path,
        16 * 1024 * 1024,
        &format!("用户预制 {}", path.display()),
    )
    .map_err(|_| {
        fault_json!(
            entity_not_found,
            format!(
                "缺用户预制 `{}`（用户库里没有 {}），拒绝静默回干声",
                bounded_echo(id),
                bounded_echo(&path.display().to_string())
            ),
            "reason": "presetNotFound",
            "presetId": bounded_echo(id),
            "field": "presetId",
            "hint": "用 yeban_list_presets 查看用户库里实际存在的预制 ID",
            "nextStep": {
                "tool": "yeban_list_presets",
                "arguments": {"kind": "user"},
                "action": "先列出用户预制，换一个存在的 presetId 后重试"
            }
        )
    })?;
    Preset::parse(&bytes)
        .map_err(|error| preset_fault(format!("用户预制 `{}` 损坏：{error}", bounded_echo(id))))
}

/// 预制自动加载（设计稿 §2.6）：本批给某条轨换了采样器（`Op::SetTrackSampler`）
#[must_use]
pub fn auto_load_default_presets(
    embedded: &BTreeMap<String, Preset>,
    project: &YebanProjectV1,
    compiled: &mut Vec<Op>,
) -> Vec<(EntityId, String)> {
    let mut auto_loaded: Vec<(EntityId, String)> = Vec::new();
    for op in compiled.clone() {
        let Op::SetTrackSampler {
            track_id: target,
            new_sampler: Some(sampler),
            ..
        } = op
        else {
            continue;
        };
        if auto_loaded.iter().any(|(seen, _)| *seen == target) {
            continue;
        }
        let slug = some_or_continue!(slug_for_sfz_path(&sampler.path));
        let default_id = some_or_continue!(default_preset_id_for_instrument(slug));
        let track = ok_or_continue!(project.track(&target));
        let current = track.preset.as_ref();
        if current.is_some_and(|state| !state.auto_load) {
            continue;
        }
        if current
            .is_some_and(|state| state.preset_id.as_deref() == Some(default_id) && !state.bypassed)
        {
            continue;
        }
        let preset = ok_or_continue!(resolve_preset(embedded, default_id));
        let plan = ok_or_continue!(build_apply_ops(
            project,
            &target,
            &preset,
            &["strip", "effects", "sends", "macros", "mix"],
        ));
        compiled.extend(plan.ops);
        auto_loaded.push((target, default_id.to_owned()));
    }
    auto_loaded
}

/// 用户预制标识 → 用户库里的文件路径。
pub fn user_preset_path(id: &str) -> Result<PathBuf, Fault> {
    let file = id.strip_prefix("user:").unwrap_or(id);
    let name = format!("{file}.json");
    let current = user_preset_library_dir()
        .map(|dir| dir.join(&name))
        .map_err(Fault::io_msg)?;
    if current.exists() {
        return Ok(current);
    }
    let legacy = legacy_user_preset_library_dir()
        .map(|dir| dir.join(&name))
        .map_err(Fault::io_msg)?;
    if legacy.exists() {
        return Ok(legacy);
    }
    Ok(current)
}

/// 用户库里某个预制当前磁盘版本的只读快照。
#[derive(Debug, Clone)]
pub struct UserLibrarySnapshot {
    /// 解析后的库版预制。
    pub preset: Preset,
    /// 命中的库文件路径（当前库或 legacy 库）。
    pub path: PathBuf,
    /// 文件原始字节的 SHA-256 摘要。
    pub digest: String,
}

/// 读取指定用户预制当前库文件；文件不存在或损坏时返回 `None`（调用方按无库版处理）。
#[must_use]
pub fn user_library_snapshot(id: &str) -> Option<UserLibrarySnapshot> {
    let path = user_preset_path(id).ok()?;
    if !path.is_file() {
        return None;
    }
    let bytes = super::store::read_bounded(&path, 16 * 1024 * 1024, "用户预制").ok()?;
    let preset = Preset::parse(&bytes).ok()?;
    let digest = super::store::digest_of(&bytes);
    Some(UserLibrarySnapshot {
        preset,
        path,
        digest,
    })
}

/// 结构化摘要（用于漂移/来源披露，不依赖库文件重新序列化格式）。
#[must_use]
pub fn preset_digest(preset: &Preset) -> String {
    serde_json::to_vec(preset)
        .map(|bytes| super::store::digest_of(&bytes))
        .unwrap_or_default()
}

/// 引用指定 preset_id 的音轨身份（升序）。
#[must_use]
pub fn referencing_track_ids(project: &YebanProjectV1, preset_id: &str) -> Vec<String> {
    let mut ids: Vec<String> = project
        .tracks
        .values()
        .filter(|track| {
            track
                .preset
                .as_deref()
                .and_then(|state| state.preset_id.as_deref())
                == Some(preset_id)
        })
        .map(|track| track.id.to_canonical_string())
        .collect();
    ids.sort();
    ids
}

/// 重开工程时的用户预制漂移披露：工程内嵌快照与库文件当前内容不一致 ⇒ 响亮告警。
/// 只比较成功解析的库文件；库文件缺失/损坏不在这里冒充内容漂移。
#[must_use]
pub fn user_preset_drift_warnings(
    project: &YebanProjectV1,
    embedded: &BTreeMap<String, Preset>,
) -> Vec<Value> {
    let mut warnings = Vec::new();
    for (id, embedded_preset) in embedded {
        if !id.starts_with("user:") {
            continue;
        }
        let Some(library) = user_library_snapshot(id) else {
            continue;
        };
        if library.preset == *embedded_preset {
            continue;
        }
        let referenced = referencing_track_ids(project, id);
        warnings.push(serde_json::json!({
            "code": "userPresetDrift",
            "kind": "userPreset",
            "severity": "warning",
            "blocking": false,
            "presetId": id,
            "presetName": embedded_preset.name,
            "source": "embedded",
            "libraryPath": library.path.display().to_string(),
            "libraryDrift": true,
            "embeddedDigest": preset_digest(embedded_preset),
            "libraryDigest": library.digest,
            "referencedTrackIds": referenced,
            "message": format!(
                "工程内嵌用户预制 `{id}`（{}）与用户库当前文件内容不一致（预制漂移：库文件已被修改/覆盖）；工程继续使用内嵌旧快照，apply 该预制时实际来源为 embedded。",
                embedded_preset.name
            ),
            "hint": "若需采用用户库新版，请确认后从用户库重新应用/更新工程内嵌快照；现有引用轨保留工程保存时参数。"
        }));
    }
    warnings.sort_by(|left, right| left["presetId"].as_str().cmp(&right["presetId"].as_str()));
    warnings
}

/// 旧式未内嵌工程打开时从用户库捕获快照的披露（可能掩盖此前库已改写造成的旧轨参数分叉）。
#[must_use]
pub fn captured_from_library_warnings(
    project: &YebanProjectV1,
    project_path: &Path,
    captured_ids: &[String],
) -> Vec<Value> {
    let project_mtime = std::fs::metadata(project_path)
        .and_then(|meta| meta.modified())
        .ok();
    captured_ids
        .iter()
        .filter_map(|id| {
            let library = user_library_snapshot(id)?;
            // 只有库文件在工程落盘之后又被改写才提示「可能漂移」；未漂移的旧式
            // 工程打开捕获快照本身不报漂移噪音。
            let library_mtime = std::fs::metadata(&library.path)
                .and_then(|meta| meta.modified())
                .ok();
            if let (Some(project), Some(library)) = (project_mtime, library_mtime)
                && library <= project
            {
                return None;
            }
            Some(serde_json::json!({
                "code": "userPresetCapturedFromLibrary",
                "kind": "userPreset",
                "severity": "warning",
                "blocking": false,
                "presetId": id,
                "presetName": library.preset.name,
                "source": "userLibrary",
                "libraryPath": library.path.display().to_string(),
                "libraryDigest": library.digest,
                "referencedTrackIds": referencing_track_ids(project, id),
                "message": format!(
                    "工程未内嵌用户预制 `{id}` 的快照，打开时已从当前用户库捕获为会话快照（source=userLibrary）；库文件在工程落盘后又被修改，存在预制漂移风险：现有轨保留旧参数，随后 apply 同 preset_id 到其他轨会使用当前库版并可能分叉。"
                ),
                "hint": "重套前请核对现有引用轨参数；或在明确采用库新版前先另存/备份工程。"
            }))
        })
        .collect()
}

/// 读用户预制库里的全部预制（解析失败的逐条记进 `skipped`，不让一条坏文件
#[must_use]
pub fn user_library_presets() -> (Vec<(Preset, PathBuf)>, Vec<String>) {
    let mut dirs = Vec::new();
    match user_preset_library_dir() {
        Ok(dir) => dirs.push(dir),
        Err(message) => return (Vec::new(), vec![message]),
    }
    if let Ok(legacy) = legacy_user_preset_library_dir()
        && legacy.exists()
        && !dirs.contains(&legacy)
    {
        dirs.push(legacy);
    }
    let mut paths: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        let entries = ok_or_continue!(std::fs::read_dir(&dir));
        paths.extend(
            entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| path.extension().is_some_and(|ext| ext == "json")),
        );
    }
    paths.sort();
    paths.dedup();
    let mut presets = Vec::new();
    let mut skipped = Vec::new();
    let mut seen_ids: std::collections::BTreeMap<String, PathBuf> =
        std::collections::BTreeMap::new();
    for path in paths {
        let file_label = path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        // skipped 带失败原因（T-FIX-2020336）：只给文件名时用户无从知道
        // 文件为何被跳过（如旧版 ping_pong 布尔形态曾整批静默消失）。
        let parsed = super::store::read_bounded(&path, 16 * 1024 * 1024, "用户预制")
            .map_err(|fault| match fault {
                Fault::Domain { message, .. } => message,
                Fault::Impl { error } => error.message,
            })
            .and_then(|bytes| Preset::parse(&bytes).map_err(|error| error.to_string()));
        match parsed {
            Ok(preset) => {
                // ISS-MXV0J5ZS / ISS-MY6SM1OP / ISS-MY6G60ON: warn when preset.id mismatches filename stem
                // and deduplicate duplicate IDs loudly instead of returning colliding entries.
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                let expected_id = format!("user:{stem}");
                if preset.id.starts_with("user:") && preset.id != expected_id {
                    skipped.push(format!(
                        "{file_label}: preset.id `{}` does not match filename stem `{expected_id}`",
                        preset.id
                    ));
                    continue;
                }
                if let Some(first_path) = seen_ids.get(&preset.id) {
                    skipped.push(format!(
                        "{file_label}: duplicate preset.id `{}` already loaded from `{}`",
                        preset.id,
                        first_path.display()
                    ));
                    continue;
                }
                seen_ids.insert(preset.id.clone(), path.clone());
                presets.push((preset, path));
            }
            Err(reason) => skipped.push(format!("{file_label}: {reason}")),
        }
    }
    (presets, skipped)
}

/// 声明样本的存在性核对（T-FIX-2016739）：按父目录分组，每个目录只
/// `read_dir` 一次，用文件名集合判定，⛔ 不再递归遍历整个样本根、也不对
/// 每个声明样本逐个 `stat`——全量遍历 + 逐个 `is_file()` 是冷进程
/// `list_presets` 超查询预算（100ms）的主因。语义与逐个 `is_file()` 一致：
/// 普通文件算存在；符号链接跟随目标判定；同名目录不算；目录读不动时
/// 该组全部按缺失计（与旧遍历跳过读不动分支一致）。
fn present_declared_samples(declared: &BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
    let mut by_parent: std::collections::BTreeMap<&Path, Vec<&PathBuf>> =
        std::collections::BTreeMap::new();
    for candidate in declared {
        if let Some(parent) = candidate.parent() {
            by_parent.entry(parent).or_default().push(candidate);
        }
    }
    let mut present: BTreeSet<PathBuf> = BTreeSet::new();
    for (parent, candidates) in by_parent {
        let Ok(entries) = std::fs::read_dir(parent) else {
            continue;
        };
        let mut file_names: std::collections::BTreeSet<std::ffi::OsString> =
            std::collections::BTreeSet::new();
        for entry in entries.flatten() {
            let is_file = entry
                .file_type()
                .is_ok_and(|kind| kind.is_file() || (kind.is_symlink() && entry.path().is_file()));
            if is_file {
                file_names.insert(entry.file_name());
            }
        }
        for candidate in candidates {
            if candidate
                .file_name()
                .is_some_and(|name| file_names.contains(name))
            {
                present.insert(candidate.clone());
            }
        }
    }
    present
}

/// 采样库体积口径（与 app 的 `SAMPLE_LIBRARY_NOT_INSTALLED_HINT` 逐字一致：10.3 GiB）。
pub const SAMPLE_LIBRARY_DOWNLOAD_SIZE: &str = "10.3 GiB";

/// 采样库体积的精确字节数（`assets/samples/manifest.json` 的
pub const SAMPLE_LIBRARY_DOWNLOAD_SIZE_BYTES: u64 = 11_088_422_888;

/// 采样库下载在桌面 App 里的入口标识（MCP/UI 共用的机器可读名）。
pub const SAMPLE_LIBRARY_DOWNLOAD_ENTRY: &str = "sound-library";

/// 预制采样库缺失时的结构化下载信息：入口、体积、脚本口径一次说清。
#[must_use]
pub fn sample_library_download_info() -> Value {
    serde_json::json!({
        "entry": SAMPLE_LIBRARY_DOWNLOAD_ENTRY,
        "uiEntry": "文件 → 原生预设库... → 下载采样库",
        "label": "下载采样库",
        "command": "open-sound-library",
        "action": "sample-library-download",
        "size": SAMPLE_LIBRARY_DOWNLOAD_SIZE,
        "sizeBytes": SAMPLE_LIBRARY_DOWNLOAD_SIZE_BYTES,
        "script": "scripts/dev/fetch-samples.py --all --dest <libraryRoot>",
        "hint": "在桌面 App 的原生预设库入口点「下载采样库」，或运行上面的脚本；MCP 客户端无法替用户下载 10.3 GiB 样本。",
    })
}

/// 预制绑定的 SFZ 的**样本可用状态**（只做文件存在性核对，不解码、不下载）。
pub(super) fn resolved_sfz_path(instrument_sfz: &str) -> Option<PathBuf> {
    if instrument_sfz.trim().is_empty() {
        return None;
    }
    let declared = Path::new(instrument_sfz);
    if declared.is_absolute() {
        return Some(declared.to_path_buf());
    }
    let library_relative = declared.strip_prefix("assets/samples").unwrap_or(declared);
    let library_candidate = super::sample_roots::library_root().join(library_relative);
    if library_candidate.is_file() {
        return Some(library_candidate);
    }
    if !super::sample_roots::library_root_is_explicit() {
        let repo_candidate = super::sample_roots::repo_root().join(declared);
        if repo_candidate.is_file() {
            return Some(repo_candidate);
        }
    }
    Some(declared.to_path_buf())
}

/// T-FIX-661：套用期检查 SFZ `off_by`/`group` 独占组是否被 lane 分区拆开。
#[must_use]
pub(super) fn choke_lane_conflict(instrument_sfz: &str, chains: &[LaneChainDef]) -> Option<String> {
    if chains.is_empty() {
        return None;
    }
    let path = resolved_sfz_path(instrument_sfz)?;
    let groups = super::sfz::choke_group_keys(&path).ok()?;
    if groups.is_empty() {
        return None;
    }

    let mut effective = chains.to_vec();
    for (_off_by, trigger, victim) in &groups {
        let mut group_keys: Vec<u8> = trigger.iter().chain(victim.iter()).copied().collect();
        group_keys.sort_unstable();
        group_keys.dedup();
        let mut owners: Vec<usize> = group_keys
            .iter()
            .filter_map(|key| effective.iter().position(|chain| chain.keys.contains(key)))
            .collect();
        owners.sort_unstable();
        owners.dedup();
        if owners.len() == 1 {
            let destination = owners[0];
            for key in group_keys {
                if !effective[destination].keys.contains(&key) {
                    effective[destination].keys.push(key);
                }
            }
            effective[destination].keys.sort_unstable();
        }
    }

    for (off_by, trigger, victim) in &groups {
        for trigger_key in trigger {
            for victim_key in victim {
                let trigger_chain = effective
                    .iter()
                    .position(|chain| chain.keys.contains(trigger_key));
                let victim_chain = effective
                    .iter()
                    .position(|chain| chain.keys.contains(victim_key));
                if trigger_chain != victim_chain {
                    return Some(format!(
                        "SFZ 独占组 off_by={off_by} 的触发键 {trigger_key} 与受害键 {victim_key} \
                         会落在不同 lane 分区（choke 失效）。补救：换用没有 lane_chains 的轨，\
                         或换不带 off_by/group 独占组的预设；要保留 choke 必须把同组键放进同一条 lane 链。"
                    ));
                }
            }
        }
    }
    None
}

/// 缺失样本示例路径的显示形式（T-FIX-2004197）。
fn display_sample_path(candidate: &Path, repo_root: Option<&Path>) -> String {
    match repo_root {
        Some(root) => match candidate.strip_prefix(root) {
            Ok(relative) if !relative.as_os_str().is_empty() => relative.display().to_string(),
            _ => candidate.display().to_string(),
        },
        None => candidate.display().to_string(),
    }
}

/// Lexically normalise `.` / `..` without touching the filesystem.
fn normalize_dot_components(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolve a declared sample path for the **read-only status check** without
fn status_candidate_with_base(base: &Path, root: &Path, sample: &str) -> Option<PathBuf> {
    if sample.is_empty() || sample.contains('\0') {
        return None;
    }
    let normalized = sample.replace('\\', "/");
    if normalized.is_empty() || Path::new(&normalized).is_absolute() {
        return None;
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    let candidate = normalize_dot_components(&base.join(normalized));
    if !candidate.starts_with(root) {
        return None;
    }
    Some(candidate)
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SampleStatusCacheKey {
    instrument_sfz: String,
    resolved: PathBuf,
    library_root: PathBuf,
    sfz_stamp: Option<(u64, u128)>,
    dir_stamps: Vec<(PathBuf, u128)>,
}

fn path_mtime_nanos(path: &Path) -> Option<u128> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos())
}

fn sample_status_cache_key(
    instrument_sfz: &str,
    resolved: &Path,
    library_root: &Path,
) -> SampleStatusCacheKey {
    let sfz_stamp = std::fs::metadata(resolved).ok().and_then(|meta| {
        if !meta.is_file() {
            return None;
        }
        let nanos = meta
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos();
        Some((meta.len(), nanos))
    });
    let mut dir_stamps = Vec::new();
    if sfz_stamp.is_some() {
        let sample_root = resolved
            .parent()
            .filter(|parent| parent.file_name().is_some_and(|name| name == "Programs"))
            .and_then(Path::parent)
            .or_else(|| resolved.parent())
            .unwrap_or(Path::new("."));
        if let Some(m) = path_mtime_nanos(sample_root) {
            dir_stamps.push((sample_root.to_path_buf(), m));
        }
        if let Ok(entries) = std::fs::read_dir(sample_root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir()
                    && let Some(m) = path_mtime_nanos(&path)
                {
                    dir_stamps.push((path, m));
                }
            }
        }
        dir_stamps.sort();
    }
    SampleStatusCacheKey {
        instrument_sfz: instrument_sfz.to_owned(),
        resolved: resolved.to_path_buf(),
        library_root: library_root.to_path_buf(),
        sfz_stamp,
        dir_stamps,
    }
}

fn sample_status_cache()
-> &'static std::sync::Mutex<std::collections::BTreeMap<SampleStatusCacheKey, Value>> {
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::BTreeMap<SampleStatusCacheKey, Value>>,
    > = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::BTreeMap::new()))
}

/// 预制绑定的 SFZ 的**样本可用状态**（只做文件存在性核对，不解码、不下载；按路径与修改时间缓存）。
#[must_use]
pub fn sample_status(instrument_sfz: &str) -> Value {
    let resolved = some_or_return!(resolved_sfz_path(instrument_sfz), Value::Null);
    let library_root = super::sample_roots::library_root();
    let cache_key = sample_status_cache_key(instrument_sfz, &resolved, &library_root);
    if let Ok(guard) = sample_status_cache().lock()
        && let Some(cached) = guard.get(&cache_key)
    {
        return cached.clone();
    }
    let result = compute_sample_status(instrument_sfz, &resolved, &library_root);
    if let Ok(mut guard) = sample_status_cache().lock() {
        if guard.len() >= 1024 {
            guard.clear();
        }
        guard.insert(cache_key, result.clone());
    }
    result
}

fn compute_sample_status(instrument_sfz: &str, resolved: &Path, library_root: &Path) -> Value {
    if !resolved.is_file() {
        return serde_json::json!({
            "sfzPath": instrument_sfz,
            "resolvedSfzPath": resolved.display().to_string(),
            "sfzPresent": false,
            "sampleLibraryRoot": library_root.display().to_string(),
            "declaredSampleCount": Value::Null,
            "presentSampleCount": Value::Null,
            "missingSampleCount": Value::Null,
            "missingSampleExamples": Value::Array(Vec::new()),
            "parseError": "FileNotFound",
        });
    }
    let mut declared_samples: std::collections::BTreeSet<PathBuf> =
        std::collections::BTreeSet::new();
    let embedded = {
        let repo_file = super::sample_roots::repo_root().join(instrument_sfz);
        let same_file = resolved == repo_file
            || std::fs::canonicalize(resolved)
                .ok()
                .zip(std::fs::canonicalize(&repo_file).ok())
                .is_some_and(|(a, b)| a == b);
        if same_file {
            embedded_declared_samples(instrument_sfz)
        } else {
            None
        }
    };
    let parsed_samples = if embedded.is_none() {
        match super::sfz::declared_sample_paths(resolved) {
            Ok(samples) => Some(samples),
            Err(fault) => {
                return serde_json::json!({
                    "sfzPath": instrument_sfz,
                    "resolvedSfzPath": resolved.display().to_string(),
                    "sfzPresent": true,
                    "sampleLibraryRoot": library_root.display().to_string(),
                    "declaredSampleCount": Value::Null,
                    "presentSampleCount": Value::Null,
                    "missingSampleCount": Value::Null,
                    "missingSampleExamples": Value::Array(Vec::new()),
                    "parseError": format!("{fault:?}"),
                });
            }
        }
    } else {
        None
    };
    let samples = embedded.or(parsed_samples.as_deref()).unwrap_or_default();
    let canonical_base = resolved.parent().and_then(|path| path.canonicalize().ok());
    let canonical_root = yeban_sfz::instrument::library_root_for_sfz(resolved)
        .canonicalize()
        .ok();
    for sample in samples {
        if let (Some(base), Some(root)) = (canonical_base.as_deref(), canonical_root.as_deref())
            && let Some(candidate) = status_candidate_with_base(base, root, sample)
        {
            declared_samples.insert(candidate);
        }
    }
    let present_files = present_declared_samples(&declared_samples);
    let mut present = 0usize;
    let mut missing: Vec<String> = Vec::new();
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf);
    for candidate in &declared_samples {
        if present_files.contains(candidate) {
            present += 1;
        } else {
            missing.push(display_sample_path(candidate, repo_root.as_deref()));
        }
    }
    serde_json::json!({
        "sfzPath": instrument_sfz,
        "resolvedSfzPath": resolved.display().to_string(),
        "sfzPresent": true,
        "sampleLibraryRoot": library_root.display().to_string(),
        "declaredSampleCount": declared_samples.len(),
        "presentSampleCount": present,
        "missingSampleCount": missing.len(),
        "missingSampleExamples": missing.iter().take(5).cloned().collect::<Vec<_>>(),
        "parseError": Value::Null,
    })
}

/// `sampleStatus` 是否要求额外样本包：有缺文件，或 SFZ 本身读不动/解析失败。
#[must_use]
pub(super) fn requires_sample_pack(status: &Value) -> bool {
    if status.is_null() {
        return false;
    }
    status["missingSampleCount"].as_u64().is_some_and(|n| n > 0) || !status["parseError"].is_null()
}

/// SFZ 工厂预制**全部连 SFZ 都找不到**时，汇总成一个结构化缺失状态（内置零下载预制始终可用）。
fn sample_library_missing_state(factory_rows: &[Value]) -> Option<Value> {
    let sfz_rows: Vec<&Value> = factory_rows
        .iter()
        .filter(|row| {
            row["instrumentSfz"]
                .as_str()
                .is_some_and(|sfz| !sfz.trim().is_empty())
        })
        .collect();
    if sfz_rows.is_empty()
        || !sfz_rows
            .iter()
            .all(|row| row["sampleStatus"]["sfzPresent"].as_bool() == Some(false))
    {
        return None;
    }
    let affected_preset_ids: Vec<&str> = sfz_rows
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    let library_root = super::sample_roots::library_root();
    Some(serde_json::json!({
        "reason": "sampleLibraryMissing",
        "missing": true,
        "message": format!(
            "采样库未安装：原生预制需要下载 {} 采样库，下载完成后这里会列出 {} 个工厂预制并可试听/应用。",
            SAMPLE_LIBRARY_DOWNLOAD_SIZE,
            affected_preset_ids.len()
        ),
        "size": SAMPLE_LIBRARY_DOWNLOAD_SIZE,
        "sizeBytes": SAMPLE_LIBRARY_DOWNLOAD_SIZE_BYTES,
        "downloadEntry": SAMPLE_LIBRARY_DOWNLOAD_ENTRY,
        "downloadSize": SAMPLE_LIBRARY_DOWNLOAD_SIZE,
        "downloadSizeBytes": SAMPLE_LIBRARY_DOWNLOAD_SIZE_BYTES,
        "download": sample_library_download_info(),
        "libraryRoot": library_root.display().to_string(),
        "affectedPresetCount": affected_preset_ids.len(),
        "affectedPresetIds": affected_preset_ids,
    }))
}

/// 列出预制（`yeban_list_presets` 的读数部分；不要求活跃工程）。
#[must_use]
pub fn list_presets_json(kind: &str, instrument: Option<&str>) -> Value {
    list_presets_json_with_embedded(kind, instrument, &BTreeMap::new())
}

/// `yeban_list_presets` 的 `instrument` 校验：合法乐器名集合（系统 + 用户库 + 内嵌，去重升序）。
#[must_use]
pub fn available_instruments(embedded: &BTreeMap<String, Preset>) -> Vec<String> {
    let mut names: std::collections::BTreeSet<String> = factory_preset_cache()
        .presets
        .iter()
        .map(|preset| preset.instrument.clone())
        .collect();
    let (user_presets, _) = user_library_presets();
    names.extend(
        user_presets
            .into_iter()
            .map(|(preset, _)| preset.instrument),
    );
    names.extend(embedded.values().map(|preset| preset.instrument.clone()));
    names.into_iter().collect()
}

/// 带**工程内嵌用户预制**的列表（`ISS-MXW4CWRF-F8E56D`）：`yeban_list_presets` 必须能看到
/// 随工程包嵌入的用户预制（打开工程后可 apply，但此前 list 里 user 为空）。
pub fn list_presets_json_with_embedded(
    kind: &str,
    instrument: Option<&str>,
    embedded: &BTreeMap<String, Preset>,
) -> Value {
    list_presets_json_filtered(
        kind,
        instrument,
        embedded,
        false,
        None,
        None,
        0,
        ListSort::Default,
    )
}

/// 按统一列表排序面重排预制行（T-FIX-2020322）；`created` 按 id 升序。
fn sort_preset_rows(rows: &mut [Value], sort: ListSort) {
    let name = |row: &Value| row["name"].as_str().unwrap_or_default().to_lowercase();
    let id = |row: &Value| row["id"].as_str().unwrap_or_default().to_owned();
    match sort {
        ListSort::Default => {}
        ListSort::Name => {
            rows.sort_by(|a, b| name(a).cmp(&name(b)).then_with(|| id(a).cmp(&id(b))))
        }
        ListSort::NameDesc => {
            rows.sort_by(|a, b| name(b).cmp(&name(a)).then_with(|| id(a).cmp(&id(b))));
        }
        ListSort::Kind => rows.sort_by(|a, b| {
            a["kind"]
                .as_str()
                .unwrap_or_default()
                .cmp(b["kind"].as_str().unwrap_or_default())
                .then_with(|| name(a).cmp(&name(b)))
                .then_with(|| id(a).cmp(&id(b)))
        }),
        ListSort::Created => rows.sort_by_key(|row| id(row)),
    }
}

/// Filtered/paginated/compact variant of [`list_presets_json_with_embedded`] (P3-2).
#[allow(clippy::too_many_arguments)]
pub fn list_presets_json_filtered(
    kind: &str,
    instrument: Option<&str>,
    embedded: &BTreeMap<String, Preset>,
    compact: bool,
    query: Option<&str>,
    limit: Option<usize>,
    offset: usize,
    sort: ListSort,
) -> Value {
    let mut rows: Vec<Value> = Vec::new();
    let mut factory_rows: Vec<Value> = Vec::new();
    if kind == "system" || kind == "all" {
        let mut status_by_sfz: std::collections::BTreeMap<&str, Value> =
            std::collections::BTreeMap::new();
        for preset in &factory_preset_cache().presets {
            let sample_status = status_by_sfz
                .entry(preset.instrument_sfz.as_str())
                .or_insert_with(|| sample_status(&preset.instrument_sfz))
                .clone();
            let row = serde_json::json!({
                "id": preset.id,
                "name": preset.name,
                "kind": "system",
                "instrument": preset.instrument,
                "instrumentSfz": preset.instrument_sfz,
                "instrumentNoteOctaveOverride": preset.instrument_note_octave_override,
                "sampleStatus": sample_status,
                "requiresSamplePack": requires_sample_pack(&sample_status),
                "scope": if preset.scope == PresetScope::Track { "track" } else { "instrument" },
                "draft": preset.draft,
                "default": default_preset_id_for_instrument(&preset.instrument).is_some_and(|id| id == preset.id),
                "macros": preset.macros.iter().map(|macro_parameter| macro_parameter.name.clone()).collect::<Vec<_>>(),
                "sends": preset.sends,
            });
            factory_rows.push(row.clone());
            if let Some(want) = instrument
                && preset.instrument != want
            {
                continue;
            }
            rows.push(row);
        }
    }
    let sample_library_missing = sample_library_missing_state(&factory_rows);
    if sample_library_missing.is_some() {
        rows.retain(|row| {
            row["kind"].as_str() != Some("system")
                || row["instrumentSfz"]
                    .as_str()
                    .is_none_or(|sfz| sfz.trim().is_empty())
        });
    }
    let mut skipped: Vec<String> = Vec::new();
    if kind == "user" || kind == "all" {
        let (user_presets, bad) = user_library_presets();
        skipped = bad;
        for (preset, path) in user_presets {
            if let Some(want) = instrument
                && preset.instrument != want
            {
                continue;
            }
            let sample_status = sample_status(&preset.instrument_sfz);
            rows.push(serde_json::json!({
                "id": preset.id,
                "name": preset.name,
                "kind": "user",
                "instrument": preset.instrument,
                "instrumentSfz": preset.instrument_sfz,
                "instrumentNoteOctaveOverride": preset.instrument_note_octave_override,
                "sampleStatus": sample_status,
                "requiresSamplePack": requires_sample_pack(&sample_status),
                "scope": if preset.scope == PresetScope::Track { "track" } else { "instrument" },
                "draft": preset.draft,
                "default": false,
                "path": path.display().to_string(),
                "macros": preset.macros.iter().map(|macro_parameter| macro_parameter.name.clone()).collect::<Vec<_>>(),
                "sends": preset.sends,
            }));
        }
    }
    if kind == "user" || kind == "all" {
        for preset in embedded.values() {
            if let Some(want) = instrument
                && preset.instrument != want
            {
                continue;
            }
            let sample_status = sample_status(&preset.instrument_sfz);
            rows.push(serde_json::json!({
                "id": preset.id,
                "name": preset.name,
                "kind": "user",
                "source": "embedded",
                "instrument": preset.instrument,
                "instrumentSfz": preset.instrument_sfz,
                "instrumentNoteOctaveOverride": preset.instrument_note_octave_override,
                "sampleStatus": sample_status,
                "requiresSamplePack": requires_sample_pack(&sample_status),
                "scope": if preset.scope == PresetScope::Track { "track" } else { "instrument" },
                "draft": preset.draft,
                "default": false,
                "macros": preset.macros.iter().map(|macro_parameter| macro_parameter.name.clone()).collect::<Vec<_>>(),
                "sends": preset.sends,
            }));
        }
    }
    if let Some(q) = query.map(str::trim).filter(|q| !q.is_empty()) {
        // ISS-MY6HM5GD-4CD039: multi-word AND matching across id, name, instrument, macros, and sends[].aux.
        let tokens: Vec<String> = q.split_whitespace().map(str::to_ascii_lowercase).collect();
        rows.retain(|row| {
            let matches_token = |tok: &str| {
                ["id", "name", "instrument"].iter().any(|field| {
                    row[*field]
                        .as_str()
                        .is_some_and(|s| s.to_ascii_lowercase().contains(tok))
                }) || row["macros"].as_array().is_some_and(|arr| {
                    arr.iter().any(|m| {
                        m.as_str()
                            .is_some_and(|s| s.to_ascii_lowercase().contains(tok))
                    })
                }) || row["sends"].as_array().is_some_and(|arr| {
                    arr.iter().any(|s| {
                        s["aux"]
                            .as_str()
                            .is_some_and(|a| a.to_ascii_lowercase().contains(tok))
                    })
                })
            };
            tokens.iter().all(|tok| matches_token(tok))
        });
    }
    sort_preset_rows(&mut rows, sort);
    let total = rows.len();
    let offset_clamped = offset > total;
    let start = offset.min(total);
    let end = limit.map_or(total, |lim| start.saturating_add(lim).min(total));
    let mut page: Vec<Value> = rows.drain(start..end).collect();
    if compact {
        for row in &mut page {
            if let Some(obj) = row.as_object_mut() {
                obj.remove("sends");
                obj.remove("macros");
                obj.remove("sampleStatus");
            }
        }
    }
    let has_more = end < total;
    let user_library_dir = match user_preset_library_dir() {
        Ok(dir) => dir,
        Err(message) => {
            let mut response = serde_json::json!({
                "presets": page,
                "count": page.len(),
                "total": total,
                "offset": start,
                "offsetClamped": offset_clamped,
                "hasMore": has_more,
                "warnings": skipped.iter().map(|entry| format!("用户预制文件被跳过（损坏/不合法，未列入清单）: {entry}")).collect::<Vec<_>>(),
                "skipped": skipped,
                "userLibraryDir": format!("无法定位用户预制库: {message}"),
                "exists": false,
                "sampleLibraryMissing": sample_library_missing,
            });
            if sort != ListSort::Default
                && let Some(object) = response.as_object_mut()
            {
                object.insert("sort".to_owned(), Value::from(sort.as_str()));
            }
            return response;
        }
    };
    let user_library_dir_exists = user_library_dir.exists();
    let user_library_dir = user_library_dir.display().to_string();
    let mut response = serde_json::json!({
        "presets": page,
        "count": page.len(),
        "total": total,
        "offset": start,
        "offsetClamped": offset_clamped,
        "hasMore": has_more,
        "warnings": skipped.iter().map(|entry| format!("用户预制文件被跳过（损坏/不合法，未列入清单）: {entry}")).collect::<Vec<_>>(),
        "skipped": skipped,
        "userLibraryDir": user_library_dir,
        "exists": user_library_dir_exists,
        "sampleLibraryMissing": sample_library_missing,
    });
    if sort != ListSort::Default
        && let Some(object) = response.as_object_mut()
    {
        object.insert("sort".to_owned(), Value::from(sort.as_str()));
    }
    response
}

/// 打开工程时校验全部轨引用：系统预制必须在发行表里，用户预制必须在
pub fn validate_preset_references(
    project: &YebanProjectV1,
    embedded: &BTreeMap<String, Preset>,
) -> Result<(), Fault> {
    for track in project.tracks.values() {
        let Some(state) = &track.preset else { continue };
        let Some(id) = &state.preset_id else { continue };
        resolve_preset(embedded, id)?;
    }
    Ok(())
}

/// 打开工程时把已引用但尚未内嵌的用户预制快照补进容器条目；这样库文件
/// 在打开后被删除/写坏也不会让保存回读失败而困死编辑（ISS-MYAH5QDL-AE8264）。
pub fn capture_open_user_presets(
    project: &YebanProjectV1,
    entries: &mut Vec<(String, Vec<u8>)>,
    embedded: &BTreeMap<String, Preset>,
) -> Result<Vec<String>, Fault> {
    let mut seen: BTreeSet<String> = embedded.keys().cloned().collect();
    let mut captured = Vec::new();
    for track in project.tracks.values() {
        let Some(id) = track
            .preset
            .as_deref()
            .and_then(|state| state.preset_id.as_deref())
            .filter(|id| id.starts_with("user:"))
        else {
            continue;
        };
        if !seen.insert(id.to_owned()) {
            continue;
        }
        let preset = resolve_preset(embedded, id)?;
        let bytes = serde_json::to_vec(&preset)
            .map_err(|error| preset_fault(format!("内嵌预制 `{id}` 序列化失败：{error}")))?;
        if bytes.len() > PRESET_MAX_BYTES {
            return Err(preset_fault(format!(
                "内嵌预制 `{id}` 超过 64 KiB 上限（{} 字节）",
                bytes.len()
            )));
        }
        let entry = some_or_return!(
            embedded_entry_name(id),
            Err(preset_fault(format!(
                "用户预制标识 `{id}` 无法映射成包内条目名"
            )))
        );
        entries.push((entry, bytes));
        captured.push(id.to_owned());
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    captured.sort();
    Ok(captured)
}

/// 解析 `categories` 实参：缺省 = 全部六类；未知类名 ⇒ 响亮拒绝。
pub fn parse_categories(raw: Option<&Value>, locale: Locale) -> Result<Vec<&'static str>, Fault> {
    let raw = some_or_return!(raw, Ok(PRESET_CATEGORIES.to_vec()));
    let items = some_or_return!(
        raw.as_array(),
        Err(preset_fault(locale.render(Msg::CategoriesNotArray, &[])))
    );
    // ISS-MYCL71YV-BD32CA: bound array length & reject duplicates rather than silently deduplicating 5000 items.
    if items.len() > PRESET_CATEGORIES.len() {
        return Err(preset_fault(format!(
            "`categories` 最多包含 {} 项（允许 {:?}），实际收到 {} 项",
            PRESET_CATEGORIES.len(),
            PRESET_CATEGORIES,
            items.len()
        )));
    }
    let mut out: Vec<&'static str> = Vec::new();
    for item in items {
        let name = some_or_return!(
            item.as_str(),
            Err(preset_fault(
                locale.render(Msg::CategoriesItemNotString, &[]),
            ))
        );
        let known = PRESET_CATEGORIES
            .iter()
            .find(|candidate| **candidate == name)
            .copied()
            .ok_or_else(|| preset_fault(locale.render(Msg::CategoriesUnknown, &[name])))?;
        if !out.contains(&known) {
            out.push(known);
        }
    }
    if out.is_empty() {
        return Err(preset_fault(locale.render(Msg::CategoriesEmpty, &[])));
    }
    Ok(out)
}

/// 被跳过的宏映射（预设部分类别应用或目标缺失时清除/跳过）的结构化披露记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroMappingSkip {
    /// 所属宏名称（preset.macros[i].name）。
    pub macro_name: String,
    /// 目标设备槽位（`DeviceParam` 映射；其它目标为 `None`）。
    pub slot_index: Option<usize>,
    /// 目标参数索引（`DeviceParam` 映射）。
    pub param_index: Option<usize>,
    /// 机器可读原因（如 `presetDeviceAbsent` / `paramIndexOutOfRange` /
    /// `sendTargetMissing` / `crossTrackTargetMissing`）。
    pub reason: &'static str,
    /// 可读说明（warnings[].message 与旁通 notes 复用）。
    pub message: String,
}

/// 一次预制应用的规划结果（`Op` + 响应里如实报告的跳过项）。
#[derive(Debug)]
pub struct ApplyPlan {
    /// 将要施加的 `Op`（提案路径）。
    pub ops: Vec<Op>,
    /// 跳过的发送（目标 Aux 不存在，只改已有边）。
    pub sends_skipped: Vec<String>,
    /// 被跳过的宏映射（结构化字段：macro/slot_index/reason），不混入 sends_skipped。
    pub macro_mappings_skipped: Vec<MacroMappingSkip>,
    /// 实际动了的类别。
    pub categories: Vec<String>,
    /// 推子被预设改写前后的 `(old_db, new_db)`。
    pub fader_changed: Option<(f32, f32)>,
    /// 声像被预设改写前后的 `(old_pan, new_pan)`。
    pub pan_changed: Option<(f32, f32)>,
    /// 非阻断警告（如同一预制重复应用，ISS-MY9POCJK-5510FE）。
    pub warnings: Vec<String>,
    /// 应用预制时保留的原有非预制设备数量（用于检测叠置警告 ISS-MY5LTLR8-84BA9E）。
    pub kept_user_devices: usize,
    /// 本次应用预制新插入的设备数量。
    pub appended_preset_devices: usize,
}

/// 给一条轨拍一张**应用前**快照：处理参数（通道条 / 四件 / 发送 / 宏）＋
pub fn snapshot_track(
    project: &YebanProjectV1,
    track_id: &EntityId,
) -> Result<TrackPresetSnapshot, Fault> {
    let track = project
        .track(track_id)
        .map_err(|error| from_model("音轨查找", &error))?;
    let current_preset_id = track
        .preset
        .as_deref()
        .and_then(|state| state.preset_id.as_deref());
    let owned_slots: BTreeSet<usize> = preset_owned_slots(track, track_id, current_preset_id)
        .into_iter()
        .collect();
    let mut strip: Map<String, Value> = Map::new();
    let mut effects: Map<String, Value> = Map::new();
    let mut devices: Vec<DeviceDefinition> = Vec::new();
    for (index, device) in track.devices.iter().enumerate() {
        if !owned_slots.contains(&index) {
            // 身份不属于预制管理的设备（哪怕名字以 `Preset: ` 开头）都是手工设备，
            // 必须进 previous.devices，旁通/重套时原样保留（ISS-MYAEU1RJ-44A01A）。
            devices.push(device.clone());
            continue;
        }
        let Some(label) = preset_wrapper_label(device, track_id, current_preset_id) else {
            // 捕获链设备由 captured_chain_slots 身份识别，留在 devices 中按身份还原。
            devices.push(device.clone());
            continue;
        };
        let mut params: Map<String, Value> = Map::new();
        for param in &device.params {
            params.insert(param.name.clone(), Value::from(f64::from(param.value)));
        }
        match label {
            "Channel Strip" => strip = params,
            "Saturation" => {
                effects.insert("saturation".to_owned(), Value::Object(params));
            }
            "Reverb" => {
                effects.insert("reverb".to_owned(), Value::Object(params));
            }
            "Convolution" => {
                effects.insert("convolution".to_owned(), Value::Object(params));
            }
            "Delay" => {
                effects.insert("delay".to_owned(), Value::Object(params));
            }
            _ => {}
        }
    }
    let mut sends: Vec<PresetSend> = Vec::new();
    for edge in project.routing_graph.edges.values() {
        if edge.kind != RoutingKind::SendToAux || edge.source_node != *track_id {
            continue;
        }
        let destination = ok_or_continue!(project.track(&edge.destination_node));
        sends.push(PresetSend {
            aux: destination.name.clone(),
            gain_db: edge.gain_db,
            effect: None,
        });
    }
    Ok(TrackPresetSnapshot {
        sampler: track.sampler.clone(),
        // T-FIX-2016152：手工原链设备（`Preset: ` wrapper 由 strip/effects 两路恢复，
        // 不进这里，否则旁通会重复插）；用身份而非显示名前缀判定，手工命名 `Preset: *` 不被吞。
        devices,
        strip,
        effects,
        sends,
        macros: track.macros.clone(),
        mix: Some(PresetMix {
            fader_db: Some(track.volume_db),
            pan: Some(track.pan),
            mute: Some(track.mute),
            solo: Some(track.solo),
        }),
    })
}

/// 设备链中由预制管理（身份：确定性设备 ID）的槽位；不按显示名判定，
/// 手工设备即使命名成 `Preset: *` 也不会被误删/误恢复（ISS-MYAEU1RJ-44A01A）。
fn preset_owned_slots(track: &TrackV3, track_id: &EntityId, preset_id: Option<&str>) -> Vec<usize> {
    let mut slots: BTreeSet<usize> = captured_chain_slots(track, track_id).into_iter().collect();
    if let Some(preset_id) = preset_id {
        for (index, device) in track.devices.iter().enumerate() {
            if preset_wrapper_label(device, track_id, Some(preset_id)).is_some() {
                slots.insert(index);
            }
        }
    }
    slots.into_iter().collect()
}

/// 兼容旧调用点：按身份取当前预制管理的槽位（需要调用方给当前 preset id）。
fn preset_device_slots_for(
    track: &TrackV3,
    track_id: &EntityId,
    preset_id: Option<&str>,
) -> Vec<usize> {
    preset_owned_slots(track, track_id, preset_id)
}

const PRESET_SLOT_LABELS: [&str; 5] = [
    "Channel Strip",
    "Saturation",
    "Reverb",
    "Convolution",
    "Delay",
];

fn preset_device_id(track_id: &EntityId, preset_id: &str, label: &str) -> EntityId {
    deterministic_id(&format!("preset:{preset_id}:{track_id}:{label}"))
}

/// 预制宏 `SendGain` 的可移植发送引用：按 Aux 名派生稳定标识。
/// 另存时把项目内真实 `edge_id` 改写为该标识，应用时按目标轨同 Aux 名的
/// `SendToAux` 边反查新 `edge_id`，避免跨工程沿用旧边 id 硬报 not found。
fn preset_send_reference_id(aux: &str) -> EntityId {
    deterministic_id(&format!("preset-send-aux:{aux}"))
}

fn preset_wrapper_label(
    device: &DeviceDefinition,
    track_id: &EntityId,
    preset_id: Option<&str>,
) -> Option<&'static str> {
    let preset_id = preset_id?;
    PRESET_SLOT_LABELS
        .iter()
        .copied()
        .find(|label| device.id == preset_device_id(track_id, preset_id, label))
}

/// 造一台预制设备（确定性身份：dryRun 预览与真调用的 `Op` 逐字节相同）。
fn preset_device(
    track_id: &EntityId,
    preset_id: &str,
    label: &str,
    params: Vec<(String, f32)>,
) -> DeviceDefinition {
    DeviceDefinition {
        id: preset_device_id(track_id, preset_id, label),
        name: format!("{PRESET_DEVICE_PREFIX}{label}"),
        kind: DeviceKind::InternalEffect,
        bypassed: false,
        params: params
            .into_iter()
            .map(|(name, value)| ParameterValue {
                name,
                value,
                unit: None,
                param_id: None,
            })
            .collect(),
        latency_samples: 0,
        plugin: None,
        ir_asset: None,
    }
}

/// 捕获链设备的确定性身份（兼容旧 `preset-capture:{track}:{index}` 种子）。
fn captured_chain_id(track_id: &EntityId, index: usize) -> EntityId {
    deterministic_id(&format!("preset-capture:{track_id}:{index}"))
}

/// 捕获链**内置乐器**的确定性身份（与普通设备槽位物理隔离，消除 index-0 碰撞）。
fn captured_instrument_id(track_id: &EntityId, index: usize) -> EntityId {
    deterministic_id(&format!("preset-capture-inst:{track_id}:{index}"))
}

/// 扫出捕获链设备的槽位（升序）。覆盖槽位上界取 `max(track.devices.len(), 64)`，
/// 避免旧链较短时漏检高下标捕获设备。
fn captured_chain_slots(track: &TrackV3, track_id: &EntityId) -> Vec<usize> {
    let scan_limit = track.devices.len().max(64);
    let mut known: std::collections::BTreeSet<EntityId> = BTreeSet::new();
    for index in 0..scan_limit {
        known.insert(captured_chain_id(track_id, index));
        known.insert(captured_instrument_id(track_id, index));
    }
    track
        .devices
        .iter()
        .enumerate()
        .filter(|(_, device)| known.contains(&device.id))
        .map(|(index, _)| index)
        .collect()
}

/// 模拟设备链插入/移除后的最终 `(设备身份, 参数个数)` 列表：供宏相对槽位与
/// 悬空 DeviceParam 泳道判定使用，不修改工程。
fn simulate_final_devices(
    track: &TrackV3,
    track_id: EntityId,
    ops: &[Op],
) -> Vec<(EntityId, usize)> {
    let mut devices: Vec<(EntityId, usize)> = track
        .devices
        .iter()
        .map(|device| (device.id, device.params.len()))
        .collect();
    for op in ops {
        match op {
            Op::RemoveDevice {
                track_id: tid,
                slot_index,
                ..
            } if *tid == track_id => {
                if *slot_index < devices.len() {
                    devices.remove(*slot_index);
                }
            }
            Op::InsertDevice {
                track_id: tid,
                slot_index,
                device,
            } if *tid == track_id => {
                let insert_at = (*slot_index).min(devices.len());
                devices.insert(insert_at, (device.id, device.params.len()));
            }
            _ => {}
        }
    }
    devices
}

/// 给旧工程里未绑定设备身份的 DeviceParam 泳道在设备操作前补上
/// `bound_device_id`，让模型的 Remove/InsertDevice 自动重绑槽位；
/// 新绑定不改变槽位/点位/读开关，只加身份绑定。
fn bind_unbound_device_lanes(track: &TrackV3, track_id: EntityId) -> Vec<Op> {
    let mut ops = Vec::new();
    for (target, lane) in &track.automation_lanes {
        let AutomationTarget::DeviceParam {
            track_id: tid,
            slot_index,
            ..
        } = target
        else {
            continue;
        };
        if *tid != track_id || lane.bound_device_id.is_some() {
            continue;
        }
        let Some(device) = track.devices.get(*slot_index) else {
            continue;
        };
        let mut bound_lane = lane.clone();
        bound_lane.bound_device_id = Some(device.id);
        ops.push(Op::SetAutomationLane {
            target: *target,
            old_lane: Some(lane.clone()),
            new_lane: bound_lane,
        });
    }
    ops
}

/// 设备链变更后，清理绑定到已消失设备的 DeviceParam 泳道并逐条命名披露，
/// 绝不留下指向顶替槽位的悬空泳道。
fn preset_dangling_lane_ops(
    track: &TrackV3,
    track_id: EntityId,
    final_device_ids: &[EntityId],
    context: &str,
) -> (Vec<Op>, Vec<String>) {
    let mut ops = Vec::new();
    let mut warnings = Vec::new();
    for (target, lane) in &track.automation_lanes {
        let AutomationTarget::DeviceParam {
            track_id: tid,
            slot_index,
            param_index,
        } = target
        else {
            continue;
        };
        if *tid != track_id {
            continue;
        }
        let bound = lane
            .bound_device_id
            .or_else(|| track.devices.get(*slot_index).map(|device| device.id));
        let Some(bound) = bound else {
            continue;
        };
        if final_device_ids.contains(&bound) {
            continue;
        }
        let mut previous_lane = lane.clone();
        if previous_lane.bound_device_id.is_none() {
            previous_lane.bound_device_id = Some(bound);
        }
        let device_name = track
            .devices
            .iter()
            .find(|device| device.id == bound)
            .map_or_else(|| "<unknown>".to_owned(), |device| device.name.clone());
        ops.push(Op::RemoveAutomationLane {
            target: *target,
            previous_lane,
        });
        warnings.push(format!(
            "{context} removed DeviceParam automation lane at slot {slot_index} param {param_index} bound to deleted device `{device_name}` ({bound}); lane cleared"
        ));
    }
    (ops, warnings)
}

/// 模拟设备插入/移除后本轨宏映射的自动槽位重映射，用于 SetTrackMacros 的
/// old_macros 前置载荷与实际设备操作后的工程状态对账。
fn simulate_macros_after_device_ops(
    track: &TrackV3,
    track_id: EntityId,
    device_ops: &[Op],
) -> Vec<MacroParameter> {
    let mut macros = track.macros.clone();
    for op in device_ops {
        match op {
            Op::RemoveDevice {
                track_id: tid,
                slot_index,
                ..
            } if *tid == track_id => {
                let removed = *slot_index;
                for macro_parameter in &mut macros {
                    macro_parameter.mappings.retain_mut(|mapping| {
                        let AutomationTarget::DeviceParam {
                            track_id: target_track,
                            slot_index: target_slot,
                            ..
                        } = &mut mapping.target
                        else {
                            return true;
                        };
                        if *target_track != track_id {
                            return true;
                        }
                        match (*target_slot).cmp(&removed) {
                            std::cmp::Ordering::Less => true,
                            std::cmp::Ordering::Equal => false,
                            std::cmp::Ordering::Greater => {
                                *target_slot -= 1;
                                true
                            }
                        }
                    });
                }
            }
            Op::InsertDevice {
                track_id: tid,
                slot_index,
                ..
            } if *tid == track_id => {
                let inserted = *slot_index;
                for macro_parameter in &mut macros {
                    for mapping in &mut macro_parameter.mappings {
                        if let AutomationTarget::DeviceParam {
                            track_id: target_track,
                            slot_index: target_slot,
                            ..
                        } = &mut mapping.target
                            && *target_track == track_id
                            && *target_slot >= inserted
                        {
                            *target_slot += 1;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    macros
}

/// 按设备身份把本轨既有宏映射的 DeviceParam 槽位重绑到设备链最终槽位；
/// 目标设备已消失的映射清除并逐条命名披露（不静默改指顶替设备）。
fn retarget_macros_by_device_identity(
    track: &TrackV3,
    track_id: EntityId,
    final_device_ids: &[EntityId],
) -> (Vec<MacroParameter>, Vec<String>) {
    let mut macros = track.macros.clone();
    let mut warnings = Vec::new();
    for macro_parameter in &mut macros {
        macro_parameter.mappings.retain_mut(|mapping| {
            let AutomationTarget::DeviceParam {
                track_id: target_track,
                slot_index,
                ..
            } = &mut mapping.target
            else {
                return true;
            };
            if *target_track != track_id {
                return true;
            }
            let old_device = track.devices.get(*slot_index).map(|device| {
                (device.id, device.name.clone())
            });
            let Some((old_id, old_name)) = old_device else {
                return false;
            };
            let Some(new_slot) = final_device_ids
                .iter()
                .position(|candidate| *candidate == old_id)
            else {
                warnings.push(format!(
                    "preset device-chain update cleared dangling macro `{}` mapping slot_index {slot_index} (device `{old_name}` was removed)",
                    macro_parameter.name
                ));
                return false;
            };
            *slot_index = new_slot;
            true
        });
    }
    (macros, warnings)
}

/// 把一份预制应用到一条轨的 `Op` 规划（提案路径；不直接改工程）。
pub fn build_apply_ops(
    project: &YebanProjectV1,
    track_id: &EntityId,
    preset: &Preset,
    categories: &[&str],
) -> Result<ApplyPlan, Fault> {
    let track = project
        .track(track_id)
        .map_err(|error| from_model("音轨查找", &error))?;
    let preset_has_internal_inst = preset
        .devices
        .iter()
        .any(|device| device.kind == DeviceKind::InternalInstrument);
    if categories.contains(&"instrument")
        && (!preset.instrument_sfz.is_empty() || preset_has_internal_inst)
        && matches!(
            track.kind,
            yeban_model::TrackKind::AuxReturn | yeban_model::TrackKind::Master
        )
    {
        return Err(preset_fault(format!(
            "音轨 {track_id} 是 {:?} 轨，不能应用 instrument 类预制 `{}`（总线轨没有自己的乐器）；若只想套设备/发送，请显式传 categories 且不含 instrument",
            track.kind, preset.id,
        )));
    }
    let old_state = track.preset.as_deref().cloned();
    // ISS-MY9POCJK-5510FE：同一预制已应用（未旁通）时重复 apply，
    // 当前轨状态就是预制自身，绝不能拿它覆盖原始 previous 快照，
    // 否则随后 bypass 会假成功 no-op（设备/macro 全保留）。
    let already_applied = old_state.as_ref().is_some_and(|state| {
        state.preset_id.as_deref() == Some(preset.id.as_str()) && !state.bypassed
    });
    let mut warnings: Vec<String> = Vec::new();
    let snapshot = match old_state
        .as_ref()
        .filter(|_| already_applied)
        .and_then(|state| state.previous.clone())
    {
        Some(previous) => {
            warnings.push(format!(
                "preset `{}` already applied to track {track_id}; re-applying preserves the original pre-preset snapshot for bypass",
                preset.id
            ));
            previous
        }
        None => {
            if already_applied {
                warnings.push(format!(
                    "preset `{}` already applied to track {track_id} but its pre-preset snapshot is missing; recapturing the current track state as the bypass snapshot",
                    preset.id
                ));
            }
            snapshot_track(project, track_id)?
        }
    };
    let mut sends_skipped: Vec<String> = Vec::new();
    let mut macro_mappings_skipped: Vec<MacroMappingSkip> = Vec::new();
    let mut applied: Vec<String> = Vec::new();
    let old_preset_id = old_state
        .as_ref()
        .and_then(|state| state.preset_id.as_deref());
    let owned_before: BTreeSet<usize> = preset_device_slots_for(track, track_id, old_preset_id)
        .into_iter()
        .collect();
    let mut remove_slots: BTreeSet<usize> = BTreeSet::new();
    let replaces_internal_instrument = categories.contains(&"instrument")
        && preset.instrument_sfz.is_empty()
        && preset_has_internal_inst;
    if replaces_internal_instrument {
        for (index, device) in track.devices.iter().enumerate() {
            if device.kind == DeviceKind::InternalInstrument {
                remove_slots.insert(index);
            }
        }
    }
    // 分类子集只替换所选类别拥有的预制设备；未选类别（如只重套 instrument）
    // 原样保留已有 strip/effects 设备，宏映射与自动化槽位不会悬空（ISS-MYAEU2OZ-595016）。
    if categories.contains(&"strip") {
        for (index, device) in track.devices.iter().enumerate() {
            if preset_wrapper_label(device, track_id, old_preset_id) == Some("Channel Strip") {
                remove_slots.insert(index);
            }
        }
    }
    if categories.contains(&"effects") {
        for (index, device) in track.devices.iter().enumerate() {
            if preset_wrapper_label(device, track_id, old_preset_id)
                .is_some_and(|label| label != "Channel Strip")
            {
                remove_slots.insert(index);
            }
        }
        for slot in captured_chain_slots(track, track_id) {
            if track.devices[slot].kind != DeviceKind::InternalInstrument {
                remove_slots.insert(slot);
            }
        }
        // 对同一轨应用其自身整轨快照时，原始设备身份与 preset.devices 相同，
        // 必须移除原链再插入捕获副本，否则设备链翻倍（保留 T-FIX-2016152 行为）。
        let snapshot_ids: BTreeSet<EntityId> = preset
            .devices
            .iter()
            .filter(|device| device.kind != DeviceKind::InternalInstrument)
            .map(|device| device.id)
            .collect();
        for (index, device) in track.devices.iter().enumerate() {
            if snapshot_ids.contains(&device.id) {
                remove_slots.insert(index);
            }
        }
    }
    let mut device_ops: Vec<Op> = Vec::new();
    let mut device_len = track.devices.len();
    let mut used_ids: BTreeSet<EntityId> = track
        .devices
        .iter()
        .enumerate()
        .filter(|(idx, _)| !remove_slots.contains(idx))
        .map(|(_, device)| device.id)
        .collect();
    for slot in remove_slots.iter().copied().rev() {
        device_ops.push(Op::RemoveDevice {
            track_id: *track_id,
            slot_index: slot,
            previous_device: track.devices[slot].clone(),
        });
        device_len -= 1;
    }
    let kept_user_devices = track
        .devices
        .iter()
        .enumerate()
        .filter(|(idx, _)| !remove_slots.contains(idx) && !owned_before.contains(idx))
        .count();
    // 宏映射的相对槽位按预制自身链布局解析：内部乐器 → 捕获的非乐器设备 →
    // Channel Strip → Saturation/Reverb/Convolution/Delay；不使用 kept_user 偏移。
    let mut preset_role_ids: Vec<Option<EntityId>> = Vec::new();
    if replaces_internal_instrument {
        let mut insert_pos = 0usize;
        for (index, device) in preset.devices.iter().enumerate() {
            if device.kind != DeviceKind::InternalInstrument {
                continue;
            }
            let mut rebuilt = device.clone();
            let mut key = index;
            let mut candidate = captured_instrument_id(track_id, key);
            while !used_ids.insert(candidate) {
                key += 1;
                candidate = captured_instrument_id(track_id, key);
            }
            rebuilt.id = candidate;
            device_ops.push(Op::InsertDevice {
                track_id: *track_id,
                slot_index: insert_pos,
                device: rebuilt,
            });
            insert_pos += 1;
            device_len += 1;
            preset_role_ids.push(Some(candidate));
        }
    } else {
        for (index, device) in preset.devices.iter().enumerate() {
            if device.kind == DeviceKind::InternalInstrument {
                preset_role_ids.push(Some(captured_instrument_id(track_id, index)));
            }
        }
    }
    let mut captured_role_ids: Vec<Option<EntityId>> = Vec::new();
    for (index, device) in preset.devices.iter().enumerate() {
        if device.kind == DeviceKind::InternalInstrument {
            continue;
        }
        if categories.contains(&"effects") {
            let mut rebuilt = device.clone();
            let mut key = index;
            let mut candidate = captured_chain_id(track_id, key);
            while !used_ids.insert(candidate) {
                key += 1;
                candidate = captured_chain_id(track_id, key);
            }
            rebuilt.id = candidate;
            device_ops.push(Op::InsertDevice {
                track_id: *track_id,
                slot_index: device_len,
                device: rebuilt,
            });
            device_len += 1;
            captured_role_ids.push(Some(candidate));
        } else {
            captured_role_ids.push(Some(captured_chain_id(track_id, index)));
        }
    }
    preset_role_ids.extend(captured_role_ids);
    let strip_params = strip_param_pairs(&preset.strip);
    if !strip_params.is_empty() {
        let strip_id = preset_device_id(track_id, &preset.id, "Channel Strip");
        if categories.contains(&"strip") {
            device_ops.push(Op::InsertDevice {
                track_id: *track_id,
                slot_index: device_len,
                device: preset_device(track_id, &preset.id, "Channel Strip", strip_params),
            });
            device_len += 1;
        }
        preset_role_ids.push(Some(strip_id));
    }
    if categories.contains(&"strip") {
        applied.push("strip".to_owned());
    }
    let effect_sections: Vec<EffectSection> = vec![
        (
            "Saturation",
            preset
                .saturation
                .as_ref()
                .map(|params| effect_param_pairs("saturation", params)),
        ),
        (
            "Reverb",
            preset
                .reverb
                .as_ref()
                .map(yeban_model::preset::PresetReverb::param_pairs),
        ),
        (
            "Convolution",
            preset
                .convolution
                .as_ref()
                .map(yeban_model::preset::PresetConvolution::param_pairs),
        ),
        (
            "Delay",
            preset
                .delay
                .as_ref()
                .map(|params| effect_param_pairs("delay", params)),
        ),
    ];
    for (label, pairs) in effect_sections {
        let Some(pairs) = pairs else { continue };
        if pairs.is_empty() {
            continue;
        }
        let id = preset_device_id(track_id, &preset.id, label);
        if categories.contains(&"effects") {
            device_ops.push(Op::InsertDevice {
                track_id: *track_id,
                slot_index: device_len,
                device: preset_device(track_id, &preset.id, label, pairs),
            });
            device_len += 1;
        }
        preset_role_ids.push(Some(id));
    }
    if categories.contains(&"effects") {
        applied.push("effects".to_owned());
    }
    let final_devices = simulate_final_devices(track, *track_id, &device_ops);
    let final_device_ids: Vec<EntityId> = final_devices.iter().map(|(id, _)| *id).collect();
    let simulated_macros = simulate_macros_after_device_ops(track, *track_id, &device_ops);
    let (dangling_lane_ops, dangling_warnings) =
        preset_dangling_lane_ops(track, *track_id, &final_device_ids, "preset re-apply");
    warnings.extend(dangling_warnings);
    let mut ops: Vec<Op> = bind_unbound_device_lanes(track, *track_id);
    ops.extend(device_ops);
    ops.extend(dangling_lane_ops);
    if categories.contains(&"sends") {
        collect_preset_send_ops(
            project,
            *track_id,
            &preset.sends,
            &mut ops,
            &mut sends_skipped,
        );
        applied.push("sends".to_owned());
    }
    if categories.contains(&"macros") {
        let target_send_edges = preset_track_send_edges_by_aux(project, *track_id);
        let target_send_edge_ids: BTreeSet<EntityId> = target_send_edges
            .values()
            .map(|(edge_id, _)| *edge_id)
            .collect();
        let portable_send_edges: std::collections::BTreeMap<EntityId, EntityId> = preset
            .sends
            .iter()
            .filter_map(|send| {
                let (edge_id, _) = target_send_edges.get(send.aux.as_str())?;
                Some((preset_send_reference_id(&send.aux), *edge_id))
            })
            .collect();
        let final_device_param_counts: Vec<usize> =
            final_devices.iter().map(|(_, count)| *count).collect();
        let final_device_count = final_device_param_counts.len();
        let preset_has_chain = !preset.devices.is_empty()
            || preset.strip.as_object().is_some_and(|m| !m.is_empty())
            || preset.saturation.is_some()
            || preset.reverb.is_some()
            || preset.convolution.is_some()
            || preset.delay.is_some();
        let is_subset_without_chain = preset_has_chain
            && (!categories.contains(&"instrument")
                || !categories.contains(&"strip")
                || !categories.contains(&"effects"));
        let mut new_macros: Vec<MacroParameter> = Vec::with_capacity(preset.macros.len());
        for macro_parameter in &preset.macros {
            let mut rebound: Vec<MacroMapping> = Vec::with_capacity(macro_parameter.mappings.len());
            let source_track_id = preset.source_track_id;
            for mapping in &macro_parameter.mappings {
                let mapping_track = mapping.target.track_id();
                let is_cross_track = mapping_track != *track_id
                    && source_track_id.is_some_and(|source| mapping_track != source);
                if is_cross_track {
                    let original = mapping.target;
                    match original.validate_against(project) {
                        Ok(()) => rebound.push(MacroMapping {
                            target: original,
                            depth: mapping.depth,
                        }),
                        Err(error) => {
                            let original_track = original.track_id().to_canonical_string();
                            let applied_track = track_id.to_canonical_string();
                            macro_mappings_skipped.push(MacroMappingSkip {
                                macro_name: macro_parameter.name.clone(),
                                slot_index: None,
                                param_index: None,
                                reason: "crossTrackTargetMissing",
                                message: format!(
                                    "preset `{}` cleared non-portable cross-track macro `{}` mapping {original:?} to track {original_track}: target is unavailable ({error}); cross-track mappings are never rewritten onto the applied track {applied_track}",
                                    preset.id, macro_parameter.name,
                                ),
                            });
                        }
                    }
                    continue;
                }
                let target = match mapping.target {
                    AutomationTarget::TrackVolume { .. } => AutomationTarget::TrackVolume {
                        track_id: *track_id,
                    },
                    AutomationTarget::TrackPan { .. } => AutomationTarget::TrackPan {
                        track_id: *track_id,
                    },
                    AutomationTarget::SendGain { edge_id, .. } => {
                        if target_send_edge_ids.contains(&edge_id) {
                            AutomationTarget::SendGain {
                                track_id: *track_id,
                                edge_id,
                            }
                        } else if let Some(mapped_edge_id) = portable_send_edges.get(&edge_id) {
                            AutomationTarget::SendGain {
                                track_id: *track_id,
                                edge_id: *mapped_edge_id,
                            }
                        } else {
                            macro_mappings_skipped.push(MacroMappingSkip {
                                macro_name: macro_parameter.name.clone(),
                                slot_index: None,
                                param_index: None,
                                reason: "sendTargetMissing",
                                message: format!(
                                    "preset `{}` cleared dangling macro `{}` SendGain mapping {edge_id} (no target-track SendToAux edge matches saved aux)",
                                    preset.id, macro_parameter.name
                                ),
                            });
                            continue;
                        }
                    }
                    AutomationTarget::DeviceParam {
                        slot_index,
                        param_index,
                        ..
                    } => {
                        let Some(role_id) = preset_role_ids.get(slot_index) else {
                            return Err(preset_fault(format!(
                                "preset `{}` macro `{}` mapping slot_index {slot_index} out of bounds (device count {final_device_count})",
                                preset.id, macro_parameter.name,
                            )));
                        };
                        let shifted_slot = role_id.and_then(|id| {
                            final_device_ids
                                .iter()
                                .position(|candidate| *candidate == id)
                        });
                        let Some(shifted_slot) = shifted_slot else {
                            if is_subset_without_chain {
                                macro_mappings_skipped.push(MacroMappingSkip {
                                    macro_name: macro_parameter.name.clone(),
                                    slot_index: Some(slot_index),
                                    param_index: Some(param_index),
                                    reason: "presetDeviceAbsent",
                                    message: format!(
                                        "preset `{}` cleared dangling macro `{}` mapping slot_index {slot_index} (target preset device absent after subset apply, device count {final_device_count})",
                                        preset.id, macro_parameter.name
                                    ),
                                });
                                continue;
                            }
                            return Err(preset_fault(format!(
                                "preset `{}` macro `{}` mapping slot_index {slot_index} out of bounds (device count {final_device_count})",
                                preset.id, macro_parameter.name,
                            )));
                        };
                        let param_count = final_device_param_counts[shifted_slot];
                        if param_index >= param_count {
                            if is_subset_without_chain {
                                macro_mappings_skipped.push(MacroMappingSkip {
                                    macro_name: macro_parameter.name.clone(),
                                    slot_index: Some(shifted_slot),
                                    param_index: Some(param_index),
                                    reason: "paramIndexOutOfRange",
                                    message: format!(
                                        "preset `{}` cleared dangling macro `{}` mapping slot_index {shifted_slot} param_index {param_index} (out of range, param count {param_count})",
                                        preset.id, macro_parameter.name
                                    ),
                                });
                                continue;
                            }
                            return Err(preset_fault(format!(
                                "preset `{}` macro `{}` mapping slot_index {shifted_slot} param_index {param_index} out of bounds (param count {param_count})",
                                preset.id, macro_parameter.name,
                            )));
                        }
                        AutomationTarget::DeviceParam {
                            track_id: *track_id,
                            slot_index: shifted_slot,
                            param_index,
                        }
                    }
                    AutomationTarget::Macro { macro_index, .. } => AutomationTarget::Macro {
                        track_id: *track_id,
                        macro_index,
                    },
                    AutomationTarget::MidiCc {
                        controller,
                        channel,
                        ..
                    } => AutomationTarget::MidiCc {
                        track_id: *track_id,
                        controller,
                        channel,
                    },
                };
                rebound.push(MacroMapping {
                    target,
                    depth: mapping.depth,
                });
            }
            new_macros.push(MacroParameter {
                name: macro_parameter.name.clone(),
                value: macro_parameter.value,
                mappings: rebound,
            });
        }
        if new_macros != simulated_macros {
            let cascade_ticks = super::section_build::ticks_per_bar(project);
            let mut macro_ops = vec![Op::SetTrackMacros {
                track_id: *track_id,
                old_macros: simulated_macros.clone(),
                new_macros: new_macros.clone(),
            }];
            // 修复 ISS-MXW3S2FX-6AC114：预设落地非零宏值时同步展开级联自动化点，
            // 使离线渲染立即生效（与手动调用 yeban_set_macro 同语义）。
            let mut planned_points: BTreeSet<(AutomationTarget, EntityId)> = BTreeSet::new();
            for (macro_index, mp) in new_macros.iter().enumerate() {
                if mp.value == 0.0 || mp.mappings.is_empty() {
                    continue;
                }
                for (mapping_index, mapping) in mp.mappings.iter().enumerate() {
                    let target = mapping.target;
                    let Ok(baseline) = target.static_value(project) else {
                        continue;
                    };
                    let mut target_val = baseline + mp.value * mapping.depth;
                    if matches!(target, AutomationTarget::Macro { .. }) {
                        target_val = target_val.clamp(0.0, 1.0);
                    }
                    let target_track = project.tracks.get(&target.track_id());
                    for (step, tick) in [0_u64, cascade_ticks].into_iter().enumerate() {
                        let point_id = yeban_model::ids::macro_cascade_point_id(
                            *track_id,
                            macro_index,
                            mapping_index,
                            step,
                        );
                        let old_point = target_track
                            .and_then(|t| t.automation_lanes.get(&target))
                            .and_then(|lane| lane.points.get(&point_id))
                            .copied();
                        let value = if step == 0 { baseline } else { target_val };
                        planned_points.insert((target, point_id));
                        macro_ops.push(Op::SetAutomationPoint {
                            target,
                            point_id,
                            old_point,
                            new_point: yeban_model::project::AutomationPoint {
                                id: point_id,
                                tick,
                                value,
                                curve: yeban_model::CurveType::SCurve,
                            },
                        });
                    }
                }
            }
            // 重套预设：清理旧宏映射遗留的级联点（删映射 / 换目标 / 换宏值归零时
            // 不能留下孤儿点继续压参数或悬空引用旧设备槽）。
            let old_cascade_ids: BTreeSet<EntityId> = track
                .macros
                .iter()
                .enumerate()
                .flat_map(|(macro_index, mp)| {
                    (0..mp.mappings.len()).flat_map(move |mapping_index| {
                        [0_usize, 1].into_iter().map(move |step| {
                            yeban_model::ids::macro_cascade_point_id(
                                *track_id,
                                macro_index,
                                mapping_index,
                                step,
                            )
                        })
                    })
                })
                .collect();
            if !old_cascade_ids.is_empty() {
                for (target, lane) in &track.automation_lanes {
                    for (point_id, point) in &lane.points {
                        if old_cascade_ids.contains(point_id)
                            && !planned_points.contains(&(*target, *point_id))
                        {
                            macro_ops.push(Op::RemoveAutomationPoint {
                                target: *target,
                                point_id: *point_id,
                                previous_point: *point,
                            });
                        }
                    }
                }
            }
            ops.extend(macro_ops);
        }
        applied.push("macros".to_owned());
    }
    if !categories.contains(&"macros") {
        let (preserved_macros, mut preserved_warnings) =
            retarget_macros_by_device_identity(track, *track_id, &final_device_ids);
        warnings.append(&mut preserved_warnings);
        if preserved_macros != simulated_macros {
            ops.push(Op::SetTrackMacros {
                track_id: *track_id,
                old_macros: simulated_macros.clone(),
                new_macros: preserved_macros,
            });
        }
    }
    let mut fader_changed: Option<(f32, f32)> = None;
    let mut pan_changed: Option<(f32, f32)> = None;
    if categories.contains(&"mix") {
        // T-FIX-2017105：整轨快照捕获的推子/声像/静音/独奏必须真实恢复，
        // 不得捕获了却静默丢弃；旧文件只有 mute/solo 时只恢复写了的项。
        // ISS-MYBVEXNG-B7F848: only claim "mix" applied when preset actually carries Track-scope mix data.
        let mut mix_present = false;
        if let Some(mix) = preset.mix {
            // 乐器预制（Instrument scope，含全部工厂预制）里的 fader_db/pan/mute/solo
            // 只是快照缺省值（0 dB / pan 0.0 / 未静音 / 未独奏）；应用到已有混音轨道时
            // 不得静默改写用户的声像、推子、静音或独奏状态。
            // 只有整轨快照（Track scope）才恢复混音条参数。
            if preset.scope == PresetScope::Track {
                mix_present = true;
                if let Some(fader_db) = mix.fader_db
                    && fader_db != track.volume_db
                {
                    fader_changed = Some((track.volume_db, fader_db));
                    ops.push(Op::SetParam {
                        target: AutomationTarget::TrackVolume {
                            track_id: *track_id,
                        },
                        old_val: track.volume_db,
                        new_val: fader_db,
                    });
                }
                if let Some(pan) = mix.pan
                    && pan != track.pan
                {
                    pan_changed = Some((track.pan, pan));
                    ops.push(Op::SetParam {
                        target: AutomationTarget::TrackPan {
                            track_id: *track_id,
                        },
                        old_val: track.pan,
                        new_val: pan,
                    });
                }
                if let Some(mute) = mix.mute
                    && mute != track.mute
                {
                    ops.push(Op::SetTrackMute {
                        track_id: *track_id,
                        old_mute: track.mute,
                        new_mute: mute,
                    });
                }
                if let Some(solo) = mix.solo
                    && solo != track.solo
                {
                    ops.push(Op::SetTrackSolo {
                        track_id: *track_id,
                        old_solo: track.solo,
                        new_solo: solo,
                    });
                }
            }
        }
        if mix_present {
            applied.push("mix".to_owned());
        } else {
            warnings.push(format!(
                "preset `{}` has no Track-scope `mix` section; mix category was not applied",
                preset.id
            ));
        }
    }
    if preset.scope == PresetScope::Track && !preset.automation_lanes.is_empty() {
        for saved_lane in &preset.automation_lanes {
            let target = match saved_lane.kind.as_str() {
                "TrackVolume" => Some(AutomationTarget::TrackVolume {
                    track_id: *track_id,
                }),
                "TrackPan" => Some(AutomationTarget::TrackPan {
                    track_id: *track_id,
                }),
                "DeviceParam" => match (saved_lane.slot_index, saved_lane.param_index) {
                    (Some(slot_index), Some(param_index)) => Some(AutomationTarget::DeviceParam {
                        track_id: *track_id,
                        slot_index,
                        param_index,
                    }),
                    _ => None,
                },
                "Macro" => saved_lane
                    .macro_index
                    .map(|macro_index| AutomationTarget::Macro {
                        track_id: *track_id,
                        macro_index,
                    }),
                "MidiCc" => saved_lane
                    .controller
                    .map(|controller| AutomationTarget::MidiCc {
                        track_id: *track_id,
                        controller,
                        channel: saved_lane.channel,
                    }),
                _ => None,
            };
            let Some(target) = target else { continue };
            for pt in &saved_lane.points {
                let old_point = track
                    .automation_lanes
                    .get(&target)
                    .and_then(|l| l.points.get(&pt.id))
                    .copied();
                ops.push(Op::SetAutomationPoint {
                    target,
                    point_id: pt.id,
                    old_point,
                    new_point: *pt,
                });
            }
        }
        applied.push("automation".to_owned());
    }
    if preset.scope == PresetScope::Track && !preset.clips.is_empty() {
        for saved_clip in &preset.clips {
            let clip_id = EntityId::new();
            let placement_id = EntityId::new();
            let mut notes_map = BTreeMap::new();
            for n in &saved_clip.notes {
                let mut cloned = n.clone();
                let new_note_id = EntityId::new();
                cloned.id = new_note_id;
                notes_map.insert(new_note_id, cloned);
            }
            let clip = yeban_model::ClipPoolEntry {
                id: clip_id,
                name: saved_clip.name.clone(),
                content: yeban_model::ClipContent::Midi { notes: notes_map },
            };
            let placement = yeban_model::ClipPlacement {
                id: placement_id,
                clip_id,
                start_tick: saved_clip.start_tick,
                duration_ticks: saved_clip.duration_ticks,
                ..yeban_model::ClipPlacement::default()
            };
            ops.push(Op::AddClip { clip });
            ops.push(Op::AddClipPlacement {
                track_id: *track_id,
                placement,
            });
        }
        applied.push("clips".to_owned());
    }
    let preset_internal_inst = preset
        .devices
        .iter()
        .find(|device| device.kind == DeviceKind::InternalInstrument);
    if categories.contains(&"instrument") && !preset.instrument_sfz.is_empty() {
        let new_sampler = Some(yeban_model::SamplerBinding {
            note_octave_override: preset.instrument_note_octave_override,
            path: preset.instrument_sfz.clone(),
        });
        if track.sampler != new_sampler {
            ops.push(Op::SetTrackSampler {
                track_id: *track_id,
                old_sampler: track.sampler.clone(),
                new_sampler,
            });
        }
        applied.push("instrument".to_owned());
    } else if categories.contains(&"instrument")
        && preset.instrument_sfz.is_empty()
        && preset_internal_inst.is_some()
    {
        if track.sampler.is_some() {
            ops.push(Op::SetTrackSampler {
                track_id: *track_id,
                old_sampler: track.sampler.clone(),
                new_sampler: None,
            });
        }
        applied.push("instrument".to_owned());
    }
    let auto_load = old_state.as_ref().is_none_or(|state| state.auto_load);
    // 同一预制分次应用不同类别时并集记录，否则 bypass 后 unbypass 会丢先前类别。
    let mut applied_categories: Vec<String> = if already_applied {
        old_state
            .as_ref()
            .map(|state| state.applied_categories.clone())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    for category in categories {
        if !applied_categories.iter().any(|c| c == category) {
            applied_categories.push((*category).to_owned());
        }
    }
    ops.push(Op::SetTrackPreset {
        track_id: *track_id,
        old_preset: old_state,
        new_preset: Some(TrackPresetState {
            preset_id: Some(preset.id.clone()),
            bypassed: false,
            auto_load,
            previous: Some(snapshot),
            applied_categories,
        }),
    });
    let appended_preset_devices = ops
        .iter()
        .filter(|op| matches!(op, Op::InsertDevice { .. }))
        .count();
    Ok(ApplyPlan {
        ops,
        sends_skipped,
        macro_mappings_skipped,
        categories: applied,
        fader_changed,
        pan_changed,
        warnings,
        kept_user_devices,
        appended_preset_devices,
    })
}

/// 旁通开关的 `Op` 规划。
pub fn build_bypass_ops(
    project: &YebanProjectV1,
    track_id: &EntityId,
    bypassed: bool,
    embedded: &BTreeMap<String, Preset>,
) -> Result<(Vec<Op>, Vec<String>), Fault> {
    let track = project
        .track(track_id)
        .map_err(|error| from_model("音轨查找", &error))?;
    let state = track
        .preset
        .as_deref()
        .cloned()
        .ok_or_else(|| preset_fault(format!("音轨 {track_id} 没有预制状态，旁通无从谈起")))?;
    // ISS-MY9POCJK-5510FE：冗余切换响亮报错。未旁通时 unbypass 会重走
    // apply 并冲掉 pre-preset 快照；已旁通时再 bypass 会拿旧快照覆盖旁通后编辑。
    if state.bypassed == bypassed {
        return Err(fault_json!(
            conflict,
            format!(
                "音轨 {track_id} 的预制{}，不能重复{}",
                if bypassed { "已旁通" } else { "未旁通" },
                if bypassed { "旁通" } else { "取消旁通" }
            ),
            "reason": if bypassed { "presetAlreadyBypassed" } else { "presetNotBypassed" },
            "trackId": track_id.to_canonical_string(),
            "presetId": state.preset_id.clone(),
            "hint": if bypassed {
                "preset is already bypassed; call yeban_preset_bypass with bypassed:false to restore it"
            } else {
                "preset is not bypassed; call yeban_preset_bypass with bypassed:true first, or yeban_apply_preset to re-apply"
            }
        ));
    }
    if !bypassed {
        let id = some_or_return!(
            &state.preset_id,
            Err(preset_fault(format!(
                "音轨 {track_id} 没有当前预制，无法取消旁通"
            )))
        );
        let preset = resolve_preset(embedded, id)?;
        let categories: Vec<&str> = if state.applied_categories.is_empty() {
            PRESET_CATEGORIES.to_vec()
        } else {
            state
                .applied_categories
                .iter()
                .map(String::as_str)
                .collect()
        };
        let plan = build_apply_ops(project, track_id, &preset, &categories)?;
        let mut notes = plan.sends_skipped;
        notes.extend(
            plan.macro_mappings_skipped
                .iter()
                .map(|skip| skip.message.clone()),
        );
        notes.extend(plan.warnings);
        return Ok((plan.ops, notes));
    }
    let previous = some_or_return!(
        &state.previous,
        Err(preset_fault(format!(
            "音轨 {track_id} 没有应用前快照（previous 为空），旁通无法恢复"
        )))
    );
    let mut sends_skipped: Vec<String> = Vec::new();
    let mut device_ops: Vec<Op> = Vec::new();
    let mut device_len = track.devices.len();
    // T-FIX-2016152：合并全部待移除下标并一次性降序移除，避免两轮删除导致下标偏移；
    // 同时记下本轮移除的下标——快照原链里可能含上轮捕获副本（同身份），只跳过移除后仍在链上的身份。
    // 身份按确定性 ID 判定，绝不按 `Preset: ` 显示名误删手工设备（ISS-MYAEU1RJ-44A01A）。
    let mut removed: BTreeSet<usize> =
        preset_device_slots_for(track, track_id, state.preset_id.as_deref())
            .into_iter()
            .collect();
    removed.extend(captured_chain_slots(track, track_id));
    for &slot in removed.iter().rev() {
        device_ops.push(Op::RemoveDevice {
            track_id: *track_id,
            slot_index: slot,
            previous_device: track.devices[slot].clone(),
        });
        device_len -= 1;
    }
    // T-FIX-2016152：把应用前快照里的手工原链设备放回来。应用时与预制同身份的
    // 原设备已被移除，不放回则旁通会丢设备；`Preset: ` wrapper 设备由下面的 strip /
    // effects 两路恢复，不在这里重复插。
    for device in &previous.devices {
        let survives = track
            .devices
            .iter()
            .enumerate()
            .any(|(index, existing)| !removed.contains(&index) && existing.id == device.id);
        if survives {
            continue;
        }
        device_ops.push(Op::InsertDevice {
            track_id: *track_id,
            slot_index: device_len,
            device: device.clone(),
        });
        device_len += 1;
    }
    if !previous.strip.is_empty() {
        let params: Vec<(String, f32)> = previous
            .strip
            .iter()
            .filter_map(|(name, value)| value.as_f64().map(|number| (name.clone(), number as f32)))
            .collect();
        device_ops.push(Op::InsertDevice {
            track_id: *track_id,
            slot_index: device_len,
            device: preset_device(
                track_id,
                state.preset_id.as_deref().unwrap_or(""),
                "Channel Strip",
                params,
            ),
        });
        device_len += 1;
    }
    for (kind, label) in [
        ("saturation", "Saturation"),
        ("reverb", "Reverb"),
        ("convolution", "Convolution"),
        ("delay", "Delay"),
    ] {
        let params = some_or_continue!(previous.effects.get(kind).and_then(Value::as_object));
        let pairs: Vec<(String, f32)> = params
            .iter()
            .filter_map(|(name, value)| value.as_f64().map(|number| (name.clone(), number as f32)))
            .collect();
        if pairs.is_empty() {
            continue;
        }
        device_ops.push(Op::InsertDevice {
            track_id: *track_id,
            slot_index: device_len,
            device: preset_device(
                track_id,
                state.preset_id.as_deref().unwrap_or(""),
                label,
                pairs,
            ),
        });
        device_len += 1;
    }
    let final_devices = simulate_final_devices(track, *track_id, &device_ops);
    let final_device_ids: Vec<EntityId> = final_devices.iter().map(|(id, _)| *id).collect();
    let simulated_macros = simulate_macros_after_device_ops(track, *track_id, &device_ops);
    let (dangling_lane_ops, dangling_warnings) =
        preset_dangling_lane_ops(track, *track_id, &final_device_ids, "preset bypass");
    sends_skipped.extend(dangling_warnings);
    let mut ops: Vec<Op> = bind_unbound_device_lanes(track, *track_id);
    ops.extend(device_ops);
    ops.extend(dangling_lane_ops);
    // ISS-MY7TDE22-3FE98A：快照外（preset 应用之后）主线新绑的 sampler 不能在旁通时被静默清掉。
    if track.sampler != previous.sampler && previous.sampler.is_some() {
        ops.push(Op::SetTrackSampler {
            track_id: *track_id,
            old_sampler: track.sampler.clone(),
            new_sampler: previous.sampler.clone(),
        });
    }
    collect_preset_send_ops(
        project,
        *track_id,
        &previous.sends,
        &mut ops,
        &mut sends_skipped,
    );
    let applied_macros = state.applied_categories.is_empty()
        || state.applied_categories.iter().any(|c| c == "macros");
    let applied_mix =
        state.applied_categories.is_empty() || state.applied_categories.iter().any(|c| c == "mix");
    if applied_macros && previous.macros != simulated_macros {
        ops.push(Op::SetTrackMacros {
            track_id: *track_id,
            old_macros: simulated_macros.clone(),
            new_macros: previous.macros.clone(),
        });
    }
    if applied_mix && let Some(mix) = previous.mix {
        if let Some(fader_db) = mix.fader_db
            && fader_db != track.volume_db
        {
            ops.push(Op::SetParam {
                target: AutomationTarget::TrackVolume {
                    track_id: *track_id,
                },
                old_val: track.volume_db,
                new_val: fader_db,
            });
        }
        if let Some(pan) = mix.pan
            && pan != track.pan
        {
            ops.push(Op::SetParam {
                target: AutomationTarget::TrackPan {
                    track_id: *track_id,
                },
                old_val: track.pan,
                new_val: pan,
            });
        }
    }
    ops.push(Op::SetTrackPreset {
        track_id: *track_id,
        old_preset: Some(state.clone()),
        new_preset: Some(TrackPresetState {
            preset_id: state.preset_id.clone(),
            bypassed: true,
            auto_load: state.auto_load,
            previous: Some(previous.clone()),
            applied_categories: state.applied_categories.clone(),
        }),
    });
    Ok((ops, sends_skipped))
}

/// 把扁平的通道条参数对嵌回 `ChannelStripParams` 形状（另存用）。
#[must_use]
pub fn nest_strip(pairs: &[(String, f32)]) -> Value {
    let get = |name: &str| -> Option<f64> {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| f64::from(*value))
    };
    let group = |prefix: &str, fields: &[&str]| -> Map<String, Value> {
        let mut map = Map::new();
        for field in fields {
            let key = format!("{prefix}{field}");
            if let Some(value) = get(&key) {
                map.insert((*field).to_owned(), Value::from(value));
            }
        }
        map
    };
    let mut strip = Map::new();
    for key in [
        "input_gain_db",
        "output_gain_db",
        "width",
        "mono_below_hz",
        "strip_width_bass_mono",
        "ms_side_gain_db",
        "ms_mid_gain_db",
        "ms_mid_freq_hz",
    ] {
        let found = get(key).or_else(|| {
            (key == "strip_width_bass_mono")
                .then(|| get("width_bass_mono"))
                .flatten()
        });
        if let Some(value) = found {
            strip.insert(key.to_owned(), Value::from(value));
        }
    }
    if let Some(value) = get("strip_width") {
        strip.insert("width".to_owned(), Value::from(value));
    }
    for key in ["eq_enabled", "filter_enabled", "compressor_enabled"] {
        if let Some(value) = get(key) {
            strip.insert(key.to_owned(), Value::from(value > 0.0));
        }
    }
    if let Some(value) = get("hpf_hz") {
        strip.insert("hpf".to_owned(), serde_json::json!({"freq_hz": value}));
    }
    let eq = group(
        "eq_",
        &[
            "low_gain",
            "low_freq",
            "mid_gain",
            "mid_freq",
            "mid_q",
            "high_gain",
            "high_freq",
        ],
    );
    if !eq.is_empty() {
        strip.insert("eq".to_owned(), Value::Object(eq));
    }
    let filter = group("", &["cutoff_hz", "resonance", "drive"]);
    if !filter.is_empty() {
        strip.insert("filter".to_owned(), Value::Object(filter));
    }
    let compressor = group(
        "",
        &[
            "threshold_db",
            "ratio",
            "knee_db",
            "detector_s",
            "attack_s",
            "release_s",
            "makeup_db",
        ],
    );
    if !compressor.is_empty() {
        strip.insert("compressor".to_owned(), Value::Object(compressor));
    }
    // 参数名与文件键名不一致的两处须显式映射（T-FIX-2020553）：
    // deq_freq -> freq_hz、deq_cut_db -> max_cut_db；此前按
    // deq_freq_hz/deq_max_cut_db 查找恒落空，保存静默丢弃两参。
    let mut dyn_eq = Map::new();
    for (param, field) in [
        ("deq_freq", "freq_hz"),
        ("deq_threshold_db", "threshold_db"),
        ("deq_cut_db", "max_cut_db"),
        ("deq_q", "q"),
        ("deq_ratio", "ratio"),
    ] {
        if let Some(value) = get(param) {
            dyn_eq.insert(field.to_owned(), Value::from(value));
        }
    }
    if let Some(value) = get("deq_upward") {
        dyn_eq.insert("upward".to_owned(), Value::from(value > 0.0));
    }
    if !dyn_eq.is_empty() {
        strip.insert("dyn_eq".to_owned(), Value::Object(dyn_eq));
    }
    Value::Object(strip)
}

/// 把扁平的效果参数对嵌回对应器件的参数对象（另存用）。
#[must_use]
pub fn nest_effect(kind: &str, pairs: &[(String, f32)]) -> Value {
    let mut map = Map::new();
    let prefixes: &[&str] = match kind {
        "reverb" => &["reverb_"],
        "convolution" => &["conv_"],
        "delay" => &["delay_"],
        "saturation" => &["saturation_", "sat_"],
        _ => return Value::Object(map),
    };
    for (name, value) in pairs {
        if let Some(field) = prefixes.iter().find_map(|p| name.strip_prefix(p)) {
            let field = match field {
                "wet_mix" => "mix",
                "pre_delay_s" | "predelay" | "predelay_s" => "pre_delay_s",
                other => other,
            };
            // 一律写数值（T-FIX-2020336）：delay.ping_pong 等开关类键的
            // 规范形态是数值（工厂预制 1.0），写布尔会让自家 reader
            // 判损坏；旧布尔文件由 reader 兼容（见 yeban-model preset）。
            map.insert(field.to_owned(), Value::from(f64::from(*value)));
        }
    }
    Value::Object(map)
}

/// 另存时把宏的 DeviceParam 槽位从**原轨绝对下标**重基为**预制链相对下标**
/// （与 `build_apply_ops` 的插入序一致：内置乐器链首 → 捕获的非乐器设备 →
/// Channel Strip → Saturation/Reverb/Convolution/Delay）。原样保存绝对下标
/// 会在 apply 时被 kept 偏移二次错位甚至越界（如 synth 轨绑自定义 SFZ 后
/// 另存乐器预制，宏指向的 Reverb/Delay 槽位）。宏指向未被本预制捕获的
/// 设备（instrument scope 下的手工效果器等）无法移植：响亮拒绝并给出
/// 替代路径，不静默丢宏或存一份 apply 必坏的预制。
fn rebase_saved_macros(
    project: &YebanProjectV1,
    track: &TrackV3,
    preset: &Preset,
) -> Result<Vec<MacroParameter>, Fault> {
    let replaces_internal = preset.instrument_sfz.is_empty()
        && preset
            .devices
            .iter()
            .any(|d| d.kind == DeviceKind::InternalInstrument);
    let internal_count = if replaces_internal {
        preset
            .devices
            .iter()
            .filter(|d| d.kind == DeviceKind::InternalInstrument)
            .count()
    } else {
        0
    };
    let captured_non_internal: Vec<&DeviceDefinition> = preset
        .devices
        .iter()
        .filter(|d| d.kind != DeviceKind::InternalInstrument)
        .collect();
    // 预制链中各段的相对位置（段不存在则 None）。
    let mut next = internal_count + captured_non_internal.len();
    let mut section_slot = |present: bool| {
        let slot = present.then_some(next);
        if present {
            next += 1;
        }
        slot
    };
    let strip_slot = section_slot(!strip_param_pairs(&preset.strip).is_empty());
    let saturation_slot = section_slot(
        preset
            .saturation
            .as_ref()
            .is_some_and(|v| !effect_param_pairs("saturation", v).is_empty()),
    );
    let reverb_slot = section_slot(preset.reverb.is_some_and(|r| !r.param_pairs().is_empty()));
    let convolution_slot = section_slot(
        preset
            .convolution
            .is_some_and(|c| !c.param_pairs().is_empty()),
    );
    let delay_slot = section_slot(
        preset
            .delay
            .as_ref()
            .is_some_and(|v| !effect_param_pairs("delay", v).is_empty()),
    );

    let mut macros = track.macros.clone();
    for macro_parameter in &mut macros {
        for mapping in &mut macro_parameter.mappings {
            // 跨轨映射不属于本轨预制设备链：原样保留目标轨身份与索引，绝不按本轨
            // 设备链重基/改写；应用时目标轨缺失再由 build_apply_ops 点名清除。
            if mapping.target.track_id() != track.id {
                continue;
            }
            if let AutomationTarget::SendGain { edge_id, .. } = mapping.target {
                let aux = project
                    .routing_graph
                    .edges
                    .get(&edge_id)
                    .filter(|edge| edge.kind == RoutingKind::SendToAux && edge.source_node == track.id)
                    .and_then(|edge| project.track(&edge.destination_node).ok())
                    .map(|destination| destination.name.clone())
                    .ok_or_else(|| {
                        preset_fault(format!(
                            "宏 `{}` 的 SendGain 映射指向不存在或不属于本轨的 SendToAux 路由边 {edge_id}，无法另存为可移植预制；请先修复或删除该宏映射",
                            macro_parameter.name
                        ))
                    })?;
                mapping.target = AutomationTarget::SendGain {
                    track_id: track.id,
                    edge_id: preset_send_reference_id(&aux),
                };
                continue;
            }
            let AutomationTarget::DeviceParam {
                slot_index,
                param_index,
                ..
            } = mapping.target
            else {
                continue;
            };
            let device = track.devices.get(slot_index).ok_or_else(|| {
                preset_fault(format!(
                    "宏 `{}` 指向不存在的设备槽 {slot_index}，无法另存为可移植预制；先修复或删除该宏映射，或整轨快照用 `scope: \"track\"`",
                    macro_parameter.name
                ))
            })?;
            let rebased = if device.kind == DeviceKind::InternalInstrument && replaces_internal {
                preset
                    .devices
                    .iter()
                    .filter(|d| d.kind == DeviceKind::InternalInstrument)
                    .position(|d| d.id == device.id)
            } else if let Some(label) = preset_wrapper_label(
                device,
                &track.id,
                track
                    .preset
                    .as_deref()
                    .and_then(|state| state.preset_id.as_deref()),
            ) {
                match label {
                    "Channel Strip" => strip_slot,
                    "Saturation" => saturation_slot,
                    "Reverb" => reverb_slot,
                    "Convolution" => convolution_slot,
                    "Delay" => delay_slot,
                    _ => None,
                }
            } else {
                captured_non_internal
                    .iter()
                    .position(|d| d.id == device.id)
                    .map(|index| internal_count + index)
            };
            let Some(rebased) = rebased else {
                return Err(preset_fault(format!(
                    "宏 `{}` 指向设备 `{}`（槽 {slot_index}），该设备未被这份预制捕获，预制无法移植该宏；删除该宏映射后重试（instrument scope 下也可改用 `scope: \"track\"` 连设备链一起保存）",
                    macro_parameter.name, device.name
                )));
            };
            mapping.target = AutomationTarget::DeviceParam {
                track_id: track.id,
                slot_index: rebased,
                param_index,
            };
        }
    }
    Ok(macros)
}

/// 从当前轨状态另存一份用户预制（**纯构造，不写盘**：写盘是 `apply` 的事，
pub fn build_save_preset(
    project: &YebanProjectV1,
    track_id: &EntityId,
    name: &str,
    scope: PresetScope,
    overwrite: bool,
) -> Result<(Preset, PathBuf, bool), Fault> {
    build_save_preset_with_options(project, track_id, name, scope, overwrite, false, false)
}

/// 支持 `include_automation` 与 `include_clips` 选项的整轨预制保存构造器。
pub fn build_save_preset_with_options(
    project: &YebanProjectV1,
    track_id: &EntityId,
    name: &str,
    scope: PresetScope,
    overwrite: bool,
    include_automation: bool,
    include_clips: bool,
) -> Result<(Preset, PathBuf, bool), Fault> {
    let track = project
        .track(track_id)
        .map_err(|error| from_model("音轨查找", &error))?;
    if name.trim().is_empty() {
        return Err(preset_fault("`name` 不得为空".to_owned()));
    }
    super::notes::reject_name_too_long(name, "name", "preset name")?;
    // T-FIX-2020337：instrument scope 认用户实际能弹的两种乐器——采样器
    // 绑定（工厂 slug 或自定义 SFZ 原样路径 + 八度覆盖）与 InternalInstrument
    // 设备链（设备克隆进 `devices`，apply 原样插回）。slug 只是分组标识，
    // 声音由路径/设备参数决定，故分类嗅探不到也以 `internal` 保存整链，
    // 不再把 synth 轨（如 Hollow Lead：名无 synth、参数无 synth_ 前缀）拒之门外。
    let (instrument_slug, instrument_sfz, instrument_note_octave_override) = match (
        &track.sampler,
        scope,
    ) {
        (Some(sampler), _) => {
            if sampler.path.trim().is_empty() {
                return Err(preset_fault(format!(
                    "音轨 {track_id} 的采样器绑定路径为空，没有可保存的乐器；先用 setTrackSampler 绑定一个 SFZ，或整轨快照用 `scope: \"track\"`"
                )));
            }
            match slug_for_sfz_path(&sampler.path) {
                Some(slug) => (
                    slug.to_owned(),
                    instrument_sfz_path(slug).unwrap_or("").to_owned(),
                    sampler.note_octave_override,
                ),
                // 自定义 SFZ：存原样路径（不内嵌样本，理由见模型字段注释）。
                None => (
                    CUSTOM_SFZ_INSTRUMENT_SLUG.to_owned(),
                    sampler.path.clone(),
                    sampler.note_octave_override,
                ),
            }
        }
        (None, PresetScope::Track) => ("internal".to_owned(), String::new(), None),
        (None, PresetScope::Instrument) => {
            let internal: Vec<&DeviceDefinition> = track
                .devices
                .iter()
                .filter(|d| d.kind == DeviceKind::InternalInstrument)
                .collect();
            if internal.is_empty() {
                let reason = match track.kind {
                    yeban_model::TrackKind::Audio => "是音频轨，音频素材不是乐器，没有可另存的乐器",
                    yeban_model::TrackKind::AuxReturn | yeban_model::TrackKind::Master => {
                        "是总线轨，没有自己的乐器"
                    }
                    _ => "没有乐器（未绑定采样器、设备链里也没有 InternalInstrument 设备）",
                };
                return Err(preset_fault(format!(
                    "音轨 {track_id} {reason}，无法另存为乐器预制；先 apply 一个乐器预制或用 setTrackSampler 绑定 SFZ 再存，或整轨快照用 `scope: \"track\"`"
                )));
            }
            let has_param = |pred: &dyn Fn(&str) -> bool| {
                internal
                    .iter()
                    .any(|d| d.params.iter().any(|param| pred(&param.name)))
            };
            let name_has = |needle: &str| {
                internal.iter().any(|d| {
                    d.name.to_ascii_lowercase().contains(needle) || d.name.contains(needle)
                })
            };
            let slug = if has_param(&|n| n.starts_with("folk_")) || name_has("folk") {
                "yeban-folk"
            } else if has_param(&|n| n.starts_with("modal_"))
                || name_has("modal")
                || name_has("模态")
            {
                "yeban-modal"
            } else if has_param(&|n| n == "kick_note") || name_has("drum") {
                "yeban-drums"
            } else if has_param(&yeban_model::builtin_instrument::is_synth_source_param)
                || has_param(&|n| n.starts_with("synth_"))
                || name_has("synth")
                || name_has("合成器")
            {
                "yeban-synth"
            } else {
                // 未知内置乐器链：整链克隆保存，slug 只作分组，不拒存。
                "internal"
            };
            (slug.to_owned(), String::new(), None)
        }
    };
    let (existing, _) = user_library_presets();
    let duplicate = existing.iter().find(|(preset, _)| preset.name == name);
    let (id, path, overwritten) = match duplicate {
        Some((preset, path)) if overwrite => (preset.id.clone(), path.clone(), true),
        Some(_) => {
            return Err(Fault::conflict_msg(format!(
                "用户库里已有同名预制 `{name}`，不静默覆盖（显式给 `overwrite: true` 才覆盖）"
            )));
        }
        None => {
            let id = format!("user:{}", EntityId::new().to_canonical_string());
            (id.clone(), user_preset_path(&id)?, false)
        }
    };
    super::store::guard_file_output(&path, None, "json")?;
    let snapshot = snapshot_track(project, track_id)?;
    let strip_pairs: Vec<(String, f32)> = snapshot
        .strip
        .iter()
        .filter_map(|(name, value)| value.as_f64().map(|number| (name.clone(), number as f32)))
        .collect();
    let strip = if strip_pairs.is_empty() {
        nest_strip(&[])
    } else {
        nest_strip(&strip_pairs)
    };
    let mut preset = Preset {
        format: yeban_model::preset::PRESET_FORMAT_VERSION,
        id: id.clone(),
        source_track_id: Some(*track_id),
        name: name.to_owned(),
        instrument: instrument_slug,
        instrument_sfz,
        instrument_note_octave_override,
        scope,
        author: String::new(),
        version: "1.0.0".to_owned(),
        draft: false,
        strip,
        saturation: None,
        reverb: None,
        convolution: None,
        delay: None,
        sends: snapshot.sends.clone(),
        mix: if scope == PresetScope::Track {
            Some(PresetMix {
                fader_db: Some(track.volume_db),
                pan: Some(track.pan),
                mute: Some(track.mute),
                solo: Some(track.solo),
            })
        } else {
            None
        },
        macros: track.macros.clone(),
        cc: BTreeMap::new(),
        devices: if scope == PresetScope::Track {
            // 整轨快照必须保留完整可移植设备链：只把本预制管理的
            // strip/effect wrapper 拆到独立字段，其余设备（含从上一预制
            // 继承身份的内部乐器/捕获链设备，以及手工设备）全部原样进
            // `devices`，否则重套时内乐器和指向它的宏会丢失或误判未捕获。
            let current_preset_id = track
                .preset
                .as_deref()
                .and_then(|state| state.preset_id.as_deref());
            track
                .devices
                .iter()
                .filter(|device| {
                    preset_wrapper_label(device, track_id, current_preset_id).is_none()
                })
                .cloned()
                .collect()
        } else if track.sampler.is_none() {
            track
                .devices
                .iter()
                .filter(|device| device.kind == DeviceKind::InternalInstrument)
                .cloned()
                .collect()
        } else {
            Vec::new()
        },
        automation_lanes: if scope == PresetScope::Track && include_automation {
            track
                .automation_lanes
                .iter()
                .filter_map(|(target, lane)| {
                    if lane.points.is_empty() {
                        return None;
                    }
                    let points: Vec<yeban_model::project::AutomationPoint> =
                        lane.points.values().copied().collect();
                    match target {
                        AutomationTarget::TrackVolume { .. } => {
                            Some(yeban_model::preset::PresetAutomationLane {
                                kind: "TrackVolume".to_owned(),
                                controller: None,
                                channel: None,
                                slot_index: None,
                                param_index: None,
                                macro_index: None,
                                points,
                            })
                        }
                        AutomationTarget::TrackPan { .. } => {
                            Some(yeban_model::preset::PresetAutomationLane {
                                kind: "TrackPan".to_owned(),
                                controller: None,
                                channel: None,
                                slot_index: None,
                                param_index: None,
                                macro_index: None,
                                points,
                            })
                        }
                        AutomationTarget::DeviceParam {
                            slot_index,
                            param_index,
                            ..
                        } => Some(yeban_model::preset::PresetAutomationLane {
                            kind: "DeviceParam".to_owned(),
                            controller: None,
                            channel: None,
                            slot_index: Some(*slot_index),
                            param_index: Some(*param_index),
                            macro_index: None,
                            points,
                        }),
                        AutomationTarget::Macro { macro_index, .. } => {
                            Some(yeban_model::preset::PresetAutomationLane {
                                kind: "Macro".to_owned(),
                                controller: None,
                                channel: None,
                                slot_index: None,
                                param_index: None,
                                macro_index: Some(*macro_index),
                                points,
                            })
                        }
                        AutomationTarget::MidiCc {
                            controller,
                            channel,
                            ..
                        } => Some(yeban_model::preset::PresetAutomationLane {
                            kind: "MidiCc".to_owned(),
                            controller: Some(*controller),
                            channel: *channel,
                            slot_index: None,
                            param_index: None,
                            macro_index: None,
                            points,
                        }),
                        AutomationTarget::SendGain { .. } => None,
                    }
                })
                .collect()
        } else {
            Vec::new()
        },
        clips: if scope == PresetScope::Track && include_clips {
            track
                .clips
                .values()
                .filter_map(|placement| {
                    let clip = project.clip_pool.get(&placement.clip_id)?;
                    let yeban_model::ClipContent::Midi { notes } = &clip.content else {
                        return None;
                    };
                    Some(yeban_model::preset::PresetMidiClip {
                        name: clip.name.clone(),
                        start_tick: placement.start_tick,
                        duration_ticks: placement.duration_ticks,
                        notes: notes.values().cloned().collect(),
                    })
                })
                .collect()
        } else {
            Vec::new()
        },
    };
    for (kind, slot) in [
        ("saturation", &mut preset.saturation),
        ("delay", &mut preset.delay),
    ] {
        let params = some_or_continue!(snapshot.effects.get(kind).and_then(Value::as_object));
        let pairs: Vec<(String, f32)> = params
            .iter()
            .filter_map(|(name, value)| value.as_f64().map(|number| (name.clone(), number as f32)))
            .collect();
        if !pairs.is_empty() {
            *slot = Some(nest_effect(kind, &pairs));
        }
    }
    if let Some(params) = snapshot.effects.get("reverb").and_then(Value::as_object) {
        preset.reverb = Some(
            PresetReverb::from_engine_params(params)
                .map_err(|detail| preset_fault(format!("预制混响段不合法：{detail}")))?,
        );
    }
    if let Some(params) = snapshot
        .effects
        .get("convolution")
        .and_then(Value::as_object)
    {
        preset.convolution = Some(
            PresetConvolution::from_engine_params(params)
                .map_err(|detail| preset_fault(format!("预制卷积段不合法：{detail}")))?,
        );
    }
    preset.macros = rebase_saved_macros(project, track, &preset)?;
    // 写前自校验：保存的文件必须能被自家 reader/list/apply 读回。
    preset.validate().map_err(|error| {
        preset_fault(format!(
            "saved preset failed validation; refusing to save: {error}"
        ))
    })?;
    let bytes = serde_json::to_string_pretty(&preset)
        .map_err(|error| preset_fault(format!("预制序列化失败：{error}")))?;
    if bytes.len() > PRESET_MAX_BYTES {
        return Err(preset_fault(format!(
            "预制超过 64 KiB 上限（{} 字节），拒绝保存",
            bytes.len()
        )));
    }
    Ok((preset, path, overwritten))
}

/// 用户预制库的跨进程写锁（ISS-MY84K6LR-86F225）：多个 MCP/GUI 进程
/// 共享同一用户库目录时，`save_preset` 的同名检查在 `plan` 阶段做、
/// 写盘在 `apply` 阶段做，两步之间没有互斥——并发同名保存全部通过
/// 检查、落成多份同名预制且回执全称未覆盖。所有用户库写入口
/// （保存/重命名/删除）先取这把 OS 建议锁再复查+落盘，串行化
/// check-then-write；锁随 fd 关闭由 OS 释放，持锁进程崩溃不留死锁。
struct UserPresetLibraryLock {
    _file: std::fs::File,
}

fn acquire_user_preset_library_lock() -> Result<UserPresetLibraryLock, Fault> {
    let dir = user_preset_library_dir().map_err(Fault::io_msg)?;
    std::fs::create_dir_all(&dir).map_err(|error| {
        Fault::io_msg(format!(
            "failed to create user preset library {}: {error}",
            dir.display()
        ))
    })?;
    let lock_path = dir.join(".library.lock");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|error| {
            Fault::io_msg(format!(
                "打开用户预制库锁 {} 失败：{error}",
                lock_path.display()
            ))
        })?;
    #[cfg(any(unix, windows))]
    {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) => {
                    if std::time::Instant::now() >= deadline {
                        return Err(Fault::conflict_msg(format!(
                            "用户预制库正被另一个进程写入（锁 {} 等待超时），稍后重试",
                            lock_path.display()
                        )));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    return Err(Fault::io_msg(format!(
                        "锁定用户预制库 {} 失败：{error}",
                        lock_path.display()
                    )));
                }
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    return Err(Fault::io_msg(format!(
        "当前平台不支持用户预制库跨进程锁（{}），拒绝无互斥写入",
        std::env::consts::OS
    )));
    #[cfg(any(unix, windows))]
    Ok(UserPresetLibraryLock { _file: file })
}

/// 把一份已校验的用户预制写进用户库（`yeban_save_preset` 的 `apply`）。
/// 写盘前在跨进程锁内按名复查：`plan` 阶段的同名检查与写盘之间
/// 另一个进程可能已落了同名预制，此时响亮 conflict，绝不落第二份
/// 同名条目。同 id 重写（`overwrite: true` 复用既有 id、重命名）
/// 不受影响。
pub fn write_user_preset_file(path: &std::path::Path, preset: &Preset) -> Result<(), Fault> {
    let _lock = acquire_user_preset_library_lock()?;
    let (existing, _) = user_library_presets();
    if let Some((other, _)) = existing
        .iter()
        .find(|(candidate, _)| candidate.name == preset.name && candidate.id != preset.id)
    {
        return Err(Fault::conflict_msg(format!(
            "用户库里已有同名预制 `{}`（{}），不静默覆盖（显式给 `overwrite: true` 才覆盖）",
            preset.name, other.id
        )));
    }
    write_user_preset_file_locked(path, preset)
}

/// 已持用户库写锁时的落盘本体（重命名在同一把锁内复查+写，避免重入）。
fn write_user_preset_file_locked(path: &std::path::Path, preset: &Preset) -> Result<(), Fault> {
    super::store::guard_file_output(path, None, "json")?;
    let bytes = serde_json::to_string_pretty(preset)
        .map_err(|error| preset_fault(format!("预制序列化失败：{error}")))?;
    if bytes.len() > PRESET_MAX_BYTES {
        return Err(preset_fault(format!(
            "预制超过 64 KiB 上限（{} 字节），拒绝保存",
            bytes.len()
        )));
    }
    let dir = user_preset_library_dir().map_err(Fault::io_msg)?;
    std::fs::create_dir_all(&dir)
        .map_err(|error| Fault::io_msg(format!("建用户预制库 {} 失败：{error}", dir.display())))?;
    static PRESET_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = PRESET_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("preset.json");
    let tmp_path = path.with_file_name(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        std::io::Write::write_all(&mut file, format!("{bytes}\n").as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp_path, path)?;
        Ok(())
    })();
    if let Err(error) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(Fault::io_msg(format!(
            "写用户预制 {} 失败：{error}",
            path.display()
        )));
    }
    Ok(())
}

/// 删除用户库里的一份 `user:` 预制（T-FIX-2005388）。
pub fn delete_user_preset(id: &str) -> Result<PathBuf, Fault> {
    if !id.starts_with("user:") {
        return Err(Fault::invalid_param_msg(format!(
            "只能删除用户预制（`user:`），工厂预制 `{id}` 是内嵌发行表，不可删"
        )));
    }
    validate_preset_id(id)
        .map_err(|_| Fault::invalid_param_msg(format!("预制标识 `{id}` 不合法")))?;
    let _lock = acquire_user_preset_library_lock()?;
    let path = user_preset_path(id)?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(
            Fault::entity_not_found_msg(format!("用户预制 `{id}` 不存在（{}）", path.display())),
        ),
        Err(error) => Err(Fault::io_msg(format!(
            "删除用户预制 {} 失败：{error}",
            path.display()
        ))),
    }
}

/// 重命名用户库里的一份 `user:` 预制（T-FIX-2005388）。
pub fn rename_user_preset(id: &str, new_name: &str) -> Result<(Preset, PathBuf), Fault> {
    if !id.starts_with("user:") {
        return Err(Fault::invalid_param_msg(format!(
            "只能重命名用户预制（`user:`），工厂预制 `{id}` 是内嵌发行表，不可改"
        )));
    }
    validate_preset_id(id)
        .map_err(|_| Fault::invalid_param_msg(format!("预制标识 `{id}` 不合法")))?;
    let name = new_name.trim();
    if name.is_empty() {
        return Err(preset_fault("`name` 不得为空".to_owned()));
    }
    let _lock = acquire_user_preset_library_lock()?;
    let path = user_preset_path(id)?;
    if !path.is_file() {
        return Err(Fault::entity_not_found_msg(format!(
            "用户预制 `{id}` 不存在（{}）",
            path.display()
        )));
    }
    let bytes = super::store::read_bounded(&path, 16 * 1024 * 1024, "用户预制")?;
    let mut preset = Preset::parse(&bytes)
        .map_err(|error| Fault::invalid_param_msg(format!("用户预制 `{id}` 解析失败：{error}")))?;
    let (existing, _) = user_library_presets();
    if let Some((other, _)) = existing
        .iter()
        .find(|(candidate, _)| candidate.name == name && candidate.id != id)
    {
        return Err(Fault::conflict_msg(format!(
            "用户库里已有同名预制 `{name}`（{}），重命名会撞名",
            other.id
        )));
    }
    preset.name = name.to_owned();
    write_user_preset_file_locked(&path, &preset)?;
    Ok((preset, path))
}

/// 保存时要内嵌进工程包的用户预制（设计稿 §5）：轨引用的每个 `user:` 预制
pub fn collect_embedded_presets(
    embedded: &BTreeMap<String, Preset>,
    project: &YebanProjectV1,
    include: bool,
) -> Result<Vec<(String, Vec<u8>)>, Fault> {
    if !include {
        return Ok(Vec::new());
    }
    let mut ids: Vec<&str> = Vec::new();
    for track in project.tracks.values() {
        if let Some(state) = &track.preset
            && let Some(id) = &state.preset_id
            && id.starts_with("user:")
            && !ids.contains(&id.as_str())
        {
            ids.push(id.as_str());
        }
    }
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    for id in ids {
        let preset = resolve_preset(embedded, id)?;
        let bytes = serde_json::to_vec(&preset)
            .map_err(|error| preset_fault(format!("内嵌预制 `{id}` 序列化失败：{error}")))?;
        if bytes.len() > PRESET_MAX_BYTES {
            return Err(preset_fault(format!(
                "内嵌预制 `{id}` 超过 64 KiB 上限（{} 字节）",
                bytes.len()
            )));
        }
        let entry = some_or_return!(
            embedded_entry_name(id),
            Err(preset_fault(format!(
                "用户预制标识 `{id}` 无法映射成包内条目名"
            )))
        );
        out.push((entry, bytes));
    }
    out.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(out)
}

/// 解析并校验容器里的内嵌用户预制条目（名 → 标识，字节 → 预制）。
pub fn parse_embedded_presets(
    entries: &[(String, Vec<u8>)],
) -> Result<BTreeMap<String, Preset>, Fault> {
    let mut map: BTreeMap<String, Preset> = BTreeMap::new();
    for (entry_name, bytes) in entries {
        let id = some_or_return!(
            embedded_preset_id(entry_name),
            Err(Fault::invalid_param_msg(format!(
                "内嵌预制条目名非法：`{entry_name}`"
            )))
        );
        let preset = Preset::parse(bytes).map_err(|error| {
            Fault::invalid_param_msg(format!("内嵌预制 `{id}` 解析失败：{error}"))
        })?;
        if preset.id != id {
            return Err(Fault::invalid_param_msg(format!(
                "内嵌预制条目 `{entry_name}` 里的标识是 `{}`，与条目名不符",
                preset.id
            )));
        }
        map.insert(id, preset);
    }
    Ok(map)
}

/// 内嵌条目名 → 预制标识（容器读回时的登记口径）。
#[must_use]
pub fn embedded_preset_id(entry_name: &str) -> Option<String> {
    preset_id_from_embedded_entry(entry_name)
}

/// 当前轨到各 AuxReturn 的 SendToAux 边索引（Aux 名 -> 首条边 id 与旧增益）。
/// apply 的发送增益变更与宏 SendGain 引用重映射共用同一索引与同名选择口径。
fn preset_track_send_edges_by_aux(
    project: &YebanProjectV1,
    track_id: EntityId,
) -> std::collections::BTreeMap<&str, (EntityId, Option<f32>)> {
    let mut aux_edges: std::collections::BTreeMap<&str, (EntityId, Option<f32>)> =
        std::collections::BTreeMap::new();
    for edge in project.routing_graph.edges.values() {
        if edge.kind == RoutingKind::SendToAux
            && edge.source_node == track_id
            && let Ok(destination) = project.track(&edge.destination_node)
        {
            aux_edges
                .entry(destination.name.as_str())
                .or_insert((edge.id, edge.gain_db));
        }
    }
    aux_edges
}

/// 按 Aux 名称一次建立路由索引并生成发送增益变更操作（避免 O(S*E) 重复扫描）。
fn collect_preset_send_ops(
    project: &YebanProjectV1,
    track_id: EntityId,
    sends: &[yeban_model::preset::PresetSend],
    ops: &mut Vec<Op>,
    sends_skipped: &mut Vec<String>,
) {
    if sends.is_empty() {
        return;
    }
    let aux_edges = preset_track_send_edges_by_aux(project, track_id);
    for send in sends {
        match aux_edges.get(send.aux.as_str()) {
            Some(&(edge_id, old_gain_db)) => ops.push(Op::SetRoutingGain {
                edge_id,
                old_gain_db,
                new_gain_db: send.gain_db,
            }),
            None => sends_skipped.push(send.aux.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yeban_model::preset::PRESET_FORMAT_VERSION;

    /// T-FIX-2020322：预制行统一排序面。
    #[test]
    fn preset_rows_sort_2020322() {
        let rows = || {
            vec![
                serde_json::json!({"id": "sys:b", "name": "Bravo", "kind": "system"}),
                serde_json::json!({"id": "user:a", "name": "alpha", "kind": "user"}),
                serde_json::json!({"id": "sys:a", "name": "Alpha", "kind": "system"}),
            ]
        };
        let ids = |rows: &[Value]| {
            rows.iter()
                .map(|row| row["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let mut r = rows();
        sort_preset_rows(&mut r, ListSort::Default);
        assert_eq!(ids(&r), ["sys:b", "user:a", "sys:a"]);
        let mut r = rows();
        sort_preset_rows(&mut r, ListSort::Name);
        assert_eq!(ids(&r), ["sys:a", "user:a", "sys:b"]);
        let mut r = rows();
        sort_preset_rows(&mut r, ListSort::NameDesc);
        assert_eq!(ids(&r), ["sys:b", "sys:a", "user:a"]);
        let mut r = rows();
        sort_preset_rows(&mut r, ListSort::Kind);
        assert_eq!(ids(&r), ["sys:a", "sys:b", "user:a"]);
        let mut r = rows();
        sort_preset_rows(&mut r, ListSort::Created);
        assert_eq!(ids(&r), ["sys:a", "sys:b", "user:a"]);
    }

    /// 搭一台手工插入的链设备（身份为新建随机 `EntityId`，与 GUI 菜单插入一致）。
    fn hand_device(name: &str, params: &[(&str, f32)]) -> DeviceDefinition {
        DeviceDefinition {
            id: EntityId::new(),
            name: name.to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: params
                .iter()
                .map(|(name, value)| ParameterValue {
                    name: (*name).to_owned(),
                    value: *value,
                    unit: None,
                    param_id: None,
                })
                .collect(),
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        }
    }

    /// 单一预制构造点：三测共用，不再各复制一份 `Preset` 字面量。
    fn preset(
        id: &str,
        name: &str,
        instrument: &str,
        scope: PresetScope,
        devices: Vec<DeviceDefinition>,
    ) -> Preset {
        Preset {
            format: PRESET_FORMAT_VERSION,
            id: id.to_owned(),
            source_track_id: None,
            name: name.to_owned(),
            instrument: instrument.to_owned(),
            instrument_sfz: String::new(),
            instrument_note_octave_override: None,
            scope,
            author: String::new(),
            version: "1.0.0".to_owned(),
            draft: false,
            strip: nest_strip(&[]),
            saturation: None,
            reverb: None,
            convolution: None,
            delay: None,
            sends: Vec::new(),
            mix: None,
            macros: Vec::new(),
            cc: BTreeMap::new(),
            devices,
            automation_lanes: Vec::new(),
            clips: Vec::new(),
        }
    }

    fn project_with(track_id: EntityId, devices: Vec<DeviceDefinition>) -> YebanProjectV1 {
        let mut project = YebanProjectV1::default();
        project.tracks.insert(
            track_id,
            TrackV3 {
                id: track_id,
                name: "MIDI 1".to_owned(),
                kind: yeban_model::TrackKind::Midi,
                devices,
                ..TrackV3::default()
            },
        );
        project
    }

    /// 自身整轨预制场景：链 [EQ(9 dB)、合成器、压缩器] 存为整轨预制后，
    /// 把 EQ 低架增益改到 0 dB（模拟 GUI 拖拽）。返回 (track_id, eq_id, project, preset)。
    fn own_track_fixture() -> (EntityId, EntityId, YebanProjectV1, Preset) {
        let track_id = EntityId::new();
        let eq = hand_device("EQ", &[("eq_low_gain", 9.0), ("eq_low_freq", 200.0)]);
        let eq_id = eq.id;
        let mut project = project_with(
            track_id,
            vec![
                eq,
                hand_device("内置合成器", &[("cutoff", 1200.0), ("resonance", 0.2)]),
                hand_device("压缩器", &[("threshold", -12.0), ("ratio", 4.0)]),
            ],
        );
        // 整轨快照：与 `build_save_preset(scope = Track)` 同口径，devices 取轨上原链克隆。
        let preset = preset(
            "user:test-own-track-preset",
            "probe-fx-2016127",
            "internal",
            PresetScope::Track,
            project.track(&track_id).unwrap().devices.clone(),
        );
        project.track_mut(&track_id).unwrap().devices[0]
            .params
            .iter_mut()
            .find(|param| param.name == "eq_low_gain")
            .unwrap()
            .value = 0.0;
        (track_id, eq_id, project, preset)
    }

    fn eq_gain(project: &YebanProjectV1, track_id: &EntityId) -> f32 {
        project
            .track(track_id)
            .unwrap()
            .devices
            .iter()
            .find(|device| device.name == "EQ")
            .expect("链里必须仍有 EQ")
            .params
            .iter()
            .find(|param| param.name == "eq_low_gain")
            .expect("EQ 必须仍有 eq_low_gain")
            .value
    }

    fn apply_all(project: &mut YebanProjectV1, ops: &[Op]) {
        for op in ops {
            op.apply(project).unwrap();
        }
    }

    /// T-FIX-2016152：对同一轨道应用其自身整轨预制，必须恢复设备参数。
    /// 复现（ISS-MXG6J1FU-F7B460）：EQ 必须回到 9 dB，且链不得出现重复设备。
    #[test]
    fn apply_own_track_preset_restores_device_params() {
        let (track_id, _, mut project, preset) = own_track_fixture();
        let plan = build_apply_ops(&project, &track_id, &preset, &PRESET_CATEGORIES).unwrap();
        // 「已应用」标记（`SetTrackPreset`）必须是规划的最后一条 Op：参数先行、标记殿后，
        // 标记置位时参数已实际生效，而不是先标记再改参数。
        assert!(
            matches!(
                plan.ops.last(),
                Some(Op::SetTrackPreset { new_preset: Some(state), .. })
                    if state.preset_id.as_deref() == Some(preset.id.as_str())
            ),
            "规划的最后一条 Op 必须是把本预制记为已应用的 SetTrackPreset"
        );
        apply_all(&mut project, &plan.ops);
        let track = project.track(&track_id).unwrap();
        assert_eq!(
            track.devices.len(),
            3,
            "应用自身整轨预制后链不得翻倍：{track:?}"
        );
        let gain = eq_gain(&project, &track_id);
        assert_eq!(gain, 9.0, "EQ 低架增益必须恢复到预制里的 9 dB，实际 {gain}");
    }

    /// T-FIX-2016152（旁通往返）：应用自身整轨预制后再旁通，必须完整回到应用前状态——
    /// 原链设备（原身份、改后参数）一台不少；否则应用修好了、旁通却丢了设备。
    #[test]
    fn bypass_after_own_track_preset_restores_original_chain() {
        let (track_id, eq_id, mut project, preset) = own_track_fixture();
        let plan = build_apply_ops(&project, &track_id, &preset, &PRESET_CATEGORIES).unwrap();
        apply_all(&mut project, &plan.ops);
        assert_eq!(project.track(&track_id).unwrap().devices.len(), 3);
        let (ops, _) = build_bypass_ops(&project, &track_id, true, &BTreeMap::new()).unwrap();
        apply_all(&mut project, &ops);
        let track = project.track(&track_id).unwrap();
        assert_eq!(track.devices.len(), 3, "旁通后链不得丢设备：{track:?}");
        let eq = track
            .devices
            .iter()
            .find(|device| device.name == "EQ")
            .expect("链里必须仍有 EQ");
        assert_eq!(eq.id, eq_id, "旁通必须放回原身份的 EQ，而不是留捕获副本");
        let gain = eq_gain(&project, &track_id);
        assert_eq!(gain, 0.0, "旁通必须恢复到应用前的 0 dB，实际 {gain}");
        assert!(
            track.preset.as_ref().is_some_and(|state| state.bypassed),
            "旁通后预制状态必须标记 bypassed"
        );
    }

    /// ISS-MY9POCJK-5510FE：同一预制重复 apply 不得覆盖原始 previous 快照，
    /// 否则随后 bypass 假成功 no-op（预制设备/macro 全保留）；重复 bypass /
    /// 未 bypass 时 unbypass 必须响亮报错，不得静默冲掉快照。
    #[test]
    fn repeat_apply_preserves_previous_and_bypass_removes_preset_2020561() {
        let track_id = EntityId::new();
        let mut project = project_with(track_id, Vec::new());
        let mut preset = preset(
            "user:test-repeat-apply",
            "Repeat Apply",
            "internal",
            PresetScope::Instrument,
            vec![hand_device("Warm Analog Pad", &[("cutoff", 800.0)])],
        );
        preset.macros = vec![MacroParameter {
            name: "Warmth".to_owned(),
            value: 0.0,
            mappings: Vec::new(),
        }];
        let embedded: BTreeMap<String, Preset> =
            [(preset.id.clone(), preset.clone())].into_iter().collect();
        let plan = build_apply_ops(&project, &track_id, &preset, &PRESET_CATEGORIES).unwrap();
        apply_all(&mut project, &plan.ops);
        assert_eq!(project.track(&track_id).unwrap().devices.len(), 1);
        // 未 bypass 时 unbypass：响亮报错且不改状态。
        assert!(
            build_bypass_ops(&project, &track_id, false, &embedded).is_err(),
            "未 bypass 时重复 unbypass 必须报错"
        );
        // 重复 apply 同一预制：previous 仍是原始空轨快照。
        let plan = build_apply_ops(&project, &track_id, &preset, &PRESET_CATEGORIES).unwrap();
        assert!(
            plan.warnings.iter().any(|w| w.contains("already")),
            "重复 apply 必须带 already-applied 警告：{:?}",
            plan.warnings
        );
        apply_all(&mut project, &plan.ops);
        let previous = project
            .track(&track_id)
            .unwrap()
            .preset
            .as_ref()
            .and_then(|state| state.previous.clone())
            .expect("previous 快照必须存在");
        assert!(
            previous.devices.is_empty() && previous.macros.is_empty(),
            "重复 apply 不得把预制自身写进 previous：{previous:?}"
        );
        // bypass 必须真的移除预制设备与 macro。
        let (ops, _) = build_bypass_ops(&project, &track_id, true, &embedded).unwrap();
        apply_all(&mut project, &ops);
        let track = project.track(&track_id).unwrap();
        assert!(track.devices.is_empty(), "bypass 后设备必须清空：{track:?}");
        assert!(track.macros.is_empty(), "bypass 后 macro 必须清空");
        // 已 bypass 时再 bypass：响亮报错。
        assert!(
            build_bypass_ops(&project, &track_id, true, &embedded).is_err(),
            "已 bypass 时重复 bypass 必须报错"
        );
        // unbypass 恢复预制，再 unbypass 报错且快照不丢，随后 bypass 仍可清空。
        let (ops, _) = build_bypass_ops(&project, &track_id, false, &embedded).unwrap();
        apply_all(&mut project, &ops);
        assert_eq!(project.track(&track_id).unwrap().devices.len(), 1);
        assert!(build_bypass_ops(&project, &track_id, false, &embedded).is_err());
        let (ops, _) = build_bypass_ops(&project, &track_id, true, &embedded).unwrap();
        apply_all(&mut project, &ops);
        assert!(project.track(&track_id).unwrap().devices.is_empty());
    }

    /// T-FIX-2016152（安全网）：工厂乐器预制 `devices` 为空，应用时不得动轨上原有链——
    /// strip 替换只针对预制快照里有的设备身份，绝不能把整条链清空。
    /// 审计 C4：sample_status 命中缓存，且目录内容变化后自动失效。
    #[test]
    fn sample_status_cache_hits_and_invalidates_on_change() {
        let dir = std::env::temp_dir().join(format!(
            "yeban_c4_cache_test_{}_{}",
            std::process::id(),
            EntityId::new()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let sfz = dir.join("test.sfz");
        std::fs::write(&sfz, "<region> sample=kick.wav\n").expect("write sfz");
        let sfz_str = sfz.to_string_lossy().into_owned();

        let first = sample_status(&sfz_str);
        assert_eq!(first.get("sfzPresent").and_then(Value::as_bool), Some(true));
        assert_eq!(
            first.get("presentSampleCount").and_then(Value::as_u64),
            Some(0)
        );
        assert_eq!(
            first.get("missingSampleCount").and_then(Value::as_u64),
            Some(1)
        );

        let second = sample_status(&sfz_str);
        assert_eq!(first, second, "重复调用应命中缓存并返回一致结果");

        // 创建样本文件并确保 mtime 变化后自动刷新
        std::thread::sleep(std::time::Duration::from_millis(15));
        std::fs::write(dir.join("kick.wav"), b"RIFF").expect("write sample");
        let third = sample_status(&sfz_str);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            third.get("presentSampleCount").and_then(Value::as_u64),
            Some(1)
        );
        assert_eq!(
            third.get("missingSampleCount").and_then(Value::as_u64),
            Some(0)
        );
    }

    /// T-FIX-2016739：声明样本存在性按父目录分组核对——子目录里的样本
    /// 找得到、同名目录不算文件、缺失如实计数（冷进程 list_presets
    /// 不再全量遍历样本根，语义不得漂移）。
    #[test]
    fn sample_status_grouped_existence_matches_is_file_semantics() {
        let dir = std::env::temp_dir().join(format!(
            "yeban_2016739_grouped_test_{}_{}",
            std::process::id(),
            EntityId::new()
        ));
        std::fs::create_dir_all(dir.join("Samples")).expect("mkdir samples");
        std::fs::create_dir_all(dir.join("dir-only.wav")).expect("mkdir same-name dir");
        std::fs::write(dir.join("Samples").join("kick.wav"), b"RIFF").expect("write kick");
        let sfz = dir.join("test.sfz");
        std::fs::write(
            &sfz,
            "<region> sample=Samples/kick.wav\n\
             <region> sample=Samples/snare.wav\n\
             <region> sample=dir-only.wav\n",
        )
        .expect("write sfz");
        let status = sample_status(&sfz.to_string_lossy());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            status.get("declaredSampleCount").and_then(Value::as_u64),
            Some(3)
        );
        assert_eq!(
            status.get("presentSampleCount").and_then(Value::as_u64),
            Some(1)
        );
        assert_eq!(
            status.get("missingSampleCount").and_then(Value::as_u64),
            Some(2)
        );
    }

    /// The registered Virtuosity pack must include the extra mic sample trees
    /// that rock-arena / jazz-warm / lofi-break bind. `fetch-samples.py --all`
    /// only extracts registered files, so a green checksum pass with those
    /// trees missing is exactly the old failure mode.
    #[test]
    fn virtuosity_manifest_registers_extra_mic_sample_trees() {
        let manifest_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/samples/manifest.json");
        let raw = std::fs::read_to_string(&manifest_path).expect("read sample manifest");
        for needle in [
            "virtuosity-drums/Samples/lofi/",
            "virtuosity-drums/Samples/room/",
            "virtuosity-drums/Samples/mid/",
            "virtuosity-drums/Samples/kickmic/hh/kickmic_hh_34_vl1_rr1.flac",
        ] {
            assert!(
                raw.contains(needle),
                "sample manifest must register {needle} so fetch-samples installs it"
            );
        }
    }

    /// Virtuosity factory presets besides studio/funk-dry bind mic programs whose
    /// audio lives under Samples/{lofi,room,mid,…}. When the registered pack is
    /// installed, every one of those presets must report present == declared.
    #[test]
    fn virtuosity_drum_presets_are_complete_when_sample_library_is_installed() {
        let studio = sample_status("assets/samples/virtuosity-drums/Programs/01-basic-kit.sfz");
        let studio_declared = studio["declaredSampleCount"].as_u64().unwrap_or(0);
        let studio_present = studio["presentSampleCount"].as_u64().unwrap_or(0);
        if studio["sfzPresent"].as_bool() != Some(true)
            || studio_declared == 0
            || studio_present != studio_declared
        {
            return;
        }
        for (preset_id, sfz) in [
            (
                "sys:virtuosity-drums-basic:virtuosity-drums-studio",
                "assets/samples/virtuosity-drums/Programs/01-basic-kit.sfz",
            ),
            (
                "sys:virtuosity-drums-basic:virtuosity-drums-funk-dry",
                "assets/samples/virtuosity-drums/Programs/01-basic-kit.sfz",
            ),
            (
                "sys:virtuosity-drums-basic:virtuosity-drums-rock-arena",
                "assets/samples/virtuosity-drums/Programs/02-full-kit.sfz",
            ),
            (
                "sys:virtuosity-drums-basic:virtuosity-drums-jazz-warm",
                "assets/samples/virtuosity-drums/Programs/07-room-mic.sfz",
            ),
            (
                "sys:virtuosity-drums-basic:virtuosity-drums-lofi-break",
                "assets/samples/virtuosity-drums/Programs/08-vintage-mic.sfz",
            ),
        ] {
            let status = sample_status(sfz);
            let declared = status["declaredSampleCount"].as_u64().unwrap_or(0);
            let present = status["presentSampleCount"].as_u64().unwrap_or(0);
            assert!(declared > 0, "{preset_id} must declare samples: {status}");
            assert_eq!(
                present, declared,
                "{preset_id} samples incomplete after library install: {status}"
            );
            assert!(
                status["parseError"].is_null(),
                "{preset_id} SFZ must parse: {status}"
            );
        }
        let lofi = sample_status("assets/samples/virtuosity-drums/Programs/08-vintage-mic.sfz");
        assert_eq!(
            lofi["declaredSampleCount"].as_u64(),
            Some(575),
            "lofi-break / 08-vintage-mic unique declared samples: {lofi}"
        );
    }

    #[test]
    fn factory_instrument_preset_apply_leaves_chain_untouched() {
        let track_id = EntityId::new();
        let eq = hand_device("EQ", &[("eq_low_gain", 0.0), ("eq_low_freq", 200.0)]);
        let eq_id = eq.id;
        let mut project = project_with(
            track_id,
            vec![
                eq,
                hand_device("内置合成器", &[("cutoff", 1200.0), ("resonance", 0.2)]),
            ],
        );
        let preset = preset(
            "sys:salamander-grand:piano-warm-room",
            "piano-warm-room",
            "salamander-grand",
            PresetScope::Instrument,
            Vec::new(),
        );
        let plan = build_apply_ops(&project, &track_id, &preset, &PRESET_CATEGORIES).unwrap();
        apply_all(&mut project, &plan.ops);
        let track = project.track(&track_id).unwrap();
        assert_eq!(
            track.devices.len(),
            2,
            "工厂预制应用后原链不得增减：{track:?}"
        );
        assert_eq!(track.devices[0].id, eq_id, "原 EQ 身份不得变");
    }

    /// T-FIX-2017105：整轨快照 mix（推子/声像/静音/独奏）应用后必须真实恢复，
    /// 不得捕获了却静默丢弃。
    #[test]
    fn apply_track_preset_restores_mix() {
        let track_id = EntityId::new();
        let mut project = project_with(track_id, Vec::new());
        {
            let track = project.track_mut(&track_id).unwrap();
            track.volume_db = 0.0;
            track.pan = 0.0;
            track.mute = false;
            track.solo = false;
        }
        let mut preset = preset(
            "user:test-mix-preset",
            "mix-probe",
            "internal",
            PresetScope::Track,
            Vec::new(),
        );
        preset.mix = Some(PresetMix {
            fader_db: Some(-6.0),
            pan: Some(0.5),
            mute: Some(true),
            solo: Some(true),
        });
        let plan = build_apply_ops(&project, &track_id, &preset, &PRESET_CATEGORIES).unwrap();
        apply_all(&mut project, &plan.ops);
        let track = project.track(&track_id).unwrap();
        assert_eq!(track.volume_db, -6.0, "推子必须恢复");
        assert_eq!(track.pan, 0.5, "声像必须恢复");
        assert!(track.mute, "静音必须恢复");
        assert!(track.solo, "独奏必须恢复");
    }

    #[test]
    fn instrument_preset_fader_default_does_not_raise_user_fader() {
        let track_id = EntityId::new();
        let mut project = project_with(track_id, Vec::new());
        {
            let track = project.track_mut(&track_id).unwrap();
            track.volume_db = -25.0;
            track.pan = 0.0;
        }
        let mut preset = preset(
            "sys:test-instrument-preset",
            "instrument-probe",
            "internal",
            PresetScope::Instrument,
            Vec::new(),
        );
        preset.mix = Some(PresetMix {
            fader_db: Some(0.0),
            pan: Some(0.25),
            mute: Some(false),
            solo: Some(false),
        });
        let plan = build_apply_ops(&project, &track_id, &preset, &PRESET_CATEGORIES).unwrap();
        apply_all(&mut project, &plan.ops);
        let track = project.track(&track_id).unwrap();
        assert_eq!(track.volume_db, -25.0, "乐器预制不得重置用户推子");
        assert_eq!(
            track.pan, 0.0,
            "乐器预制不得覆盖用户声像（仅 Track scope 恢复混音条参数）"
        );
        assert!(
            !plan.ops.iter().any(|op| matches!(
                op,
                Op::SetParam {
                    target: AutomationTarget::TrackVolume { .. }
                        | AutomationTarget::TrackPan { .. },
                    ..
                } | Op::SetTrackMute { .. }
                    | Op::SetTrackSolo { .. }
            )),
            "乐器预制不得产生改推子/声像/静音/独奏的 Op"
        );
    }

    #[test]
    fn all_factory_presets_parse_and_match_registry() {
        use std::collections::BTreeSet;
        assert_eq!(FACTORY_PRESETS.len(), 279, "expected 279 factory presets");
        let expected: BTreeSet<&str> = yeban_model::preset::FACTORY_PRESET_IDS
            .iter()
            .copied()
            .collect();
        let mut seen = BTreeSet::new();
        let mut internal_count = 0usize;
        let mut sfz_count = 0usize;
        for (idx, (fname, raw)) in FACTORY_PRESETS.iter().enumerate() {
            let parsed = Preset::parse(raw.as_bytes())
                .unwrap_or_else(|e| panic!("factory preset #{idx} ({fname}) failed to parse: {e}"));
            assert!(
                !parsed.draft,
                "factory preset {} must be ear-verified (draft=false)",
                parsed.id
            );
            assert!(
                parsed.strip.is_object(),
                "factory preset {} must include strip",
                parsed.id
            );
            assert!(
                parsed.mix.is_some(),
                "factory preset {} must include mix (pan)",
                parsed.id
            );
            assert!(
                seen.insert(parsed.id.clone()),
                "duplicate factory preset id: {}",
                parsed.id
            );
            if parsed.instrument == "yeban-synth"
                || parsed.instrument == "yeban-modal"
                || parsed.instrument == "yeban-folk"
                || parsed.instrument == "yeban-drums"
                || parsed.instrument == "internal"
            {
                internal_count += 1;
                assert!(
                    parsed.instrument_sfz.is_empty(),
                    "internal preset {} must not require SFZ",
                    parsed.id
                );
                let track_id = EntityId::new();
                let project = project_with(track_id, Vec::new());
                let plan = build_apply_ops(&project, &track_id, &parsed, &PRESET_CATEGORIES)
                    .unwrap_or_else(|e| panic!("apply failed for {}: {e:?}", parsed.id));
                assert!(
                    !plan.ops.is_empty(),
                    "apply plan for {} should not be empty",
                    parsed.id
                );
            } else {
                sfz_count += 1;
                assert!(
                    !parsed.instrument_sfz.is_empty(),
                    "SFZ preset {} must declare instrument_sfz",
                    parsed.id
                );
            }
        }
        assert_eq!(
            internal_count, 202,
            "expected 202 zero-download internal presets"
        );
        assert_eq!(sfz_count, 77, "expected 77 SFZ presets");
        let actual: BTreeSet<&str> = seen.iter().map(|s| s.as_str()).collect();
        assert_eq!(
            actual, expected,
            "FACTORY_PRESETS must match FACTORY_PRESET_IDS 1-to-1"
        );
    }

    #[test]
    fn factory_preset_registry_matches_assets_dir() {
        // 目录↔登记对账：assets/presets/*.json（manifest.json 除外）的标识集合
        // 必须与内嵌登记集合逐一相等；新增未登记文件在此响亮失败并点名，
        // 不再靠审计事后发现（R1739-1 的 5 件 internal 预制即由此漏登）。
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/presets");
        let mut on_disk: BTreeSet<String> = BTreeSet::new();
        for entry in
            std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("read {} failed: {e}", dir.display()))
        {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("json")
                || path.file_name().and_then(|n| n.to_str()) == Some("manifest.json")
            {
                continue;
            }
            let raw = std::fs::read(&path)
                .unwrap_or_else(|e| panic!("read {} failed: {e}", path.display()));
            let parsed = Preset::parse(&raw)
                .unwrap_or_else(|e| panic!("{} failed to parse: {e}", path.display()));
            assert!(
                on_disk.insert(parsed.id.clone()),
                "duplicate preset id on disk: {} ({})",
                parsed.id,
                path.display()
            );
        }
        let registered: BTreeSet<&str> = FACTORY_PRESETS.iter().map(|(id, _)| *id).collect();
        let unregistered: Vec<&String> = on_disk
            .iter()
            .filter(|id| !registered.contains(id.as_str()))
            .collect();
        assert!(
            unregistered.is_empty(),
            "preset files on disk but not registered in FACTORY_PRESETS: {unregistered:?}"
        );
        let missing: Vec<&&str> = registered
            .iter()
            .filter(|id| !on_disk.contains(**id))
            .collect();
        assert!(
            missing.is_empty(),
            "registered factory presets with no file in assets/presets: {missing:?}"
        );
    }

    #[test]
    fn nest_effect_saturation_accepts_canonical_and_legacy_prefixes() {
        let canonical = nest_effect(
            "saturation",
            &[
                ("saturation_drive".to_owned(), 0.35),
                ("saturation_tone".to_owned(), 0.6),
                ("saturation_mix".to_owned(), 0.5),
            ],
        );
        let obj = canonical.as_object().expect("must be object");
        assert!((obj["drive"].as_f64().unwrap() - 0.35).abs() < 1e-6);
        assert!((obj["tone"].as_f64().unwrap() - 0.6).abs() < 1e-6);
        assert!((obj["mix"].as_f64().unwrap() - 0.5).abs() < 1e-6);

        let legacy = nest_effect("saturation", &[("sat_drive".to_owned(), 0.25)]);
        assert!((legacy["drive"].as_f64().unwrap() - 0.25).abs() < 1e-6);
    }

    #[test]
    fn apply_internal_preset_respects_categories_and_avoids_index_shift() {
        let track_id = EntityId::new();
        // Put a Preset: device BEFORE an InternalInstrument to trigger the old two-loop index-shift bug.
        let preset_strip = hand_device("Preset: Channel Strip", &[("output_gain_db", 0.0)]);
        let mut old_synth = hand_device("Yeban Synth", &[("synth_waveform", 0.0)]);
        old_synth.kind = DeviceKind::InternalInstrument;
        let mut project = project_with(track_id, vec![preset_strip, old_synth]);
        project.track_mut(&track_id).unwrap().pan = -0.25;

        let pad = factory_preset("sys:yeban-synth:warm-analog-pad").expect("factory pad");
        // 1) instrument-only should swap the InternalInstrument without inserting Preset: Channel Strip
        let inst_only = build_apply_ops(&project, &track_id, &pad, &["instrument"]).unwrap();
        let mut proj_inst = project.clone();
        apply_all(&mut proj_inst, &inst_only.ops);
        let t_inst = proj_inst.track(&track_id).unwrap();
        assert_eq!(
            t_inst
                .devices
                .iter()
                .filter(|d| d.kind == DeviceKind::InternalInstrument)
                .count(),
            1
        );
        assert_eq!(
            t_inst
                .devices
                .iter()
                .filter(|d| d.name == "Preset: Channel Strip")
                .count(),
            1,
            "manual device named Preset: * must survive instrument-only apply by identity"
        );
        assert!(
            !t_inst.devices.iter().any(|d| preset_wrapper_label(
                d,
                &track_id,
                Some(pad.id.as_str())
            )
            .is_some()),
            "instrument-only apply must not insert managed Preset: FX devices"
        );

        // 2) Full apply of an Instrument-scope preset preserves pre-preset pan; bypass keeps it
        let full = build_apply_ops(&project, &track_id, &pad, &PRESET_CATEGORIES).unwrap();
        apply_all(&mut project, &full.ops);
        assert_eq!(
            project.track(&track_id).unwrap().pan,
            -0.25,
            "instrument preset must preserve track pan"
        );
        let (bypass_ops, _) =
            build_bypass_ops(&project, &track_id, true, &BTreeMap::new()).unwrap();
        apply_all(&mut project, &bypass_ops);
        assert_eq!(
            project.track(&track_id).unwrap().pan,
            -0.25,
            "bypass must restore pre-preset track pan"
        );

        // 3) AuxReturn must reject internal instrument presets when instrument category is requested
        let mut aux_proj = project_with(track_id, Vec::new());
        aux_proj.track_mut(&track_id).unwrap().kind = yeban_model::TrackKind::AuxReturn;
        let err = build_apply_ops(&aux_proj, &track_id, &pad, &["instrument"]);
        assert!(
            err.is_err(),
            "AuxReturn must reject internal instrument preset"
        );
    }

    #[test]
    fn empty_macros_preset_clears_existing_track_macros() {
        let track_id = EntityId::new();
        let mut project = project_with(track_id, Vec::new());
        project.track_mut(&track_id).unwrap().macros = vec![MacroParameter {
            name: "Old Macro".to_owned(),
            value: 0.5,
            mappings: Vec::new(),
        }];
        let preset = Preset::parse(
            br#"{"format":1,"id":"user:empty-macros","name":"Empty","instrument":"internal","instrument_sfz":"","scope":"track","strip":{},"macros":[]}"#,
        )
        .unwrap();
        let plan = build_apply_ops(&project, &track_id, &preset, &["macros"]).unwrap();
        apply_all(&mut project, &plan.ops);
        assert!(
            project.track(&track_id).unwrap().macros.is_empty(),
            "empty macros preset must clear existing track macros"
        );
    }

    #[test]
    fn out_of_bounds_macro_mapping_returns_error_loudly() {
        let track_id = EntityId::new();
        let project = project_with(track_id, Vec::new());
        let mut preset = Preset::parse(
            br#"{"format":1,"id":"user:oob-macro","name":"OOB","instrument":"internal","instrument_sfz":"","scope":"track","strip":{}}"#,
        )
        .unwrap();
        preset.macros = vec![MacroParameter {
            name: "BadMacro".to_owned(),
            value: 0.2,
            mappings: vec![MacroMapping {
                target: AutomationTarget::DeviceParam {
                    track_id,
                    slot_index: 9,
                    param_index: 0,
                },
                depth: 0.5,
            }],
        }];
        let err = build_apply_ops(&project, &track_id, &preset, &["macros"])
            .expect_err("out-of-bounds macro mapping must fail loudly");
        let text = format!("{err:?}");
        assert!(
            text.contains("user:oob-macro") && text.contains("BadMacro"),
            "error must name preset and macro: {text}"
        );
    }

    #[test]
    fn apply_preset_rebinds_macro_mappings_and_shifts_slot_index() {
        let track_id = EntityId::new();
        // Keep one user-authored FX device so preset FX devices land after it.
        let user_fx = hand_device("User EQ", &[("gain_db", 1.5)]);
        let mut project = project_with(track_id, vec![user_fx]);

        let pad = factory_preset("sys:yeban-synth:warm-analog-pad").expect("factory pad");
        let plan = build_apply_ops(&project, &track_id, &pad, &PRESET_CATEGORIES).unwrap();
        assert!(
            plan.ops
                .iter()
                .any(|op| matches!(op, Op::SetTrackMacros { .. })),
            "applying a factory preset with macro mappings must emit Op::SetTrackMacros"
        );
        apply_all(&mut project, &plan.ops);

        let track = project.track(&track_id).unwrap();
        let all_mappings: Vec<_> = track
            .macros
            .iter()
            .flat_map(|mc| mc.mappings.iter())
            .collect();
        assert!(
            !all_mappings.is_empty(),
            "track.macros mappings should be populated after apply"
        );
        for m in &all_mappings {
            if let yeban_model::AutomationTarget::DeviceParam {
                track_id: tid,
                slot_index,
                ..
            } = &m.target
            {
                assert_eq!(*tid, track_id, "macro target track_id must be rebound");
                assert!(
                    *slot_index < track.devices.len(),
                    "rebound slot_index {slot_index} must point inside devices (len={})",
                    track.devices.len()
                );
            }
        }
        // Instrument sits at slot 0; user FX sits at slot 1; preset channel strip sits at slot 2.
        assert_eq!(track.devices[0].kind, DeviceKind::InternalInstrument);
        assert_eq!(track.devices[1].name, "User EQ");
        assert!(track.devices[2].name.starts_with(PRESET_DEVICE_PREFIX));
        // Any macro mapping targeting a non-instrument device must have been shifted by +1 (kept_user_devices).
        let has_fx_macro = all_mappings.iter().any(|m| {
            matches!(
                m.target,
                yeban_model::AutomationTarget::DeviceParam { slot_index, .. } if slot_index >= 2
            )
        });
        assert!(
            has_fx_macro,
            "at least one macro mapping should target a shifted preset FX slot (>= 2)"
        );
    }

    #[test]
    fn apply_pure_track_mixing_preset_preserves_instrument_and_sets_macros() {
        let track_id = EntityId::new();
        let mut synth = hand_device("Yeban Synth", &[("cutoff_hz", 1200.0)]);
        synth.kind = DeviceKind::InternalInstrument;
        let mut project = project_with(track_id, vec![synth]);

        let vocal_chain =
            factory_preset("sys:internal:vocal-pop-bright").expect("vocal mixing preset");
        let plan = build_apply_ops(
            &project,
            &track_id,
            &vocal_chain,
            &["strip", "effects", "sends", "macros", "mix"],
        )
        .unwrap();
        apply_all(&mut project, &plan.ops);

        let track = project.track(&track_id).unwrap();
        assert_eq!(
            track.devices[0].kind,
            DeviceKind::InternalInstrument,
            "pure mixing preset must preserve existing track instrument at slot 0"
        );
        assert!(
            track
                .devices
                .iter()
                .any(|d| d.name.starts_with(PRESET_DEVICE_PREFIX)),
            "pure mixing preset must install Preset: FX devices"
        );
        let all_mappings: Vec<_> = track
            .macros
            .iter()
            .flat_map(|mc| mc.mappings.iter())
            .collect();
        assert!(
            !all_mappings.is_empty(),
            "pure mixing preset must bind macro mappings"
        );
        for m in &all_mappings {
            if let yeban_model::AutomationTarget::DeviceParam {
                track_id: tid,
                slot_index,
                ..
            } = &m.target
            {
                assert_eq!(*tid, track_id);
                assert!(
                    *slot_index >= 1 && *slot_index < track.devices.len(),
                    "pure mixing macro slot_index {slot_index} must shift past preserved instrument"
                );
            }
        }
    }

    #[test]
    fn studio_preset_apply_preserves_builtin_ir_asset() {
        let track_id = EntityId::new();
        let mut project = project_with(track_id, Vec::new());

        let guitar_preset =
            factory_preset("sys:internal:studio-guitar-crunch-v30").expect("studio guitar preset");
        let plan = build_apply_ops(
            &project,
            &track_id,
            &guitar_preset,
            &["strip", "effects", "sends", "macros", "mix"],
        )
        .expect("apply studio preset should succeed");
        apply_all(&mut project, &plan.ops);

        let track = project.track(&track_id).unwrap();
        assert!(
            track
                .devices
                .iter()
                .any(|d| d.ir_asset.as_deref() == Some("ir:cab-4x12-v30")),
            "applying studio-guitar-crunch-v30 must preserve ir_asset=ir:cab-4x12-v30"
        );
    }

    #[test]
    fn bypass_preserves_user_mute_and_replays_applied_categories() {
        let track_id = EntityId::new();
        let mut project = project_with(track_id, Vec::new());
        let pad = factory_preset("sys:yeban-synth:warm-analog-pad").expect("factory pad");

        // 1) Apply full preset, user mutes track, bypass(true) must keep mute=true
        let full = build_apply_ops(&project, &track_id, &pad, &PRESET_CATEGORIES).unwrap();
        apply_all(&mut project, &full.ops);
        project.track_mut(&track_id).unwrap().mute = true;
        let (bypass_ops, _) =
            build_bypass_ops(&project, &track_id, true, &BTreeMap::new()).unwrap();
        apply_all(&mut project, &bypass_ops);
        assert!(
            project.track(&track_id).unwrap().mute,
            "bypass(true) must preserve post-apply user mute"
        );

        // 2) Master effects-only apply -> bypass(true) -> bypass(false) must succeed
        let master_id = EntityId::new();
        project.master_bus_track_id = master_id;
        project.tracks.insert(
            master_id,
            TrackV3 {
                id: master_id,
                name: "Master".to_owned(),
                kind: yeban_model::TrackKind::Master,
                ..TrackV3::default()
            },
        );
        let mut embedded = BTreeMap::new();
        embedded.insert(pad.id.clone(), pad.clone());
        let fx_plan = build_apply_ops(&project, &master_id, &pad, &["effects"]).unwrap();
        apply_all(&mut project, &fx_plan.ops);
        assert_eq!(
            project
                .track(&master_id)
                .unwrap()
                .preset
                .as_deref()
                .unwrap()
                .applied_categories,
            vec!["effects".to_owned()]
        );
        let (mb_on, _) = build_bypass_ops(&project, &master_id, true, &embedded).unwrap();
        apply_all(&mut project, &mb_on);
        let (mb_off, _) = build_bypass_ops(&project, &master_id, false, &embedded)
            .expect("master effects-only unbypass must not deadlock");
        apply_all(&mut project, &mb_off);
        assert!(
            !project
                .track(&master_id)
                .unwrap()
                .preset
                .as_deref()
                .unwrap()
                .bypassed
        );
    }

    #[test]
    fn subset_macros_apply_skips_out_of_bounds_device_mappings() {
        let track_id = EntityId::new();
        let project = project_with(track_id, Vec::new());
        let pad = factory_preset("sys:yeban-synth:warm-analog-pad").expect("factory pad");
        let plan = build_apply_ops(&project, &track_id, &pad, &["macros"])
            .expect("subset macros apply on preset with devices should skip OOB mappings");
        assert!(
            plan.sends_skipped.is_empty(),
            "macro skips must not be filed under sends_skipped: {:?}",
            plan.sends_skipped
        );
        assert_eq!(
            plan.macro_mappings_skipped.len(),
            2,
            "both warm-analog-pad macro mappings must be structurally disclosed: {:?}",
            plan.macro_mappings_skipped
        );
        for skip in &plan.macro_mappings_skipped {
            assert_eq!(skip.reason, "presetDeviceAbsent");
            assert!(
                skip.slot_index.is_some(),
                "skip must carry slot_index: {skip:?}"
            );
            assert!(
                !skip.macro_name.is_empty(),
                "skip must carry macro name: {skip:?}"
            );
        }
    }
    fn add_device_lane(
        track: &mut TrackV3,
        track_id: EntityId,
        slot_index: usize,
        param_index: usize,
        bound_device_id: Option<EntityId>,
        value: f32,
    ) {
        let target = AutomationTarget::DeviceParam {
            track_id,
            slot_index,
            param_index,
        };
        let point_id = EntityId::new();
        let lane = yeban_model::AutomationLane {
            target,
            points: BTreeMap::from([(
                point_id,
                yeban_model::AutomationPoint {
                    id: point_id,
                    tick: 0,
                    value,
                    curve: yeban_model::CurveType::Linear,
                },
            )]),
            bound_device_id,
            ..yeban_model::AutomationLane::implicit(target)
        };
        track.automation_lanes.insert(target, lane);
    }

    /// ISS-MYAEU2OZ-595016：分类子集重套只替换所选类别，未选设备/手动 lane/
    /// 既有宏映射均不悬空，且各类别结果都可直接过 sweep 校验。
    #[test]
    fn partial_categories_preset_reapply_keeps_macros_lanes_and_manual_fx() {
        let track_id = EntityId::new();
        let mut project = project_with(track_id, Vec::new());
        let pad = factory_preset("sys:yeban-synth:warm-analog-pad").expect("factory pad");
        let full = build_apply_ops(&project, &track_id, &pad, &PRESET_CATEGORIES).unwrap();
        apply_all(&mut project, &full.ops);
        let fx = hand_device("Manual FX", &[("reverb_wet", 0.1)]);
        let fx_id = fx.id;
        {
            let track = project.track_mut(&track_id).unwrap();
            assert_eq!(track.devices.len(), 4);
            track.devices.push(fx);
            add_device_lane(track, track_id, 4, 0, None, 0.9);
        }
        let base = project.clone();
        for category in ["instrument", "mix", "strip", "effects", "macros"] {
            let plan = build_apply_ops(&base, &track_id, &pad, &[category]).unwrap();
            let mut next = base.clone();
            apply_all(&mut next, &plan.ops);
            let track = next.track(&track_id).unwrap();
            let fx_slot = track
                .devices
                .iter()
                .position(|device| device.id == fx_id)
                .unwrap_or_else(|| panic!("{category}: manual fx was deleted"));
            assert_eq!(track.devices[fx_slot].name, "Manual FX");
            for name in [
                "Warm Analog Pad",
                "Preset: Channel Strip",
                "Preset: Saturation",
                "Preset: Reverb",
            ] {
                assert_eq!(
                    track
                        .devices
                        .iter()
                        .filter(|device| device.name == name)
                        .count(),
                    1,
                    "{category}: expected exactly one `{name}`"
                );
            }
            assert_eq!(track.automation_lanes.len(), 1, "{category}: lane lost");
            let lane = track.automation_lanes.values().next().unwrap();
            assert_eq!(
                lane.bound_device_id,
                Some(fx_id),
                "{category}: lane detached"
            );
            match lane.target {
                AutomationTarget::DeviceParam {
                    track_id: tid,
                    slot_index,
                    param_index,
                } => {
                    assert_eq!(tid, track_id);
                    assert_eq!(
                        slot_index, fx_slot,
                        "{category}: lane not following manual fx"
                    );
                    assert_eq!(param_index, 0);
                }
                other => panic!("{category}: unexpected lane target {other:?}"),
            }
            assert_eq!(lane.points.len(), 1);
            assert!((lane.points.values().next().unwrap().value - 0.9).abs() < 1e-6);

            assert_eq!(track.macros.len(), 2, "{category}: macro count changed");
            let mut device_names = Vec::new();
            for macro_parameter in &track.macros {
                for mapping in &macro_parameter.mappings {
                    let AutomationTarget::DeviceParam {
                        track_id: tid,
                        slot_index,
                        param_index,
                    } = mapping.target
                    else {
                        panic!("{category}: unexpected macro target {:?}", mapping.target);
                    };
                    assert_eq!(tid, track_id);
                    let device = track.devices.get(slot_index).unwrap_or_else(|| {
                        panic!("{category}: macro slot {slot_index} out of range")
                    });
                    assert!(
                        param_index < device.params.len(),
                        "{category}: macro param_index {param_index} out of range for {}",
                        device.name
                    );
                    device_names.push((
                        macro_parameter.name.clone(),
                        device.name.clone(),
                        device.params[param_index].name.clone(),
                    ));
                }
            }
            assert!(
                device_names.iter().any(|(macro_name, dev, param)| {
                    macro_name == "空间感" && dev == "Preset: Reverb" && param == "reverb_wet"
                }),
                "{category}: space macro not rebound to Reverb reverb_wet: {device_names:?}"
            );
            assert!(
                device_names.iter().any(|(macro_name, dev, _)| {
                    macro_name == "明亮度" && dev == "Warm Analog Pad"
                }),
                "{category}: brightness macro not rebound to Warm Analog Pad: {device_names:?}"
            );
        }
    }

    /// ISS-MYAEU1RJ-44A01A：手工设备名 `Preset: *` 按身份保留，apply/
    /// bypass 往返（含先建后改名）都不丢设备也不丢 lane。
    #[test]
    fn manual_preset_prefixed_device_survives_apply_rename_bypass_roundtrip() {
        let track_id = EntityId::new();
        let pad = factory_preset("sys:yeban-synth:warm-analog-pad").expect("factory pad");
        // 先手工插 `Preset: Mine`，再 apply。
        let mut project = project_with(track_id, Vec::new());
        let manual = hand_device("Preset: Mine", &[("reverb_wet", 0.33)]);
        let manual_id = manual.id;
        {
            let track = project.track_mut(&track_id).unwrap();
            track.devices.push(manual);
            add_device_lane(track, track_id, 0, 0, None, 0.9);
        }
        for round in ["apply", "bypass", "unbypass"] {
            let (ops, _) = if round == "apply" {
                let plan = build_apply_ops(&project, &track_id, &pad, &PRESET_CATEGORIES).unwrap();
                (plan.ops, plan.warnings)
            } else {
                build_bypass_ops(&project, &track_id, round == "bypass", &BTreeMap::new()).unwrap()
            };
            apply_all(&mut project, &ops);
            let track = project.track(&track_id).unwrap();
            let manual_slot = track
                .devices
                .iter()
                .position(|device| device.id == manual_id)
                .unwrap_or_else(|| panic!("{round}: manual Preset: Mine deleted"));
            assert_eq!(track.devices[manual_slot].name, "Preset: Mine");
            assert!(
                (track.devices[manual_slot].params[0].value - 0.33).abs() < 1e-6,
                "{round}: manual device params changed"
            );
            if round == "bypass" {
                assert_eq!(
                    track.devices.len(),
                    1,
                    "bypass should leave only manual device"
                );
            } else {
                assert_eq!(track.devices.len(), 5, "{round}: preset devices missing");
            }
            let lane = track
                .automation_lanes
                .values()
                .next()
                .expect("manual lane must survive");
            assert_eq!(
                lane.bound_device_id,
                Some(manual_id),
                "{round}: lane detached"
            );
            assert!(
                matches!(
                    lane.target,
                    AutomationTarget::DeviceParam { slot_index, param_index: 0, .. } if slot_index == manual_slot
                ),
                "{round}: lane did not follow manual device"
            );
        }

        // 先 apply，再插手动 fx 并改名为 `Preset: Mine`，bypass 往返仍保留。
        let mut renamed = project_with(track_id, Vec::new());
        let apply_plan = build_apply_ops(&renamed, &track_id, &pad, &PRESET_CATEGORIES).unwrap();
        apply_all(&mut renamed, &apply_plan.ops);
        let mut renamed_fx = hand_device("Preset: Mine", &[("reverb_wet", 0.33)]);
        renamed_fx.name = "Renamed Temp".to_owned();
        let renamed_id = renamed_fx.id;
        {
            let track = renamed.track_mut(&track_id).unwrap();
            track.devices.push(renamed_fx);
            track.devices.last_mut().unwrap().name = "Preset: Mine".to_owned();
            add_device_lane(track, track_id, 4, 0, None, 0.9);
        }
        for bypassed in [true, false] {
            let (ops, _) =
                build_bypass_ops(&renamed, &track_id, bypassed, &BTreeMap::new()).unwrap();
            apply_all(&mut renamed, &ops);
            let track = renamed.track(&track_id).unwrap();
            let slot = track
                .devices
                .iter()
                .position(|device| device.id == renamed_id)
                .unwrap_or_else(|| panic!("renamed bypassed={bypassed}: Preset: Mine deleted"));
            assert_eq!(track.devices[slot].name, "Preset: Mine");
            assert_eq!(track.automation_lanes.len(), 1);
            let lane = track.automation_lanes.values().next().unwrap();
            assert_eq!(lane.bound_device_id, Some(renamed_id));
            assert!(matches!(
                lane.target,
                AutomationTarget::DeviceParam { slot_index, .. } if slot_index == slot
            ));
        }
    }

    /// ISS-MYAE5YNP-8050C1：重套（含全类别）与 bypass/unbypass 全程，手动 fx
    /// 的 DeviceParam lane 跟随其新槽位，不漂移到 Preset Reverb。
    #[test]
    fn preset_reapply_and_bypass_rebind_manual_fx_lanes() {
        let track_id = EntityId::new();
        let mut project = project_with(track_id, Vec::new());
        let pad = factory_preset("sys:yeban-synth:warm-analog-pad").expect("factory pad");
        let full = build_apply_ops(&project, &track_id, &pad, &PRESET_CATEGORIES).unwrap();
        apply_all(&mut project, &full.ops);
        let fx = hand_device("Manual FX", &[("reverb_wet", 0.1), ("mix", 0.25)]);
        let fx_id = fx.id;
        {
            let track = project.track_mut(&track_id).unwrap();
            track.devices.push(fx);
            add_device_lane(track, track_id, 4, 0, None, 0.9);
            add_device_lane(track, track_id, 4, 1, Some(fx_id), 0.4);
        }
        for step in ["reapply", "bypass", "unbypass"] {
            let (ops, _) = if step == "reapply" {
                let plan = build_apply_ops(&project, &track_id, &pad, &PRESET_CATEGORIES).unwrap();
                (plan.ops, plan.warnings)
            } else {
                build_bypass_ops(&project, &track_id, step == "bypass", &BTreeMap::new()).unwrap()
            };
            apply_all(&mut project, &ops);
            let track = project.track(&track_id).unwrap();
            let fx_slot = track
                .devices
                .iter()
                .position(|device| device.id == fx_id)
                .unwrap_or_else(|| panic!("{step}: manual fx deleted"));
            assert_eq!(track.devices[fx_slot].name, "Manual FX");
            assert_eq!(
                track.automation_lanes.len(),
                2,
                "{step}: manual lanes lost/duplicated"
            );
            for (param_index, want_value) in [(0, 0.9_f32), (1, 0.4_f32)] {
                let lane = track
                    .automation_lanes
                    .values()
                    .find(|lane| {
                        matches!(
                            lane.target,
                            AutomationTarget::DeviceParam { param_index: p, .. } if p == param_index
                        )
                    })
                    .unwrap_or_else(|| panic!("{step}: lane param {param_index} missing"));
                assert_eq!(lane.bound_device_id, Some(fx_id), "{step}: lane detached");
                match lane.target {
                    AutomationTarget::DeviceParam {
                        track_id: tid,
                        slot_index,
                        param_index: p,
                    } => {
                        assert_eq!(tid, track_id);
                        assert_eq!(slot_index, fx_slot, "{step}: lane did not follow manual fx");
                        assert_eq!(p, param_index);
                    }
                    other => panic!("{step}: unexpected lane target {other:?}"),
                }
                let point = lane.points.values().next().unwrap();
                assert!((point.value - want_value).abs() < 1e-6);
            }
            if step == "bypass" {
                assert_eq!(track.devices.len(), 1);
                assert_eq!(fx_slot, 0);
            } else {
                assert_eq!(track.devices.len(), 5);
                assert_eq!(
                    fx_slot, 1,
                    "{step}: expected preset reorder to place manual fx at slot 1"
                );
            }
        }
    }

    /// 悬空宏映射/自动化 lane 在替换设备时必须响亮告警并命名。
    #[test]
    fn preset_partial_replace_warns_naming_dropped_macro_and_lane() {
        let track_id = EntityId::new();
        let mut old_synth = hand_device("Legacy Synth", &[("cutoff", 1000.0)]);
        old_synth.kind = DeviceKind::InternalInstrument;
        let mut project = project_with(track_id, vec![old_synth]);
        {
            let track = project.track_mut(&track_id).unwrap();
            track.macros = vec![MacroParameter {
                name: "Legacy Macro".to_owned(),
                value: 0.0,
                mappings: vec![MacroMapping {
                    target: AutomationTarget::DeviceParam {
                        track_id,
                        slot_index: 0,
                        param_index: 0,
                    },
                    depth: 1.0,
                }],
            }];
            add_device_lane(track, track_id, 0, 0, None, 0.7);
        }
        let pad = factory_preset("sys:yeban-synth:warm-analog-pad").expect("factory pad");
        let plan = build_apply_ops(&project, &track_id, &pad, &["instrument"]).unwrap();
        assert!(
            plan.warnings.iter().any(|message| {
                message.contains("cleared dangling macro `Legacy Macro`")
                    && message.contains("Legacy Synth")
            }),
            "missing named dangling macro warning: {:?}",
            plan.warnings
        );
        assert!(
            plan.warnings.iter().any(|message| {
                message.contains("removed DeviceParam automation lane")
                    && message.contains("Legacy Synth")
                    && message.contains("lane cleared")
            }),
            "missing named dangling lane warning: {:?}",
            plan.warnings
        );
        assert!(
            plan.ops
                .iter()
                .any(|op| matches!(op, Op::RemoveAutomationLane { .. }))
        );
        apply_all(&mut project, &plan.ops);
        let track = project.track(&track_id).unwrap();
        assert!(track.automation_lanes.is_empty());
        assert!(track.macros.iter().all(|mp| mp.mappings.is_empty()));
    }
}

#[cfg(test)]
mod category_validation_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_categories_are_rejected_loudly() {
        let error = parse_categories(Some(&json!([])), Locale::default())
            .expect_err("empty categories must fail");
        assert!(
            format!("{error:?}").contains("不能为空"),
            "error must explain non-empty requirement: {error:?}"
        );
    }
}

#[cfg(test)]
mod snapshot_omissions_tests {
    use crate::domain::preset_snapshot_omissions;
    use yeban_model::preset::PresetScope;

    /// `ISS-MY0BVYPV`：scope=track 的回执必须逐项披露未捕获的轨道颜色/自动化/片段/文件夹。
    #[test]
    fn track_scope_lists_uncaptured_state_and_instrument_scope_is_empty() {
        assert_eq!(
            preset_snapshot_omissions(PresetScope::Track),
            &[
                "trackColor",
                "automationLanes",
                "clipPlacements",
                "folderId"
            ]
        );
        assert!(preset_snapshot_omissions(PresetScope::Instrument).is_empty());
    }
}

#[cfg(test)]
mod stacked_devices_tests {
    use super::*;
    use yeban_model::preset::PresetScope;

    #[test]
    fn apply_preset_reports_kept_and_appended_devices_when_stacking() {
        let mut project = yeban_model::samples::default_project();
        let track_id = EntityId::new();
        let mut user_devices = Vec::new();
        for i in 0..3 {
            user_devices.push(DeviceDefinition {
                id: EntityId::new(),
                name: format!("User FX {i}"),
                kind: DeviceKind::InternalEffect,
                bypassed: false,
                params: Vec::new(),
                latency_samples: 0,
                plugin: None,
                ir_asset: None,
            });
        }
        let track = yeban_model::TrackV3 {
            id: track_id,
            name: "Synth".to_owned(),
            kind: yeban_model::TrackKind::Midi,
            devices: user_devices,
            ..yeban_model::TrackV3::default()
        };
        project.tracks.insert(track_id, track);

        let preset = Preset {
            format: 1,
            id: "user:stack-test".to_owned(),
            source_track_id: None,
            name: "Stack Test".to_owned(),
            instrument: "internal".to_owned(),
            instrument_sfz: String::new(),
            instrument_note_octave_override: None,
            scope: PresetScope::Track,
            author: String::new(),
            version: "1.0.0".to_owned(),
            draft: false,
            strip: serde_json::json!({}),
            saturation: None,
            reverb: None,
            convolution: None,
            delay: None,
            sends: Vec::new(),
            mix: None,
            macros: Vec::new(),
            cc: BTreeMap::new(),
            devices: vec![DeviceDefinition {
                id: EntityId::new(),
                name: "Preset Comp".to_owned(),
                kind: DeviceKind::InternalEffect,
                bypassed: false,
                params: Vec::new(),
                latency_samples: 0,
                plugin: None,
                ir_asset: None,
            }],
            automation_lanes: Vec::new(),
            clips: Vec::new(),
        };
        let plan = build_apply_ops(&project, &track_id, &preset, &["effects"])
            .expect("apply plan succeeds");
        assert_eq!(plan.kept_user_devices, 3);
        assert_eq!(plan.appended_preset_devices, 1);
    }

    /// ISS-MY3V8G9C-B1DB33: macro mappings targeting an out-of-range param_index on
    /// the post-op device chain must fail cleanly in build_apply_ops instead of
    /// surfacing later as ParamIndexOutOfRange during apply.
    #[test]
    fn macro_mapping_param_index_out_of_range_fails_in_build_apply_ops() {
        let mut project = yeban_model::samples::default_project();
        let track_id = EntityId::new();
        let dev = DeviceDefinition {
            id: EntityId::new(),
            name: "TwoParam".to_owned(),
            kind: DeviceKind::InternalEffect,
            bypassed: false,
            params: vec![ParameterValue {
                name: "mix".to_owned(),
                value: 0.5,
                unit: None,
                param_id: None,
            }],
            latency_samples: 0,
            plugin: None,
            ir_asset: None,
        };
        project.tracks.insert(
            track_id,
            yeban_model::TrackV3 {
                id: track_id,
                name: "Lead".to_owned(),
                kind: yeban_model::TrackKind::Midi,
                devices: vec![dev.clone()],
                ..yeban_model::TrackV3::default()
            },
        );
        let preset = Preset {
            format: 1,
            id: "user:bad-macro-param".to_owned(),
            source_track_id: None,
            name: "Bad Macro Param".to_owned(),
            instrument: "internal".to_owned(),
            instrument_sfz: String::new(),
            instrument_note_octave_override: None,
            scope: PresetScope::Track,
            author: String::new(),
            version: "1.0.0".to_owned(),
            draft: false,
            strip: serde_json::json!({}),
            saturation: None,
            reverb: None,
            convolution: None,
            delay: None,
            sends: Vec::new(),
            mix: None,
            macros: vec![MacroParameter {
                name: "Macro1".to_owned(),
                value: 0.25,
                mappings: vec![MacroMapping {
                    target: AutomationTarget::DeviceParam {
                        track_id,
                        slot_index: 0,
                        param_index: 3,
                    },
                    depth: 1.0,
                }],
            }],
            cc: BTreeMap::new(),
            devices: vec![dev],
            automation_lanes: Vec::new(),
            clips: Vec::new(),
        };
        // Subset apply skips the out-of-range param_index cleanly without failing later.
        let subset = build_apply_ops(&project, &track_id, &preset, &["effects", "macros"])
            .expect("subset apply skips invalid macro param mapping");
        assert!(
            subset.sends_skipped.is_empty(),
            "macro skip must not pollute sends_skipped: {:?}",
            subset.sends_skipped
        );
        assert!(
            subset.macro_mappings_skipped.iter().any(|skip| {
                skip.macro_name == "Macro1"
                    && skip.slot_index == Some(0)
                    && skip.param_index == Some(3)
                    && skip.reason == "paramIndexOutOfRange"
                    && skip.message.contains("param_index 3")
            }),
            "expected structured param_index skip, got {:?}",
            subset.macro_mappings_skipped
        );
        // Full apply rejects the out-of-range param_index cleanly in build_apply_ops.
        let err = build_apply_ops(
            &project,
            &track_id,
            &preset,
            &["instrument", "strip", "effects", "macros"],
        )
        .expect_err("out-of-range macro param_index must be rejected");
        assert!(
            format!("{err:?}").contains("param_index 3 out of bounds"),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn nest_strip_preserves_dyn_eq_freq_cut_and_upward() {
        // T-FIX-2020553: deq_freq/deq_cut_db were silently dropped on
        // save because nest_strip looked up deq_freq_hz/deq_max_cut_db.
        let pairs: Vec<(String, f32)> = vec![
            ("deq_freq".to_owned(), 777.0),
            ("deq_threshold_db".to_owned(), -24.0),
            ("deq_cut_db".to_owned(), 3.5),
            ("deq_q".to_owned(), 1.2),
            ("deq_ratio".to_owned(), 3.0),
            ("deq_upward".to_owned(), 1.0),
        ];
        let strip = nest_strip(&pairs);
        let dyn_eq = &strip["dyn_eq"];
        for (field, want) in [
            ("freq_hz", 777.0),
            ("max_cut_db", 3.5),
            ("threshold_db", -24.0),
            ("q", 1.2),
            ("ratio", 3.0),
        ] {
            let got = dyn_eq[field].as_f64().expect("numeric dyn_eq field");
            assert!((got - want).abs() < 1e-6, "{field}: got {got}, want {want}");
        }
        assert_eq!(dyn_eq["upward"], true);
        // Round-trip through the model reader: all six params survive.
        let flat = yeban_model::preset::strip_param_pairs(&strip);
        for name in [
            "deq_freq",
            "deq_threshold_db",
            "deq_cut_db",
            "deq_q",
            "deq_ratio",
            "deq_upward",
        ] {
            assert!(
                flat.iter().any(|(key, _)| key == name),
                "missing {name} after round-trip: {flat:?}"
            );
        }
    }
}
