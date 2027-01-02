//! 插件宿主（`yeban-plugin-host`）：VST3 与 CLAP 乐器的一期进程内宿主＋效果器宿主。

pub mod ara;
pub mod clap;
pub mod dylib;
pub mod editor;
pub mod error;
pub mod host;
pub mod isolated;
pub mod probe;
pub mod realtime;
pub mod stub;
pub mod types;
pub mod vst3;

pub use ara::{
    AraClip, AraClipKind, AraFactoryInfo, AraNote, AraPlacement, AraRenderedAudio,
    AraRestoreOutcome, AraSession, PcmData, inspect_ara_factory,
};
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub use editor::{PluginEditor, ViewRect, open_clap_editor, open_editor};
pub use error::HostError;
pub use host::{
    Host, ReadErrorKind, ScanScope, UnreadableDir, is_clap_path, plugin_path_key,
    resolve_bundle_binary, resolve_clap_binary,
};
pub use probe::{ProbeGap, probe_binary_lookup};
pub use realtime::{
    DEFAULT_SLOTS, RT_TIMEOUT_ENV, RealtimeBlock, RealtimeCounters, RealtimeFault,
    RealtimeFaultReport, RealtimeHost, RealtimeLatency, SharedRealtime, run_realtime_worker,
};
pub use stub::{
    STUB_GAIN_ID, STUB_SINE_ID, STUB_SLOW_ID, StubEffect, StubInstrument, StubSlowInstrument,
};
pub use types::{
    MidiEvent, MidiEventKind, NON_COMPONENT_SKIP_REASON, ParamInfo, PluginClass, PluginDescriptor,
    PluginInstance, PluginKind, PluginState,
};
pub use vst3::{ProcessContext, Vst3Instance, Vst3Module};
