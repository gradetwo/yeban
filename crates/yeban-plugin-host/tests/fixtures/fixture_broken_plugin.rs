//! 最小“实例化必失败”VST3 夹具：工厂登记一个乐器类，但 `createInstance` 恒返
//! `kResultFalse`。用于 T-FIX-2003072 的红对照——修复前 `load` 会把这类失败
//! 吞成“模块没有乐器类”，修复后必须报“插件实例化失败”并带类名。
//!
//! 独立手写 COM 布局（不 import 宿主代码），只实现 `IPluginFactory` 基接口。

#![allow(non_snake_case)]

use std::ffi::{c_char, c_void};

type Tuid = [u8; 16];

const fn tuid(a: u32, b: u32, c: u32, d: u32) -> Tuid {
    let be = [
        (a >> 24) as u8,
        (a >> 16) as u8,
        (a >> 8) as u8,
        a as u8,
        (b >> 24) as u8,
        (b >> 16) as u8,
        (b >> 8) as u8,
        b as u8,
        (c >> 24) as u8,
        (c >> 16) as u8,
        (c >> 8) as u8,
        c as u8,
        (d >> 24) as u8,
        (d >> 16) as u8,
        (d >> 8) as u8,
        d as u8,
    ];
    if cfg!(windows) {
        [
            be[3], be[2], be[1], be[0], be[5], be[4], be[7], be[6], be[8], be[9], be[10], be[11],
            be[12], be[13], be[14], be[15],
        ]
    } else {
        be
    }
}

const FUNKNOWN_IID: Tuid = tuid(0x0000_0000, 0x0000_0000, 0xC000_0000, 0x0000_0046);
const BROKEN_CID: Tuid = tuid(0xDEAD_BEEF, 0xDEAD_BEEF, 0xDEAD_BEEF, 0xDEAD_BEEF);
const RESULT_OK: i32 = 0;
const RESULT_FALSE: i32 = 1;
const RESULT_NO_INTERFACE: i32 = -1;

#[repr(C)]
struct FUnknownVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const Tuid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct PFactoryInfo {
    vendor: [c_char; 64],
    url: [c_char; 256],
    email: [c_char; 128],
    flags: u32,
}

#[repr(C)]
struct PClassInfo {
    cid: Tuid,
    cardinality: i32,
    category: [c_char; 32],
    name: [c_char; 64],
}

#[repr(C)]
struct PluginFactoryVtbl {
    base: FUnknownVtbl,
    get_factory_info: unsafe extern "system" fn(*mut c_void, *mut PFactoryInfo) -> i32,
    count_classes: unsafe extern "system" fn(*mut c_void) -> i32,
    get_class_info: unsafe extern "system" fn(*mut c_void, i32, *mut PClassInfo) -> i32,
    create_instance:
        unsafe extern "system" fn(*mut c_void, *const Tuid, *const Tuid, *mut *mut c_void) -> i32,
}

#[repr(C)]
struct FactoryObj {
    vtbl: *const PluginFactoryVtbl,
}

// SAFETY: 工厂虚表指向静态只读数据，工厂对象无可变状态。
unsafe impl Sync for FactoryObj {}

fn write_char_str(dst: &mut [c_char], value: &str) {
    for (slot, byte) in dst.iter_mut().zip(value.bytes()) {
        *slot = byte as c_char;
    }
}

unsafe extern "system" fn factory_query(
    this: *mut c_void,
    iid: *const Tuid,
    out: *mut *mut c_void,
) -> i32 {
    let want = unsafe { *iid };
    if want == FUNKNOWN_IID {
        unsafe { *out = this };
        RESULT_OK
    } else {
        RESULT_NO_INTERFACE
    }
}

unsafe extern "system" fn factory_ref(_this: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn factory_get_info(_this: *mut c_void, info: *mut PFactoryInfo) -> i32 {
    let slot = unsafe { &mut *info };
    write_char_str(&mut slot.vendor, "Yeban Broken Fixture");
    write_char_str(&mut slot.url, "");
    write_char_str(&mut slot.email, "");
    slot.flags = 0;
    RESULT_OK
}

unsafe extern "system" fn factory_count(_this: *mut c_void) -> i32 {
    1
}

unsafe extern "system" fn factory_get_class(
    _this: *mut c_void,
    index: i32,
    info: *mut PClassInfo,
) -> i32 {
    if index != 0 {
        return RESULT_FALSE;
    }
    let slot = unsafe { &mut *info };
    slot.cid = BROKEN_CID;
    slot.cardinality = 0;
    write_char_str(&mut slot.category, "Audio Module Class");
    write_char_str(&mut slot.name, "TestBroken");
    RESULT_OK
}

unsafe extern "system" fn factory_create(
    _this: *mut c_void,
    _cid: *const Tuid,
    _iid: *const Tuid,
    _out: *mut *mut c_void,
) -> i32 {
    // 模拟 Dexed/Surge XT 现场：类存在、扫描可见，但 createInstance 全失败。
    RESULT_FALSE
}

static FACTORY_VTBL: PluginFactoryVtbl = PluginFactoryVtbl {
    base: FUnknownVtbl {
        query_interface: factory_query,
        add_ref: factory_ref,
        release: factory_ref,
    },
    get_factory_info: factory_get_info,
    count_classes: factory_count,
    get_class_info: factory_get_class,
    create_instance: factory_create,
};

static FACTORY: FactoryObj = FactoryObj {
    vtbl: &FACTORY_VTBL,
};

#[no_mangle]
pub extern "system" fn GetPluginFactory() -> *mut c_void {
    &FACTORY as *const FactoryObj as *mut c_void
}
