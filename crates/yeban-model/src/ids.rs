//! 身份标识与时间基准 [MODEL-AST-001]。

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::error::ModelError;

/// 每四分音符的 tick 数 [MODEL-AST-001]。
pub const PPQ: u64 = 960;

/// ULID 的 Crockford Base32 规范文本长度（26 字符）。
pub const ULID_TEXT_LEN: usize = 26;

/// SHA-256 十六进制摘要的规范文本长度（64 字符）。
pub const SHA256_HEX_LEN: usize = 64;

/// 全项目实体的稳定身份 [MODEL-AST-001]。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId(pub ulid::Ulid);

impl EntityId {
    /// 生成一个新的随机 `EntityId`。
    #[must_use]
    pub fn new() -> Self {
        Self(ulid::Ulid::generate())
    }

    /// 从已有 ULID 构造。
    #[must_use]
    pub const fn from_ulid(ulid: ulid::Ulid) -> Self {
        Self(ulid)
    }

    /// 取出内部 ULID。
    #[must_use]
    pub const fn as_ulid(&self) -> ulid::Ulid {
        self.0
    }

    /// 规范文本字节（26 字节 ASCII、大写 Crockford Base32，零堆分配）。
    #[must_use]
    pub fn to_canonical_bytes(&self) -> [u8; ulid::ULID_LEN] {
        let mut buf = [0u8; ulid::ULID_LEN];
        let _ = self.0.array_to_str(&mut buf);
        buf
    }

    /// 规范文本形式（26 字符、大写 Crockford Base32）。
    #[must_use]
    pub fn to_canonical_string(&self) -> String {
        let mut buf = [0u8; ulid::ULID_LEN];
        self.0.array_to_str(&mut buf).to_owned()
    }

    /// `true` 表示这是空 (`nil`) 身份，即 [`Default`] 值。
    #[must_use]
    pub fn is_nil(&self) -> bool {
        self.0.is_nil()
    }
}

impl Default for EntityId {
    /// [MODEL-AST-001, rev2] 要求派生 `Default`：返回 `nil` ULID（全 0，26 个 `0`）。
    fn default() -> Self {
        Self(ulid::Ulid::nil())
    }
}

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = [0u8; ulid::ULID_LEN];
        f.write_str(self.0.array_to_str(&mut buf))
    }
}

/// 错误回显的输入截断上限（字符数）：畸形 id/哈希是不可信输入，
/// detail 不得随输入线性放大（T-FIX-2020538）。
const MAX_ECHO_CHARS: usize = 64;

/// 把不可信输入收成有界回显：≤64 字符原样保留（既有错误文案不变），
/// 更长只留前 64 字符并标注总长度。畸形输入回显的唯一实现：
/// id/哈希（T-FIX-2020538）、MCP `setParam` 的畸形 `delta`/`value`
/// （T-FIX-2020747）与 MCP 错误回执的调用方字符串/列表回显
/// （T-FIX-2020737）共用，不得复制第二份截断逻辑。
#[must_use]
pub fn bounded_echo(value: &str) -> String {
    let total = value.chars().count();
    if total <= MAX_ECHO_CHARS {
        return value.to_owned();
    }
    let head: String = value.chars().take(MAX_ECHO_CHARS).collect();
    format!("{head}…({total} chars total)")
}

impl FromStr for EntityId {
    type Err = ModelError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        // `ulid` 3.0 的 `base32::decode` 把 26*5=130 bit 直接左移塞进 u128；
        // 首字符 > '7' 时最高 2 bit 被静默丢弃，`VJ79...` 会被当作 `3J79...`。
        // 这会让 addTrack 建出另一个规范 id、调用方按原字符串回查得到 0 条。
        // ULID 128 bit 的规范首字符只能是 '0'..='7'（小写路径同样限数字前缀）。
        let canonical_prefix = matches!(s.as_bytes().first(), Some(b'0'..=b'7'));
        if canonical_prefix && let Ok(parsed) = ulid::Ulid::from_string(s) {
            return Ok(Self(parsed));
        }
        Err(ModelError::InvalidEntityId {
            value: bounded_echo(s),
        })
    }
}

impl Serialize for EntityId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut buf = [0u8; ulid::ULID_LEN];
        serializer.serialize_str(self.0.array_to_str(&mut buf))
    }
}

impl<'de> Deserialize<'de> for EntityId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct EntityIdVisitor;

        impl serde::de::Visitor<'_> for EntityIdVisitor {
            type Value = EntityId;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a 26-character canonical ULID string")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                EntityId::from_str(value).map_err(E::custom)
            }
        }

        deserializer.deserialize_str(EntityIdVisitor)
    }
}

/// 原始资产内容的 SHA-256 摘要 [MODEL-AST-007]。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AssetHash(
    /// 64 字符小写十六进制 SHA-256 摘要。
    pub String,
);

impl AssetHash {
    /// 计算字节流的 SHA-256 并包装为 [`AssetHash`]。
    #[must_use]
    pub fn of_bytes(bytes: &[u8]) -> Self {
        Self(hex_lower(&Sha256::digest(bytes)))
    }

    /// 把已有摘要文本解析为 [`AssetHash`]，拒绝非规范形式。
    pub fn parse(value: impl Into<String>) -> Result<Self, ModelError> {
        let value = value.into();
        if is_lower_hex_256(&value) {
            Ok(Self(value))
        } else {
            Err(ModelError::InvalidHash {
                value: bounded_echo(&value),
            })
        }
    }

    /// 规范文本形式。
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AssetHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for AssetHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for AssetHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

/// [`AssetHash`] 的**增量（流式）**计算器 [MODEL-AST-007]。
#[derive(Clone, Debug)]
pub struct AssetHasher {
    /// 底层的 `sha2` 摘要状态机（唯一持有者，不进任何持久化结构）。
    inner: Sha256,
}

impl AssetHasher {
    /// 未喂入任何字节的新状态。
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Sha256::new(),
        }
    }

    /// 喂入下一块字节。可调用任意多次，调用次数与分块大小都不影响结果。
    pub fn update(&mut self, bytes: &[u8]) {
        self.inner.update(bytes);
    }

    /// 结束计算并产出规范 [`AssetHash`]（64 字符小写十六进制）。
    #[must_use]
    pub fn finalize(self) -> AssetHash {
        AssetHash(hex_lower(&self.inner.finalize()))
    }
}

impl Default for AssetHasher {
    /// 与 [`AssetHasher::new`] 等价（空状态）。
    fn default() -> Self {
        Self::new()
    }
}

/// Crockford Base32 字母表（ULID 规范；排除了 `I` `L` `O` `U`）。
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// FNV-1a 128 的偏移基。
const FNV_OFFSET_BASIS_128: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;

/// FNV-1a 128 的质数（2^88 + 0x13B）。
const FNV_PRIME_128: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

/// `label` 的 128 bit 稳定摘要（FNV-1a，跨进程、跨平台、跨重启一致）。
#[must_use]
pub fn digest128(label: &str) -> u128 {
    let mut hash = FNV_OFFSET_BASIS_128;
    for byte in label.as_bytes() {
        hash ^= u128::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME_128);
    }
    hash
}

/// 把 128 bit 值编码成 26 字符 Crockford Base32（ULID 文本形态，前 2 bit 补零）。
#[must_use]
pub fn to_ulid_text(value: u128) -> String {
    let mut out = [0_u8; 26];
    let mut rest = value;
    for slot in out.iter_mut().rev() {
        *slot = CROCKFORD[(rest & 0x1f) as usize];
        rest >>= 5;
    }
    String::from_utf8(out.to_vec()).expect("Crockford 字母表是 ASCII")
}

/// 由标签派生一个确定性 [`EntityId`]。
#[must_use]
pub fn deterministic_id(label: &str) -> EntityId {
    EntityId::from_ulid(ulid::Ulid::from(digest128(label)))
}

/// `yeban_set_macro` 物化级联点的**单一身份公式**。
#[must_use]
pub fn macro_cascade_point_id(
    track_id: EntityId,
    macro_index: usize,
    mapping_index: usize,
    step: usize,
) -> EntityId {
    deterministic_id(&format!(
        "macro-cascade:{track_id}:{macro_index}:{mapping_index}:{step}"
    ))
}

/// 提交快照树的 SHA-256 摘要 [ARCH-OPS-002]。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentHash(
    /// 64 字符小写十六进制 SHA-256 摘要。
    pub String,
);

impl ContentHash {
    /// 计算字节流的 SHA-256 并包装为 [`ContentHash`]。
    #[must_use]
    pub fn of_bytes(bytes: &[u8]) -> Self {
        Self(hex_lower(&Sha256::digest(bytes)))
    }

    /// 把已有摘要文本解析为 [`ContentHash`]，拒绝非规范形式。
    pub fn parse(value: impl Into<String>) -> Result<Self, ModelError> {
        let value = value.into();
        if is_lower_hex_256(&value) {
            Ok(Self(value))
        } else {
            Err(ModelError::InvalidHash {
                value: bounded_echo(&value),
            })
        }
    }

    /// 规范文本形式。
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for ContentHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ContentHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

/// 小写十六进制编码（避免为一个格式化需求引入额外依赖）。
fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

/// 判断是否为 64 字符小写十六进制（规范摘要形式）。
fn is_lower_hex_256(value: &str) -> bool {
    value.len() == SHA256_HEX_LEN
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod entity_id_overflow_tests {
    use super::{AssetHash, EntityId};

    #[test]
    fn rejects_ulid_text_that_would_overflow_u128_and_alias_another_id() {
        // 首字符 V (=31) 的 130-bit 解码会丢最高 2 bit，旧实现会静默变成 3J79...
        let overflow = "VJ79RZHMZRTX47KR6P61TYKKVR";
        assert!(
            overflow.parse::<EntityId>().is_err(),
            "首字符 > '7' 的 26 字符文本不是规范 ULID，必须拒绝而不是包装成另一个 id"
        );
        let canonical = "3J79RZHMZRTX47KR6P61TYKKVR";
        assert_eq!(
            canonical
                .parse::<EntityId>()
                .expect("canonical ULID")
                .to_canonical_string(),
            canonical,
            "合法的同值规范文本仍须解析"
        );
    }

    #[test]
    fn accepts_lowercase_ulid_with_canonical_prefix() {
        let lower = "01j8zq00000000000000000001";
        assert_eq!(
            lower
                .parse::<EntityId>()
                .expect("lowercase ULID")
                .to_canonical_string(),
            "01J8ZQ00000000000000000001"
        );
    }

    #[test]
    fn invalid_id_and_hash_errors_echo_input_bounded() {
        // T-FIX-2020538: 畸形输入是不可信的，错误 detail 不得全量回显。
        let huge = "0".repeat(200_000);
        let err = huge.parse::<EntityId>().unwrap_err().to_string();
        assert!(err.chars().count() < 200, "bounded echo: {err}");
        assert!(
            err.contains("200000 chars total"),
            "length disclosed: {err}"
        );
        let err = AssetHash::parse(huge).unwrap_err().to_string();
        assert!(err.chars().count() < 200, "bounded echo: {err}");
        // 短输入保持原样回显，既有文案不变。
        let err = "not-a-ulid".parse::<EntityId>().unwrap_err().to_string();
        assert_eq!(
            err,
            "`not-a-ulid` is not a valid 26-char Crockford Base32 ULID"
        );
    }
}
