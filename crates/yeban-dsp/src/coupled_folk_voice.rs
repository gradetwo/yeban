//! 9 大中国民族耦合声学物理建模乐器的统一实时 MIDI/CC 声部封装（零堆分配、无锁、纯 `libm`）。
//!
//! 覆盖 40 维整曲 HL 标定后的 9 个耦合声学引擎，直接替换老一代同类乐器内核：
//! - 吹管：`CoupledSuonaEngine`（唢呐）、`CoupledXunEngine`（陶埙）、`CoupledDiziEngine`（竹笛）、`CoupledDongxiaoEngine`（洞箫）
//! - 拉弦：`CoupledErhuEngine`（二胡）
//! - 弹拨：`CoupledGuqinEngine`（古琴）、`CoupledPipaEngine`（琵琶）、`CoupledSanxianEngine`（三弦）、`CoupledGuzhengEngine`（古筝）
//!
//! 实时 MIDI CC 映射：
//! - `CC1`（Mod Wheel）：揉弦/气震深度倍率（`0..1.85x`）
//! - `CC2`（Breath Controller）：吹气气压/弓速/拨弦力度倍率（`0.25..1.18x`）
//! - `CC5`（Portamento Time）：滑音/绰注时长倍率（`0.45..2.20x`）
//! - `CC11`（Expression）：表情动态倍率（`0.20..1.22x`）
//! - `CC20`（Articulation Zones）：`0..31` 常规复位 / `32..63` 垫指滑音 / `64..95` 乐器专属技法（花舌/轮指/泛音/打音） / `96..127` 句尾回滑音与哭腔
//! - `CC64`（Sustain Pedal）：延音踏板（`>= 64` 保持延音，抬起后释放）
//! - `CC68`（Legato Footswitch）：连奏滑音模式（`>= 64` 开启）
//! - `CC74`（Brightness / MPE Slide）：风门收紧度 / 俯仰吹明暗 / 口腔共振峰 / 弓压明亮度 / 拨弦明亮度

use core::fmt;

use crate::coupled_drums::{
    CoupledTangDalaguEngine, CoupledTangDutanguEngine, CoupledTangJieguEngine,
    CoupledTangJilouguEngine, CoupledTangMaoyuanguEngine,
};
use crate::coupled_metallophone::{
    CoupledBianqingEngine, CoupledBianzhongEngine, CoupledTangFangxiangEngine,
    CoupledTangTongboEngine,
};
use crate::coupled_strings::{
    CalibratedPluckParams, CoupledErhuEngine, CoupledGuqinEngine, CoupledGuzhengEngine,
    CoupledMorinKhuurEngine, CoupledPipaEngine, CoupledSanxianEngine, CoupledTangKonghouEngine,
    CoupledTangQuxiangPipaEngine, CoupledTangRuanxianEngine, CoupledTangSeEngine,
    CoupledTangWuxianPipaEngine, CoupledTangZhengEngine, CoupledZhongruanEngine,
};
use crate::coupled_winds::{
    CoupledBawuEngine, CoupledDiziEngine, CoupledDongxiaoEngine, CoupledHulusiEngine,
    CoupledLushengEngine, CoupledMiaoDatongxiaoEngine, CoupledSuonaEngine, CoupledTangBeiEngine,
    CoupledTangBiliEngine, CoupledTangDongxiaoEngine, CoupledTangHengdiEngine,
    CoupledTangPaixiaoEngine, CoupledTangQiangdiEngine, CoupledTangShengEngine, CoupledXunEngine,
    DiziParams, DongxiaoParams, JetWindControl, SuonaControl, SuonaParams, XunControl, XunParams,
    XunRadiationParams,
};
use crate::folk_law::{FolkKind, FolkTimbreLaw};
use crate::tang_percussion::{TangGebanEngine, TangPaibanEngine};

const TWO_PI: f32 = core::f32::consts::TAU;

/// 9 种耦合声学物理建模中国民族乐器枚举。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoupledFolkInstrument {
    /// 二胡（双段隐式弓弦 + 六角蟒皮琴筒耦合）。
    Erhu,
    /// 竹笛（射流圆柱开管 + 笛膜非线性耦合）。
    Dizi,
    /// 洞箫（厚射流下巴遮蔽 + 丝绒边棱气声）。
    Dongxiao,
    /// 陶埙（赫姆霍兹陶腔 + 边棱射流）。
    Xun,
    /// 唢呐（双簧哨片 + 铜碗锥形号角）。
    Suona,
    /// 古琴（七弦双极化丝弦 + 44 模态琴体耦合）。
    Guqin,
    /// 琵琶（四弦双极化 + 28 模态梨木共鸣箱 + 五指轮指）。
    Pipa,
    /// 三弦（三弦双极化 + 24 模态蟒皮鼓框）。
    Sanxian,
    /// 古筝（六弦组双极化 + 36 模态桐木共鸣箱 + 泛音）。
    Guzheng,
    /// 唐代四弦曲项琵琶（短阔深梨 21 cm 大共鸣箱 + 粗蚕丝弦 + 横抱大拨子）。
    TangQuxiangPipa,
    /// 唐代五弦直项琵琶（正仓院螺钿紫檀 9 cm 瘦长薄腔 + 五丝弦正交耦合 + 徒手指弹）。
    TangWuxianPipa,
    /// 唐代横笛（无笛膜粗竹管横吹，温润清朗）。
    TangHengdi,
    /// 唐代拍板（多片厚紫檀木板双手合击 + 6 阶木板弯曲模态）。
    TangPaiban,
    /// 唐代歌板（手持薄片檀木/牙板单手执击 + 花板双点）。
    TangGeban,
    /// 唐代二十五弦古瑟（宽深桐梓箱 + 粗蚕丝弦 + 徒指与双手八度撮音）。
    TangSe,
    /// 唐代竖箜篌（正仓院/敦煌弯曲窄木共鸣槽 + 无码丝弦 + 徒指清澈空灵拨奏）。
    TangKonghou,
    /// 唐代觱篥（圆柱闭管奇次泛音 + 宽厚芦哨双簧 + 塩梅大幅唇压滑音）。
    TangBili,
    /// 唐代双管羌笛（双支平行圆柱竹管单簧 + ~7.5 cents 拍音颤韵）。
    TangQiangdi,
    /// 马头琴（双马尾弦隐式弓弦 + 20 模态梯形木箱耦合）。
    MorinKhuur,
    /// 中阮（四弦双极化 + 28 模态正圆满月木箱耦合）。
    Zhongruan,
    /// 苗族大筒箫（粗径长管竖吹竹箫 + 丝绒暗气声）。
    MiaoDatongxiao,
    /// 葫芦丝（葫芦气室 + 圆柱竹管自由铜簧 + 可控持续附管）。
    Hulusi,
    /// 巴乌（横吹圆柱竹管自由铜簧，醇厚奇次泛音）。
    Bawu,
    /// 芦笙（多管自由铜簧竹管口风琴 + 五度交感共鸣管）。
    Lusheng,
    /// 编钟（16 模态合瓦形青铜编钟，支持正鼓/侧鼓一钟双音）。
    Bianzhong,
    /// 编磬（14 模态 L 形灵璧石/玉石编磬，晶莹清越）。
    Bianqing,
    /// 唐代十七簧笙（P0：紫竹自由铜簧 + 铜笙斗共鸣，支持合竹多音）。
    TangSheng,
    /// 唐代方响（P0：16 枚长方铁板体鸣，清亮弯曲泛音）。
    TangFangxiang,
    /// 唐代羯鼓（P0：细腰双面漆木鼓，两杖击催拍滚奏）。
    TangJiegu,
    /// 唐代十三弦筝（P1：十三丝弦 + 唐制桐木音箱）。
    TangZheng,
    /// 唐代阮咸（P1：圆形直项四丝弦弹拨）。
    TangRuanxian,
    /// 唐代排箫（P1：多管闭底竹排箫）。
    TangPaixiao,
    /// 唐代洞箫/尺八（P1：厚壁六孔竖吹竹箫）。
    TangDongxiao,
    /// 唐代铜钹（P1：龟兹/西凉青铜圆钹，支持闷钹）。
    TangTongbo,
    /// 唐代毛员鼓（P1：大型深腔双面腰鼓）。
    TangMaoyuangu,
    /// 唐代都昙鼓（P1：小细腰鼓）。
    TangDutangu,
    /// 唐代答腊鼓（P1：阔面扁圆龟兹鼓）。
    TangDalagu,
    /// 唐代鸡娄鼓（P1：腋夹高音小鼓）。
    TangJilougu,
    /// 唐代贝/法螺（P1：天竺乐系唇振海螺号角）。
    TangBei,
}

impl CoupledFolkInstrument {
    /// 从 `FolkTimbreLaw` 识别对应的耦合声学乐器；非 9 大耦合乐器返回 `None`（由其余民族乐器内核处理）。
    #[must_use]
    pub fn from_law(law: &FolkTimbreLaw) -> Option<Self> {
        match law.kind {
            FolkKind::Bowed => {
                if law.cavity_hp_hz >= 190.0 {
                    Some(Self::Erhu)
                } else {
                    Some(Self::MorinKhuur)
                }
            }
            FolkKind::BambooWind => {
                if law.dimo_amount > 0.15 {
                    Some(Self::Dizi)
                } else if law.harmonic_rolloff >= 2.2 {
                    Some(Self::Xun)
                } else if law.cavity_hp_hz >= 265.0 && law.body_f2_hz >= 1850.0 {
                    Some(Self::TangPaixiao)
                } else if law.cavity_hp_hz >= 220.0 && law.harmonic_rolloff <= 1.60 {
                    Some(Self::TangHengdi)
                } else if law.cavity_hp_hz >= 150.0 {
                    Some(Self::Dongxiao)
                } else if law.dimo_amount >= 0.025 && law.harmonic_rolloff >= 1.70 {
                    Some(Self::TangDongxiao)
                } else {
                    Some(Self::MiaoDatongxiao)
                }
            }
            FolkKind::FreeReed => {
                if law.cavity_hp_hz >= 300.0 {
                    Some(Self::Suona)
                } else if law.body_f1_hz >= 720.0 {
                    if law.cavity_hp_hz >= 220.0 && law.body_f2_hz > 1800.0 {
                        Some(Self::TangQiangdi)
                    } else {
                        Some(Self::TangBili)
                    }
                } else if law.body_f3_hz >= 3500.0 && law.cavity_hp_hz >= 210.0 {
                    Some(Self::TangSheng)
                } else if law.cavity_hp_hz < 135.0 && law.release_ms >= 180.0 {
                    Some(Self::TangBei)
                } else if law.release_ms < 105.0 {
                    Some(Self::Lusheng)
                } else if law.cavity_hp_hz >= 190.0 {
                    Some(Self::Hulusi)
                } else {
                    Some(Self::Bawu)
                }
            }
            FolkKind::Plucked => {
                let is_guqin =
                    law.release_ms >= 350.0 && law.dimo_amount <= 0.16 && law.cavity_hp_hz <= 72.0;
                if is_guqin {
                    return Some(Self::Guqin);
                }
                let is_pipa = law.release_ms >= 130.0
                    && law.release_ms <= 165.0
                    && law.cavity_hp_hz >= 140.0
                    && law.body_f2_hz >= 1150.0
                    && law.body_f2_hz <= 1400.0;
                if is_pipa {
                    return Some(Self::Pipa);
                }
                let is_tang_quxiang = law.release_ms >= 210.0
                    && law.release_ms <= 270.0
                    && law.cavity_hp_hz >= 108.0
                    && law.body_f2_hz >= 850.0
                    && law.body_f2_hz <= 1040.0;
                if is_tang_quxiang {
                    return Some(Self::TangQuxiangPipa);
                }
                let is_tang_wuxian = law.release_ms >= 275.0
                    && law.release_ms <= 340.0
                    && law.cavity_hp_hz >= 125.0
                    && law.body_f2_hz >= 1040.0
                    && law.body_f2_hz <= 1220.0;
                if is_tang_wuxian {
                    return Some(Self::TangWuxianPipa);
                }
                if law.release_ms >= 350.0 {
                    if law.cavity_hp_hz >= 135.0 {
                        Some(Self::TangKonghou)
                    } else if law.body_f1_hz <= 200.0 && law.body_f2_hz <= 660.0 {
                        Some(Self::TangSe)
                    } else if law.dimo_amount >= 0.25
                        && law.body_f1_hz >= 205.0
                        && law.body_f1_hz <= 255.0
                    {
                        Some(Self::TangZheng)
                    } else {
                        Some(Self::Guzheng)
                    }
                } else if law.release_ms < 200.0 {
                    Some(Self::Sanxian)
                } else if law.cavity_hp_hz >= 90.0
                    && law.cavity_hp_hz < 108.0
                    && law.body_f2_hz >= 750.0
                    && law.body_f2_hz <= 850.0
                {
                    Some(Self::TangRuanxian)
                } else {
                    Some(Self::Zhongruan)
                }
            }
            FolkKind::Metallophone => {
                if law.scoop_cents >= 10.0 && law.dimo_amount >= 0.40 {
                    if law.body_f1_hz < 180.0 {
                        Some(Self::TangMaoyuangu)
                    } else if law.body_f1_hz < 235.0 {
                        Some(Self::TangDalagu)
                    } else if law.body_f1_hz < 300.0 {
                        Some(Self::TangJiegu)
                    } else if law.body_f1_hz < 375.0 {
                        Some(Self::TangDutangu)
                    } else {
                        Some(Self::TangJilougu)
                    }
                } else if law.dimo_amount >= 0.20
                    && law.cavity_hp_hz >= 250.0
                    && law.release_ms > 140.0
                {
                    Some(Self::TangTongbo)
                } else if law.release_ms <= 140.0 {
                    if law.cavity_hp_hz >= 370.0 || law.body_f2_hz >= 2100.0 {
                        Some(Self::TangGeban)
                    } else {
                        Some(Self::TangPaiban)
                    }
                } else if law.body_f2_hz >= 1750.0
                    && law.body_f2_hz < 2100.0
                    && law.release_ms < 300.0
                {
                    Some(Self::TangFangxiang)
                } else if law.cavity_hp_hz < 130.0 || law.release_ms >= 300.0 {
                    Some(Self::Bianzhong)
                } else {
                    Some(Self::Bianqing)
                }
            }
        }
    }

    #[inline]
    const fn is_plucked(self) -> bool {
        matches!(
            self,
            Self::Guqin
                | Self::Pipa
                | Self::Sanxian
                | Self::Guzheng
                | Self::TangQuxiangPipa
                | Self::TangWuxianPipa
                | Self::TangSe
                | Self::TangKonghou
                | Self::Zhongruan
                | Self::TangZheng
                | Self::TangRuanxian
        )
    }

    /// 全量 39 种耦合民乐枚举表（供 Shift-Left 回归测试穷举覆盖，避免漏测）。
    pub const ALL: [Self; 39] = [
        Self::Erhu,
        Self::Dizi,
        Self::Dongxiao,
        Self::Xun,
        Self::Suona,
        Self::Guqin,
        Self::Pipa,
        Self::Sanxian,
        Self::Guzheng,
        Self::TangQuxiangPipa,
        Self::TangWuxianPipa,
        Self::TangHengdi,
        Self::TangPaiban,
        Self::TangGeban,
        Self::TangSe,
        Self::TangKonghou,
        Self::TangBili,
        Self::TangQiangdi,
        Self::MorinKhuur,
        Self::Zhongruan,
        Self::MiaoDatongxiao,
        Self::Hulusi,
        Self::Bawu,
        Self::Lusheng,
        Self::Bianzhong,
        Self::Bianqing,
        Self::TangSheng,
        Self::TangFangxiang,
        Self::TangJiegu,
        Self::TangZheng,
        Self::TangRuanxian,
        Self::TangPaixiao,
        Self::TangDongxiao,
        Self::TangTongbo,
        Self::TangMaoyuangu,
        Self::TangDutangu,
        Self::TangDalagu,
        Self::TangJilougu,
        Self::TangBei,
    ];

    /// 弹拨乐器松键后的自然余韵时间常数（秒）；非弹拨乐器返回 `None`。
    /// 刻意不使用 `_ =>` 通配符：新增乐器必须在编译期显式声明释音策略。
    #[inline]
    const fn pluck_release_tau_s(self) -> Option<f32> {
        match self {
            Self::Guqin | Self::Guzheng | Self::TangSe => Some(2.80),
            Self::TangKonghou | Self::TangZheng => Some(2.30),
            Self::Zhongruan | Self::TangRuanxian | Self::TangWuxianPipa => Some(0.90),
            Self::TangQuxiangPipa => Some(0.65),
            Self::Sanxian => Some(0.50),
            Self::Pipa => Some(0.45),
            Self::Erhu
            | Self::MorinKhuur
            | Self::Dizi
            | Self::Dongxiao
            | Self::Xun
            | Self::Suona
            | Self::TangHengdi
            | Self::TangBili
            | Self::TangQiangdi
            | Self::MiaoDatongxiao
            | Self::Hulusi
            | Self::Bawu
            | Self::Lusheng
            | Self::TangSheng
            | Self::TangPaixiao
            | Self::TangDongxiao
            | Self::TangBei
            | Self::TangPaiban
            | Self::TangGeban
            | Self::Bianzhong
            | Self::Bianqing
            | Self::TangFangxiang
            | Self::TangTongbo
            | Self::TangJiegu
            | Self::TangMaoyuangu
            | Self::TangDutangu
            | Self::TangDalagu
            | Self::TangJilougu => None,
        }
    }

    /// 松键后声部自动回收的安全上限（秒，末尾 250ms 线性淡出）。
    /// 刻意不使用 `_ =>` 通配符：新增乐器必须在编译期显式声明余韵上限。
    #[inline]
    const fn max_release_s(self) -> f32 {
        match self {
            Self::Bianzhong | Self::Bianqing | Self::TangFangxiang | Self::TangTongbo => 6.5,
            Self::Guqin | Self::Guzheng | Self::TangSe | Self::TangKonghou | Self::TangZheng => 6.0,
            Self::Pipa
            | Self::Sanxian
            | Self::TangQuxiangPipa
            | Self::TangWuxianPipa
            | Self::Zhongruan
            | Self::TangRuanxian => 4.5,
            Self::TangPaiban
            | Self::TangGeban
            | Self::TangJiegu
            | Self::TangMaoyuangu
            | Self::TangDutangu
            | Self::TangDalagu
            | Self::TangJilougu => 2.5,
            Self::Erhu
            | Self::MorinKhuur
            | Self::Dizi
            | Self::Dongxiao
            | Self::Xun
            | Self::Suona
            | Self::TangHengdi
            | Self::TangBili
            | Self::TangQiangdi
            | Self::MiaoDatongxiao
            | Self::Hulusi
            | Self::Bawu
            | Self::Lusheng
            | Self::TangSheng
            | Self::TangPaixiao
            | Self::TangDongxiao
            | Self::TangBei => 2.0,
        }
    }

    #[inline]
    const fn is_percussive(self) -> bool {
        matches!(
            self,
            Self::TangPaiban
                | Self::TangGeban
                | Self::Bianzhong
                | Self::Bianqing
                | Self::TangFangxiang
                | Self::TangTongbo
                | Self::TangJiegu
                | Self::TangMaoyuangu
                | Self::TangDutangu
                | Self::TangDalagu
                | Self::TangJilougu
        )
    }

    #[inline]
    const fn output_gain(self) -> f32 {
        match self {
            Self::Suona => 0.72,
            Self::Xun => 0.64,
            Self::Dizi => 2.35,
            Self::Dongxiao => 0.80,
            Self::TangHengdi => 0.86,
            Self::Erhu => 1.06,
            Self::Guqin => 0.90,
            Self::Pipa => 1.38,
            Self::Sanxian => 1.48,
            Self::Guzheng => 0.84,
            Self::TangQuxiangPipa => 1.00,
            Self::TangWuxianPipa => 1.56,
            Self::TangPaiban => 1.05,
            Self::TangGeban => 1.05,
            Self::TangSe => 0.94,
            Self::TangKonghou => 0.82,
            Self::TangBili => 0.56,
            Self::TangQiangdi => 1.32,
            Self::MorinKhuur => 0.80,
            Self::Zhongruan => 1.08,
            Self::MiaoDatongxiao => 0.74,
            Self::Hulusi => 0.76,
            Self::Bawu => 0.95,
            Self::Lusheng => 0.90,
            Self::Bianzhong => 1.48,
            Self::Bianqing => 1.14,
            Self::TangSheng => 0.78,
            Self::TangFangxiang => 1.06,
            Self::TangJiegu => 0.86,
            Self::TangZheng => 0.84,
            Self::TangRuanxian => 1.22,
            Self::TangPaixiao => 0.72,
            Self::TangDongxiao => 0.66,
            Self::TangTongbo => 1.48,
            Self::TangMaoyuangu => 0.84,
            Self::TangDutangu => 1.00,
            Self::TangDalagu => 1.00,
            Self::TangJilougu => 1.00,
            Self::TangBei => 0.78,
        }
    }
}

#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
enum CoupledEngineSlot {
    Empty,
    Erhu(CoupledErhuEngine),
    Dizi(CoupledDiziEngine),
    Dongxiao(CoupledDongxiaoEngine),
    Xun(CoupledXunEngine),
    Suona(CoupledSuonaEngine),
    Guqin(CoupledGuqinEngine),
    Pipa(CoupledPipaEngine),
    Sanxian(CoupledSanxianEngine),
    Guzheng(CoupledGuzhengEngine),
    TangQuxiangPipa(CoupledTangQuxiangPipaEngine),
    TangWuxianPipa(CoupledTangWuxianPipaEngine),
    TangHengdi(CoupledTangHengdiEngine),
    TangPaiban(TangPaibanEngine),
    TangGeban(TangGebanEngine),
    TangSe(CoupledTangSeEngine),
    TangKonghou(CoupledTangKonghouEngine),
    TangBili(CoupledTangBiliEngine),
    TangQiangdi(CoupledTangQiangdiEngine),
    MorinKhuur(CoupledMorinKhuurEngine),
    Zhongruan(CoupledZhongruanEngine),
    MiaoDatongxiao(CoupledMiaoDatongxiaoEngine),
    Hulusi(CoupledHulusiEngine),
    Bawu(CoupledBawuEngine),
    Lusheng(CoupledLushengEngine),
    Bianzhong(CoupledBianzhongEngine),
    Bianqing(CoupledBianqingEngine),
    TangSheng(CoupledTangShengEngine),
    TangFangxiang(CoupledTangFangxiangEngine),
    TangJiegu(CoupledTangJieguEngine),
    TangZheng(CoupledTangZhengEngine),
    TangRuanxian(CoupledTangRuanxianEngine),
    TangPaixiao(CoupledTangPaixiaoEngine),
    TangDongxiao(CoupledTangDongxiaoEngine),
    TangTongbo(CoupledTangTongboEngine),
    TangMaoyuangu(CoupledTangMaoyuanguEngine),
    TangDutangu(CoupledTangDutanguEngine),
    TangDalagu(CoupledTangDalaguEngine),
    TangJilougu(CoupledTangJilouguEngine),
    TangBei(CoupledTangBeiEngine),
}

impl CoupledEngineSlot {
    fn kind(&self) -> Option<CoupledFolkInstrument> {
        match self {
            Self::Empty => None,
            Self::Erhu(_) => Some(CoupledFolkInstrument::Erhu),
            Self::Dizi(_) => Some(CoupledFolkInstrument::Dizi),
            Self::Dongxiao(_) => Some(CoupledFolkInstrument::Dongxiao),
            Self::Xun(_) => Some(CoupledFolkInstrument::Xun),
            Self::Suona(_) => Some(CoupledFolkInstrument::Suona),
            Self::Guqin(_) => Some(CoupledFolkInstrument::Guqin),
            Self::Pipa(_) => Some(CoupledFolkInstrument::Pipa),
            Self::Sanxian(_) => Some(CoupledFolkInstrument::Sanxian),
            Self::Guzheng(_) => Some(CoupledFolkInstrument::Guzheng),
            Self::TangQuxiangPipa(_) => Some(CoupledFolkInstrument::TangQuxiangPipa),
            Self::TangWuxianPipa(_) => Some(CoupledFolkInstrument::TangWuxianPipa),
            Self::TangHengdi(_) => Some(CoupledFolkInstrument::TangHengdi),
            Self::TangPaiban(_) => Some(CoupledFolkInstrument::TangPaiban),
            Self::TangGeban(_) => Some(CoupledFolkInstrument::TangGeban),
            Self::TangSe(_) => Some(CoupledFolkInstrument::TangSe),
            Self::TangKonghou(_) => Some(CoupledFolkInstrument::TangKonghou),
            Self::TangBili(_) => Some(CoupledFolkInstrument::TangBili),
            Self::TangQiangdi(_) => Some(CoupledFolkInstrument::TangQiangdi),
            Self::MorinKhuur(_) => Some(CoupledFolkInstrument::MorinKhuur),
            Self::Zhongruan(_) => Some(CoupledFolkInstrument::Zhongruan),
            Self::MiaoDatongxiao(_) => Some(CoupledFolkInstrument::MiaoDatongxiao),
            Self::Hulusi(_) => Some(CoupledFolkInstrument::Hulusi),
            Self::Bawu(_) => Some(CoupledFolkInstrument::Bawu),
            Self::Lusheng(_) => Some(CoupledFolkInstrument::Lusheng),
            Self::Bianzhong(_) => Some(CoupledFolkInstrument::Bianzhong),
            Self::Bianqing(_) => Some(CoupledFolkInstrument::Bianqing),
            Self::TangSheng(_) => Some(CoupledFolkInstrument::TangSheng),
            Self::TangFangxiang(_) => Some(CoupledFolkInstrument::TangFangxiang),
            Self::TangJiegu(_) => Some(CoupledFolkInstrument::TangJiegu),
            Self::TangZheng(_) => Some(CoupledFolkInstrument::TangZheng),
            Self::TangRuanxian(_) => Some(CoupledFolkInstrument::TangRuanxian),
            Self::TangPaixiao(_) => Some(CoupledFolkInstrument::TangPaixiao),
            Self::TangDongxiao(_) => Some(CoupledFolkInstrument::TangDongxiao),
            Self::TangTongbo(_) => Some(CoupledFolkInstrument::TangTongbo),
            Self::TangMaoyuangu(_) => Some(CoupledFolkInstrument::TangMaoyuangu),
            Self::TangDutangu(_) => Some(CoupledFolkInstrument::TangDutangu),
            Self::TangDalagu(_) => Some(CoupledFolkInstrument::TangDalagu),
            Self::TangJilougu(_) => Some(CoupledFolkInstrument::TangJilougu),
            Self::TangBei(_) => Some(CoupledFolkInstrument::TangBei),
        }
    }
}

/// 40 维 HL 标定后的弹拨弦参数缩放。
#[inline]
fn hl40_scale_pluck(
    base: CalibratedPluckParams,
    d_loop: f32,
    s_lp: f32,
    s_pos: f32,
    s_hard: f32,
    s_body_lp: f32,
) -> CalibratedPluckParams {
    CalibratedPluckParams {
        loop_gain: (base.loop_gain + d_loop).clamp(0.986, 0.9994),
        lp_alpha: (base.lp_alpha * s_lp).clamp(0.015, 0.52),
        pluck_pos: (base.pluck_pos * s_pos).clamp(0.08, 0.40),
        hardness: (base.hardness * s_hard).clamp(0.08, 0.95),
        body_lp_alpha: (base.body_lp_alpha * s_body_lp).clamp(0.02, 0.82),
    }
}

#[inline(never)]
fn build_engine(inst: CoupledFolkInstrument, sr: f32) -> CoupledEngineSlot {
    match inst {
        CoupledFolkInstrument::Suona => {
            CoupledEngineSlot::Suona(CoupledSuonaEngine::new(sr, SuonaParams::default()))
        }
        CoupledFolkInstrument::Xun => {
            // 40 维整曲 HL 标定陶埙参数
            let mut xp = XunParams::default();
            xp.q_helm_0 = (xp.q_helm_0 * 0.87487).clamp(28.0, 62.0);
            xp.b_jet_soft = (xp.b_jet_soft * 0.84037).clamp(0.18, 0.52);
            xp.eta_bias_0 = (xp.eta_bias_0 - 0.06218).clamp(-0.30, 0.15);
            xp.r_vortex_nl = (xp.r_vortex_nl * 1.40883).clamp(0.25, 1.80);
            xp.kappa_turb = (xp.kappa_turb * 1.12442).clamp(0.001, 0.025);
            xp.alpha_clay_hf = (xp.alpha_clay_hf * 0.92055).clamp(0.40, 0.95);
            let mut xr = XunRadiationParams::default();
            xr.drive_gain_scale = (xr.drive_gain_scale * 0.72054).clamp(0.22, 0.55);
            xr.pm_exp = (xr.pm_exp * 1.18838).clamp(0.52, 0.95);
            xr.rad_lp_hz = (xr.rad_lp_hz * 1.13047).clamp(1400.0, 4200.0);
            CoupledEngineSlot::Xun(CoupledXunEngine::with_radiation(sr, 196.0, xp, xr))
        }
        CoupledFolkInstrument::Dizi => {
            // 40 维整曲 HL 标定竹笛参数
            let mut dp = DiziParams::default();
            dp.chi_dimo = (dp.chi_dimo * 0.7895).clamp(0.05, 0.45);
            let mut eng = CoupledDiziEngine::new(sr, dp);
            eng.set_articulation(0.02017, 0.01855, 0.00204, 0.00230, 0.00363, 0.4861);
            CoupledEngineSlot::Dizi(eng)
        }
        CoupledFolkInstrument::Dongxiao => {
            // 40 维整曲 HL 标定洞箫参数（含审听压低后的温和丝绒气声：kappa_velvet_scale=0.44, f_velvet_lp_scale=0.76）
            let mut dp = DongxiaoParams::default();
            dp.g_jet_0 = (dp.g_jet_0 * 0.80000).clamp(0.45, 1.35);
            dp.b_jet_ratio = (dp.b_jet_ratio * 1.08812).clamp(0.32, 0.62);
            dp.f_emb_inertance = (dp.f_emb_inertance * 1.00775).clamp(1200.0, 3200.0);
            dp.kappa_velvet = (dp.kappa_velvet * 0.44000).clamp(0.015, 0.14);
            dp.f_velvet_lp = (dp.f_velvet_lp * 0.76000).clamp(800.0, 2600.0);
            dp.kappa_lip = (dp.kappa_lip * 0.86153).clamp(-0.08, 0.28);
            let mut eng = CoupledDongxiaoEngine::new(sr, dp);
            eng.set_articulation(0.00517, 0.01174, 0.00371, 0.00293, 0.00566, 0.12000);
            CoupledEngineSlot::Dongxiao(eng)
        }
        CoupledFolkInstrument::Erhu => {
            // 40 维整曲 HL 标定二胡参数
            let mut eng = CoupledErhuEngine::new(sr);
            eng.set_articulation(0.00254, 0.00244, 0.3950, 0.0378);
            CoupledEngineSlot::Erhu(eng)
        }
        CoupledFolkInstrument::Guqin => {
            let cp = hl40_scale_pluck(
                CoupledGuqinEngine::DEFAULT_PARAMS,
                -0.00017,
                0.91649,
                1.24402,
                0.91555,
                1.28511,
            );
            CoupledEngineSlot::Guqin(CoupledGuqinEngine::with_params(sr, cp))
        }
        CoupledFolkInstrument::Pipa => {
            let cp = hl40_scale_pluck(
                CoupledPipaEngine::DEFAULT_PARAMS,
                -0.00002,
                1.17033,
                0.90509,
                1.08247,
                1.11041,
            );
            CoupledEngineSlot::Pipa(CoupledPipaEngine::with_params(sr, cp))
        }
        CoupledFolkInstrument::Sanxian => {
            let cp = hl40_scale_pluck(
                CoupledSanxianEngine::DEFAULT_PARAMS,
                -0.00010,
                1.26609,
                0.96043,
                0.87334,
                0.77858,
            );
            CoupledEngineSlot::Sanxian(CoupledSanxianEngine::with_params(sr, cp))
        }
        CoupledFolkInstrument::Guzheng => {
            let cp = hl40_scale_pluck(
                CoupledGuzhengEngine::DEFAULT_PARAMS,
                0.00100,
                1.29361,
                0.89192,
                0.94473,
                1.05344,
            );
            CoupledEngineSlot::Guzheng(CoupledGuzhengEngine::with_params(sr, cp))
        }
        CoupledFolkInstrument::TangQuxiangPipa => {
            CoupledEngineSlot::TangQuxiangPipa(CoupledTangQuxiangPipaEngine::new(sr))
        }
        CoupledFolkInstrument::TangWuxianPipa => {
            CoupledEngineSlot::TangWuxianPipa(CoupledTangWuxianPipaEngine::new(sr))
        }
        CoupledFolkInstrument::TangHengdi => {
            CoupledEngineSlot::TangHengdi(CoupledTangHengdiEngine::new(sr))
        }
        CoupledFolkInstrument::TangPaiban => {
            CoupledEngineSlot::TangPaiban(TangPaibanEngine::new(sr))
        }
        CoupledFolkInstrument::TangGeban => CoupledEngineSlot::TangGeban(TangGebanEngine::new(sr)),
        CoupledFolkInstrument::TangSe => CoupledEngineSlot::TangSe(CoupledTangSeEngine::new(sr)),
        CoupledFolkInstrument::TangKonghou => {
            CoupledEngineSlot::TangKonghou(CoupledTangKonghouEngine::new(sr))
        }
        CoupledFolkInstrument::TangBili => {
            CoupledEngineSlot::TangBili(CoupledTangBiliEngine::new(sr))
        }
        CoupledFolkInstrument::TangQiangdi => {
            CoupledEngineSlot::TangQiangdi(CoupledTangQiangdiEngine::new(sr))
        }
        CoupledFolkInstrument::MorinKhuur => {
            let mut eng = CoupledMorinKhuurEngine::new(sr);
            eng.set_articulation(0.0038, 0.0040, 0.22, 0.028);
            eng.set_vibrato_style(4.22, 0.208);
            CoupledEngineSlot::MorinKhuur(eng)
        }
        CoupledFolkInstrument::Zhongruan => {
            CoupledEngineSlot::Zhongruan(CoupledZhongruanEngine::new(sr))
        }
        CoupledFolkInstrument::MiaoDatongxiao => {
            let mut eng =
                CoupledMiaoDatongxiaoEngine::new(sr, CoupledMiaoDatongxiaoEngine::default_params());
            eng.set_articulation(0.0129, 0.0072, 0.0038, 0.0026, 0.0113, 0.225);
            CoupledEngineSlot::MiaoDatongxiao(eng)
        }
        CoupledFolkInstrument::Hulusi => CoupledEngineSlot::Hulusi(CoupledHulusiEngine::new(sr)),
        CoupledFolkInstrument::Bawu => CoupledEngineSlot::Bawu(CoupledBawuEngine::new(sr)),
        CoupledFolkInstrument::Lusheng => CoupledEngineSlot::Lusheng(CoupledLushengEngine::new(sr)),
        CoupledFolkInstrument::Bianzhong => {
            CoupledEngineSlot::Bianzhong(CoupledBianzhongEngine::new(sr))
        }
        CoupledFolkInstrument::Bianqing => {
            CoupledEngineSlot::Bianqing(CoupledBianqingEngine::new(sr))
        }
        CoupledFolkInstrument::TangSheng => {
            CoupledEngineSlot::TangSheng(CoupledTangShengEngine::new(sr))
        }
        CoupledFolkInstrument::TangFangxiang => {
            CoupledEngineSlot::TangFangxiang(CoupledTangFangxiangEngine::new(sr))
        }
        CoupledFolkInstrument::TangJiegu => {
            CoupledEngineSlot::TangJiegu(CoupledTangJieguEngine::new(sr))
        }
        CoupledFolkInstrument::TangZheng => {
            CoupledEngineSlot::TangZheng(CoupledTangZhengEngine::new(sr))
        }
        CoupledFolkInstrument::TangRuanxian => {
            CoupledEngineSlot::TangRuanxian(CoupledTangRuanxianEngine::new(sr))
        }
        CoupledFolkInstrument::TangPaixiao => CoupledEngineSlot::TangPaixiao(
            CoupledTangPaixiaoEngine::new(sr, CoupledTangPaixiaoEngine::default_params()),
        ),
        CoupledFolkInstrument::TangDongxiao => CoupledEngineSlot::TangDongxiao(
            CoupledTangDongxiaoEngine::new(sr, CoupledTangDongxiaoEngine::default_params()),
        ),
        CoupledFolkInstrument::TangTongbo => {
            CoupledEngineSlot::TangTongbo(CoupledTangTongboEngine::new(sr))
        }
        CoupledFolkInstrument::TangMaoyuangu => {
            CoupledEngineSlot::TangMaoyuangu(CoupledTangMaoyuanguEngine::new(sr))
        }
        CoupledFolkInstrument::TangDutangu => {
            CoupledEngineSlot::TangDutangu(CoupledTangDutanguEngine::new(sr))
        }
        CoupledFolkInstrument::TangDalagu => {
            CoupledEngineSlot::TangDalagu(CoupledTangDalaguEngine::new(sr))
        }
        CoupledFolkInstrument::TangJilougu => {
            CoupledEngineSlot::TangJilougu(CoupledTangJilouguEngine::new(sr))
        }
        CoupledFolkInstrument::TangBei => CoupledEngineSlot::TangBei(CoupledTangBeiEngine::new(sr)),
    }
}

/// 9 大中国民族耦合声学乐器的实时 MIDI/CC 单声部（零堆分配）。
#[derive(Clone)]
pub struct CoupledFolkVoice {
    sr: f32,
    instrument: Option<CoupledFolkInstrument>,
    engine: CoupledEngineSlot,
    active: bool,
    gate: bool,
    sustain_held_off: bool,

    // 音高与连奏/滑音状态
    target_f0: f32,
    cur_f0: f32,
    slide_start_f0: f32,
    slide_elapsed_s: f32,
    slide_dur_s: f32,
    slide_active: bool,
    vel_norm: f32,
    note_age_s: f32,
    rel_age_s: f32,
    breath_env: f32,
    bow_dir: f32,
    silence_samples: u32,

    // 揉弦与技法状态
    vib_phase: f32,
    vib_rate_hz: f32,
    vib_depth_cents: f32,
    vib_delay_s: f32,
    pending_grace: Option<(f32, f32)>,
    tap_active: bool,
    tap_semis: f32,
    tap_elapsed_s: f32,
    tap_dur_s: f32,
    turn_active: bool,
    turn_dip_semis: f32,
    turn_elapsed_s: f32,
    turn_dur_s: f32,
    slap_impulse: f32,
    tongue_timer_s: f32,

    // 琵琶轮指 & 古琴/古筝泛音 & 吹管花舌模式（由 CC20 Zone 2 驱动）
    art_mode_flutter: bool,
    art_mode_lunzhi: bool,
    art_mode_harmonic: bool,
    lunzhi_timer_s: f32,
    lunzhi_next_step_s: f32,
    lunzhi_finger: usize,
    // 有机人性化微抖动（确定性 PRNG，零堆分配）
    human_rng: u32,
    note_vib_rate_scale: f32,
    note_atk_scale: f32,

    // 实时 MIDI CC 平滑状态
    vib_scale_target: f32,
    vib_scale_smooth: f32,
    breath_cc_target: f32,
    breath_cc_smooth: f32,
    porta_scale: f32,
    expr_target: f32,
    expr_smooth: f32,
    brightness_target: f32,
    brightness_smooth: f32,
    sustain_pedal: bool,
    legato_pedal: bool,
    last_cc20_zone: u8,
    pitch_bend_cents: f32,

    // 弹拨音色明亮度一阶滤波状态（由 CC74 驱动）
    tone_lp_l: f32,
    tone_lp_r: f32,
    pluck_release_gain: f32,
    // 吹管轻柔早反射立体声展宽缓冲（零堆分配，保持单声道相位兼容）
    wind_room_ring: [f32; 256],
    wind_room_pos: usize,
    wind_room_lp_l: f32,
    wind_room_lp_r: f32,
}

impl fmt::Debug for CoupledFolkVoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoupledFolkVoice")
            .field("sr", &self.sr)
            .field("instrument", &self.instrument)
            .field("active", &self.active)
            .field("gate", &self.gate)
            .field("target_f0", &self.target_f0)
            .field("expr_target", &self.expr_target)
            .field("breath_cc_target", &self.breath_cc_target)
            .field("vib_scale_target", &self.vib_scale_target)
            .field("brightness_target", &self.brightness_target)
            .field("sustain_pedal", &self.sustain_pedal)
            .field("legato_pedal", &self.legato_pedal)
            .finish()
    }
}

impl Default for CoupledFolkVoice {
    fn default() -> Self {
        Self::new()
    }
}

impl CoupledFolkVoice {
    /// 构造空闲耦合民族乐器声部（零堆分配）。
    #[must_use]
    pub fn new() -> Self {
        Self {
            sr: 48_000.0,
            instrument: None,
            engine: CoupledEngineSlot::Empty,
            active: false,
            gate: false,
            sustain_held_off: false,
            target_f0: 440.0,
            cur_f0: 440.0,
            slide_start_f0: 440.0,
            slide_elapsed_s: 0.0,
            slide_dur_s: 0.06,
            slide_active: false,
            vel_norm: 0.8,
            note_age_s: 0.0,
            rel_age_s: 0.0,
            breath_env: 0.0,
            bow_dir: 1.0,
            silence_samples: 0,
            vib_phase: 0.0,
            vib_rate_hz: 5.2,
            vib_depth_cents: 18.0,
            vib_delay_s: 0.14,
            pending_grace: None,
            tap_active: false,
            tap_semis: 2.0,
            tap_elapsed_s: 0.0,
            tap_dur_s: 0.045,
            turn_active: false,
            turn_dip_semis: -1.6,
            turn_elapsed_s: 0.0,
            turn_dur_s: 0.20,
            slap_impulse: 0.0,
            tongue_timer_s: 0.0,
            art_mode_flutter: false,
            art_mode_lunzhi: false,
            art_mode_harmonic: false,
            lunzhi_timer_s: 0.0,
            lunzhi_next_step_s: 0.0,
            lunzhi_finger: 0,
            human_rng: 0x9E37_79B9,
            note_vib_rate_scale: 1.0,
            note_atk_scale: 1.0,
            vib_scale_target: 1.0,
            vib_scale_smooth: 1.0,
            breath_cc_target: 1.0,
            breath_cc_smooth: 1.0,
            porta_scale: 1.0,
            expr_target: 1.0,
            expr_smooth: 1.0,
            brightness_target: 0.5,
            brightness_smooth: 0.5,
            sustain_pedal: false,
            legato_pedal: false,
            last_cc20_zone: 0,
            pitch_bend_cents: 0.0,
            tone_lp_l: 0.0,
            tone_lp_r: 0.0,
            pluck_release_gain: 1.0,
            wind_room_ring: [0.0; 256],
            wind_room_pos: 0,
            wind_room_lp_l: 0.0,
            wind_room_lp_r: 0.0,
        }
    }

    /// 重置发声状态，保留已配置的 MIDI CC 控制量。
    pub fn reset(&mut self) {
        self.active = false;
        self.gate = false;
        self.sustain_held_off = false;
        self.slide_active = false;
        self.tap_active = false;
        self.pitch_bend_cents = 0.0;
        self.turn_active = false;
        self.breath_env = 0.0;
        self.note_age_s = 0.0;
        self.rel_age_s = 0.0;
        self.silence_samples = 0;
        self.slap_impulse = 0.0;
        self.tongue_timer_s = 0.0;
        self.tone_lp_l = 0.0;
        self.tone_lp_r = 0.0;
        self.pluck_release_gain = 1.0;
        self.wind_room_ring.fill(0.0);
        self.wind_room_pos = 0;
        self.wind_room_lp_l = 0.0;
        self.wind_room_lp_r = 0.0;
        match &mut self.engine {
            CoupledEngineSlot::Empty => {}
            CoupledEngineSlot::Erhu(e) => e.reset(),
            CoupledEngineSlot::Dizi(e) => e.reset(),
            CoupledEngineSlot::Dongxiao(e) => e.reset(),
            CoupledEngineSlot::Xun(e) => e.reset(),
            CoupledEngineSlot::Suona(e) => e.reset(),
            CoupledEngineSlot::Guqin(e) => e.reset(),
            CoupledEngineSlot::TangHengdi(e) => e.reset(),
            CoupledEngineSlot::TangPaiban(e) => e.reset(),
            CoupledEngineSlot::TangGeban(e) => e.reset(),
            CoupledEngineSlot::TangBili(e) => e.reset(),
            CoupledEngineSlot::TangQiangdi(e) => e.reset(),
            CoupledEngineSlot::MorinKhuur(e) => e.reset(),
            CoupledEngineSlot::Zhongruan(e) => e.reset(),
            CoupledEngineSlot::MiaoDatongxiao(e) => e.reset(),
            CoupledEngineSlot::Hulusi(e) => e.reset(),
            CoupledEngineSlot::Bawu(e) => e.reset(),
            CoupledEngineSlot::Lusheng(e) => e.reset(),
            CoupledEngineSlot::Bianzhong(e) => e.reset(),
            CoupledEngineSlot::Bianqing(e) => e.reset(),
            CoupledEngineSlot::TangSheng(e) => e.reset(),
            CoupledEngineSlot::TangFangxiang(e) => e.reset(),
            CoupledEngineSlot::TangJiegu(e) => e.reset(),
            CoupledEngineSlot::TangZheng(e) => e.reset(),
            CoupledEngineSlot::TangRuanxian(e) => e.reset(),
            CoupledEngineSlot::TangPaixiao(e) => e.reset(),
            CoupledEngineSlot::TangDongxiao(e) => e.reset(),
            CoupledEngineSlot::TangTongbo(e) => e.reset(),
            CoupledEngineSlot::TangMaoyuangu(e) => e.reset(),
            CoupledEngineSlot::TangDutangu(e) => e.reset(),
            CoupledEngineSlot::TangDalagu(e) => e.reset(),
            CoupledEngineSlot::TangJilougu(e) => e.reset(),
            CoupledEngineSlot::TangBei(e) => e.reset(),
            CoupledEngineSlot::Pipa(_)
            | CoupledEngineSlot::Sanxian(_)
            | CoupledEngineSlot::Guzheng(_)
            | CoupledEngineSlot::TangQuxiangPipa(_)
            | CoupledEngineSlot::TangWuxianPipa(_)
            | CoupledEngineSlot::TangSe(_)
            | CoupledEngineSlot::TangKonghou(_) => {
                if let Some(inst) = self.instrument {
                    self.engine = build_engine(inst, self.sr);
                }
            }
        }
    }

    /// 返回当前绑定的耦合乐器类型。
    #[inline]
    #[must_use]
    pub fn instrument(&self) -> Option<CoupledFolkInstrument> {
        self.instrument
    }

    /// 当前声部是否仍在发声或余韵衰减中。
    #[inline]
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// 预置下一次起音的前倚音 / 垫指滑音 / 绰注。
    #[inline]
    pub fn set_grace_slide(&mut self, grace_semis: f32, grace_ms: f32) {
        self.pending_grace = Some((grace_semis.clamp(-7.0, 7.0), grace_ms.clamp(35.0, 260.0)));
    }

    /// 清除预置装饰并复位 CC20 专属技法开关。
    #[inline]
    pub fn clear_pending_ornament(&mut self) {
        self.pending_grace = None;
        self.art_mode_flutter = false;
        self.art_mode_lunzhi = false;
        self.art_mode_harmonic = false;
    }

    /// 触发一次实时左手打音 / 指孔拍打 / 掐起。
    #[inline]
    pub fn trigger_finger_tap(&mut self, semis: f32, dur_ms: f32) {
        if !self.active {
            return;
        }
        self.tap_semis = semis.clamp(0.5, 5.0);
        self.tap_dur_s = (dur_ms * 0.001).clamp(0.025, 0.095);
        self.tap_elapsed_s = 0.0;
        self.tap_active = true;
        if matches!(
            self.instrument,
            Some(
                CoupledFolkInstrument::Dizi
                    | CoupledFolkInstrument::Dongxiao
                    | CoupledFolkInstrument::TangDongxiao
                    | CoupledFolkInstrument::TangHengdi
                    | CoupledFolkInstrument::MiaoDatongxiao
            )
        ) {
            self.slap_impulse = 0.28;
        }
    }

    /// 触发一次句尾回滑音 / 退复 / 唢呐哭腔压音。
    #[inline]
    pub fn trigger_tail_turn(&mut self, dip_semis: f32, dur_ms: f32) {
        if !self.active {
            return;
        }
        self.turn_dip_semis = if dip_semis.abs() < 0.2 {
            -1.6
        } else {
            dip_semis.clamp(-4.0, 4.0)
        };
        self.turn_dur_s = (dur_ms * 0.001).clamp(0.09, 0.36);
        self.turn_elapsed_s = 0.0;
        self.turn_active = true;
    }

    /// 实时响应标准 MIDI CC（零堆分配）：`CC1 / CC2 / CC5 / CC11 / CC20 / CC64 / CC68 / CC74`。
    pub fn set_midi_cc(&mut self, cc: u8, value: u8) {
        let v = f32::from(value.min(127));
        match cc & 0x7F {
            1 => {
                // CC1 Mod Wheel: 揉弦/气震深度倍率（0..1.85x）
                self.vib_scale_target = if v <= 64.0 {
                    v / 64.0
                } else {
                    1.0 + ((v - 64.0) / 63.0) * 0.85
                };
            }
            2 => {
                // CC2 Breath Controller: 吹气气压 / 运弓力度 / 拨弦动态（0.25..1.18x）
                self.breath_cc_target = (0.25 + (v / 127.0) * 0.93).clamp(0.25, 1.18);
            }
            5 => {
                // CC5 Portamento Time: 滑音时长倍率（0.45..2.20x）
                self.porta_scale = if v <= 64.0 {
                    0.45 + (v / 64.0) * 0.55
                } else {
                    1.0 + ((v - 64.0) / 63.0) * 1.20
                };
            }
            11 => {
                // CC11 Expression: 表情动态倍率（0.20..1.22x）
                self.expr_target = (0.20 + (v / 100.0) * 0.80).clamp(0.20, 1.22);
            }
            20 => {
                // CC20 Articulation Zones:
                // 0..=31 常规复位 | 32..=63 垫指上滑音 | 64..=95 乐器专属技法 | 96..=127 句尾回滑音/哭腔
                let zone = value / 32;
                if zone != self.last_cc20_zone {
                    self.last_cc20_zone = zone;
                    match zone {
                        0 => self.clear_pending_ornament(),
                        1 => {
                            self.art_mode_flutter = false;
                            self.art_mode_lunzhi = false;
                            self.art_mode_harmonic = false;
                            self.set_grace_slide(-2.0, 92.0);
                        }
                        2 => {
                            if let Some(inst) = self.instrument {
                                self.apply_cc20_zone2_for(inst);
                            }
                            self.trigger_finger_tap(2.0, 46.0);
                        }
                        _ => {
                            self.art_mode_flutter = false;
                            self.art_mode_lunzhi = false;
                            self.art_mode_harmonic = false;
                            self.trigger_tail_turn(-1.6, 200.0);
                        }
                    }
                }
            }
            64 => {
                // CC64 Sustain Pedal
                let down = value >= 64;
                if self.sustain_pedal && !down && self.sustain_held_off {
                    self.sustain_held_off = false;
                    self.gate = false;
                    self.rel_age_s = 0.0;
                }
                self.sustain_pedal = down;
            }
            68 => {
                // CC68 Legato Footswitch
                self.legato_pedal = value >= 64;
            }
            74 => {
                // CC74 Brightness / MPE Slide: 0.0..=1.0
                self.brightness_target = (v / 127.0).clamp(0.0, 1.0);
            }
            _ => {}
        }
    }

    /// 穷举应用 CC20 Zone 2（64..=95）乐器专属技法：兼顾首音前已预置 CC20 的离线/实时场景。
    fn apply_cc20_zone2_for(&mut self, inst: CoupledFolkInstrument) {
        self.art_mode_flutter = false;
        self.art_mode_lunzhi = false;
        self.art_mode_harmonic = false;
        match inst {
            CoupledFolkInstrument::Dizi
            | CoupledFolkInstrument::Dongxiao
            | CoupledFolkInstrument::Xun
            | CoupledFolkInstrument::Suona
            | CoupledFolkInstrument::TangHengdi
            | CoupledFolkInstrument::TangBili
            | CoupledFolkInstrument::TangQiangdi
            | CoupledFolkInstrument::MiaoDatongxiao
            | CoupledFolkInstrument::Hulusi
            | CoupledFolkInstrument::Bawu
            | CoupledFolkInstrument::Lusheng
            | CoupledFolkInstrument::TangSheng
            | CoupledFolkInstrument::TangPaixiao
            | CoupledFolkInstrument::TangDongxiao
            | CoupledFolkInstrument::TangBei => {
                self.art_mode_flutter = true;
            }
            CoupledFolkInstrument::Pipa
            | CoupledFolkInstrument::Sanxian
            | CoupledFolkInstrument::TangQuxiangPipa
            | CoupledFolkInstrument::TangWuxianPipa
            | CoupledFolkInstrument::TangPaiban
            | CoupledFolkInstrument::TangGeban
            | CoupledFolkInstrument::Zhongruan
            | CoupledFolkInstrument::TangRuanxian
            | CoupledFolkInstrument::TangZheng
            | CoupledFolkInstrument::TangFangxiang
            | CoupledFolkInstrument::TangTongbo
            | CoupledFolkInstrument::Bianqing
            | CoupledFolkInstrument::TangJiegu
            | CoupledFolkInstrument::TangMaoyuangu
            | CoupledFolkInstrument::TangDutangu
            | CoupledFolkInstrument::TangDalagu
            | CoupledFolkInstrument::TangJilougu
            | CoupledFolkInstrument::Erhu
            | CoupledFolkInstrument::MorinKhuur => {
                self.art_mode_lunzhi = true;
                self.lunzhi_timer_s = 0.0;
                if self.active {
                    let hit_vel = (self.vel_norm * self.expr_target * self.breath_cc_target)
                        .clamp(0.15, 1.25);
                    match &mut self.engine {
                        CoupledEngineSlot::TangPaiban(eng) => {
                            eng.strike_accent(hit_vel, true);
                        }
                        CoupledEngineSlot::TangGeban(eng) => {
                            eng.strike_double(hit_vel);
                        }
                        _ => {}
                    }
                }
            }
            CoupledFolkInstrument::Guqin
            | CoupledFolkInstrument::Guzheng
            | CoupledFolkInstrument::TangSe
            | CoupledFolkInstrument::TangKonghou
            | CoupledFolkInstrument::Bianzhong => {
                self.art_mode_harmonic = true;
            }
        }
    }

    /// 同步当前弯音倍率到弹拨弦波导引擎（零堆分配）。
    #[inline]
    fn sync_plucked_pitch_ratio(&mut self) {
        let ratio = if self.pitch_bend_cents.abs() < 1e-4 {
            1.0
        } else {
            libm::powf(2.0, self.pitch_bend_cents / 1200.0)
        };
        match &mut self.engine {
            CoupledEngineSlot::Guqin(e) => e.set_pitch_ratio(ratio),
            CoupledEngineSlot::Pipa(e) => e.set_pitch_ratio(ratio),
            CoupledEngineSlot::TangWuxianPipa(e) => e.set_pitch_ratio(ratio),
            CoupledEngineSlot::TangQuxiangPipa(e) => e.set_pitch_ratio(ratio),
            CoupledEngineSlot::Sanxian(e) => e.set_pitch_ratio(ratio),
            CoupledEngineSlot::Guzheng(e) => e.set_pitch_ratio(ratio),
            CoupledEngineSlot::TangSe(e) => e.set_pitch_ratio(ratio),
            CoupledEngineSlot::TangKonghou(e) => e.set_pitch_ratio(ratio),
            CoupledEngineSlot::Zhongruan(e) => e.set_pitch_ratio(ratio),
            CoupledEngineSlot::TangZheng(e) => e.set_pitch_ratio(ratio),
            CoupledEngineSlot::TangRuanxian(e) => e.set_pitch_ratio(ratio),
            _ => {}
        }
    }

    /// 设置实时/离线连续弯音偏移（单位：音分 `±4800`，零堆分配）。
    #[inline]
    pub fn set_pitch_bend_cents(&mut self, cents: f32) {
        let next = if cents.is_finite() {
            cents.clamp(-4800.0, 4800.0)
        } else {
            0.0
        };
        if (next - self.pitch_bend_cents).abs() < 1e-4 {
            return;
        }
        self.pitch_bend_cents = next;
        self.sync_plucked_pitch_ratio();
    }

    /// 确定性人性化双极微扰动，返回 `[-1.0, 1.0]`（独立借用 `rng` 以兼容 `match &mut self.engine`）。
    #[inline]
    fn next_human_bipolar_rng(rng: &mut u32) -> f32 {
        let mut x = *rng;
        if x == 0 {
            x = 0x9E37_79B9;
        }
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *rng = x;
        ((x as f32) * (1.0 / 2_147_483_648.0)) - 1.0
    }

    /// 计算带自然微时值摆动（rubato/swing）的连奏/滚奏/轮指下一次触发间隔。
    #[inline]
    fn humanized_repeat_step_rng(rng: &mut u32, base_hz: f32, jitter_frac: f32) -> f32 {
        let j = Self::next_human_bipolar_rng(rng) * jitter_frac;
        ((1.0 / base_hz) * (1.0 + j)).clamp(0.032, 0.16)
    }

    /// 触发音符（零堆分配）。
    #[allow(clippy::too_many_arguments)]
    pub fn note_on_hz(
        &mut self,
        sample_rate: f32,
        inst: CoupledFolkInstrument,
        f0_hz: f32,
        vel_norm: f32,
        legato: bool,
        portamento_ms: f32,
        vib_rate_hz: f32,
        vib_depth_cents: f32,
        vib_delay_ms: f32,
    ) {
        let sr = sample_rate.max(8_000.0);
        let inst_changed = self.instrument != Some(inst);
        let need_rebuild = self.engine.kind() != Some(inst) || libm::fabsf(self.sr - sr) > 1.0;
        self.sr = sr;
        self.instrument = Some(inst);
        if need_rebuild {
            self.engine = build_engine(inst, sr);
            self.active = false;
            self.breath_env = 0.0;
            self.sync_plucked_pitch_ratio();
        }
        if inst_changed && self.last_cc20_zone == 2 {
            self.apply_cc20_zone2_for(inst);
        }

        let was_active = self.active && !need_rebuild;
        let prev_f0 = self.cur_f0;
        let legato = (legato || self.legato_pedal) && was_active;
        let f0 = clamp_instrument_f0(inst, f0_hz);
        self.vel_norm = vel_norm.clamp(0.08, 1.0);
        // 确定性每音微扰：避免连续同音符呈现克隆式机械感
        self.human_rng ^= f0.to_bits().rotate_left(5) ^ self.vel_norm.to_bits().rotate_right(3);
        if self.human_rng == 0 {
            self.human_rng = 0x9E37_79B9;
        }
        self.note_vib_rate_scale = 1.0 + 0.035 * Self::next_human_bipolar_rng(&mut self.human_rng);
        self.note_atk_scale = 1.0 + 0.08 * Self::next_human_bipolar_rng(&mut self.human_rng);
        self.lunzhi_next_step_s = 0.0;
        self.vib_rate_hz = (vib_rate_hz * self.note_vib_rate_scale).clamp(3.2, 7.4);
        self.vib_depth_cents = vib_depth_cents.clamp(0.0, 48.0);
        self.vib_delay_s = (vib_delay_ms * 0.001).clamp(0.02, 0.45);
        self.sustain_held_off = false;
        self.rel_age_s = 0.0;
        self.silence_samples = 0;
        if !was_active {
            self.pluck_release_gain = 1.0;
        }
        self.note_age_s = 0.0;

        let base_porta_s = match inst {
            // 多管排箫与固定簧片唐笙不能做合成器式大跨度连续滑音，限制为极短换管/换簧过渡
            CoupledFolkInstrument::TangPaixiao | CoupledFolkInstrument::TangSheng => 0.008,
            // 海螺贝仅支持唇控微调，限制大幅滑音时长
            CoupledFolkInstrument::TangBei => {
                (portamento_ms * 0.001 * self.porta_scale).clamp(0.010, 0.032)
            }
            _ => (portamento_ms * 0.001 * self.porta_scale).clamp(0.012, 0.35),
        };

        if let Some((grace_semis, grace_ms)) = self.pending_grace.take() {
            let start_f0 = clamp_instrument_f0(inst, f0 * libm::powf(2.0, grace_semis / 12.0));
            self.slide_start_f0 = start_f0;
            self.cur_f0 = start_f0;
            self.target_f0 = f0;
            self.slide_dur_s = (grace_ms * 0.001 * self.porta_scale).clamp(0.025, 0.38);
            self.slide_elapsed_s = 0.0;
            self.slide_active = true;
        } else if legato {
            self.slide_start_f0 = self.cur_f0;
            self.target_f0 = f0;
            self.slide_dur_s = base_porta_s;
            self.slide_elapsed_s = 0.0;
            self.slide_active = libm::fabsf(self.cur_f0 - f0) > 0.3;
        } else {
            // 吹管/拉弦乐句内向上大跳（>= 4 半音）时赋予轻微自然上冲气口（-15..-24 音分，32..42 ms）
            let allow_leap_scoop = was_active
                && prev_f0 > 30.0
                && f0 > prev_f0 * 1.26
                && !inst.is_plucked()
                && !inst.is_percussive()
                && !matches!(
                    inst,
                    CoupledFolkInstrument::TangPaixiao
                        | CoupledFolkInstrument::TangSheng
                        | CoupledFolkInstrument::TangBei
                );
            if allow_leap_scoop {
                let u01 = 0.5 + 0.5 * Self::next_human_bipolar_rng(&mut self.human_rng);
                let scoop_cents = -(15.0 + 9.0 * u01);
                let start_f0 =
                    clamp_instrument_f0(inst, f0 * libm::powf(2.0, scoop_cents / 1200.0));
                self.slide_start_f0 = start_f0;
                self.cur_f0 = start_f0;
                self.target_f0 = f0;
                self.slide_dur_s = 0.032 + 0.010 * u01;
                self.slide_elapsed_s = 0.0;
                self.slide_active = true;
            } else {
                self.cur_f0 = f0;
                self.target_f0 = f0;
                self.slide_start_f0 = f0;
                self.slide_active = false;
            }
            self.vib_phase = 0.0;
        }

        // 乐器专属起音激励
        let dyn_vel = (self.vel_norm * self.expr_target * self.breath_cc_target).clamp(0.12, 1.25);
        match &mut self.engine {
            CoupledEngineSlot::Erhu(eng) => {
                if !legato {
                    self.bow_dir = -self.bow_dir;
                }
                let bow_vel = self.bow_dir
                    * (0.14 + 0.14 * self.vel_norm)
                    * self.expr_target
                    * self.breath_cc_target;
                let bow_force =
                    (0.15 + 0.12 * self.vel_norm) * (0.72 + 0.63 * self.brightness_target);
                let glide_s = if self.slide_active {
                    self.slide_dur_s
                } else {
                    0.020
                };
                let vib_semi = (self.vib_depth_cents / 100.0) * self.vib_scale_target;
                eng.set_vibrato_style(self.vib_rate_hz, self.vib_delay_s);
                eng.set_bow_state(self.target_f0, bow_vel, bow_force, glide_s, vib_semi);
            }
            CoupledEngineSlot::Guqin(eng) => {
                let start_f = if self.slide_active {
                    self.slide_start_f0
                } else {
                    f0
                };
                let is_pressed = !is_guqin_open_freq(start_f);
                if self.art_mode_harmonic {
                    eng.pluck_harmonic(f0, dyn_vel);
                } else {
                    eng.pluck(start_f, dyn_vel, is_pressed);
                    if self.slide_active {
                        eng.slide_to(f0, self.slide_dur_s);
                    }
                }
            }
            CoupledEngineSlot::Pipa(eng) => {
                if self.art_mode_lunzhi {
                    self.lunzhi_finger = 0;
                    self.lunzhi_timer_s = 0.0;
                    eng.pluck_lunzhi(f0, dyn_vel * 0.86, 0);
                } else {
                    eng.pluck(f0, dyn_vel);
                }
            }
            CoupledEngineSlot::Sanxian(eng) => {
                eng.pluck(f0, dyn_vel);
            }
            CoupledEngineSlot::Guzheng(eng) => {
                if self.art_mode_harmonic {
                    eng.pluck_harmonic(f0, dyn_vel);
                } else {
                    eng.pluck(f0, dyn_vel);
                }
            }
            CoupledEngineSlot::TangQuxiangPipa(eng) => {
                self.bow_dir = -self.bow_dir;
                let downstroke = self.bow_dir > 0.0;
                if self.art_mode_lunzhi {
                    self.lunzhi_finger = 0;
                    self.lunzhi_timer_s = 0.0;
                    eng.pluck_bachi(f0, dyn_vel * 0.90, true);
                } else {
                    eng.pluck_bachi(f0, dyn_vel, downstroke);
                }
            }
            CoupledEngineSlot::TangWuxianPipa(eng) => {
                if self.art_mode_lunzhi {
                    self.lunzhi_finger = 0;
                    self.lunzhi_timer_s = 0.0;
                    eng.pluck_finger(f0, dyn_vel * 0.88, 0);
                } else {
                    eng.pluck_finger(f0, dyn_vel, 1);
                }
            }
            CoupledEngineSlot::TangPaiban(eng) => {
                let is_ban_beat = self.art_mode_lunzhi || self.vel_norm >= 0.55;
                eng.strike_accent(dyn_vel, is_ban_beat);
            }
            CoupledEngineSlot::TangGeban(eng) => {
                if self.art_mode_lunzhi {
                    eng.strike_double(dyn_vel);
                } else {
                    eng.strike(dyn_vel);
                }
            }
            CoupledEngineSlot::TangSe(eng) => {
                if self.art_mode_harmonic {
                    eng.pluck_octave_pair(f0, dyn_vel);
                } else {
                    eng.pluck(f0, dyn_vel);
                }
            }
            CoupledEngineSlot::TangKonghou(eng) => {
                if self.art_mode_harmonic {
                    eng.pluck_harmonic(f0, dyn_vel);
                } else {
                    eng.pluck(f0, dyn_vel);
                }
            }
            CoupledEngineSlot::MorinKhuur(eng) => {
                if !legato {
                    self.bow_dir = -self.bow_dir;
                }
                let bow_vel = self.bow_dir
                    * (0.13 + 0.12 * self.vel_norm)
                    * self.expr_target
                    * self.breath_cc_target;
                let bow_force =
                    (0.19 + 0.13 * self.vel_norm) * (0.76 + 0.48 * self.brightness_target);
                let glide_s = if self.slide_active {
                    self.slide_dur_s
                } else {
                    0.022
                };
                let vib_semi = (self.vib_depth_cents / 100.0) * self.vib_scale_target;
                eng.set_vibrato_style(self.vib_rate_hz, self.vib_delay_s);
                eng.set_bow_state(self.target_f0, bow_vel, bow_force, glide_s, vib_semi);
            }
            CoupledEngineSlot::Zhongruan(eng) => {
                if self.art_mode_lunzhi {
                    self.lunzhi_timer_s = 0.0;
                    eng.pluck(f0, dyn_vel * 0.78);
                } else {
                    eng.pluck(f0, dyn_vel);
                }
            }
            CoupledEngineSlot::Bianzhong(eng) => {
                let sp = if self.art_mode_harmonic { 1.0 } else { 0.0 };
                eng.strike_at(f0, dyn_vel, sp);
            }
            CoupledEngineSlot::Bianqing(eng) => {
                eng.strike(f0, dyn_vel);
            }
            CoupledEngineSlot::TangFangxiang(eng) => {
                eng.strike(f0, dyn_vel);
            }
            CoupledEngineSlot::TangTongbo(eng) => {
                eng.strike(f0, dyn_vel);
            }
            CoupledEngineSlot::TangJiegu(eng) => {
                eng.strike(f0, dyn_vel);
            }
            CoupledEngineSlot::TangMaoyuangu(eng) => {
                eng.strike(f0, dyn_vel);
            }
            CoupledEngineSlot::TangDutangu(eng) => {
                eng.strike(f0, dyn_vel);
            }
            CoupledEngineSlot::TangDalagu(eng) => {
                eng.strike(f0, dyn_vel);
            }
            CoupledEngineSlot::TangJilougu(eng) => {
                eng.strike(f0, dyn_vel);
            }
            CoupledEngineSlot::TangZheng(eng) => {
                eng.pluck(f0, dyn_vel);
            }
            CoupledEngineSlot::TangRuanxian(eng) => {
                eng.pluck(f0, dyn_vel);
            }
            CoupledEngineSlot::Dizi(_)
            | CoupledEngineSlot::Dongxiao(_)
            | CoupledEngineSlot::TangHengdi(_)
            | CoupledEngineSlot::Suona(_)
            | CoupledEngineSlot::TangBili(_)
            | CoupledEngineSlot::TangQiangdi(_)
            | CoupledEngineSlot::MiaoDatongxiao(_)
            | CoupledEngineSlot::Hulusi(_)
            | CoupledEngineSlot::Bawu(_)
            | CoupledEngineSlot::Lusheng(_)
            | CoupledEngineSlot::TangSheng(_)
            | CoupledEngineSlot::TangBei(_)
            | CoupledEngineSlot::TangPaixiao(_)
            | CoupledEngineSlot::TangDongxiao(_)
            | CoupledEngineSlot::Xun(_) => {
                if !legato {
                    self.tongue_timer_s = match inst {
                        CoupledFolkInstrument::Suona => 0.012,
                        CoupledFolkInstrument::TangBili => 0.011,
                        CoupledFolkInstrument::TangQiangdi => 0.010,
                        CoupledFolkInstrument::Lusheng => 0.012,
                        CoupledFolkInstrument::Hulusi => 0.009,
                        CoupledFolkInstrument::Bawu => 0.010,
                        CoupledFolkInstrument::Dizi => 0.010,
                        CoupledFolkInstrument::TangHengdi => 0.008,
                        CoupledFolkInstrument::MiaoDatongxiao => 0.008,
                        CoupledFolkInstrument::TangSheng
                        | CoupledFolkInstrument::TangPaixiao
                        | CoupledFolkInstrument::TangDongxiao => 0.008,
                        _ => 0.0,
                    };
                }
            }
            CoupledEngineSlot::Empty => {}
        }

        self.active = true;
        self.gate = true;
    }

    /// 释放音符；若延音踏板 `CC64` 踩下，则推迟到抬起踏板时释放。
    #[inline]
    pub fn note_off(&mut self) {
        if self.sustain_pedal {
            self.sustain_held_off = true;
            return;
        }
        self.gate = false;
        self.rel_age_s = 0.0;
    }

    /// 逐样本立体声物理建模渲染（零堆分配、无锁、纯 `libm`）。
    #[inline]
    pub fn process_stereo(&mut self) -> (f32, f32) {
        if !self.active {
            return (0.0, 0.0);
        }
        let Some(inst) = self.instrument else {
            self.active = false;
            return (0.0, 0.0);
        };

        let inv_sr = 1.0 / self.sr;
        self.note_age_s += inv_sr;
        if !self.gate {
            self.rel_age_s += inv_sr;
        }

        // 平滑 MIDI CC 连续参数（避免拉链噪）
        let cc_k = (28.0 * inv_sr).clamp(0.0002, 0.05);
        self.expr_smooth += (self.expr_target - self.expr_smooth) * cc_k;
        self.vib_scale_smooth += (self.vib_scale_target - self.vib_scale_smooth) * cc_k;
        self.breath_cc_smooth += (self.breath_cc_target - self.breath_cc_smooth) * cc_k;
        self.brightness_smooth += (self.brightness_target - self.brightness_smooth) * cc_k;

        // 1. 滑音 + 打音 + 句尾回滑音合成当前瞬时音高
        if self.slide_active {
            self.slide_elapsed_s += inv_sr;
            let u = (self.slide_elapsed_s / self.slide_dur_s.max(0.004)).clamp(0.0, 1.0);
            let s = u * u * (3.0 - 2.0 * u);
            let ratio = self.target_f0 / self.slide_start_f0.max(20.0);
            self.cur_f0 = self.slide_start_f0 * libm::powf(ratio, s);
            if u >= 1.0 {
                self.cur_f0 = self.target_f0;
                self.slide_active = false;
            }
        } else {
            self.cur_f0 = self.target_f0;
        }

        let mut pitch_semis = self.pitch_bend_cents * 0.01;
        if self.tap_active {
            self.tap_elapsed_s += inv_sr;
            let u = (self.tap_elapsed_s / self.tap_dur_s.max(0.01)).clamp(0.0, 1.0);
            pitch_semis += self.tap_semis * libm::sinf(core::f32::consts::PI * u);
            if u >= 1.0 {
                self.tap_active = false;
            }
        }
        let mut turn_u = 0.0_f32;
        if self.turn_active {
            self.turn_elapsed_s += inv_sr;
            let u = (self.turn_elapsed_s / self.turn_dur_s.max(0.04)).clamp(0.0, 1.0);
            turn_u = libm::sinf(core::f32::consts::PI * u);
            pitch_semis += self.turn_dip_semis * turn_u;
            if u >= 1.0 {
                self.turn_active = false;
            }
        }

        // 有机揉弦 / 气震相位推进（加入缓慢呼吸漂移，避免机械正弦感）
        let organic_drift = libm::sinf(TWO_PI * 0.37 * self.note_age_s + 0.7);
        let inst_vib_rate = self.vib_rate_hz * (1.0 + 0.045 * organic_drift);
        self.vib_phase += TWO_PI * inst_vib_rate * inv_sr;
        if self.vib_phase >= TWO_PI {
            self.vib_phase -= TWO_PI;
        }
        let vib_ramp = ((self.note_age_s - self.vib_delay_s) / 0.14).clamp(0.0, 1.0);
        let vib_depth_mod = 1.0 + 0.12 * libm::sinf(TWO_PI * 0.53 * self.note_age_s);
        let vib_lfo = libm::sinf(self.vib_phase) * vib_ramp * self.vib_scale_smooth * vib_depth_mod;
        let vib_semis = (self.vib_depth_cents / 100.0) * vib_lfo;

        // 2. 分乐器逐样本物理驱动（吹管将 CC2/CC11 映射到起振甜点区间 + 响度曲线，避免低 CC 掉出物理起振阈值）
        let wind_dyn_cc = (self.expr_smooth * self.breath_cc_smooth).clamp(0.15, 1.35);
        // 气口强奏自然音高浮力（固定音管/簧片除外）
        let swell_buoyancy_semis = if matches!(
            inst,
            CoupledFolkInstrument::TangPaixiao | CoupledFolkInstrument::TangSheng
        ) || inst.is_plucked()
            || inst.is_percussive()
        {
            0.0
        } else {
            ((wind_dyn_cc - 1.0).max(0.0) * 0.025).clamp(0.0, 0.03)
        };
        let inst_f0 = clamp_instrument_f0(
            inst,
            self.cur_f0 * libm::powf(2.0, (pitch_semis + vib_semis + swell_buoyancy_semis) / 12.0),
        );
        let wind_level_scale = (0.08 + 0.94 * wind_dyn_cc.min(1.22)).clamp(0.10, 1.22);
        let mut is_mono_source = false;
        let (mut l, mut r) = match &mut self.engine {
            CoupledEngineSlot::Suona(eng) => {
                is_mono_source = true;
                let atk_s = 0.022_f32;
                let rel_s = 0.280_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-1.8 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;

                let tongue = if self.tongue_timer_s > 0.0 {
                    self.tongue_timer_s = (self.tongue_timer_s - inv_sr).max(0.0);
                    let u = (self.tongue_timer_s / 0.012).clamp(0.0, 1.0);
                    0.48 * libm::sinf(core::f32::consts::PI * u)
                } else {
                    0.0
                };
                let breath_mod = 1.0 + 0.045 * vib_lfo;
                let pressure = ((0.60 + 0.22 * wind_dyn_cc.min(1.25))
                    * (0.88 + 0.16 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.08);
                let open_holes = suona_open_holes(inst_f0);
                let lip_bend =
                    (-0.04 * turn_u + (self.brightness_smooth - 0.5) * 0.14).clamp(-0.45, 0.22);
                let vocal_formant = 620.0 + 660.0 * self.brightness_smooth;
                let ctrl = SuonaControl {
                    breath_pressure: pressure,
                    fingering_hz: inst_f0,
                    open_holes,
                    lip_bend,
                    vocal_formant_hz: vocal_formant,
                    flutter: if self.art_mode_flutter && self.gate {
                        0.45
                    } else {
                        0.0
                    },
                    tongue_contact: tongue,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::Xun(eng) => {
                is_mono_source = true;
                let atk_s = 0.062_f32 * self.note_atk_scale;
                let rel_s = 0.200_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-3.6 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;

                let breath_mod = 1.0 + 0.036 * vib_lfo;
                let pressure = ((0.54 + 0.38 * wind_dyn_cc.min(1.25))
                    * (0.86 + 0.18 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.15);
                // CC74=0 俯吹暗沉 (+0.42), CC74=127 仰吹明亮 (-0.14)
                let shade =
                    (0.42 - 0.56 * self.brightness_smooth + 0.02 * turn_u).clamp(-0.18, 0.58);
                let ctrl = XunControl {
                    breath_pressure: pressure,
                    target_hz: inst_f0,
                    custom_holes: None,
                    shade,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::Dizi(eng) => {
                is_mono_source = true;
                let atk_s = 0.024_f32;
                let rel_s = 0.135_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.2 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-4.0 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;

                let tongue = if self.tongue_timer_s > 0.0 {
                    self.tongue_timer_s = (self.tongue_timer_s - inv_sr).max(0.0);
                    0.65 * (self.tongue_timer_s / 0.010)
                } else {
                    0.0
                };
                let slap = self.slap_impulse;
                self.slap_impulse = 0.0;
                let breath_mod = 1.0 + 0.048 * vib_lfo;
                let pressure = ((0.64 + 0.34 * wind_dyn_cc.min(1.25))
                    * (0.86 + 0.20 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.24);
                let embouchure = (0.28 + 0.52 * self.brightness_smooth).clamp(0.18, 0.88);
                let ctrl = JetWindControl {
                    breath_pressure: pressure,
                    target_hz: inst_f0,
                    embouchure_tightness: embouchure,
                    tongue_valve: tongue,
                    flutter_depth: if self.art_mode_flutter && self.gate {
                        0.62
                    } else {
                        0.0
                    },
                    finger_slap_impulse: slap,
                    vib_ref_pressure: 0.0,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::Dongxiao(eng) => {
                is_mono_source = true;
                let atk_s = 0.055_f32;
                let rel_s = 0.195_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-3.5 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;

                let slap = self.slap_impulse;
                self.slap_impulse = 0.0;
                let base_p = ((0.62 + 0.28 * wind_dyn_cc.min(1.25))
                    * (0.86 + 0.18 * self.vel_norm)
                    * self.breath_env)
                    .clamp(0.0, 1.15);
                let pressure = (base_p * (1.0 + 0.036 * vib_lfo)).clamp(0.0, 1.18);
                let embouchure = (0.24 + 0.46 * self.brightness_smooth).clamp(0.15, 0.82);
                let ctrl = JetWindControl {
                    breath_pressure: pressure,
                    target_hz: inst_f0,
                    embouchure_tightness: embouchure,
                    tongue_valve: 0.0,
                    flutter_depth: if self.art_mode_flutter && self.gate {
                        0.32
                    } else {
                        0.0
                    },
                    finger_slap_impulse: slap,
                    vib_ref_pressure: base_p,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::Erhu(eng) => {
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (0.030 * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-4.0 / (0.140 * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;

                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 10.2, 0.075);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 10.2, 0.075);
                        self.bow_dir = -self.bow_dir;
                    }
                }
                let bow_dyn = (self.expr_smooth * self.breath_cc_smooth).clamp(0.18, 1.30);
                let force_track = libm::powf(bow_dyn.clamp(0.32, 1.25), 0.72);
                // 抬弓时弓压按平方更快离弦、弓速平缓随气收尾，保留琴筒自然余韵且杜绝释音咔哒
                let lift_force_env = if self.gate {
                    self.breath_env
                } else {
                    self.breath_env * self.breath_env
                };
                let bow_vel = self.bow_dir
                    * (0.15 + 0.14 * self.vel_norm)
                    * (0.48 + 0.56 * bow_dyn)
                    * self.breath_env;
                let bow_force = (0.14 + 0.10 * self.vel_norm)
                    * force_track
                    * (0.74 + 0.56 * self.brightness_smooth)
                    * lift_force_env;
                if self.tap_active || self.turn_active || self.pitch_bend_cents.abs() > 0.05 {
                    let mod_f0 = clamp_instrument_f0(
                        CoupledFolkInstrument::Erhu,
                        self.cur_f0 * libm::powf(2.0, pitch_semis / 12.0),
                    );
                    let vib_semi = (self.vib_depth_cents / 100.0) * self.vib_scale_smooth;
                    eng.set_bow_state(mod_f0, bow_vel, bow_force, 0.012, vib_semi);
                } else {
                    eng.set_bow_expression(bow_vel, bow_force);
                }
                let (el, er) = eng.process_sample();
                let bow_out_scale = (0.28 + 0.78 * bow_dyn.min(1.22)).clamp(0.24, 1.18);
                (el * bow_out_scale, er * bow_out_scale)
            }
            CoupledEngineSlot::Guqin(eng) => eng.process_sample(),
            CoupledEngineSlot::Pipa(eng) => {
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 14.2, 0.075);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 14.2, 0.075);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) % 5;
                        // 五指自然强弱轮廓（食/中/名/小/挑）+ 微随机力度与触弦音高漂移
                        const FINGER_CONTOUR: [f32; 5] = [0.90, 0.79, 0.75, 0.71, 0.85];
                        let vj = 1.0 + 0.065 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let pj = 1.0 + 0.0022 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel = (self.vel_norm
                            * self.expr_smooth
                            * self.breath_cc_smooth
                            * FINGER_CONTOUR[self.lunzhi_finger]
                            * vj)
                            .clamp(0.12, 1.15);
                        eng.pluck_lunzhi(self.target_f0 * pj, dyn_vel, self.lunzhi_finger);
                    }
                }
                eng.process_sample()
            }
            CoupledEngineSlot::Sanxian(eng) => {
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 12.8, 0.075);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 12.8, 0.075);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.84 } else { 0.69 };
                        let vj = 1.0 + 0.07 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let pj = 1.0 + 0.0018 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.14, 1.12);
                        eng.pluck(self.target_f0 * pj, dyn_vel);
                    }
                }
                eng.process_sample()
            }
            CoupledEngineSlot::Guzheng(eng) => eng.process_sample(),
            CoupledEngineSlot::TangQuxiangPipa(eng) => {
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 9.5, 0.07);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 9.5, 0.07);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.88 } else { 0.76 };
                        let vj = 1.0 + 0.065 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.14, 1.15);
                        eng.pluck_bachi(self.target_f0, dyn_vel, self.lunzhi_finger == 0);
                    }
                }
                eng.process_sample()
            }
            CoupledEngineSlot::TangWuxianPipa(eng) => {
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 11.5, 0.075);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 11.5, 0.075);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) % 5;
                        const FINGER_CONTOUR: [f32; 5] = [0.90, 0.80, 0.76, 0.72, 0.86];
                        let vj = 1.0 + 0.065 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let pj = 1.0 + 0.0020 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel = (self.vel_norm
                            * self.expr_smooth
                            * self.breath_cc_smooth
                            * FINGER_CONTOUR[self.lunzhi_finger]
                            * vj)
                            .clamp(0.14, 1.15);
                        eng.pluck_finger(self.target_f0 * pj, dyn_vel, self.lunzhi_finger);
                    }
                }
                eng.process_sample()
            }
            CoupledEngineSlot::TangHengdi(eng) => {
                is_mono_source = true;
                let atk_s = 0.032_f32;
                let rel_s = 0.155_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-3.8 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;

                let tongue = if self.tongue_timer_s > 0.0 {
                    self.tongue_timer_s = (self.tongue_timer_s - inv_sr).max(0.0);
                    0.50 * (self.tongue_timer_s / 0.008)
                } else {
                    0.0
                };
                let slap = self.slap_impulse;
                self.slap_impulse = 0.0;
                let breath_mod = 1.0 + 0.042 * vib_lfo;
                let pressure = ((0.64 + 0.30 * wind_dyn_cc.min(1.25))
                    * (0.86 + 0.18 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.20);
                let embouchure = (0.26 + 0.48 * self.brightness_smooth).clamp(0.18, 0.84);
                let ctrl = JetWindControl {
                    breath_pressure: pressure,
                    target_hz: inst_f0,
                    embouchure_tightness: embouchure,
                    tongue_valve: tongue,
                    flutter_depth: if self.art_mode_flutter && self.gate {
                        0.52
                    } else {
                        0.0
                    },
                    finger_slap_impulse: slap,
                    vib_ref_pressure: 0.0,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::TangPaiban(eng) => eng.process_sample(),
            CoupledEngineSlot::TangGeban(eng) => eng.process_sample(),
            CoupledEngineSlot::TangSe(eng) => eng.process_sample(),
            CoupledEngineSlot::TangKonghou(eng) => eng.process_sample(),
            CoupledEngineSlot::TangBili(eng) => {
                is_mono_source = true;
                let atk_s = 0.045_f32;
                let rel_s = 0.220_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-3.8 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;

                let tongue = if self.tongue_timer_s > 0.0 {
                    self.tongue_timer_s = (self.tongue_timer_s - inv_sr).max(0.0);
                    0.50 * (self.tongue_timer_s / 0.011)
                } else {
                    0.0
                };
                let breath_mod = 1.0 + 0.105 * vib_lfo;
                let pressure = ((0.32 + 0.64 * wind_dyn_cc.min(1.25))
                    * (0.76 + 0.28 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.12);
                // 音高弯滑已由 inst_f0 的 turn_dip_semis 精确承担，lip_bend 仅作极轻柔松唇暗化，避免双倍暴跌
                let lip_bend =
                    (-0.06 * turn_u + (self.brightness_smooth - 0.5) * 0.12).clamp(-0.35, 0.22);
                let vocal_formant = 580.0 + 520.0 * self.brightness_smooth;
                let ctrl = SuonaControl {
                    breath_pressure: pressure,
                    fingering_hz: inst_f0,
                    open_holes: suona_open_holes(inst_f0),
                    lip_bend,
                    vocal_formant_hz: vocal_formant,
                    flutter: if self.art_mode_flutter && self.gate {
                        0.42
                    } else {
                        0.0
                    },
                    tongue_contact: tongue,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::TangQiangdi(eng) => {
                is_mono_source = true;
                let atk_s = 0.028_f32;
                let rel_s = 0.280_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-2.2 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;

                let tongue = if self.tongue_timer_s > 0.0 {
                    self.tongue_timer_s = (self.tongue_timer_s - inv_sr).max(0.0);
                    0.48 * (self.tongue_timer_s / 0.010)
                } else {
                    0.0
                };
                let breath_mod = 1.0 + 0.095 * vib_lfo;
                let pressure = ((0.32 + 0.64 * wind_dyn_cc.min(1.25))
                    * (0.76 + 0.28 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.12);
                let lip_bend =
                    (-0.05 * turn_u + (self.brightness_smooth - 0.5) * 0.12).clamp(-0.35, 0.20);
                let vocal_formant = 680.0 + 540.0 * self.brightness_smooth;
                let ctrl = SuonaControl {
                    breath_pressure: pressure,
                    fingering_hz: inst_f0,
                    open_holes: suona_open_holes(inst_f0),
                    lip_bend,
                    vocal_formant_hz: vocal_formant,
                    flutter: if self.art_mode_flutter && self.gate {
                        0.40
                    } else {
                        0.0
                    },
                    tongue_contact: tongue,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::MorinKhuur(eng) => {
                let atk_s = 0.020_f32;
                let rel_s = 0.160_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-3.8 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 9.6, 0.075);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 9.6, 0.075);
                        self.bow_dir = -self.bow_dir;
                    }
                }
                let bow_dyn = (self.expr_smooth * self.breath_cc_smooth).clamp(0.18, 1.30);
                let force_track = libm::powf(bow_dyn.clamp(0.32, 1.25), 0.72);
                let lift_force_env = if self.gate {
                    self.breath_env
                } else {
                    self.breath_env * self.breath_env
                };
                let bow_vel = self.bow_dir
                    * (0.12 + 0.12 * self.vel_norm)
                    * (0.48 + 0.56 * bow_dyn)
                    * self.breath_env;
                let bow_force = (0.17 + 0.13 * self.vel_norm)
                    * force_track
                    * (0.76 + 0.48 * self.brightness_smooth)
                    * lift_force_env;
                if self.tap_active || self.turn_active || self.pitch_bend_cents.abs() > 0.05 {
                    let mod_f0 = clamp_instrument_f0(
                        CoupledFolkInstrument::MorinKhuur,
                        self.cur_f0 * libm::powf(2.0, pitch_semis / 12.0),
                    );
                    let vib_semi = (self.vib_depth_cents / 100.0) * self.vib_scale_smooth;
                    eng.set_bow_state(mod_f0, bow_vel, bow_force, 0.015, vib_semi);
                } else {
                    eng.set_bow_expression(bow_vel, bow_force);
                }
                let (ml, mr) = eng.process_sample();
                let bow_out_scale = (0.28 + 0.78 * bow_dyn.min(1.22)).clamp(0.24, 1.18);
                (ml * bow_out_scale, mr * bow_out_scale)
            }
            CoupledEngineSlot::Zhongruan(eng) => {
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 13.8, 0.07);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 13.8, 0.07);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.77 } else { 0.65 };
                        let vj = 1.0 + 0.065 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.12, 1.05);
                        eng.pluck(self.target_f0, dyn_vel);
                    }
                }
                eng.process_sample()
            }
            CoupledEngineSlot::MiaoDatongxiao(eng) => {
                is_mono_source = true;
                let atk_s = 0.048_f32;
                let rel_s = 0.185_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-3.6 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;
                let tongue = if self.tongue_timer_s > 0.0 {
                    self.tongue_timer_s = (self.tongue_timer_s - inv_sr).max(0.0);
                    0.38 * (self.tongue_timer_s / 0.008)
                } else {
                    0.0
                };
                let slap = self.slap_impulse;
                self.slap_impulse = 0.0;
                let breath_mod = 1.0 + 0.036 * vib_lfo;
                let pressure = ((0.50 + 0.36 * wind_dyn_cc.min(1.25))
                    * (0.84 + 0.20 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.10);
                let embouchure = (0.34 + 0.34 * self.brightness_smooth).clamp(0.24, 0.74);
                let ctrl = JetWindControl {
                    breath_pressure: pressure,
                    target_hz: inst_f0,
                    embouchure_tightness: embouchure,
                    tongue_valve: tongue,
                    flutter_depth: if self.art_mode_flutter && self.gate {
                        0.42
                    } else {
                        0.0
                    },
                    finger_slap_impulse: slap,
                    vib_ref_pressure: 0.70,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::Hulusi(eng) => {
                is_mono_source = true;
                let atk_s = 0.036_f32;
                let rel_s = 0.300_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-1.8 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;
                let tongue = if self.tongue_timer_s > 0.0 {
                    self.tongue_timer_s = (self.tongue_timer_s - inv_sr).max(0.0);
                    0.42 * (self.tongue_timer_s / 0.009)
                } else {
                    0.0
                };
                let breath_mod = 1.0 + 0.038 * vib_lfo;
                let pressure = ((0.48 + 0.32 * wind_dyn_cc.min(1.25))
                    * (0.84 + 0.18 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.05);
                let lip_bend =
                    (-0.04 * turn_u + (self.brightness_smooth - 0.5) * 0.14).clamp(-0.40, 0.20);
                let vocal_formant = 760.0 + 480.0 * self.brightness_smooth;
                let ctrl = SuonaControl {
                    breath_pressure: pressure,
                    fingering_hz: inst_f0,
                    open_holes: suona_open_holes(inst_f0),
                    lip_bend,
                    vocal_formant_hz: vocal_formant,
                    flutter: if self.art_mode_flutter && self.gate {
                        0.35
                    } else {
                        0.0
                    },
                    tongue_contact: tongue,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::Bawu(eng) => {
                is_mono_source = true;
                let atk_s = 0.038_f32;
                let rel_s = 0.310_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-1.8 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;
                let tongue = if self.tongue_timer_s > 0.0 {
                    self.tongue_timer_s = (self.tongue_timer_s - inv_sr).max(0.0);
                    0.42 * (self.tongue_timer_s / 0.010)
                } else {
                    0.0
                };
                let breath_mod = 1.0 + 0.034 * vib_lfo;
                let pressure = ((0.54 + 0.24 * wind_dyn_cc.min(1.25))
                    * (0.86 + 0.16 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.05);
                let lip_bend =
                    (-0.04 * turn_u + (self.brightness_smooth - 0.5) * 0.14).clamp(-0.40, 0.20);
                let vocal_formant = 640.0 + 440.0 * self.brightness_smooth;
                let ctrl = SuonaControl {
                    breath_pressure: pressure,
                    fingering_hz: inst_f0,
                    open_holes: suona_open_holes(inst_f0),
                    lip_bend,
                    vocal_formant_hz: vocal_formant,
                    flutter: if self.art_mode_flutter && self.gate {
                        0.35
                    } else {
                        0.0
                    },
                    tongue_contact: tongue,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::Lusheng(eng) => {
                is_mono_source = true;
                let atk_s = 0.022_f32;
                let rel_s = 0.280_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-1.8 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;
                let tongue = if self.tongue_timer_s > 0.0 {
                    self.tongue_timer_s = (self.tongue_timer_s - inv_sr).max(0.0);
                    0.55 * (self.tongue_timer_s / 0.012)
                } else {
                    0.0
                };
                let breath_mod = 1.0 + 0.036 * vib_lfo;
                let pressure = ((0.64 + 0.26 * wind_dyn_cc.min(1.25))
                    * (0.88 + 0.16 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.12);
                let lip_bend =
                    (-0.04 * turn_u + (self.brightness_smooth - 0.5) * 0.14).clamp(-0.40, 0.22);
                let vocal_formant = 680.0 + 520.0 * self.brightness_smooth;
                let ctrl = SuonaControl {
                    breath_pressure: pressure,
                    fingering_hz: inst_f0,
                    open_holes: suona_open_holes(inst_f0),
                    lip_bend,
                    vocal_formant_hz: vocal_formant,
                    flutter: if self.art_mode_flutter && self.gate {
                        0.45
                    } else {
                        0.0
                    },
                    tongue_contact: tongue,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::Bianzhong(eng) => eng.process_sample(),
            CoupledEngineSlot::Bianqing(eng) => {
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 10.0, 0.065);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 10.0, 0.065);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.72 } else { 0.62 };
                        let vj = 1.0 + 0.07 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.14, 0.95);
                        eng.strike(self.target_f0, dyn_vel);
                    }
                }
                eng.process_sample()
            }
            CoupledEngineSlot::TangFangxiang(eng) => {
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 13.5, 0.065);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 13.5, 0.065);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.74 } else { 0.61 };
                        let vj = 1.0 + 0.07 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.14, 0.95);
                        eng.strike(self.target_f0, dyn_vel);
                    }
                }
                eng.process_sample()
            }
            CoupledEngineSlot::TangTongbo(eng) => {
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 15.0, 0.07);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 15.0, 0.07);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.72 } else { 0.57 };
                        let vj = 1.0 + 0.08 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.14, 0.95);
                        eng.strike(self.target_f0, dyn_vel);
                    }
                }
                eng.process_sample()
            }
            CoupledEngineSlot::TangJiegu(eng) => {
                is_mono_source = true;
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 16.5, 0.065);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 16.5, 0.065);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.86 } else { 0.71 };
                        let vj = 1.0 + 0.08 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.14, 1.05);
                        eng.strike(self.target_f0, dyn_vel);
                    }
                }
                let m = eng.tick();
                (m, m)
            }
            CoupledEngineSlot::TangMaoyuangu(eng) => {
                is_mono_source = true;
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 12.0, 0.065);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 12.0, 0.065);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.84 } else { 0.69 };
                        let vj = 1.0 + 0.08 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.14, 1.05);
                        eng.strike(self.target_f0, dyn_vel);
                    }
                }
                let m = eng.tick();
                (m, m)
            }
            CoupledEngineSlot::TangDutangu(eng) => {
                is_mono_source = true;
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 14.5, 0.065);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 14.5, 0.065);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.84 } else { 0.69 };
                        let vj = 1.0 + 0.08 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.14, 1.05);
                        eng.strike(self.target_f0, dyn_vel);
                    }
                }
                let m = eng.tick();
                (m, m)
            }
            CoupledEngineSlot::TangDalagu(eng) => {
                is_mono_source = true;
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 13.5, 0.065);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 13.5, 0.065);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.84 } else { 0.69 };
                        let vj = 1.0 + 0.08 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.14, 1.05);
                        eng.strike(self.target_f0, dyn_vel);
                    }
                }
                let m = eng.tick();
                (m, m)
            }
            CoupledEngineSlot::TangJilougu(eng) => {
                is_mono_source = true;
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 15.5, 0.065);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 15.5, 0.065);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.84 } else { 0.69 };
                        let vj = 1.0 + 0.08 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.14, 1.05);
                        eng.strike(self.target_f0, dyn_vel);
                    }
                }
                let m = eng.tick();
                (m, m)
            }
            CoupledEngineSlot::TangZheng(eng) => {
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 15.5, 0.075);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 15.5, 0.075);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.78 } else { 0.64 };
                        let vj = 1.0 + 0.07 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.12, 1.02);
                        eng.pluck(self.target_f0, dyn_vel);
                    }
                }
                eng.process_sample()
            }
            CoupledEngineSlot::TangRuanxian(eng) => {
                if self.art_mode_lunzhi && self.gate {
                    self.lunzhi_timer_s += inv_sr;
                    if self.lunzhi_next_step_s <= 0.0 {
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 13.6, 0.07);
                    }
                    if self.lunzhi_timer_s >= self.lunzhi_next_step_s {
                        self.lunzhi_timer_s -= self.lunzhi_next_step_s;
                        self.lunzhi_next_step_s =
                            Self::humanized_repeat_step_rng(&mut self.human_rng, 13.6, 0.07);
                        self.lunzhi_finger = (self.lunzhi_finger + 1) & 1;
                        let alt = if self.lunzhi_finger == 0 { 0.78 } else { 0.65 };
                        let vj = 1.0 + 0.065 * Self::next_human_bipolar_rng(&mut self.human_rng);
                        let dyn_vel =
                            (self.vel_norm * self.expr_smooth * self.breath_cc_smooth * alt * vj)
                                .clamp(0.12, 1.02);
                        eng.pluck(self.target_f0, dyn_vel);
                    }
                }
                eng.process_sample()
            }
            CoupledEngineSlot::TangSheng(eng) => {
                is_mono_source = true;
                let atk_s = 0.020_f32;
                let rel_s = 0.130_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-4.2 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;
                let tongue = if self.tongue_timer_s > 0.0 {
                    self.tongue_timer_s = (self.tongue_timer_s - inv_sr).max(0.0);
                    0.45 * (self.tongue_timer_s / 0.010)
                } else {
                    0.0
                };
                let breath_mod = 1.0 + 0.028 * vib_lfo;
                let pressure = ((0.62 + 0.26 * wind_dyn_cc.min(1.25))
                    * (0.86 + 0.16 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.08);
                let ctrl = SuonaControl {
                    breath_pressure: pressure,
                    fingering_hz: inst_f0,
                    open_holes: suona_open_holes(inst_f0),
                    lip_bend: 0.0,
                    vocal_formant_hz: 960.0 + 380.0 * self.brightness_smooth,
                    flutter: if self.art_mode_flutter && self.gate {
                        0.35
                    } else {
                        0.0
                    },
                    tongue_contact: tongue,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::TangBei(eng) => {
                is_mono_source = true;
                let atk_s = 0.055_f32;
                let rel_s = 0.320_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-1.8 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;
                let breath_mod = 1.0 + 0.032 * vib_lfo;
                let pressure = ((0.64 + 0.24 * wind_dyn_cc.min(1.25))
                    * (0.88 + 0.14 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.05);
                let ctrl = SuonaControl {
                    breath_pressure: pressure,
                    fingering_hz: inst_f0,
                    open_holes: 0,
                    lip_bend: (-0.04 * turn_u).clamp(-0.35, 0.20),
                    vocal_formant_hz: 460.0 + 220.0 * self.brightness_smooth,
                    flutter: if self.art_mode_flutter && self.gate {
                        0.28
                    } else {
                        0.0
                    },
                    tongue_contact: 0.0,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::TangPaixiao(eng) => {
                is_mono_source = true;
                let atk_s = 0.026_f32;
                let rel_s = 0.145_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-4.2 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;
                let tongue = if self.tongue_timer_s > 0.0 {
                    self.tongue_timer_s = (self.tongue_timer_s - inv_sr).max(0.0);
                    0.40 * (self.tongue_timer_s / 0.010)
                } else {
                    0.0
                };
                let breath_mod = 1.0 + 0.030 * vib_lfo;
                let pressure = ((0.48 + 0.34 * wind_dyn_cc.min(1.25))
                    * (0.84 + 0.18 * self.vel_norm)
                    * self.breath_env
                    * breath_mod)
                    .clamp(0.0, 1.05);
                let ctrl = JetWindControl {
                    breath_pressure: pressure,
                    target_hz: inst_f0,
                    embouchure_tightness: (0.50 + 0.16 * self.brightness_smooth).clamp(0.25, 0.85),
                    tongue_valve: tongue,
                    flutter_depth: if self.art_mode_flutter && self.gate {
                        0.35
                    } else {
                        0.0
                    },
                    finger_slap_impulse: 0.0,
                    vib_ref_pressure: 0.0,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::TangDongxiao(eng) => {
                is_mono_source = true;
                let atk_s = 0.038_f32;
                let rel_s = 0.175_f32;
                let target_env = if self.gate { 1.0 } else { 0.0 };
                let coeff = if self.gate {
                    1.0 - libm::expf(-3.0 / (atk_s * self.sr).max(16.0))
                } else {
                    1.0 - libm::expf(-4.2 / (rel_s * self.sr).max(32.0))
                };
                self.breath_env += (target_env - self.breath_env) * coeff;
                let tongue = if self.tongue_timer_s > 0.0 {
                    self.tongue_timer_s = (self.tongue_timer_s - inv_sr).max(0.0);
                    0.42 * (self.tongue_timer_s / 0.010)
                } else {
                    0.0
                };
                let slap = self.slap_impulse;
                self.slap_impulse = 0.0;
                let base_p = ((0.48 + 0.36 * wind_dyn_cc.min(1.25))
                    * (0.84 + 0.18 * self.vel_norm)
                    * self.breath_env)
                    .clamp(0.0, 1.05);
                let pressure = (base_p * (1.0 + 0.038 * vib_lfo)).clamp(0.0, 1.08);
                let ctrl = JetWindControl {
                    breath_pressure: pressure,
                    target_hz: inst_f0,
                    embouchure_tightness: (0.36 + 0.18 * self.brightness_smooth).clamp(0.20, 0.78),
                    tongue_valve: tongue,
                    flutter_depth: if self.art_mode_flutter && self.gate {
                        0.35
                    } else {
                        0.0
                    },
                    finger_slap_impulse: slap,
                    vib_ref_pressure: base_p,
                };
                let (wl, wr) = eng.tick(&ctrl);
                (wl * wind_level_scale, wr * wind_level_scale)
            }
            CoupledEngineSlot::Empty => (0.0, 0.0),
        };

        // 3. 弹拨/木击乐器的 CC11/CC74 连续动态与明亮度整形、以及释音阻尼
        if inst.is_plucked() || inst.is_percussive() {
            // CC74 明亮度一阶低通混合（CC74=0 柔和暗润，CC74=64 接近原声，CC74=127 清脆明亮）
            let lp_alpha = if inst.is_percussive() {
                // CC74=64 (0.5) 保持近透明 0.90，仅调低 CC74 时柔化敲击高频
                let b = self.brightness_smooth.clamp(0.0, 1.0);
                if b >= 0.5 {
                    (0.90 + 0.18 * (b - 0.5)).clamp(0.90, 0.99)
                } else {
                    (0.18 + 1.44 * b).clamp(0.18, 0.90)
                }
            } else {
                // CC74=64 (0.5) 保持 0.82（~10 kHz 近透明），保留木拨与丝弦清脆泛音
                let b = self.brightness_smooth.clamp(0.0, 1.0);
                if b >= 0.5 {
                    (0.82 + 0.32 * (b - 0.5)).clamp(0.82, 0.98)
                } else {
                    (0.10 + 1.44 * b).clamp(0.10, 0.82)
                }
            };
            self.tone_lp_l += lp_alpha * (l - self.tone_lp_l);
            self.tone_lp_r += lp_alpha * (r - self.tone_lp_r);
            let bright_boost = 0.86 + 0.28 * self.brightness_smooth;
            l = self.tone_lp_l * bright_boost * self.expr_smooth;
            r = self.tone_lp_r * bright_boost * self.expr_smooth;

            if let Some(rel_tau) = inst.pluck_release_tau_s() {
                if !self.gate {
                    self.pluck_release_gain *= libm::expf(-inv_sr / rel_tau);
                } else if self.pluck_release_gain < 0.9995 {
                    // 重新起音时 4ms 平滑恢复至 1.0，杜绝余韵未尽时的阶跃咔哒声
                    let k = (inv_sr / 0.004).clamp(0.002, 0.25);
                    self.pluck_release_gain += (1.0 - self.pluck_release_gain) * k;
                } else {
                    self.pluck_release_gain = 1.0;
                }
                l *= self.pluck_release_gain;
                r *= self.pluck_release_gain;
            }
        }

        if is_mono_source {
            let mono = 0.5 * (l + r);
            let p = self.wind_room_pos;
            let tap_l = self.wind_room_ring[(p + 256 - 83) & 255];
            let tap_r = self.wind_room_ring[(p + 256 - 149) & 255];
            self.wind_room_lp_l += 0.26 * (tap_l - self.wind_room_lp_l);
            self.wind_room_lp_r += 0.22 * (tap_r - self.wind_room_lp_r);
            self.wind_room_ring[p] = mono + 0.12 * (self.wind_room_lp_l - self.wind_room_lp_r);
            self.wind_room_pos = (p + 1) & 255;
            l = mono + 0.11 * self.wind_room_lp_l;
            r = mono + 0.11 * self.wind_room_lp_r;
        }

        let max_rel_s = inst.max_release_s();
        let mut safety_fade = 1.0_f32;
        if !self.gate && self.rel_age_s >= max_rel_s - 0.25 {
            safety_fade = ((max_rel_s - self.rel_age_s) / 0.25).clamp(0.0, 1.0);
        }

        let gain = inst.output_gain() * safety_fade;
        l = sanitize_sample(l * gain);
        r = sanitize_sample(r * gain);

        // 4. 静音尾部检测，自然释放声部占用（末尾 250ms 平滑淡出，杜绝硬截断爆音）
        let peak = libm::fabsf(l).max(libm::fabsf(r));
        if !self.gate {
            if peak < 2.5e-4 && self.breath_env < 1e-3 {
                self.silence_samples = self.silence_samples.saturating_add(1);
                let tail_limit = (0.08 * self.sr) as u32;
                if self.silence_samples >= tail_limit {
                    self.active = false;
                }
            } else {
                self.silence_samples = 0;
            }
            if self.rel_age_s >= max_rel_s {
                self.active = false;
            }
        }

        (l, r)
    }
}

#[inline]
fn sanitize_sample(x: f32) -> f32 {
    if !x.is_finite() || x.abs() < 1e-24 {
        0.0
    } else if x.abs() <= 0.78 {
        x
    } else {
        let sign = if x >= 0.0 { 1.0 } else { -1.0 };
        let excess = x.abs() - 0.78;
        sign * (0.78 + 0.16 * libm::tanhf(excess / 0.16))
    }
}

#[inline]
fn clamp_instrument_f0(inst: CoupledFolkInstrument, f0_hz: f32) -> f32 {
    match inst {
        CoupledFolkInstrument::Suona => f0_hz.clamp(220.0, 1568.0),
        CoupledFolkInstrument::Xun => f0_hz.clamp(164.0, 660.0),
        CoupledFolkInstrument::Dizi => f0_hz.clamp(293.0, 2093.0),
        CoupledFolkInstrument::Dongxiao => f0_hz.clamp(220.0, 1175.0),
        CoupledFolkInstrument::Erhu => f0_hz.clamp(285.0, 1800.0),
        CoupledFolkInstrument::Guqin => f0_hz.clamp(65.0, 880.0),
        CoupledFolkInstrument::Pipa => f0_hz.clamp(146.0, 1320.0),
        CoupledFolkInstrument::Sanxian => f0_hz.clamp(98.0, 880.0),
        CoupledFolkInstrument::Guzheng => f0_hz.clamp(98.0, 1760.0),
        CoupledFolkInstrument::TangQuxiangPipa => f0_hz.clamp(110.0, 988.0),
        CoupledFolkInstrument::TangWuxianPipa => f0_hz.clamp(110.0, 1320.0),
        CoupledFolkInstrument::TangHengdi => f0_hz.clamp(293.0, 2093.0),
        CoupledFolkInstrument::TangPaiban | CoupledFolkInstrument::TangGeban => {
            f0_hz.clamp(60.0, 2000.0)
        }
        CoupledFolkInstrument::TangSe => f0_hz.clamp(55.0, 1200.0),
        CoupledFolkInstrument::TangKonghou => f0_hz.clamp(110.0, 1760.0),
        CoupledFolkInstrument::TangBili => f0_hz.clamp(196.0, 1175.0),
        CoupledFolkInstrument::TangQiangdi => f0_hz.clamp(220.0, 1320.0),
        CoupledFolkInstrument::MorinKhuur => f0_hz.clamp(78.0, 920.0),
        CoupledFolkInstrument::Zhongruan => f0_hz.clamp(92.0, 1200.0),
        CoupledFolkInstrument::MiaoDatongxiao => f0_hz.clamp(146.0, 988.0),
        CoupledFolkInstrument::Hulusi => f0_hz.clamp(220.0, 1175.0),
        CoupledFolkInstrument::Bawu => f0_hz.clamp(174.0, 988.0),
        CoupledFolkInstrument::Lusheng => f0_hz.clamp(196.0, 1320.0),
        CoupledFolkInstrument::Bianzhong => f0_hz.clamp(65.0, 2200.0),
        CoupledFolkInstrument::Bianqing => f0_hz.clamp(196.0, 3600.0),
        CoupledFolkInstrument::TangSheng => f0_hz.clamp(196.0, 1760.0),
        CoupledFolkInstrument::TangFangxiang => f0_hz.clamp(220.0, 2600.0),
        CoupledFolkInstrument::TangJiegu => f0_hz.clamp(110.0, 520.0),
        CoupledFolkInstrument::TangZheng => f0_hz.clamp(110.0, 1480.0),
        CoupledFolkInstrument::TangRuanxian => f0_hz.clamp(98.0, 1100.0),
        CoupledFolkInstrument::TangPaixiao => f0_hz.clamp(260.0, 2100.0),
        CoupledFolkInstrument::TangDongxiao => f0_hz.clamp(180.0, 1175.0),
        CoupledFolkInstrument::TangTongbo => f0_hz.clamp(220.0, 1200.0),
        CoupledFolkInstrument::TangMaoyuangu => f0_hz.clamp(65.0, 320.0),
        CoupledFolkInstrument::TangDutangu => f0_hz.clamp(140.0, 620.0),
        CoupledFolkInstrument::TangDalagu => f0_hz.clamp(90.0, 420.0),
        CoupledFolkInstrument::TangJilougu => f0_hz.clamp(180.0, 720.0),
        CoupledFolkInstrument::TangBei => f0_hz.clamp(140.0, 660.0),
    }
}

#[inline]
fn suona_open_holes(f0_hz: f32) -> u8 {
    // D4 (~293.7 Hz) 为全按筒音 0 孔，每升高约 1 个全音多开 1 孔至 8 孔
    let semis = 12.0 * libm::log2f((f0_hz / 293.66).max(0.5));
    let holes = (semis / 2.0).round();
    holes.clamp(0.0, 8.0) as u8
}

#[inline]
fn is_guqin_open_freq(f0_hz: f32) -> bool {
    const OPEN: [f32; 7] = [65.41, 73.42, 87.31, 98.00, 110.00, 130.81, 146.83];
    for &of in &OPEN {
        if libm::fabsf(f0_hz - of) < of * 0.025 {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folk_law::{
        FOLK_TIMBRE_LIBRARY, default_dizi_law, default_erhu_law, default_guqin_law,
        default_guzheng_law, default_pipa_law, default_sanxian_law, default_suona_law,
        default_tang_bili_law, default_tang_geban_law, default_tang_hengdi_law,
        default_tang_konghou_law, default_tang_paiban_law, default_tang_qiangdi_law,
        default_tang_quxiang_pipa_law, default_tang_se_law, default_tang_wuxian_pipa_law,
        default_taoxun_law, default_xiao_law,
    };

    #[test]
    fn all_twenty_six_library_entries_route_uniquely() {
        let expected: &[(&str, Option<CoupledFolkInstrument>)] = &[
            ("erhu_concert", Some(CoupledFolkInstrument::Erhu)),
            ("morin_khuur", Some(CoupledFolkInstrument::MorinKhuur)),
            ("dizi_qudi", Some(CoupledFolkInstrument::Dizi)),
            ("xiao_bamboo", Some(CoupledFolkInstrument::Dongxiao)),
            ("taoxun_vessel", Some(CoupledFolkInstrument::Xun)),
            ("guqin_silk", Some(CoupledFolkInstrument::Guqin)),
            ("pipa_lute", Some(CoupledFolkInstrument::Pipa)),
            ("suona_shawm", Some(CoupledFolkInstrument::Suona)),
            ("zhongruan_lute", Some(CoupledFolkInstrument::Zhongruan)),
            ("sanxian_lute", Some(CoupledFolkInstrument::Sanxian)),
            (
                "miao_datongxiao",
                Some(CoupledFolkInstrument::MiaoDatongxiao),
            ),
            ("lusheng_reedpipe", Some(CoupledFolkInstrument::Lusheng)),
            ("hulusi_gourd", Some(CoupledFolkInstrument::Hulusi)),
            ("bawu_reedpipe", Some(CoupledFolkInstrument::Bawu)),
            ("bianzhong_bell", Some(CoupledFolkInstrument::Bianzhong)),
            ("bianqing_chime", Some(CoupledFolkInstrument::Bianqing)),
            ("guzheng_silk", Some(CoupledFolkInstrument::Guzheng)),
            (
                "tang_quxiang_pipa",
                Some(CoupledFolkInstrument::TangQuxiangPipa),
            ),
            (
                "tang_wuxian_pipa",
                Some(CoupledFolkInstrument::TangWuxianPipa),
            ),
            ("tang_hengdi", Some(CoupledFolkInstrument::TangHengdi)),
            ("tang_paiban", Some(CoupledFolkInstrument::TangPaiban)),
            ("tang_geban", Some(CoupledFolkInstrument::TangGeban)),
            ("tang_se", Some(CoupledFolkInstrument::TangSe)),
            ("tang_konghou", Some(CoupledFolkInstrument::TangKonghou)),
            ("tang_bili", Some(CoupledFolkInstrument::TangBili)),
            ("tang_qiangdi", Some(CoupledFolkInstrument::TangQiangdi)),
            ("tang_sheng", Some(CoupledFolkInstrument::TangSheng)),
            ("tang_fangxiang", Some(CoupledFolkInstrument::TangFangxiang)),
            ("tang_jiegu", Some(CoupledFolkInstrument::TangJiegu)),
            ("tang_zheng", Some(CoupledFolkInstrument::TangZheng)),
            ("tang_ruanxian", Some(CoupledFolkInstrument::TangRuanxian)),
            ("tang_paixiao", Some(CoupledFolkInstrument::TangPaixiao)),
            ("tang_dongxiao", Some(CoupledFolkInstrument::TangDongxiao)),
            ("tang_tongbo", Some(CoupledFolkInstrument::TangTongbo)),
            ("tang_maoyuangu", Some(CoupledFolkInstrument::TangMaoyuangu)),
            ("tang_dutangu", Some(CoupledFolkInstrument::TangDutangu)),
            ("tang_dalagu", Some(CoupledFolkInstrument::TangDalagu)),
            ("tang_jilougu", Some(CoupledFolkInstrument::TangJilougu)),
            ("tang_bei", Some(CoupledFolkInstrument::TangBei)),
        ];
        assert_eq!(FOLK_TIMBRE_LIBRARY.len(), expected.len());
        for (&(lib_name, code), &(exp_name, exp_inst)) in
            FOLK_TIMBRE_LIBRARY.iter().zip(expected.iter())
        {
            assert_eq!(lib_name, exp_name);
            let law = FolkTimbreLaw::decode_ascii(code).expect("valid 72-byte folk law");
            assert_eq!(
                CoupledFolkInstrument::from_law(&law),
                exp_inst,
                "routing mismatch for {lib_name}"
            );
        }
    }

    #[test]
    fn all_eighteen_coupled_instruments_render_and_respond_to_midi_cc() {
        let cases: &[(&str, FolkTimbreLaw, CoupledFolkInstrument, f32)] = &[
            (
                "erhu",
                default_erhu_law(),
                CoupledFolkInstrument::Erhu,
                440.0,
            ),
            (
                "dizi",
                default_dizi_law(),
                CoupledFolkInstrument::Dizi,
                587.33,
            ),
            (
                "dongxiao",
                default_xiao_law(),
                CoupledFolkInstrument::Dongxiao,
                392.0,
            ),
            (
                "xun",
                default_taoxun_law(),
                CoupledFolkInstrument::Xun,
                293.66,
            ),
            (
                "suona",
                default_suona_law(),
                CoupledFolkInstrument::Suona,
                440.0,
            ),
            (
                "guqin",
                default_guqin_law(),
                CoupledFolkInstrument::Guqin,
                196.0,
            ),
            (
                "pipa",
                default_pipa_law(),
                CoupledFolkInstrument::Pipa,
                392.0,
            ),
            (
                "sanxian",
                default_sanxian_law(),
                CoupledFolkInstrument::Sanxian,
                293.66,
            ),
            (
                "guzheng",
                default_guzheng_law(),
                CoupledFolkInstrument::Guzheng,
                440.0,
            ),
            (
                "tang_quxiang_pipa",
                default_tang_quxiang_pipa_law(),
                CoupledFolkInstrument::TangQuxiangPipa,
                293.66,
            ),
            (
                "tang_wuxian_pipa",
                default_tang_wuxian_pipa_law(),
                CoupledFolkInstrument::TangWuxianPipa,
                440.0,
            ),
            (
                "tang_hengdi",
                default_tang_hengdi_law(),
                CoupledFolkInstrument::TangHengdi,
                587.33,
            ),
            (
                "tang_paiban",
                default_tang_paiban_law(),
                CoupledFolkInstrument::TangPaiban,
                261.63,
            ),
            (
                "tang_geban",
                default_tang_geban_law(),
                CoupledFolkInstrument::TangGeban,
                392.0,
            ),
            (
                "tang_se",
                default_tang_se_law(),
                CoupledFolkInstrument::TangSe,
                146.83,
            ),
            (
                "tang_konghou",
                default_tang_konghou_law(),
                CoupledFolkInstrument::TangKonghou,
                293.66,
            ),
            (
                "tang_bili",
                default_tang_bili_law(),
                CoupledFolkInstrument::TangBili,
                392.0,
            ),
            (
                "tang_qiangdi",
                default_tang_qiangdi_law(),
                CoupledFolkInstrument::TangQiangdi,
                440.0,
            ),
        ];

        for &(name, law, expected_inst, f0) in cases {
            assert_eq!(
                CoupledFolkInstrument::from_law(&law),
                Some(expected_inst),
                "law routing mismatch for {name}"
            );

            // 1. 低表达/暗音色参考
            let mut v_lo = CoupledFolkVoice::new();
            v_lo.set_midi_cc(1, 0);
            v_lo.set_midi_cc(2, 48);
            v_lo.set_midi_cc(11, 45);
            v_lo.set_midi_cc(74, 16);
            v_lo.note_on_hz(
                48_000.0,
                expected_inst,
                f0,
                0.85,
                false,
                60.0,
                5.2,
                20.0,
                80.0,
            );
            let mut e_lo = 0.0_f64;
            for _ in 0..12_000 {
                let (l, r) = v_lo.process_stereo();
                assert!(
                    l.is_finite() && r.is_finite(),
                    "non-finite sample in {name} (lo)"
                );
                e_lo += f64::from(l * l + r * r);
            }

            // 2. 高表达/亮音色 + 揉弦 + 延音踏板 + CC20 技法
            let mut v_hi = CoupledFolkVoice::new();
            v_hi.set_midi_cc(1, 118);
            v_hi.set_midi_cc(2, 127);
            v_hi.set_midi_cc(5, 96);
            v_hi.set_midi_cc(11, 127);
            v_hi.set_midi_cc(64, 127);
            v_hi.set_midi_cc(68, 127);
            v_hi.set_midi_cc(74, 116);
            v_hi.note_on_hz(
                48_000.0,
                expected_inst,
                f0,
                0.85,
                false,
                60.0,
                5.2,
                20.0,
                80.0,
            );
            let mut e_hi = 0.0_f64;
            for i in 0..12_000 {
                if i == 4_000 {
                    v_hi.set_midi_cc(20, 72); // Zone 2 articulation
                }
                if i == 8_000 {
                    v_hi.set_midi_cc(20, 112); // Zone 3 tail turn
                }
                let (l, r) = v_hi.process_stereo();
                assert!(
                    l.is_finite() && r.is_finite(),
                    "non-finite sample in {name} (hi)"
                );
                e_hi += f64::from(l * l + r * r);
            }

            assert!(e_lo > 1e-3, "{name} lo-CC energy too small: {e_lo}");
            assert!(e_hi > 1e-2, "{name} hi-CC energy too small: {e_hi}");
            assert!(
                e_hi > e_lo * 1.15,
                "{name} did not respond measurably to CC2/CC11/CC74: e_lo={e_lo}, e_hi={e_hi}"
            );

            // 3. 验证 CC64 延音踏板保持与抬起释放
            v_hi.note_off();
            assert!(
                v_hi.gate,
                "{name} CC64 sustain should keep gate open after note_off"
            );
            v_hi.set_midi_cc(64, 0);
            assert!(!v_hi.gate, "{name} releasing CC64 should close gate");
        }
    }

    #[test]
    fn all_26_folk_library_instruments_route_to_coupled_engine() {
        use crate::folk_law::{FOLK_TIMBRE_LIBRARY, lookup_folk_law};
        let mut voice = CoupledFolkVoice::new();
        for &(name, _) in &FOLK_TIMBRE_LIBRARY {
            let law = lookup_folk_law(name).expect("law exists");
            let inst = CoupledFolkInstrument::from_law(&law).unwrap_or_else(|| {
                panic!("instrument {name} did not route to CoupledFolkInstrument")
            });
            let f0 = match inst {
                CoupledFolkInstrument::MorinKhuur | CoupledFolkInstrument::Zhongruan => 196.0,
                CoupledFolkInstrument::Guqin | CoupledFolkInstrument::TangSe => 146.83,
                CoupledFolkInstrument::Bianqing => 523.25,
                CoupledFolkInstrument::TangSheng => 440.0,
                CoupledFolkInstrument::TangFangxiang => 587.33,
                CoupledFolkInstrument::TangJiegu => 205.0,
                CoupledFolkInstrument::TangZheng => 293.66,
                CoupledFolkInstrument::TangRuanxian => 220.0,
                CoupledFolkInstrument::TangPaixiao => 523.25,
                CoupledFolkInstrument::TangDongxiao => 293.66,
                CoupledFolkInstrument::TangTongbo => 520.0,
                CoupledFolkInstrument::TangMaoyuangu => 96.0,
                CoupledFolkInstrument::TangDutangu => 268.0,
                CoupledFolkInstrument::TangDalagu => 148.0,
                CoupledFolkInstrument::TangJilougu => 332.0,
                CoupledFolkInstrument::TangBei => 220.0,
                _ => 329.63,
            };
            voice.note_on_hz(
                48_000.0,
                inst,
                f0,
                0.88,
                false,
                law.portamento_ms,
                law.vib_rate_hz,
                law.vib_depth_cents,
                law.vib_delay_ms,
            );
            let mut pk = 0.0_f32;
            let mut e = 0.0_f64;
            for _ in 0..16_000 {
                let (l, r) = voice.process_stereo();
                assert!(l.is_finite() && r.is_finite(), "{name} non-finite");
                pk = pk.max(l.abs()).max(r.abs());
                e += f64::from(l * l + r * r);
            }
            assert!(pk > 0.02 && pk < 0.99, "{name} peak out of range: {pk}");
            assert!(e > 0.1, "{name} silent: e={e}");
            voice.note_off();
        }
    }
}
