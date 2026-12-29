//! 分块打包与内容寻址只读采样包（`YBPAK001`）。
//!
//! 设计目标：
//! - 将数万个零散音频文件按乐器类别打包为少量只读 `.ybpak` 归档，避免客户端直接
//!   下载和解压数万个小文件。
//! - 归档内部采用基于 SHA-256（[`AssetHash`]）的内容寻址去重（CAS）：相同音频
//!   数据只存储一份，按 64 字节边界对齐以便内存映射（`mmap`）或随机读取。
//! - 索引表置于文件尾部并记录每个分片（chunk）的字节区间与 SHA-256 校验值，支持
//!   HTTP `Range` 断点续传、分片校验以及按需下载单个乐器类别包。

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom, Write};

use serde::{Deserialize, Serialize};

use crate::ids::{AssetHash, AssetHasher};

/// `.ybpak` 归档魔数（8 字节）。
pub const SAMPLE_PAK_MAGIC: [u8; 8] = *b"YBPAK001";

/// `.ybpak` 当前格式版本。
pub const SAMPLE_PAK_VERSION: u32 = 1;

/// 默认分片大小（4 MiB），用于 HTTP Range 断点续传与逐片 SHA-256 校验。
pub const DEFAULT_CHUNK_SIZE: u32 = 4 * 1024 * 1024;

/// 头部固定字节数：`magic(8) + version(4) + chunk_size(4) + index_offset(8) + index_len(8)`。
pub const SAMPLE_PAK_HEADER_BYTES: usize = 32;

/// 数据块对齐字节数（64 字节对齐，便于零拷贝/内存映射访问）。
const BLOB_ALIGNMENT: u64 = 64;

/// 索引 JSON 最大允许字节数（64 MiB 护栏，防畸形头部导致内存耗尽）。
const MAX_INDEX_BYTES: u64 = 64 * 1024 * 1024;

/// `.ybpak` 读写与校验错误。
#[derive(Debug)]
pub enum SamplePakError {
    /// 底层 I/O 错误。
    Io(std::io::Error),
    /// 魔数不匹配。
    InvalidMagic,
    /// 不支持的格式版本。
    UnsupportedVersion(u32),
    /// 头部或索引元数据损坏/越界。
    CorruptIndex(String),
    /// 找不到目标路径或哈希对应的采样。
    NotFound(String),
    /// 实际读取数据的 SHA-256 与索引记录不一致。
    HashMismatch {
        /// 目标标识（相对路径、哈希或分片号）。
        target: String,
        /// 期望哈希。
        expected: AssetHash,
        /// 实际哈希。
        actual: AssetHash,
    },
}

impl std::fmt::Display for SamplePakError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "sample pak I/O error: {e}"),
            Self::InvalidMagic => write!(f, "invalid sample pak magic (expected YBPAK001)"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported sample pak version: {v}"),
            Self::CorruptIndex(msg) => write!(f, "corrupt sample pak index: {msg}"),
            Self::NotFound(key) => write!(f, "sample not found in pak: {key}"),
            Self::HashMismatch {
                target,
                expected,
                actual,
            } => write!(
                f,
                "sample pak SHA-256 mismatch for {target}: expected {expected}, got {actual}"
            ),
        }
    }
}

impl std::error::Error for SamplePakError {}

impl From<std::io::Error> for SamplePakError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

/// 归档内单条采样索引（多个相同内容的相对路径可共享同一 `(offset, byte_len)`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SamplePakEntry {
    /// 采样在包内的逻辑相对路径（如 `"Grand_C4_v127.wav"`）。
    pub relative_path: String,
    /// 采样原始字节的 SHA-256（CAS 键）。
    pub sha256: AssetHash,
    /// 在 `.ybpak` 文件中的起始字节偏移（64 字节对齐）。
    pub offset: u64,
    /// 采样字节长度。
    pub byte_len: u64,
}

/// 单个校验分片元数据（用于 HTTP `Range` 断点续传与逐片校验）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SamplePakChunk {
    /// 分片序号（从 0 开始）。
    pub index: u32,
    /// 在 `.ybpak` 文件中的起始字节偏移。
    pub offset: u64,
    /// 分片字节长度。
    pub byte_len: u64,
    /// 该分片原始字节的 SHA-256。
    pub sha256: AssetHash,
}

/// 单条 HTTP Range 下载分片计划。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRangeSlice {
    /// 分片序号。
    pub chunk_index: u32,
    /// 起始字节偏移（含）。
    pub start: u64,
    /// 结束字节偏移（含）。
    pub end_inclusive: u64,
    /// 分片期望 SHA-256。
    pub sha256: AssetHash,
}

impl HttpRangeSlice {
    /// 生成标准 HTTP `Range` 请求头值（如 `"bytes=0-4194303"`）。
    #[must_use]
    pub fn range_header(&self) -> String {
        format!("bytes={}-{}", self.start, self.end_inclusive)
    }
}

/// `.ybpak` 尾部索引结构。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SamplePakIndex {
    /// 格式版本（固定为 [`SAMPLE_PAK_VERSION`]）。
    pub version: u32,
    /// 采样包唯一 ID（如 `"factory-piano"`）。
    pub pack_id: String,
    /// 乐器类别（如 `"piano"` / `"strings"` / `"drums"`）。
    pub category: String,
    /// 分片字节大小。
    pub chunk_size: u32,
    /// 数据区总字节数（去重后）。
    pub total_payload_bytes: u64,
    /// 去重后的唯一内容块数量。
    pub unique_blobs: u32,
    /// 逻辑相对路径 → 索引条目（`BTreeMap` 保证确定性序列化）。
    pub entries: BTreeMap<String, SamplePakEntry>,
    /// 覆盖数据区的分片校验表。
    pub chunks: Vec<SamplePakChunk>,
}

/// 多类别采样包清单项（供客户端按乐器类别按需下载单个包）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SamplePakCatalogEntry {
    /// 包 ID。
    pub pack_id: String,
    /// 乐器类别。
    pub category: String,
    /// 归档文件总字节数。
    pub archive_bytes: u64,
    /// 归档整包 SHA-256。
    pub archive_sha256: AssetHash,
    /// 下载直链（支持 HTTP Range）。
    pub url: String,
    /// 包内采样条目总数。
    pub sample_count: u32,
}

/// 采样包构建器：自动按 SHA-256 对相同采样内容去重，并生成分片校验表。
pub struct SamplePakBuilder {
    pack_id: String,
    category: String,
    chunk_size: u32,
    /// `relative_path -> raw_bytes`（`BTreeMap` 保证输出字节完全确定）。
    samples: BTreeMap<String, Vec<u8>>,
}

impl SamplePakBuilder {
    /// 创建新的采样包构建器。
    #[must_use]
    pub fn new(pack_id: impl Into<String>, category: impl Into<String>) -> Self {
        Self {
            pack_id: pack_id.into(),
            category: category.into(),
            chunk_size: DEFAULT_CHUNK_SIZE,
            samples: BTreeMap::new(),
        }
    }

    /// 自定义分片大小（字节；最小 1024 字节）。
    #[must_use]
    pub fn with_chunk_size(mut self, chunk_size: u32) -> Self {
        self.chunk_size = chunk_size.max(1024);
        self
    }

    /// 添加一条采样（相同 `relative_path` 后写入覆盖先写入）。
    pub fn add_sample(&mut self, relative_path: impl Into<String>, bytes: Vec<u8>) -> &mut Self {
        self.samples.insert(relative_path.into(), bytes);
        self
    }

    /// 将所有采样构建并写入到任意 `Write + Seek` 目标，返回生成的索引。
    pub fn build<W: Write + Seek>(self, writer: &mut W) -> Result<SamplePakIndex, SamplePakError> {
        // 1. 按 SHA-256 去重：构建唯一内容池（按 AssetHash 升序确定性排列）。
        let mut unique_blobs: BTreeMap<AssetHash, Vec<u8>> = BTreeMap::new();
        let mut path_to_hash: BTreeMap<String, AssetHash> = BTreeMap::new();
        for (path, bytes) in self.samples {
            let hash = AssetHash::of_bytes(&bytes);
            unique_blobs.entry(hash.clone()).or_insert(bytes);
            path_to_hash.insert(path, hash);
        }

        // 2. 预留 32 字节头部。
        writer.seek(SeekFrom::Start(0))?;
        writer.write_all(&[0u8; SAMPLE_PAK_HEADER_BYTES])?;

        // 3. 依次写入去重后的内容块（64 字节对齐），流式计算分片 SHA-256（O(1) 内存，免整包缓冲）。
        let mut hash_layout: BTreeMap<AssetHash, (u64, u64)> = BTreeMap::new();
        let mut cursor: u64 = SAMPLE_PAK_HEADER_BYTES as u64;
        let chunk_sz = self.chunk_size as usize;
        let mut chunks: Vec<SamplePakChunk> = Vec::new();
        let mut active_hasher = AssetHasher::new();
        let mut active_chunk_bytes: usize = 0;
        let zero_pad = [0u8; BLOB_ALIGNMENT as usize];

        let mut feed_chunks = |mut data: &[u8]| {
            while !data.is_empty() {
                let remain = chunk_sz - active_chunk_bytes;
                let take = data.len().min(remain);
                active_hasher.update(&data[..take]);
                active_chunk_bytes += take;
                data = &data[take..];
                if active_chunk_bytes == chunk_sz {
                    let idx = chunks.len();
                    let offset = SAMPLE_PAK_HEADER_BYTES as u64 + (idx * chunk_sz) as u64;
                    let finished = std::mem::take(&mut active_hasher);
                    chunks.push(SamplePakChunk {
                        index: idx as u32,
                        offset,
                        byte_len: chunk_sz as u64,
                        sha256: finished.finalize(),
                    });
                    active_chunk_bytes = 0;
                }
            }
        };

        for (hash, bytes) in &unique_blobs {
            let pad = align_padding(cursor, BLOB_ALIGNMENT);
            if pad > 0 {
                let pad_slice = &zero_pad[..pad as usize];
                writer.write_all(pad_slice)?;
                feed_chunks(pad_slice);
                cursor += pad;
            }
            let offset = cursor;
            let len = bytes.len() as u64;
            writer.write_all(bytes)?;
            feed_chunks(bytes);
            cursor += len;
            hash_layout.insert(hash.clone(), (offset, len));
        }

        if active_chunk_bytes > 0 {
            let idx = chunks.len();
            let offset = SAMPLE_PAK_HEADER_BYTES as u64 + (idx * chunk_sz) as u64;
            chunks.push(SamplePakChunk {
                index: idx as u32,
                offset,
                byte_len: active_chunk_bytes as u64,
                sha256: active_hasher.finalize(),
            });
        }

        let total_payload_bytes = cursor - SAMPLE_PAK_HEADER_BYTES as u64;

        // 4. 构建路径索引表。
        let mut entries: BTreeMap<String, SamplePakEntry> = BTreeMap::new();
        for (relative_path, sha256) in path_to_hash {
            let (offset, byte_len) = hash_layout[&sha256];
            entries.insert(
                relative_path.clone(),
                SamplePakEntry {
                    relative_path,
                    sha256,
                    offset,
                    byte_len,
                },
            );
        }

        let index = SamplePakIndex {
            version: SAMPLE_PAK_VERSION,
            pack_id: self.pack_id,
            category: self.category,
            chunk_size: self.chunk_size,
            total_payload_bytes,
            unique_blobs: unique_blobs.len() as u32,
            entries,
            chunks,
        };

        // 5. 写入尾部 JSON 索引，并回填 32 字节文件头。
        let index_offset = cursor;
        let index_json =
            serde_json::to_vec(&index).map_err(|e| SamplePakError::CorruptIndex(e.to_string()))?;
        writer.write_all(&index_json)?;

        let mut header = [0u8; SAMPLE_PAK_HEADER_BYTES];
        header[0..8].copy_from_slice(&SAMPLE_PAK_MAGIC);
        header[8..12].copy_from_slice(&SAMPLE_PAK_VERSION.to_le_bytes());
        header[12..16].copy_from_slice(&self.chunk_size.to_le_bytes());
        header[16..24].copy_from_slice(&index_offset.to_le_bytes());
        header[24..32].copy_from_slice(&(index_json.len() as u64).to_le_bytes());

        writer.seek(SeekFrom::Start(0))?;
        writer.write_all(&header)?;
        writer.flush()?;

        Ok(index)
    }

    /// 便捷方法：直接在内存中构建 `.ybpak` 字节数组。
    pub fn build_bytes(self) -> Result<(Vec<u8>, SamplePakIndex), SamplePakError> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        let index = self.build(&mut cursor)?;
        Ok((cursor.into_inner(), index))
    }
}

/// `.ybpak` 只读随机访问读取器：打开时只解析 32 字节头部与尾部索引，不把整包加载进内存。
pub struct SamplePakReader<R> {
    reader: R,
    index: SamplePakIndex,
    hash_to_entry: BTreeMap<AssetHash, (u64, u64)>,
}

impl<R: Read + Seek> SamplePakReader<R> {
    /// 打开并校验 `.ybpak` 头部与索引。
    pub fn open(mut reader: R) -> Result<Self, SamplePakError> {
        let file_len = reader.seek(SeekFrom::End(0))?;
        if file_len < SAMPLE_PAK_HEADER_BYTES as u64 {
            return Err(SamplePakError::CorruptIndex(
                "file smaller than 32-byte header".to_owned(),
            ));
        }

        reader.seek(SeekFrom::Start(0))?;
        let mut header = [0u8; SAMPLE_PAK_HEADER_BYTES];
        reader.read_exact(&mut header)?;

        if header[0..8] != SAMPLE_PAK_MAGIC {
            return Err(SamplePakError::InvalidMagic);
        }
        let version = u32::from_le_bytes(header[8..12].try_into().unwrap_or([0; 4]));
        if version != SAMPLE_PAK_VERSION {
            return Err(SamplePakError::UnsupportedVersion(version));
        }
        let index_offset = u64::from_le_bytes(header[16..24].try_into().unwrap_or([0; 8]));
        let index_len = u64::from_le_bytes(header[24..32].try_into().unwrap_or([0; 8]));

        if index_len == 0 || index_len > MAX_INDEX_BYTES {
            return Err(SamplePakError::CorruptIndex(format!(
                "index length out of bounds: {index_len}"
            )));
        }
        let index_end = index_offset
            .checked_add(index_len)
            .ok_or_else(|| SamplePakError::CorruptIndex("index_offset overflow".to_owned()))?;
        if index_offset < SAMPLE_PAK_HEADER_BYTES as u64 || index_end > file_len {
            return Err(SamplePakError::CorruptIndex(format!(
                "index span [{index_offset}..{index_end}] exceeds file length {file_len}"
            )));
        }

        reader.seek(SeekFrom::Start(index_offset))?;
        let mut index_bytes = vec![0u8; index_len as usize];
        reader.read_exact(&mut index_bytes)?;

        let index: SamplePakIndex = serde_json::from_slice(&index_bytes)
            .map_err(|e| SamplePakError::CorruptIndex(e.to_string()))?;

        let mut hash_to_entry: BTreeMap<AssetHash, (u64, u64)> = BTreeMap::new();
        for entry in index.entries.values() {
            let end = entry
                .offset
                .checked_add(entry.byte_len)
                .ok_or_else(|| SamplePakError::CorruptIndex("entry offset overflow".to_owned()))?;
            if entry.offset < SAMPLE_PAK_HEADER_BYTES as u64 || end > index_offset {
                return Err(SamplePakError::CorruptIndex(format!(
                    "entry `{}` span [{}, {end}) out of payload bounds",
                    entry.relative_path, entry.offset
                )));
            }
            hash_to_entry
                .entry(entry.sha256.clone())
                .or_insert((entry.offset, entry.byte_len));
        }

        Ok(Self {
            reader,
            index,
            hash_to_entry,
        })
    }

    /// 返回只读索引。
    #[must_use]
    pub fn index(&self) -> &SamplePakIndex {
        &self.index
    }

    /// 按逻辑相对路径随机读取单个采样并执行 SHA-256 完整性校验。
    pub fn read_by_path(&mut self, relative_path: &str) -> Result<Vec<u8>, SamplePakError> {
        let (offset, byte_len) = {
            let entry = self
                .index
                .entries
                .get(relative_path)
                .ok_or_else(|| SamplePakError::NotFound(relative_path.to_owned()))?;
            (entry.offset, entry.byte_len)
        };
        let data = self.read_span(offset, byte_len)?;
        let actual = AssetHash::of_bytes(&data);
        let expected = &self.index.entries[relative_path].sha256;
        if &actual != expected {
            return Err(SamplePakError::HashMismatch {
                target: relative_path.to_owned(),
                expected: expected.clone(),
                actual,
            });
        }
        Ok(data)
    }

    /// 按逻辑相对路径随机读取单个采样（跳过每次读取时的 SHA-256 校验，适用于已通过 `verify_all_chunks` 的受信任采样包）。
    pub fn read_by_path_unchecked(
        &mut self,
        relative_path: &str,
    ) -> Result<Vec<u8>, SamplePakError> {
        let (offset, byte_len) = {
            let entry = self
                .index
                .entries
                .get(relative_path)
                .ok_or_else(|| SamplePakError::NotFound(relative_path.to_owned()))?;
            (entry.offset, entry.byte_len)
        };
        self.read_span(offset, byte_len)
    }

    /// 按内容哈希（CAS）随机读取单个采样并执行 SHA-256 完整性校验。
    pub fn read_by_hash(&mut self, hash: &AssetHash) -> Result<Vec<u8>, SamplePakError> {
        let &(offset, byte_len) = self
            .hash_to_entry
            .get(hash)
            .ok_or_else(|| SamplePakError::NotFound(hash.as_str().to_owned()))?;
        let data = self.read_span(offset, byte_len)?;
        let actual = AssetHash::of_bytes(&data);
        if &actual != hash {
            return Err(SamplePakError::HashMismatch {
                target: hash.as_str().to_owned(),
                expected: hash.clone(),
                actual,
            });
        }
        Ok(data)
    }

    /// 校验指定分片的 SHA-256 完整性。
    pub fn verify_chunk(&mut self, chunk_index: usize) -> Result<(), SamplePakError> {
        let chunk = self
            .index
            .chunks
            .get(chunk_index)
            .ok_or_else(|| SamplePakError::NotFound(format!("chunk#{chunk_index}")))?
            .clone();
        let data = self.read_span(chunk.offset, chunk.byte_len)?;
        let actual = AssetHash::of_bytes(&data);
        if actual != chunk.sha256 {
            return Err(SamplePakError::HashMismatch {
                target: format!("chunk#{chunk_index}"),
                expected: chunk.sha256,
                actual,
            });
        }
        Ok(())
    }

    /// 校验全部数据分片。
    pub fn verify_all_chunks(&mut self) -> Result<(), SamplePakError> {
        for idx in 0..self.index.chunks.len() {
            self.verify_chunk(idx)?;
        }
        Ok(())
    }

    /// 生成可用于 HTTP `Range` 断点续传的分片下载计划。
    #[must_use]
    pub fn http_range_plan(&self) -> Vec<HttpRangeSlice> {
        self.index
            .chunks
            .iter()
            .filter(|c| c.byte_len > 0)
            .map(|c| HttpRangeSlice {
                chunk_index: c.index,
                start: c.offset,
                end_inclusive: c.offset + c.byte_len - 1,
                sha256: c.sha256.clone(),
            })
            .collect()
    }

    fn read_span(&mut self, offset: u64, byte_len: u64) -> Result<Vec<u8>, SamplePakError> {
        self.reader.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; byte_len as usize];
        self.reader.read_exact(&mut buf)?;
        Ok(buf)
    }
}

#[inline]
const fn align_padding(offset: u64, alignment: u64) -> u64 {
    let rem = offset % alignment;
    if rem == 0 { 0 } else { alignment - rem }
}

/// 基于内存切片或 `mmap` 映射的零拷贝 `.ybpak` 视图：
/// 打开时仅解析一次索引并建立紧凑有序表（零逐节点堆分配，二分查找），后续读取直接返回借用切片 `&'a [u8]`（零系统调用、零堆分配）。
pub struct SamplePakSliceView<'a> {
    data: &'a [u8],
    index: SamplePakIndex,
    path_spans: Box<[(String, (usize, usize))]>,
    hash_spans: Box<[(AssetHash, (usize, usize))]>,
}

impl<'a> SamplePakSliceView<'a> {
    /// 从完整 `.ybpak` 字节切片（如 `mmap` 区域）构造零拷贝只读视图。
    pub fn open(data: &'a [u8]) -> Result<Self, SamplePakError> {
        let file_len = data.len() as u64;
        if file_len < SAMPLE_PAK_HEADER_BYTES as u64 {
            return Err(SamplePakError::CorruptIndex(
                "file smaller than 32-byte header".to_owned(),
            ));
        }
        if data[0..8] != SAMPLE_PAK_MAGIC {
            return Err(SamplePakError::InvalidMagic);
        }
        let version = u32::from_le_bytes(data[8..12].try_into().unwrap_or([0; 4]));
        if version != SAMPLE_PAK_VERSION {
            return Err(SamplePakError::UnsupportedVersion(version));
        }
        let index_offset = u64::from_le_bytes(data[16..24].try_into().unwrap_or([0; 8]));
        let index_len = u64::from_le_bytes(data[24..32].try_into().unwrap_or([0; 8]));
        if index_len == 0 || index_len > MAX_INDEX_BYTES {
            return Err(SamplePakError::CorruptIndex(format!(
                "index length out of bounds: {index_len}"
            )));
        }
        let index_end = index_offset
            .checked_add(index_len)
            .ok_or_else(|| SamplePakError::CorruptIndex("index_offset overflow".to_owned()))?;
        if index_offset < SAMPLE_PAK_HEADER_BYTES as u64 || index_end > file_len {
            return Err(SamplePakError::CorruptIndex(format!(
                "index span [{index_offset}..{index_end}] exceeds file length {file_len}"
            )));
        }

        let index: SamplePakIndex =
            serde_json::from_slice(&data[index_offset as usize..index_end as usize])
                .map_err(|e| SamplePakError::CorruptIndex(e.to_string()))?;

        // index.entries is a BTreeMap, so path_spans is already sorted by key.
        let mut path_spans = Vec::with_capacity(index.entries.len());
        let mut hash_spans = Vec::with_capacity(index.entries.len());
        for (path, entry) in &index.entries {
            let end = entry
                .offset
                .checked_add(entry.byte_len)
                .ok_or_else(|| SamplePakError::CorruptIndex("entry offset overflow".to_owned()))?;
            if entry.offset < SAMPLE_PAK_HEADER_BYTES as u64 || end > index_offset {
                return Err(SamplePakError::CorruptIndex(format!(
                    "entry `{}` span [{}, {end}) out of payload bounds",
                    entry.relative_path, entry.offset
                )));
            }
            let span = (entry.offset as usize, end as usize);
            path_spans.push((path.clone(), span));
            hash_spans.push((entry.sha256.clone(), span));
        }
        hash_spans.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        hash_spans.dedup_by(|a, b| a.0 == b.0);

        Ok(Self {
            data,
            index,
            path_spans: path_spans.into_boxed_slice(),
            hash_spans: hash_spans.into_boxed_slice(),
        })
    }

    /// 返回只读索引。
    #[must_use]
    pub fn index(&self) -> &SamplePakIndex {
        &self.index
    }

    /// 按逻辑相对路径以 `O(log n)` 零拷贝获取采样切片（跳过逐次哈希校验）。
    #[must_use]
    pub fn slice_by_path(&self, relative_path: &str) -> Option<&'a [u8]> {
        let idx = self
            .path_spans
            .binary_search_by(|(k, _)| k.as_str().cmp(relative_path))
            .ok()?;
        let (start, end) = self.path_spans[idx].1;
        self.data.get(start..end)
    }

    /// 按内容哈希（CAS）以 `O(log n)` 零拷贝获取采样切片（跳过逐次哈希校验）。
    #[must_use]
    pub fn slice_by_hash(&self, hash: &AssetHash) -> Option<&'a [u8]> {
        let idx = self
            .hash_spans
            .binary_search_by(|(k, _)| k.cmp(hash))
            .ok()?;
        let (start, end) = self.hash_spans[idx].1;
        self.data.get(start..end)
    }

    /// 按逻辑相对路径零拷贝获取采样切片并按需校验该条目的 SHA-256。
    pub fn verify_slice_by_path(&self, relative_path: &str) -> Result<&'a [u8], SamplePakError> {
        let entry = self
            .index
            .entries
            .get(relative_path)
            .ok_or_else(|| SamplePakError::NotFound(relative_path.to_owned()))?;
        let (start, end) = self
            .path_spans
            .binary_search_by(|(k, _)| k.as_str().cmp(relative_path))
            .ok()
            .map(|idx| self.path_spans[idx].1)
            .ok_or_else(|| SamplePakError::NotFound(relative_path.to_owned()))?;
        let slice = self.data.get(start..end).ok_or_else(|| {
            SamplePakError::CorruptIndex(format!("entry `{relative_path}` span out of bounds"))
        })?;
        let actual = AssetHash::of_bytes(slice);
        if actual != entry.sha256 {
            return Err(SamplePakError::HashMismatch {
                target: relative_path.to_owned(),
                expected: entry.sha256.clone(),
                actual,
            });
        }
        Ok(slice)
    }

    /// 一次性校验全部数据分片的 SHA-256 完整性（通过后可安全使用零拷贝读取）。
    pub fn verify_all_chunks(&self) -> Result<(), SamplePakError> {
        for (idx, chunk) in self.index.chunks.iter().enumerate() {
            let start = chunk.offset as usize;
            let end = start
                .checked_add(chunk.byte_len as usize)
                .ok_or_else(|| SamplePakError::CorruptIndex("chunk span overflow".to_owned()))?;
            let slice = self.data.get(start..end).ok_or_else(|| {
                SamplePakError::CorruptIndex(format!("chunk#{idx} out of bounds"))
            })?;
            let actual = AssetHash::of_bytes(slice);
            if actual != chunk.sha256 {
                return Err(SamplePakError::HashMismatch {
                    target: format!("chunk#{idx}"),
                    expected: chunk.sha256.clone(),
                    actual,
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod slice_view_tests {
    use super::*;

    #[test]
    fn sample_pak_slice_view_zero_copy_lookup_and_verify() {
        let mut builder = SamplePakBuilder::new("drums-core", "drums").with_chunk_size(1024);
        let kick = vec![0x11u8; 700];
        let snare = vec![0x22u8; 900];
        builder.add_sample("kick/808.wav", kick.clone());
        builder.add_sample("kick/808_alias.wav", kick.clone());
        builder.add_sample("snare/tight.wav", snare.clone());
        let (bytes, idx) = builder.build_bytes().expect("build pak");
        assert_eq!(idx.unique_blobs, 2);

        let view = SamplePakSliceView::open(&bytes).expect("open slice view");
        view.verify_all_chunks().expect("verify chunks");
        assert_eq!(view.slice_by_path("kick/808.wav"), Some(kick.as_slice()));
        assert_eq!(
            view.slice_by_path("kick/808_alias.wav"),
            Some(kick.as_slice())
        );
        assert_eq!(
            view.slice_by_path("snare/tight.wav"),
            Some(snare.as_slice())
        );
        assert_eq!(
            view.slice_by_hash(&AssetHash::of_bytes(&snare)),
            Some(snare.as_slice())
        );
        assert!(view.slice_by_path("missing.wav").is_none());
    }
}
