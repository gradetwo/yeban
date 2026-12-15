//! **自研 WASAPI 输出后端**（T-FIX-409；T-FIX-225/251 链的裁决 A）。

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

use cpal::{SampleFormat, SupportedBufferSize, SupportedStreamConfigRange};
use windows::Win32::Foundation::{CloseHandle, HANDLE, PROPERTYKEY, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, DEVICE_STATE_ACTIVE, IAudioClient,
    IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ, StructuredStorage::PropVariantClear,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::PCWSTR;

use super::{
    BackendErrorLog, DeviceError, DeviceInfo, EndpointHealth, EngineConfig, describe,
    device_key_name, negotiate_traced, pick_device_index,
};

/// `MMDeviceEnumerator` 的类 ID 由 windows crate 给（`MMDeviceEnumerator`）；这里只需
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: windows::core::GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

/// `VT_LPWSTR`（`VARENUM` 的 31 号）：属性值的字符串形态。
const VT_LPWSTR: u16 = 31;

/// `RPC_E_CHANGED_MODE`：`0x80010106`。线程公寓被定成另一种模式，MTA 改不回来。
const RPC_E_CHANGED_MODE: u32 = 0x8001_0106;
/// `AUDCLNT_E_DEVICE_INVALIDATED`：`0x88890004`。流被后端作废（`audiosrv` 重启的现场）。
const AUDCLNT_E_DEVICE_INVALIDATED: u32 = 0x8889_0004;
/// `AUDCLNT_E_SERVICE_NOT_RUNNING`：`0x8889000A`。音频服务不在。
const AUDCLNT_E_SERVICE_NOT_RUNNING: u32 = 0x8889_000A;
/// `AUDCLNT_E_NOT_INITIALIZED`：`0x88890001`。
const AUDCLNT_E_NOT_INITIALIZED: u32 = 0x8889_0001;
/// `AUDCLNT_E_ENDPOINT_CREATE_FAILED`：`0x8889000B`。端点对象建不出来（设备刚回来时常见）。
const AUDCLNT_E_ENDPOINT_CREATE_FAILED: u32 = 0x8889_000B;
/// `ERROR_NOT_FOUND`：`0x80070490`。按 id 取设备时"元素找不到"（端点索引还没发布完）。
const ERROR_NOT_FOUND: u32 = 0x8007_0490;
/// `AUDCLNT_E_UNSUPPORTED_FORMAT`：`0x88890008`。格式不被接受 —— 重建解决不了。
const AUDCLNT_E_UNSUPPORTED_FORMAT: u32 = 0x8889_0008;

/// 首次建流失败后的等待上限：超过它就认为这次打开失败（与 cpal 腿的
const OPEN_BUDGET: Duration = Duration::from_secs(5);
/// 重建时的退避起点。
const RETRY_FIRST: Duration = Duration::from_millis(120);
/// 重建时的退避上限（端点索引一般 1~3 s 回来，1 s 的采足够细）。
const RETRY_MAX: Duration = Duration::from_millis(1000);
/// 音频事件的等待上限：正常时事件每 ~20 ms 就来一次，这个值只在设备失效时兜底。
const WAIT_SLICE: Duration = Duration::from_millis(100);
/// 连续多久没有一次成功的填充就判定"流已经不出声了"（设备被拔/服务停了）。
const STALL_LIMIT: Duration = Duration::from_millis(400);
/// 共享模式请求的缓冲时长（100 ns 单位）：20 ms，与实测的设备默认周期一致。
const BUFFER_DURATION: i64 = 200_000;
/// 暂停/未启流时等命令的时间片（决定 `play`/`pause` 的响应上限）。
const IDLE_TICK: Duration = Duration::from_millis(2);

/// 一条 WASAPI 报错（HRESULT + 可读消息）。
///
/// 刻意不用 thiserror derive（T-FIX-2019691 混用点处置）：本类型私有、
/// 只实现 `Display` 而不实现 `Error`（出口统一转 `cpal::Error`），derive
/// 会新增 `Error` impl 改变类型面；且本模块仅 Windows 编译，derive 形态
/// 无法在本机验证。错误类型约定见 `docs/DEV_WORKFLOW.md`。
#[derive(Clone, Debug)]
struct WasapiError {
    code: u32,
    message: String,
}

impl WasapiError {
    fn new(code: u32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// 从 `windows` 的错误取值（`windows::core::Error` 同时给 HRESULT 与消息）。
    fn from_windows(step: &str, error: &windows::core::Error) -> Self {
        Self::new(
            error.code().0 as u32,
            format!("{step}: {}", error.message()),
        )
    }

    /// 送给读数/调用方的 `cpal::Error`（种类按 HRESULT 分类，见 [`error_kind`]）。
    fn to_cpal(&self) -> cpal::Error {
        cpal::Error::with_message(
            error_kind(self.code),
            format!("{}（HRESULT 0x{:08X}）", self.message, self.code),
        )
    }
}

/// 面板/调试行直接可读的报错文本（含 HRESULT，便于对日志）。
impl std::fmt::Display for WasapiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}（HRESULT 0x{:08X}）", self.message, self.code)
    }
}

/// HRESULT ⇒ `cpal::ErrorKind`（读数与端点看护共用一份分类）。
fn error_kind(code: u32) -> cpal::ErrorKind {
    match code {
        RPC_E_CHANGED_MODE => cpal::ErrorKind::DeviceChanged,
        AUDCLNT_E_DEVICE_INVALIDATED => cpal::ErrorKind::StreamInvalidated,
        ERROR_NOT_FOUND
        | AUDCLNT_E_SERVICE_NOT_RUNNING
        | AUDCLNT_E_NOT_INITIALIZED
        | AUDCLNT_E_ENDPOINT_CREATE_FAILED => cpal::ErrorKind::DeviceNotAvailable,
        AUDCLNT_E_UNSUPPORTED_FORMAT => cpal::ErrorKind::UnsupportedConfig,
        _ => cpal::ErrorKind::BackendError,
    }
}

/// 这个 HRESULT 的重建判决。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Retry {
    /// 值得丢掉枚举器、新建一个再来一次（端点还没回来 / 枚举器已失效 / 服务刚起）。
    Fresh,
    /// 重建解决不了（格式不支持、参数非法……）⇒ 立刻放弃，把原因交出去。
    GiveUp,
}

/// 见 [`Retry`]。**纯函数**：判决口径可逐条单测，不碰任何设备。
fn retry_kind(code: u32) -> Retry {
    match code {
        RPC_E_CHANGED_MODE
        | AUDCLNT_E_DEVICE_INVALIDATED
        | AUDCLNT_E_SERVICE_NOT_RUNNING
        | AUDCLNT_E_NOT_INITIALIZED
        | AUDCLNT_E_ENDPOINT_CREATE_FAILED
        | ERROR_NOT_FOUND => Retry::Fresh,
        _ => Retry::GiveUp,
    }
}

/// 交给渲染线程的一块**设备**缓冲格式（引擎侧恒 f32，这里是设备侧的落点）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeviceFormat {
    /// IEEE float 32（Windows 共享模式的常态）。
    Float32,
    /// 有符号 16 位 PCM。
    Pcm16,
    /// 24 位 PCM，样本紧排（每样本 3 字节）。
    Pcm24Packed,
    /// 32 位容器里的 24 位 PCM（低位补零）。
    Pcm24In32,
    /// 有符号 32 位 PCM。
    Pcm32,
}

impl DeviceFormat {
    /// 从 `WAVEFORMATEX`（可能是 `WAVEFORMATEXTENSIBLE`）读出格式。
    fn from_wave(format: &WAVEFORMATEX) -> Option<Self> {
        const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
        const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
        const SUBTYPE_PCM: u128 = 0x0000_0001_0000_0010_8000_00aa_0038_9b71;
        const SUBTYPE_IEEE_FLOAT: u128 = 0x0000_0003_0000_0010_8000_00aa_0038_9b71;

        let (tag, bits, valid_bits) = if format.wFormatTag == WAVE_FORMAT_EXTENSIBLE {
            // SAFETY: `WAVEFORMATEXTENSIBLE` 以 `WAVEFORMATEX` 开头（Win32 契约），
            // 这一块内存来自 `GetMixFormat`/我们自己的 `extensible_for`，长度足够。
            let ext = unsafe { &*(format as *const WAVEFORMATEX).cast::<WAVEFORMATEXTENSIBLE>() };
            // SAFETY: `Samples` 是 POD 联合体，读 `wValidBitsPerSample` 不需要初始化任何东西。
            let valid = unsafe { ext.Samples.wValidBitsPerSample };
            (ext.Format.wFormatTag, ext.Format.wBitsPerSample, valid)
        } else {
            (
                format.wFormatTag,
                format.wBitsPerSample,
                format.wBitsPerSample,
            )
        };

        let subtype = if format.wFormatTag == WAVE_FORMAT_EXTENSIBLE {
            // SAFETY: 同上 —— 前面已确认这是 `WAVEFORMATEXTENSIBLE`。
            let ext = unsafe { &*(format as *const WAVEFORMATEX).cast::<WAVEFORMATEXTENSIBLE>() };
            // ⚠ `WAVEFORMATEXTENSIBLE` 是 `packed(1)`：`SubFormat` 的地址可能不对齐，
            // 所以不能取引用（E0793），只能按值读。
            // SAFETY: `ext` 已确认是 `WAVEFORMATEXTENSIBLE`（长度足够），
            // `read_unaligned` 允许任意对齐；`GUID` 是 POD，按值读不产生悬挂引用。
            unsafe { std::ptr::addr_of!(ext.SubFormat).read_unaligned() }.to_u128()
        } else if tag == WAVE_FORMAT_IEEE_FLOAT {
            SUBTYPE_IEEE_FLOAT
        } else {
            SUBTYPE_PCM
        };
        if subtype == SUBTYPE_IEEE_FLOAT {
            return (bits == 32).then_some(Self::Float32);
        }
        if subtype != SUBTYPE_PCM {
            return None;
        }
        match (bits, valid_bits) {
            (16, _) => Some(Self::Pcm16),
            (24, _) => Some(Self::Pcm24Packed),
            (32, 24) => Some(Self::Pcm24In32),
            (32, _) => Some(Self::Pcm32),
            _ => None,
        }
    }

    /// 每样本字节数。
    const fn bytes(self) -> usize {
        match self {
            Self::Float32 | Self::Pcm32 | Self::Pcm24In32 => 4,
            Self::Pcm24Packed => 3,
            Self::Pcm16 => 2,
        }
    }
}

/// 一台输出设备的混音格式（引擎侧即按它协商/转换）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MixFormat {
    channels: u16,
    sample_rate: u32,
    block_align: u16,
    format: DeviceFormat,
}

/// 打开一条流要用的**目标**（`probe` 的产物：设备身份 + 混音格式 + 可协商范围）。
pub(super) struct Target {
    /// 设备显示名（整机里可能重名，选择政策见 [`pick_device_index`]）。
    pub(super) device_name: String,
    /// 设备稳定标识（`"wasapi:{...}"`；读不到时 `None`）。
    pub(super) device_id: Option<String>,
    /// 混音格式的通道数。
    pub(super) channels: u16,
    /// 混音格式的采样率。
    pub(super) sample_rate: u32,
    /// 合成出来的唯一一条可协商范围（见 [`supported_range`]）。
    pub(super) supported: Vec<SupportedStreamConfigRange>,
    /// 设备侧的样本落点（引擎恒 f32，这里做最后一步换算）。
    mix: MixFormat,
}

/// 一条共享模式流的**可协商范围**：只有设备当前的混音格式这一条。
fn supported_range(mix: &MixFormat) -> SupportedStreamConfigRange {
    SupportedStreamConfigRange::new(
        mix.channels,
        mix.sample_rate,
        mix.sample_rate,
        SupportedBufferSize::Unknown,
        SampleFormat::F32,
    )
}

/// 把一个设备读成 `(显示名, id, 混音格式结果)`。混音格式读不到 ⇒ `Err`；
fn describe_device(device: &IMMDevice) -> (String, Option<String>, Result<MixFormat, WasapiError>) {
    let id = device_id(device).map(|id| format!("wasapi:{id}"));
    let name = friendly_name(device).unwrap_or_else(|| id.clone().unwrap_or_default());
    let mix = act(device).and_then(|client| mix_format_of(&client));
    (name, id, mix)
}

/// 对新枚举器取一台设备并 `Activate` 出 `IAudioClient`（`probe` 与 `enumerate` 共用）。
fn act(device: &IMMDevice) -> Result<IAudioClient, WasapiError> {
    // SAFETY: `Activate` 只读设备对象并写出一个接口指针；`CLSCTX_ALL` 是此处的标准
    // 取值；`pactivationparams = None` 表示不要激活参数（Win32 允许空）。
    unsafe { device.Activate::<IAudioClient>(CLSCTX_ALL, None) }
        .map_err(|error| WasapiError::from_windows("IMMDevice::Activate(IAudioClient)", &error))
}

/// 读设备的混音格式（`GetMixFormat` 的内存由 COM 分配 ⇒ 必须 `CoTaskMemFree`）。
fn mix_format_of(client: &IAudioClient) -> Result<MixFormat, WasapiError> {
    // SAFETY: 返回的指针归调用方（`CoTaskMemFree`），下面立刻拷贝出想要的字段再释放。
    let raw = unsafe { client.GetMixFormat() }
        .map_err(|error| WasapiError::from_windows("IAudioClient::GetMixFormat", &error))?;
    if raw.is_null() {
        return Err(WasapiError::new(0, "IAudioClient::GetMixFormat 返回空指针"));
    }
    // SAFETY: 非空且指向一块有效的 `WAVEFORMATEX`（Win32 契约）。
    let wave = unsafe { &*raw };
    let channels = wave.nChannels;
    let sample_rate = wave.nSamplesPerSec;
    let block_align = wave.nBlockAlign;
    let bits = wave.wBitsPerSample;
    let tag = wave.wFormatTag;
    let format = DeviceFormat::from_wave(wave);
    // SAFETY: 与上面 `GetMixFormat` 的分配配对；之后再不解引用 `raw`。
    unsafe { CoTaskMemFree(Some(raw.cast())) };
    match format {
        Some(format) => Ok(MixFormat {
            channels,
            sample_rate,
            block_align,
            format,
        }),
        None => Err(WasapiError::new(
            AUDCLNT_E_UNSUPPORTED_FORMAT,
            format!(
                "设备混音格式不是可写的形态（{channels}ch @ {sample_rate} Hz, {bits} bit, tag {tag}）"
            ),
        )),
    }
}

/// 设备稳定标识（`GetId` 的内存同样归调用方）。
fn device_id(device: &IMMDevice) -> Option<String> {
    // SAFETY: 返回的宽字符串由 COM 分配，下面是"取字符串 → 释放"的标准两步。
    let raw = unsafe { device.GetId() }.ok()?;
    if raw.is_null() {
        return None;
    }
    // SAFETY: `GetId` 保证返回以 NUL 结尾的宽字符串。
    let text = unsafe { raw.to_string() }.ok();
    // SAFETY: 与 `GetId` 的分配配对。
    unsafe { CoTaskMemFree(Some(raw.0.cast())) };
    text
}

/// 设备显示名（`PKEY_Device_FriendlyName`）。读不到 ⇒ `None`（调用方回退到 id）。
fn friendly_name(device: &IMMDevice) -> Option<String> {
    // SAFETY: `OpenPropertyStore` 只要一个访问模式；返回的接口由 windows crate 管引用计数。
    let store: IPropertyStore = unsafe { device.OpenPropertyStore(STGM_READ) }.ok()?;
    // SAFETY: `GetValue` 返回一个由调用方清理的 `PROPVARIANT`（下面 `PropVariantClear`）。
    let mut value = unsafe { store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) }.ok()?;
    // SAFETY: 读 `PROPVARIANT` 的 `vt` 判别字段：先判类型再读联合体，避免把别名当指针解引用。
    let text = unsafe {
        let inner = &*value.Anonymous.Anonymous;
        if inner.vt.0 != VT_LPWSTR {
            None
        } else {
            let ptr = inner.Anonymous.pwszVal;
            if ptr.is_null() {
                None
            } else {
                ptr.to_string().ok()
            }
        }
    };
    // SAFETY: 与上面 `GetValue` 的分配配对（释放 `pwszVal` 指向的字符串）。
    unsafe { PropVariantClear(&mut value) }.ok();
    text
}

/// 新建一个 `IMMDeviceEnumerator`（**每次调用都是新对象**，绝不缓存）。
fn create_enumerator() -> Result<IMMDeviceEnumerator, WasapiError> {
    // SAFETY: `MMDeviceEnumerator` 是进程内 COM 类的稳定 CLSID；`CLSCTX_ALL` 允许
    // 进程内/外的实现；`punkouter = None` 表示不聚合。
    unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|error| WasapiError::from_windows("CoCreateInstance(MMDeviceEnumerator)", &error))
}

/// 枚举当前**在场**的输出端点（`DEVICE_STATE_ACTIVE`）。
fn endpoints(enumerator: &IMMDeviceEnumerator) -> Result<Vec<IMMDevice>, WasapiError> {
    // SAFETY: 只读枚举器；返回的集合接口由 windows crate 管引用计数。
    let collection = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }
        .map_err(|error| WasapiError::from_windows("EnumAudioEndpoints", &error))?;
    // SAFETY: 同上。
    let count = unsafe { collection.GetCount() }
        .map_err(|error| WasapiError::from_windows("IMMDeviceCollection::GetCount", &error))?;
    let mut out = Vec::with_capacity(count as usize);
    for index in 0..count {
        // SAFETY: `index < GetCount()`，这是集合契约要求的合法下标。
        match unsafe { collection.Item(index) } {
            Ok(device) => out.push(device),
            Err(_) => continue,
        }
    }
    Ok(out)
}

/// 当前默认输出端点的 id（`"wasapi:{...}"`）。读不到 ⇒ `None`。
fn current_default_id(enumerator: &IMMDeviceEnumerator) -> Option<String> {
    // SAFETY: 只读枚举器；返回的设备接口由 windows crate 管引用计数。
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.ok()?;
    device_id(&device).map(|id| format!("wasapi:{id}"))
}

/// 枚举全部输出设备（[`super::enumerate_output_devices`] 的 Windows 本体）。
pub(super) fn enumerate_outputs() -> Result<Vec<DeviceInfo>, DeviceError> {
    let enumerator = create_enumerator().map_err(backend)?;
    let default_id = current_default_id(&enumerator);
    let devices = endpoints(&enumerator).map_err(backend)?;
    let mut out = Vec::with_capacity(devices.len());
    for device in &devices {
        let (name, id, mix) = describe_device(device);
        let is_default = id.is_some() && id == default_id;
        let (channels, sample_rate, supported, degraded) = match mix {
            Ok(mix) => (
                mix.channels,
                mix.sample_rate,
                describe(&[supported_range(&mix)]),
                None,
            ),
            Err(error) => (
                0,
                0,
                format!("unavailable: {error}"),
                Some(format!(
                    "默认输出配置不可读：{error}；支持范围也不可读，仅按名称/ID 列出"
                )),
            ),
        };
        out.push(DeviceInfo {
            name,
            is_default,
            id: id.unwrap_or_default(),
            channels,
            sample_rate,
            sample_format: SampleFormat::F32,
            supported,
            degraded,
        });
    }
    Ok(out)
}

/// 读默认设备（或按名选一台）的混音格式与范围，供协商用（[`super::open_output`] 的第一步）。
pub(super) fn probe(want_name: Option<&str>) -> Result<Target, DeviceError> {
    let enumerator = create_enumerator().map_err(backend)?;
    let device = match want_name {
        None => {
            // SAFETY: 只读枚举器；`eRender/eConsole` 是"输出/控制台角色"的标准组合。
            unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(|error| {
                let error = WasapiError::from_windows("GetDefaultAudioEndpoint", &error);
                if error.code == ERROR_NOT_FOUND {
                    DeviceError::NoDefaultOutputDevice
                } else {
                    backend(error)
                }
            })?
        }
        Some(want) => {
            let devices = endpoints(&enumerator).map_err(backend)?;
            let listed: Vec<(String, String)> = devices
                .iter()
                .map(|device| {
                    let (name, id, _) = describe_device(device);
                    (name, id.unwrap_or_default())
                })
                .collect();
            let unavailable = || DeviceError::NamedOutputDeviceUnavailable {
                name: device_key_name(want).to_owned(),
            };
            let index = pick_device_index(&listed, want).ok_or_else(unavailable)?;
            devices.into_iter().nth(index).ok_or_else(unavailable)?
        }
    };
    let client = act(&device).map_err(backend)?;
    let mix = mix_format_of(&client).map_err(backend)?;
    let (device_name, device_id, _) = describe_device(&device);
    Ok(Target {
        device_name,
        device_id,
        channels: mix.channels,
        sample_rate: mix.sample_rate,
        supported: vec![supported_range(&mix)],
        mix,
    })
}

/// [`super::trace_output_negotiation`] 的 Windows 本体：与打开路径同一个 `probe`，
pub(super) fn trace_output(want: &EngineConfig) -> Vec<String> {
    let mut lines = vec!["trace-output: backend wasapi (self-built, T-FIX-409)".to_owned()];
    let target = match probe(None) {
        Ok(target) => target,
        Err(error) => {
            lines.push(format!("trace-output: probe failed: {error}"));
            return lines;
        }
    };
    lines.push(format!(
        "trace-output: device {} ({} ch @ {} Hz, {} bit)",
        target.device_name,
        target.channels,
        target.sample_rate,
        target.mix.format.bytes() * 8
    ));
    let (_, trace) = negotiate_traced(&target.supported, want);
    lines.extend(trace);
    lines
}

/// 端点健康判决的 Windows 本体：与 cpal 腿同一个纯判决函数（[`super::classify_endpoint`]），
pub(super) fn poll_endpoint(opened_id: Option<&str>, opened_default: bool) -> EndpointHealth {
    let Ok(enumerator) = create_enumerator() else {
        return EndpointHealth::Unknown;
    };
    if opened_default {
        let current = current_default_id(&enumerator);
        return super::classify_endpoint(opened_id, true, current.as_deref(), true, None);
    }
    let present = match opened_id {
        Some(want) => endpoints(&enumerator)
            .map(|devices| {
                devices
                    .iter()
                    .filter_map(|device| device_id(device).map(|id| format!("wasapi:{id}")))
                    .any(|id| id == want)
            })
            .unwrap_or(true),
        None => true,
    };
    super::classify_endpoint(opened_id, false, None, present, None)
}

/// 把 `WasapiError` 抬成 [`DeviceError::Backend`]。
fn backend(error: WasapiError) -> DeviceError {
    DeviceError::Backend(error.to_cpal())
}

/// 一条**活着的**流：`IAudioClient` + 渲染客户端 + 设备格式与暂存。
struct Active {
    client: IAudioClient,
    render: IAudioRenderClient,
    buffer_frames: u32,
    /// 设备默认周期换算的帧数（事件的期望间隔；xrun 观测的期望值，
    /// T-FIX-2016817 —— 不能拿本次填充帧数当期望，padding 粒度与
    /// 时钟漂移会让它系统性偏小、把正常回调记成欠载）。
    period_frames: u32,
    format: DeviceFormat,
    channels: u16,
    /// f32 暂存（构造期分配一次，稳态零分配）。等长于 `buffer_frames × channels`。
    scratch: Vec<f32>,
}

impl Active {
    /// 用**新枚举器**建一条流（`audiosrv` 重启后的重建也走这里，见 [`StreamThread::rebuild`]）。
    fn open(target: &Target, event: HANDLE) -> Result<Self, WasapiError> {
        let enumerator = create_enumerator()?;
        let device = match &target.device_id {
            Some(id) => {
                let wide: Vec<u16> = id
                    .strip_prefix("wasapi:")
                    .unwrap_or(id)
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                // SAFETY: `wide` 是本次调用期间有效的 NUL 结尾宽字符串。
                unsafe { enumerator.GetDevice(PCWSTR(wide.as_ptr())) }.map_err(|error| {
                    WasapiError::from_windows("IMMDeviceEnumerator::GetDevice", &error)
                })?
            }
            // SAFETY: 只读枚举器。
            None => unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
                .map_err(|error| WasapiError::from_windows("GetDefaultAudioEndpoint", &error))?,
        };
        let client = act(&device)?;
        let mix = mix_format_of(&client)?;
        if mix != target.mix {
            return Err(WasapiError::new(
                AUDCLNT_E_UNSUPPORTED_FORMAT,
                format!(
                    "设备混音格式在重建前后不一致（打开时 {}ch/{}Hz/{}B，现在 {}ch/{}Hz/{}B）",
                    target.mix.channels,
                    target.mix.sample_rate,
                    target.mix.format.bytes(),
                    mix.channels,
                    mix.sample_rate,
                    mix.format.bytes()
                ),
            ));
        }
        let wave = extensible_for(&mix);
        // SAFETY: `wave` 是本地构造、按 Win32 契约填好的 `WAVEFORMATEXTENSIBLE`
        // （以 `WAVEFORMATEX` 开头）；`Initialize` 只读它。
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                BUFFER_DURATION,
                0,
                (&raw const wave).cast::<WAVEFORMATEX>(),
                None,
            )
        }
        .map_err(|error| WasapiError::from_windows("IAudioClient::Initialize", &error))?;
        // SAFETY: 事件句柄由本线程创建、生命周期覆盖整条流。
        unsafe { client.SetEventHandle(event) }
            .map_err(|error| WasapiError::from_windows("IAudioClient::SetEventHandle", &error))?;
        // SAFETY: 取同一间公寓里的服务接口。
        let render: IAudioRenderClient = unsafe { client.GetService() }
            .map_err(|error| WasapiError::from_windows("IAudioClient::GetService", &error))?;
        // SAFETY: 只读 client 状态。
        let buffer_frames = unsafe { client.GetBufferSize() }
            .map_err(|error| WasapiError::from_windows("IAudioClient::GetBufferSize", &error))?;
        // 设备默认周期（100 ns 单位）⇒ 期望事件间隔帧数；读不到时按
        // 共享模式惯例取缓冲的一半。只作 xrun 观测期望，失败不拦建流。
        let mut default_period: i64 = 0;
        // SAFETY: 出参是栈上有效地址；第二个出参不需要，传 None。
        let period_frames =
            match unsafe { client.GetDevicePeriod(Some(&raw mut default_period), None) } {
                Ok(()) if default_period > 0 => u32::try_from(
                    (i128::from(default_period) * i128::from(mix.sample_rate) / 10_000_000)
                        .clamp(1, i128::from(u32::MAX)),
                )
                .unwrap_or(buffer_frames / 2),
                _ => buffer_frames / 2,
            }
            .max(1);
        let samples = buffer_frames as usize * usize::from(mix.channels);
        Ok(Self {
            client,
            render,
            buffer_frames,
            period_frames,
            format: mix.format,
            channels: mix.channels,
            scratch: vec![0.0; samples],
        })
    }

    /// 填一次缓冲。返回本次写出的**帧**数（0 = 此刻没有空位）。
    fn pump(
        &mut self,
        fill: &mut dyn FnMut(&mut [f32], u16, u64),
        gap: &mut GapClock,
    ) -> Result<u32, WasapiError> {
        // SAFETY: 只读 client 状态。
        let padding = unsafe { self.client.GetCurrentPadding() }.map_err(|error| {
            WasapiError::from_windows("IAudioClient::GetCurrentPadding", &error)
        })?;
        let frames = self.buffer_frames.saturating_sub(padding);
        if frames == 0 {
            return Ok(0);
        }
        let samples = frames as usize * usize::from(self.channels);
        // SAFETY: `scratch` 的长度按 `buffer_frames × channels` 分配，`frames ≤ buffer_frames`
        // ⇒ `samples` 必定在界内。
        let slice = &mut self.scratch[..samples];
        fill(
            slice,
            self.channels,
            gap.take(u64::from(self.period_frames)),
        );
        // SAFETY: 申请 `frames` 帧的写指针，写完立刻 `ReleaseBuffer(frames)`；
        // 指针只在本次调用内使用。
        let dst = unsafe { self.render.GetBuffer(frames) }
            .map_err(|error| WasapiError::from_windows("IAudioRenderClient::GetBuffer", &error))?;
        write_frames(slice, dst, self.format);
        // SAFETY: 与 `GetBuffer(frames)` 配对，帧数一致。
        unsafe { self.render.ReleaseBuffer(frames, 0) }.map_err(|error| {
            WasapiError::from_windows("IAudioRenderClient::ReleaseBuffer", &error)
        })?;
        Ok(frames)
    }

    /// 启流。
    fn start(&self) -> Result<(), WasapiError> {
        // SAFETY: 只写 client 状态。
        unsafe { self.client.Start() }
            .map_err(|error| WasapiError::from_windows("IAudioClient::Start", &error))
    }

    /// 停流（失败只记读数，不改变控制流）。
    fn stop(&self) -> Result<(), WasapiError> {
        // SAFETY: 只写 client 状态。
        unsafe { self.client.Stop() }
            .map_err(|error| WasapiError::from_windows("IAudioClient::Stop", &error))
    }
}

/// 按 [`MixFormat`] 造一个 `WAVEFORMATEXTENSIBLE`（`Initialize` 的入参形态）。
fn extensible_for(mix: &MixFormat) -> WAVEFORMATEXTENSIBLE {
    const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
    const SUBTYPE_PCM: u128 = 0x0000_0001_0000_0010_8000_00aa_0038_9b71;
    const SUBTYPE_IEEE_FLOAT: u128 = 0x0000_0003_0000_0010_8000_00aa_0038_9b71;

    let bytes = mix.format.bytes() as u16;
    let bits = bytes * 8;
    let valid_bits = match mix.format {
        DeviceFormat::Float32 | DeviceFormat::Pcm32 => bits,
        DeviceFormat::Pcm24In32 => 24,
        DeviceFormat::Pcm24Packed => 24,
        DeviceFormat::Pcm16 => 16,
    };
    let block_align = bytes.saturating_mul(mix.channels);
    let subtype = if mix.format == DeviceFormat::Float32 {
        SUBTYPE_IEEE_FLOAT
    } else {
        SUBTYPE_PCM
    };
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE,
            nChannels: mix.channels,
            nSamplesPerSec: mix.sample_rate,
            nAvgBytesPerSec: mix.sample_rate.saturating_mul(u32::from(block_align)),
            nBlockAlign: block_align,
            wBitsPerSample: bits,
            cbSize: 22,
        },
        Samples: windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: valid_bits,
        },
        dwChannelMask: 0,
        SubFormat: windows::core::GUID::from_u128(subtype),
    }
}

/// 把 f32 交错样本写成设备格式（含钳位）。
fn write_frames(samples: &[f32], dst: *mut u8, format: DeviceFormat) {
    #[inline]
    fn clamp(value: f32) -> f32 {
        if value.is_nan() {
            0.0
        } else {
            value.clamp(-1.0, 1.0)
        }
    }
    match format {
        DeviceFormat::Float32 => {
            // SAFETY: WASAPI 交给我们的缓冲按 `nBlockAlign` 对齐（≥ 4 字节），
            // 长度不小于 `samples.len() × 4`；两边都是 f32 且不重叠。
            unsafe {
                std::ptr::copy_nonoverlapping(samples.as_ptr(), dst.cast::<f32>(), samples.len())
            };
        }
        DeviceFormat::Pcm16 => {
            for (index, sample) in samples.iter().enumerate() {
                let value = (clamp(*sample) * 32_767.0).round() as i16;
                // SAFETY: 缓冲区按样本紧排、足够放下 `samples.len()` 个 i16。
                unsafe { dst.cast::<i16>().add(index).write_unaligned(value) };
            }
        }
        DeviceFormat::Pcm24In32 => {
            for (index, sample) in samples.iter().enumerate() {
                let value = ((clamp(*sample) * 8_388_607.0).round() as i32) << 8;
                // SAFETY: 同上，按 i32 槽写（低位补零 = 24 位有效）。
                unsafe { dst.cast::<i32>().add(index).write_unaligned(value) };
            }
        }
        DeviceFormat::Pcm32 => {
            for (index, sample) in samples.iter().enumerate() {
                let value = (f64::from(clamp(*sample)) * 2_147_483_647.0).round() as i32;
                // SAFETY: 同上。
                unsafe { dst.cast::<i32>().add(index).write_unaligned(value) };
            }
        }
        DeviceFormat::Pcm24Packed => {
            for (index, sample) in samples.iter().enumerate() {
                let value = (clamp(*sample) * 8_388_607.0).round() as i32;
                let bytes = value.to_le_bytes();
                // SAFETY: 每样本 3 字节紧排，缓冲区足够。
                unsafe {
                    let slot = dst.add(index * 3);
                    slot.write(bytes[0]);
                    slot.add(1).write(bytes[1]);
                    slot.add(2).write(bytes[2]);
                }
            }
        }
    }
}

/// 回调间隔的观测器（等价的"上一次填充时刻"）。
struct GapClock {
    last: Option<Instant>,
    sample_rate: u32,
}

impl GapClock {
    const fn new(sample_rate: u32) -> Self {
        Self {
            last: None,
            sample_rate,
        }
    }

    /// 记一次填充，返回跳跃帧数。`expected_frames` 是设备周期帧数
    /// （期望事件间隔），不是本次填充帧数（T-FIX-2016817）。
    fn take(&mut self, expected_frames: u64) -> u64 {
        let now = Instant::now();
        let elapsed = self.last.map(|last| now.saturating_duration_since(last));
        self.last = Some(now);
        super::callback_gap_frames_for(
            elapsed,
            usize::try_from(expected_frames).unwrap_or(usize::MAX),
            self.sample_rate,
        )
    }

    /// 重建/启停之后重新起算（否则跨段的那段静音会被记成一次巨大的 xrun）。
    fn reset(&mut self) {
        self.last = None;
    }
}

/// 渲染线程收到的命令。
enum Command {
    /// 启流 + 回执。
    Play(Sender<Result<(), DeviceError>>),
    /// 停流 + 回执。
    Pause(Sender<Result<(), DeviceError>>),
    /// 收尾：线程就地析构流后退出。
    Shutdown,
}

/// 一条输出流在调用方手里的形态：命令通道 + 渲染线程句柄。
pub(super) struct StreamHandle {
    commands: Sender<Command>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl StreamHandle {
    /// 启流。
    pub(super) fn play(&self) -> Result<(), DeviceError> {
        self.request(Command::Play)
    }

    /// 停流。
    pub(super) fn pause(&self) -> Result<(), DeviceError> {
        self.request(Command::Pause)
    }

    fn request(
        &self,
        make: fn(Sender<Result<(), DeviceError>>) -> Command,
    ) -> Result<(), DeviceError> {
        let (ack_tx, ack_rx) = mpsc::channel();
        self.commands
            .send(make(ack_tx))
            .map_err(|_| DeviceError::OwnerThread {
                reason: "WASAPI 渲染线程已退出（命令发不出去）".to_owned(),
            })?;
        ack_rx.recv().map_err(|_| DeviceError::OwnerThread {
            reason: "WASAPI 渲染线程在回执前退出".to_owned(),
        })?
    }
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// 回调的填充函数：`(缓冲, 通道数, 跳跃帧数)`。
pub(super) type Fill = Box<dyn FnMut(&mut [f32], u16, u64) + Send>;

/// 打开一条共享模式输出流（Windows 输出腿的唯一入口）。
pub(super) fn open(
    target: Target,
    fill: Fill,
    errors: Arc<BackendErrorLog>,
) -> Result<StreamHandle, DeviceError> {
    let (commands_tx, commands_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), DeviceError>>();
    let worker = std::thread::Builder::new()
        .name("yeban-wasapi-render".to_owned())
        .spawn(move || run(target, fill, errors, commands_rx, ready_tx))
        .map_err(|error| DeviceError::OwnerThread {
            reason: format!("WASAPI 渲染线程起不来：{error}"),
        })?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(StreamHandle {
            commands: commands_tx,
            worker: Some(worker),
        }),
        Ok(Err(error)) => {
            let _ = worker.join();
            Err(error)
        }
        Err(_) => {
            let _ = worker.join();
            Err(DeviceError::OwnerThread {
                reason: "WASAPI 渲染线程在报告结果前退出".to_owned(),
            })
        }
    }
}

/// 渲染线程主体：定公寓 → 建流 → 回执 → 循环（命令 / 填充 / 重建）。
fn run(
    target: Target,
    mut fill: Fill,
    errors: Arc<BackendErrorLog>,
    commands: Receiver<Command>,
    ready: Sender<Result<(), DeviceError>>,
) {
    let _apartment = match super::apartment::Apartment::bind() {
        Ok(guard) => guard,
        Err(reason) => {
            let _ = ready.send(Err(DeviceError::OwnerThread { reason }));
            return;
        }
    };
    // SAFETY: 创建一条本线程独占、手动不重置的自动事件；名字为空。
    let event = match unsafe { CreateEventW(None, false, false, None) } {
        Ok(event) => event,
        Err(error) => {
            let error = WasapiError::from_windows("CreateEventW", &error);
            let _ = ready.send(Err(backend(error)));
            return;
        }
    };
    let mut thread = StreamThread {
        target,
        event,
        active: None,
        started: false,
        stopping: false,
        errors,
    };
    match thread.open_with_retry(Some(Instant::now() + OPEN_BUDGET), &commands) {
        Ok(()) => {
            let _ = ready.send(Ok(()));
        }
        Err(error) => {
            let _ = ready.send(Err(backend(error)));
            // SAFETY: 与上面的 `CreateEventW` 配对。
            unsafe { CloseHandle(event) }.ok();
            return;
        }
    }
    thread.serve(&mut fill, &commands);
    // SAFETY: 与上面的 `CreateEventW` 配对。
    unsafe { CloseHandle(event) }.ok();
}

/// 渲染线程的运行状态（不含线程本身，便于把"重建"写成可读的一段）。
struct StreamThread {
    target: Target,
    event: HANDLE,
    active: Option<Active>,
    started: bool,
    /// 收到 `Shutdown`（或命令通道断了）⇒ 主循环必须退出。
    stopping: bool,
    errors: Arc<BackendErrorLog>,
}

impl StreamThread {
    /// 主循环：先排命令，再按"已启流"决定是等音频事件还是等命令。
    fn serve(&mut self, fill: &mut Fill, commands: &Receiver<Command>) {
        let mut gap = GapClock::new(self.target.sample_rate);
        let mut last_fill = Instant::now();
        let mut was_started = self.started;
        loop {
            if self.stopping {
                break;
            }
            match self.drain_commands(commands) {
                Control::Continue => {}
                Control::Stop => break,
            }
            // 启/停跨段不记 xrun：暂停时长不是回调欠载（T-FIX-2016817）。
            if self.started != was_started {
                gap.reset();
                last_fill = Instant::now();
                was_started = self.started;
            }
            if !self.started || self.active.is_none() {
                match commands.recv_timeout(IDLE_TICK) {
                    Ok(command) => {
                        if let Control::Stop = self.handle_command(command) {
                            break;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                continue;
            }
            // SAFETY: `event` 由本线程创建、尚未关闭。
            let wait = unsafe { WaitForSingleObject(self.event, WAIT_SLICE.as_millis() as u32) };
            if wait == WAIT_TIMEOUT {
                if last_fill.elapsed() >= STALL_LIMIT {
                    self.on_lost(commands, "音频事件长时间不来（设备失效）");
                    if self.stopping {
                        break;
                    }
                    if self.started {
                        gap.reset();
                        last_fill = Instant::now();
                    }
                }
                continue;
            }
            if wait != WAIT_OBJECT_0 {
                self.on_lost(commands, "WaitForSingleObject 失败（事件句柄失效）");
                if self.stopping {
                    break;
                }
                gap.reset();
                last_fill = Instant::now();
                continue;
            }
            let Some(active) = self.active.as_mut() else {
                continue;
            };
            match active.pump(fill.as_mut(), &mut gap) {
                Ok(0) => {}
                Ok(_) => last_fill = Instant::now(),
                Err(error) => {
                    self.errors.record(&error.to_cpal());
                    let text = format!(
                        "填充失败：{}（HRESULT 0x{:08X}）",
                        error.message, error.code
                    );
                    self.on_lost(commands, &text);
                    if self.stopping {
                        break;
                    }
                    gap.reset();
                    last_fill = Instant::now();
                }
            }
        }
        self.shutdown();
    }

    /// 把排着的命令执行掉；`Stop` = 收到 `Shutdown` 或通道断开。
    fn drain_commands(&mut self, commands: &Receiver<Command>) -> Control {
        loop {
            match commands.try_recv() {
                Ok(command) => {
                    if let Control::Stop = self.handle_command(command) {
                        return Control::Stop;
                    }
                }
                Err(TryRecvError::Empty) => return Control::Continue,
                Err(TryRecvError::Disconnected) => return Control::Stop,
            }
        }
    }

    /// 执行一条命令（启流/停流在"正在重建"时只改意图，等重建成功后再兑现）。
    fn handle_command(&mut self, command: Command) -> Control {
        match command {
            Command::Play(ack) => {
                self.started = true;
                self.errors.begin_run();
                let result = match self.active.as_ref() {
                    Some(active) => active.start().map_err(backend),
                    None => Ok(()),
                };
                let _ = ack.send(result);
                Control::Continue
            }
            Command::Pause(ack) => {
                self.started = false;
                self.errors.begin_stop();
                let result = match self.active.as_ref() {
                    Some(active) => active.stop().map_err(backend),
                    None => Ok(()),
                };
                let _ = ack.send(result);
                Control::Continue
            }
            Command::Shutdown => {
                self.stopping = true;
                Control::Stop
            }
        }
    }

    /// 检测到失效：丢掉旧流，用**新枚举器**重建，直到端点回来（或格式变了 ⇒ 交回界面）。
    fn on_lost(&mut self, commands: &Receiver<Command>, reason: &str) {
        if let Some(active) = self.active.as_mut() {
            active.stop().ok();
        }
        self.active = None;
        self.errors
            .record(&WasapiError::new(AUDCLNT_E_DEVICE_INVALIDATED, reason.to_owned()).to_cpal());
        if !self.started {
            return;
        }
        if let Err(error) = self.open_with_retry(None, commands) {
            self.started = false;
            if !self.stopping {
                self.errors.record(&error.to_cpal());
            }
        }
    }

    /// 建流 + 重试。`budget = None` ⇒ 一直重试（重建路径）；`Some(deadline)` ⇒ 首次打开。
    fn open_with_retry(
        &mut self,
        budget: Option<Instant>,
        commands: &Receiver<Command>,
    ) -> Result<(), WasapiError> {
        let mut pause = RETRY_FIRST;
        loop {
            match Active::open(&self.target, self.event) {
                Ok(active) => {
                    if self.started {
                        active.start()?;
                    }
                    self.active = Some(active);
                    self.errors.clear_endpoint_loss();
                    return Ok(());
                }
                Err(error) => {
                    self.errors.record(&error.to_cpal());
                    if retry_kind(error.code) == Retry::GiveUp {
                        return Err(error);
                    }
                    if budget.is_some_and(|deadline| Instant::now() >= deadline) {
                        return Err(error);
                    }
                    let until = Instant::now() + pause;
                    while Instant::now() < until {
                        match commands.try_recv() {
                            Ok(Command::Shutdown) => {
                                self.stopping = true;
                                return Err(WasapiError::new(0, "重建期间收到 Shutdown"));
                            }
                            Ok(command) => {
                                self.handle_command(command);
                                if !self.started {
                                    return Err(WasapiError::new(0, "重建期间被暂停"));
                                }
                            }
                            Err(TryRecvError::Empty) => {
                                std::thread::sleep(Duration::from_millis(10));
                            }
                            Err(TryRecvError::Disconnected) => {
                                self.stopping = true;
                                return Err(WasapiError::new(0, "句柄已丢弃"));
                            }
                        }
                    }
                    pause = (pause * 2).min(RETRY_MAX);
                }
            }
        }
    }

    /// 收尾：停流并释放设备对象（COM 对象在**本线程**析构）。
    fn shutdown(&mut self) {
        if let Some(active) = self.active.as_ref() {
            active.stop().ok();
        }
        self.active = None;
    }
}

/// 命令处理的走向。
enum Control {
    Continue,
    Stop,
}
