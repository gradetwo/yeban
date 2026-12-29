//! 最小 ZIP 读写器（ZIP32 子集）—— 零第三方依赖、无 `unsafe`、无 panic。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::crc32::{crc32, crc32_update};

/// 启用并发 CRC-32 的最小总数据字节数（1 MiB）。
const PARALLEL_CRC_MIN_BYTES: u64 = 1_048_576;
/// 容器校验并发线程上限（避免小容器或大核数机器过度建线程）。
const MAX_CONTAINER_WORKERS: usize = 4;

fn compute_crc32_and_sha256_batch(
    items: &[(&[u8], bool)],
    total_bytes: u64,
) -> Vec<(u32, Option<crate::ids::AssetHash>)> {
    let eval = |(data, want_sha): &(&[u8], bool)| {
        let crc = crc32(data);
        let sha = want_sha.then(|| crate::ids::AssetHash::of_bytes(data));
        (crc, sha)
    };
    if items.len() <= 1 || total_bytes < PARALLEL_CRC_MIN_BYTES {
        return items.iter().map(eval).collect();
    }
    let workers = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .min(MAX_CONTAINER_WORKERS)
        .min(items.len());
    if workers <= 1 {
        return items.iter().map(eval).collect();
    }
    let next = AtomicUsize::new(0);
    let mut out: Vec<(u32, Option<crate::ids::AssetHash>)> = vec![(0u32, None); items.len()];
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers - 1);
        for _ in 1..workers {
            handles.push(scope.spawn(|| {
                let mut local = Vec::new();
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= items.len() {
                        break;
                    }
                    local.push((index, eval(&items[index])));
                }
                local
            }));
        }
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= items.len() {
                break;
            }
            out[index] = eval(&items[index]);
        }
        for handle in handles {
            if let Ok(local) = handle.join() {
                for (index, value) in local {
                    out[index] = value;
                }
            }
        }
    });
    out
}

use super::{ContainerEntry, ContainerError, ContainerLimits};

/// Local file header 签名。
pub(crate) const LOCAL_FILE_HEADER_SIGNATURE: u32 = 0x0403_4B50;
/// Central directory file header 签名。
pub(crate) const CENTRAL_DIRECTORY_SIGNATURE: u32 = 0x0201_4B50;
/// End of central directory 签名。
pub(crate) const EOCD_SIGNATURE: u32 = 0x0605_4B50;

/// Local file header 的定长部分（不含名字/额外字段）。
const LOCAL_HEADER_LEN: usize = 30;
/// Central directory file header 的定长部分（不含名字/额外字段/注释）。
const CENTRAL_HEADER_LEN: usize = 46;
/// EOCD 的定长部分（不含注释）。
const EOCD_LEN: usize = 22;
/// EOCD 注释的最大长度（EOCD 注释长度字段是 `u16`）。
const EOCD_MAX_COMMENT: usize = 65_535;

/// `version needed to extract`：2.0（ZIP32 基线）。
const VERSION_NEEDED: u16 = 20;
/// `version made by`：高字节 3 = Unix，低字节 30 = 规范 3.0。
const VERSION_MADE_BY_UNIX: u16 = 0x031E;
/// 通用位标志 bit 11：文件名为 UTF-8。
const FLAG_UTF8: u16 = 0x0800;
/// 通用位标志 bit 0：条目已加密。
const FLAG_ENCRYPTED: u16 = 0x0001;
/// 通用位标志 bit 3：尺寸写在 data descriptor 里。
const FLAG_DATA_DESCRIPTOR: u16 = 0x0008;

/// 压缩法 `stored`（APPNOTE 4.4.5）。方法 8 = `deflate` 与其余一切取值都在读取路径上
const METHOD_STORED: u16 = 0;
/// 压缩法 `deflate`（APPNOTE 4.4.5）。
const METHOD_DEFLATE: u16 = 8;

/// Unix 常规文件 `0o100644`，放在外部属性的高 16 位。
const UNIX_MODE_REGULAR_FILE: u32 = (0o100_644u32) << 16;
/// Unix 文件类型掩码 `S_IFMT`。
const UNIX_S_IFMT: u32 = 0o170_000;
/// Unix 符号链接 `S_IFLNK`。
const UNIX_S_IFLNK: u32 = 0o120_000;

/// 固定 DOS 时间 `00:00:00`（见模块文档"确定性"）。
const DOS_TIME: u16 = 0;
/// 固定 DOS 日期 `1980-01-01`（DOS 日期的纪元起点）。
const DOS_DATE: u16 = 0x0021;

/// ZIP32 的 `u16` 饱和值：出现在 EOCD 条目数上表示"见 ZIP64"。
const ZIP64_SENTINEL_U16: u16 = 0xFFFF;
/// ZIP32 的 `u32` 饱和值：出现在尺寸/偏移上表示"见 ZIP64"。
const ZIP64_SENTINEL_U32: u32 = 0xFFFF_FFFF;

/// 只前向推进、越界即 `Err` 的 panic-free 切片游标。
struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    /// 在 `bytes` 的 `pos` 处建立游标。
    const fn new(bytes: &'a [u8], pos: usize) -> Self {
        Self { bytes, pos }
    }

    /// 取走 `len` 字节；越界返回 `Err`。
    fn take(&mut self, len: usize) -> Result<&'a [u8], ContainerError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(ContainerError::TruncatedArchive)?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(ContainerError::TruncatedArchive)?;
        self.pos = end;
        Ok(slice)
    }

    /// 读一个小端 `u16`。
    fn u16(&mut self) -> Result<u16, ContainerError> {
        let raw = self.take(2)?;
        let array: [u8; 2] = raw
            .try_into()
            .map_err(|_| ContainerError::TruncatedArchive)?;
        Ok(u16::from_le_bytes(array))
    }

    /// 读一个小端 `u32`。
    fn u32(&mut self) -> Result<u32, ContainerError> {
        let raw = self.take(4)?;
        let array: [u8; 4] = raw
            .try_into()
            .map_err(|_| ContainerError::TruncatedArchive)?;
        Ok(u32::from_le_bytes(array))
    }
}

/// 在 `offset` 处读一个小端 `u16`（越界返回 `None`）。
fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    let raw = bytes.get(offset..offset.checked_add(2)?)?;
    let array: [u8; 2] = raw.try_into().ok()?;
    Some(u16::from_le_bytes(array))
}

/// 在 `offset` 处读一个小端 `u32`（越界返回 `None`）。
fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let raw = bytes.get(offset..offset.checked_add(4)?)?;
    let array: [u8; 4] = raw.try_into().ok()?;
    Some(u32::from_le_bytes(array))
}

/// 一个已解析的 central directory 记录（后续再做防御判定）。
#[derive(Debug, Clone)]
struct CentralRecord {
    /// 在 central directory 中的序号（错误信息定位用）。
    index: usize,
    /// 条目名（已通过 UTF-8 校验，尚未通过路径校验）。
    name: String,
    /// 通用位标志。
    flags: u16,
    /// 压缩法。
    method: u16,
    /// 声明的 CRC-32。
    crc: u32,
    /// 声明的压缩后大小。
    compressed: u32,
    /// 声明的解压后大小。
    uncompressed: u32,
    /// `version made by`（高字节 = 宿主系统）。
    version_made_by: u16,
    /// 外部属性（Unix 模式下高 16 位是 `st_mode`）。
    external_attributes: u32,
    /// local file header 的偏移。
    local_header_offset: u32,
}

/// 已定位的条目区段：数据切片与 `[local_start, data_end)` 在归档字节流中的区间。
struct LocatedData<'a> {
    /// 数据区切片。
    data: &'a [u8],
    /// local file header 起始偏移（区段起点）。
    start: usize,
    /// 数据区结束偏移（区段终点，不含）。
    end: usize,
}

/// 已校验且算好全部条目 CRC-32 的零拷贝 ZIP 计划：可直接流式写盘或物化为 `Vec<u8>`。
pub(crate) struct PreparedZip<'a> {
    entries: Vec<(String, &'a [u8], u32, u32, u32)>,
    central_offset: u32,
    central_size: u32,
    total_len: usize,
}

impl<'a> PreparedZip<'a> {
    /// 校验条目名/上限并单遍并发计算 CRC-32（与可选 SHA-256），不分配整份归档缓冲。
    pub(crate) fn prepare_with_sha256(
        entries: &[(&str, &'a [u8], bool)],
    ) -> Result<(Self, Vec<Option<crate::ids::AssetHash>>), ContainerError> {
        super::check_container_limits(
            entries.len(),
            entries.iter().map(|(_, data, _)| data.len() as u64),
            &super::ContainerLimits::default(),
        )?;
        let max_zip32_entries = usize::from(ZIP64_SENTINEL_U16) - 1;
        if entries.len() > max_zip32_entries {
            return Err(ContainerError::TooManyEntries {
                found: entries.len(),
                max: max_zip32_entries,
            });
        }

        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut total: u64 = 0;
        let mut local_cursor: u64 = 0;
        let mut central_cap: u64 = 0;
        let mut prepared: Vec<(String, &'a [u8], u32, u32)> = Vec::with_capacity(entries.len());
        let mut hash_items: Vec<(&[u8], bool)> = Vec::with_capacity(entries.len());

        for &(raw_name, data, want_sha) in entries {
            let name = super::normalize_entry_name(raw_name)?;
            if !seen.insert(name.to_ascii_lowercase()) {
                return Err(ContainerError::DuplicateEntryName { name });
            }
            if name.len() > usize::from(u16::MAX) {
                return Err(ContainerError::EntryNameTooLong {
                    len: name.len(),
                    max: usize::from(u16::MAX),
                });
            }
            let size = u32::try_from(data.len()).map_err(|_| ContainerError::EntryTooLarge {
                declared: data.len() as u64,
                max: u64::from(ZIP64_SENTINEL_U32),
            })?;
            total += u64::from(size);
            if total > u64::from(ZIP64_SENTINEL_U32) {
                return Err(ContainerError::ArchiveTooLarge {
                    actual: total,
                    max: u64::from(ZIP64_SENTINEL_U32),
                });
            }
            let offset =
                u32::try_from(local_cursor).map_err(|_| ContainerError::ArchiveTooLarge {
                    actual: local_cursor,
                    max: u64::from(ZIP64_SENTINEL_U32),
                })?;
            local_cursor = local_cursor
                .saturating_add(LOCAL_HEADER_LEN as u64)
                .saturating_add(name.len() as u64)
                .saturating_add(u64::from(size));
            central_cap = central_cap
                .saturating_add(CENTRAL_HEADER_LEN as u64)
                .saturating_add(name.len() as u64);
            hash_items.push((data, want_sha));
            prepared.push((name, data, size, offset));
        }

        let central_offset =
            u32::try_from(local_cursor).map_err(|_| ContainerError::ArchiveTooLarge {
                actual: local_cursor,
                max: u64::from(ZIP64_SENTINEL_U32),
            })?;
        let central_size =
            u32::try_from(central_cap).map_err(|_| ContainerError::ArchiveTooLarge {
                actual: central_cap,
                max: u64::from(ZIP64_SENTINEL_U32),
            })?;
        let total_len = usize::try_from(
            local_cursor
                .saturating_add(central_cap)
                .saturating_add(EOCD_LEN as u64),
        )
        .map_err(|_| ContainerError::ArchiveTooLarge {
            actual: local_cursor.saturating_add(central_cap),
            max: u64::from(ZIP64_SENTINEL_U32),
        })?;

        let batch = compute_crc32_and_sha256_batch(&hash_items, total);
        let mut shas = Vec::with_capacity(batch.len());
        let mut final_entries = Vec::with_capacity(prepared.len());
        for ((name, data, size, offset), (crc, sha)) in prepared.into_iter().zip(batch) {
            shas.push(sha);
            final_entries.push((name, data, size, offset, crc));
        }

        Ok((
            Self {
                entries: final_entries,
                central_offset,
                central_size,
                total_len,
            },
            shas,
        ))
    }

    /// 精确输出字节数。
    #[must_use]
    pub(crate) const fn total_len(&self) -> usize {
        self.total_len
    }

    /// 零中间整包拷贝流式写入任意 [`std::io::Write`]（与 [`Self::to_vec`] 逐字节一致）。
    pub(crate) fn write_to<W: std::io::Write>(&self, writer: &mut W) -> std::io::Result<usize> {
        let mut central: Vec<u8> = Vec::with_capacity(self.central_size as usize);
        for (name, data, size, offset, signature) in &self.entries {
            let name_len = name.len() as u16;
            let mut local_hdr = [0u8; LOCAL_HEADER_LEN];
            local_hdr[0..4].copy_from_slice(&LOCAL_FILE_HEADER_SIGNATURE.to_le_bytes());
            local_hdr[4..6].copy_from_slice(&VERSION_NEEDED.to_le_bytes());
            local_hdr[6..8].copy_from_slice(&FLAG_UTF8.to_le_bytes());
            local_hdr[8..10].copy_from_slice(&METHOD_STORED.to_le_bytes());
            local_hdr[10..12].copy_from_slice(&DOS_TIME.to_le_bytes());
            local_hdr[12..14].copy_from_slice(&DOS_DATE.to_le_bytes());
            local_hdr[14..18].copy_from_slice(&signature.to_le_bytes());
            local_hdr[18..22].copy_from_slice(&size.to_le_bytes());
            local_hdr[22..26].copy_from_slice(&size.to_le_bytes());
            local_hdr[26..28].copy_from_slice(&name_len.to_le_bytes());
            // local_hdr[28..30] = extra_len = 0
            writer.write_all(&local_hdr)?;
            writer.write_all(name.as_bytes())?;
            writer.write_all(data)?;

            central.extend_from_slice(&CENTRAL_DIRECTORY_SIGNATURE.to_le_bytes());
            central.extend_from_slice(&VERSION_MADE_BY_UNIX.to_le_bytes());
            central.extend_from_slice(&VERSION_NEEDED.to_le_bytes());
            central.extend_from_slice(&FLAG_UTF8.to_le_bytes());
            central.extend_from_slice(&METHOD_STORED.to_le_bytes());
            central.extend_from_slice(&DOS_TIME.to_le_bytes());
            central.extend_from_slice(&DOS_DATE.to_le_bytes());
            central.extend_from_slice(&signature.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&name_len.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&UNIX_MODE_REGULAR_FILE.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        writer.write_all(&central)?;

        let count = self.entries.len() as u16;
        let mut eocd = [0u8; EOCD_LEN];
        eocd[0..4].copy_from_slice(&EOCD_SIGNATURE.to_le_bytes());
        // [4..8] disk numbers = 0
        eocd[8..10].copy_from_slice(&count.to_le_bytes());
        eocd[10..12].copy_from_slice(&count.to_le_bytes());
        eocd[12..16].copy_from_slice(&self.central_size.to_le_bytes());
        eocd[16..20].copy_from_slice(&self.central_offset.to_le_bytes());
        // [20..22] comment_len = 0
        writer.write_all(&eocd)?;
        Ok(self.total_len)
    }

    /// 物化为内存字节流（与 [`Self::write_to`] 逐字节一致）。
    #[must_use]
    pub(crate) fn to_vec(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.total_len);
        let _ = self.write_to(&mut out);
        out
    }
}

/// 把**借用**形态的条目序列 `(名字, 字节)` 写成标准 ZIP 字节流。
pub(crate) fn write_zip_borrowed(entries: &[(&str, &[u8])]) -> Result<Vec<u8>, ContainerError> {
    let items: Vec<(&str, &[u8], bool)> = entries
        .iter()
        .map(|&(name, data)| (name, data, false))
        .collect();
    let (prepared, _) = PreparedZip::prepare_with_sha256(&items)?;
    Ok(prepared.to_vec())
}

/// 把拥有所有权的 [`ContainerEntry`] 序列写成标准 ZIP 字节流。
pub(crate) fn write_zip(entries: &[ContainerEntry]) -> Result<Vec<u8>, ContainerError> {
    let borrowed: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|entry| (entry.name.as_str(), entry.data.as_slice()))
        .collect();
    write_zip_borrowed(&borrowed)
}

/// 从后往前定位 EOCD，并校验注释长度与文件长度相符。
fn find_eocd(bytes: &[u8]) -> Result<usize, ContainerError> {
    if bytes.len() < EOCD_LEN {
        return Err(ContainerError::EocdNotFound);
    }
    let lowest = bytes.len().saturating_sub(EOCD_LEN + EOCD_MAX_COMMENT);
    let mut cursor = bytes.len() - EOCD_LEN;
    loop {
        if u32_at(bytes, cursor) == Some(EOCD_SIGNATURE) {
            let comment_len = usize::from(u16_at(bytes, cursor + 20).unwrap_or(0));
            if cursor + EOCD_LEN + comment_len == bytes.len() {
                return Ok(cursor);
            }
        }
        if cursor == lowest {
            return Err(ContainerError::EocdNotFound);
        }
        cursor -= 1;
    }
}

/// 解析 central directory 的全部记录（结构层，尚未做安全判定）。
fn parse_central_directory(
    bytes: &[u8],
    cd_start: usize,
    cd_end: usize,
    count: usize,
) -> Result<Vec<CentralRecord>, ContainerError> {
    let mut records = Vec::with_capacity(count);
    let mut reader = Reader::new(bytes, cd_start);
    for index in 0..count {
        let header_end = reader
            .pos
            .checked_add(CENTRAL_HEADER_LEN)
            .ok_or(ContainerError::TruncatedCentralDirectory { index })?;
        if header_end > cd_end {
            return Err(ContainerError::TruncatedCentralDirectory { index });
        }
        let signature = reader.u32()?;
        if signature != CENTRAL_DIRECTORY_SIGNATURE {
            return Err(ContainerError::BadCentralDirectorySignature {
                index,
                found: signature,
            });
        }
        let version_made_by = reader.u16()?;
        let _version_needed = reader.u16()?;
        let flags = reader.u16()?;
        let method = reader.u16()?;
        let _time = reader.u16()?;
        let _date = reader.u16()?;
        let crc = reader.u32()?;
        let compressed = reader.u32()?;
        let uncompressed = reader.u32()?;
        let name_len = usize::from(reader.u16()?);
        let extra_len = usize::from(reader.u16()?);
        let comment_len = usize::from(reader.u16()?);
        let disk_start = reader.u16()?;
        let _internal = reader.u16()?;
        let external_attributes = reader.u32()?;
        let local_header_offset = reader.u32()?;
        if disk_start != 0 {
            return Err(ContainerError::UnsupportedMultiDisk);
        }
        let name_bytes = reader.take(name_len)?;
        let _extra = reader.take(extra_len)?;
        let _comment = reader.take(comment_len)?;
        if reader.pos > cd_end {
            return Err(ContainerError::TruncatedCentralDirectory { index });
        }
        let name = std::str::from_utf8(name_bytes)
            .map_err(|_| ContainerError::EntryNameNotUtf8 { index })?
            .to_owned();
        records.push(CentralRecord {
            index,
            name,
            flags,
            method,
            crc,
            compressed,
            uncompressed,
            version_made_by,
            external_attributes,
            local_header_offset,
        });
    }
    if reader.pos != cd_end {
        return Err(ContainerError::CentralDirectorySizeMismatch {
            declared: cd_end - cd_start,
            actual: reader.pos - cd_start,
        });
    }
    Ok(records)
}

/// 零拷贝借用条目（供 `read_project_container` 单遍并发算 CRC-32 + SHA-256 并免拷贝解析 `project.json`）。
pub(crate) struct BorrowedZipEntry<'a> {
    pub(crate) name: String,
    pub(crate) data: &'a [u8],
    pub(crate) sha256: Option<crate::ids::AssetHash>,
}

/// 读取并校验一个 `.yeban` 容器，返回借用切片（并按 `sha256_prefix` 同遍并发计算 SHA-256）。
pub(crate) fn read_zip_borrowed<'a>(
    bytes: &'a [u8],
    limits: &ContainerLimits,
    sha256_prefix: Option<&str>,
) -> Result<Vec<BorrowedZipEntry<'a>>, ContainerError> {
    let eocd = find_eocd(bytes)?;
    let mut tail = Reader::new(bytes, eocd);
    let _signature = tail.u32()?;
    let disk_number = tail.u16()?;
    let central_disk = tail.u16()?;
    let entries_on_disk = tail.u16()?;
    let total_entries = tail.u16()?;
    let central_size = tail.u32()?;
    let central_offset = tail.u32()?;
    let _comment_len = tail.u16()?;

    if disk_number != 0 || central_disk != 0 || entries_on_disk != total_entries {
        return Err(ContainerError::UnsupportedMultiDisk);
    }
    if total_entries == ZIP64_SENTINEL_U16
        || central_size == ZIP64_SENTINEL_U32
        || central_offset == ZIP64_SENTINEL_U32
    {
        return Err(ContainerError::UnsupportedZip64);
    }

    let count = usize::from(total_entries);
    if count > limits.max_entries {
        return Err(ContainerError::TooManyEntries {
            found: count,
            max: limits.max_entries,
        });
    }

    let cd_start = central_offset as usize;
    let cd_len = central_size as usize;
    let cd_end = cd_start
        .checked_add(cd_len)
        .ok_or(ContainerError::CentralDirectoryOutOfBounds)?;
    if cd_end > eocd {
        return Err(ContainerError::CentralDirectoryOutOfBounds);
    }

    let records = parse_central_directory(bytes, cd_start, cd_end, count)?;

    struct ValidatedEntry<'a, 'r> {
        index: usize,
        raw_name: &'r str,
        safe_name: String,
        expected_crc: u32,
        data: &'a [u8],
        is_duplicate: bool,
    }

    let mut validated: Vec<ValidatedEntry<'a, '_>> = Vec::with_capacity(records.len());
    let mut hash_items: Vec<(&[u8], bool)> = Vec::with_capacity(records.len());
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut data_spans: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
    let mut actual_total: u64 = 0;

    for record in &records {
        let index = record.index;
        let name = record.name.as_str();

        if record.method != METHOD_STORED {
            return Err(ContainerError::UnsupportedCompression {
                index,
                method: record.method,
            });
        }
        if record.flags & FLAG_ENCRYPTED != 0 {
            return Err(ContainerError::EncryptedEntryUnsupported {
                index,
                name: record.name.clone(),
            });
        }
        if record.flags & FLAG_DATA_DESCRIPTOR != 0 {
            return Err(ContainerError::UnsupportedDataDescriptor { index });
        }
        if record.compressed == ZIP64_SENTINEL_U32
            || record.uncompressed == ZIP64_SENTINEL_U32
            || record.local_header_offset == ZIP64_SENTINEL_U32
        {
            return Err(ContainerError::UnsupportedZip64);
        }

        let safe_name = super::normalize_entry_name(name)?;

        if is_unix_symlink(record) {
            return Err(ContainerError::SymlinkEntryUnsupported {
                index,
                name: record.name.clone(),
            });
        }

        let declared = u64::from(record.uncompressed);
        if declared > limits.max_entry_bytes {
            return Err(ContainerError::EntryTooLarge {
                declared,
                max: limits.max_entry_bytes,
            });
        }

        let located = verify_local_header_and_locate_data(bytes, record, &safe_name, cd_start)?;
        let actual = located.data.len() as u64;
        if actual > limits.max_entry_bytes {
            return Err(ContainerError::EntryActualTooLarge {
                actual,
                max: limits.max_entry_bytes,
            });
        }
        actual_total += actual;
        if actual_total > limits.max_total_bytes {
            return Err(ContainerError::ArchiveTooLarge {
                actual: actual_total,
                max: limits.max_total_bytes,
            });
        }
        let archive_bytes = bytes.len() as u64;
        if ratio_exceeded(actual_total, archive_bytes, limits.max_ratio) {
            return Err(ContainerError::ExpansionRatioExceeded {
                uncompressed: actual_total,
                compressed: archive_bytes,
                max_ratio: limits.max_ratio,
            });
        }
        register_data_span(&mut data_spans, &located, index)?;
        if record.compressed != record.uncompressed {
            return Err(ContainerError::StoredSizeMismatch {
                index,
                name: record.name.clone(),
                compressed: record.compressed,
                uncompressed: record.uncompressed,
            });
        }

        let is_duplicate = !seen.insert(safe_name.to_ascii_lowercase());
        let want_sha = sha256_prefix.is_some_and(|prefix| safe_name.starts_with(prefix));
        hash_items.push((located.data, want_sha));
        validated.push(ValidatedEntry {
            index,
            raw_name: record.name.as_str(),
            safe_name,
            expected_crc: record.crc,
            data: located.data,
            is_duplicate,
        });
    }

    let checks = compute_crc32_and_sha256_batch(&hash_items, actual_total);
    let mut entries: Vec<BorrowedZipEntry<'a>> = Vec::with_capacity(validated.len());
    for (item, (actual_crc, sha256)) in validated.into_iter().zip(checks) {
        if actual_crc != item.expected_crc {
            return Err(ContainerError::CrcMismatch {
                index: item.index,
                name: item.raw_name.to_owned(),
                declared: item.expected_crc,
                actual: actual_crc,
            });
        }
        if item.is_duplicate {
            return Err(ContainerError::DuplicateEntryName {
                name: item.safe_name,
            });
        }
        entries.push(BorrowedZipEntry {
            name: item.safe_name,
            data: item.data,
            sha256,
        });
    }

    Ok(entries)
}

/// 读取并校验一个 `.yeban` 容器，应用 `MUST-GATE-006` / `MUST-GATE-007` 两条防御。
pub(crate) fn read_zip(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<Vec<ContainerEntry>, ContainerError> {
    match read_zip_borrowed(bytes, limits, None) {
        Ok(borrowed) => Ok(borrowed
            .into_iter()
            .map(|entry| ContainerEntry {
                name: entry.name,
                data: entry.data.to_vec(),
            })
            .collect()),
        Err(ContainerError::UnsupportedCompression { method, .. }) if method == METHOD_DEFLATE => {
            let mut cursor = std::io::Cursor::new(bytes);
            read_zip_from_reader(&mut cursor, limits)
        }
        Err(err) => Err(err),
    }
}

/// 只取出 `project.json` 的归档探针：完整执行结构 / 安全判定，但**不复制任何
pub(crate) fn read_project_json_without_assets(
    bytes: &[u8],
    limits: &ContainerLimits,
) -> Result<Vec<u8>, ContainerError> {
    let eocd = find_eocd(bytes)?;
    let mut tail = Reader::new(bytes, eocd);
    let _signature = tail.u32()?;
    let disk_number = tail.u16()?;
    let central_disk = tail.u16()?;
    let entries_on_disk = tail.u16()?;
    let total_entries = tail.u16()?;
    let central_size = tail.u32()?;
    let central_offset = tail.u32()?;
    let _comment_len = tail.u16()?;

    if disk_number != 0 || central_disk != 0 || entries_on_disk != total_entries {
        return Err(ContainerError::UnsupportedMultiDisk);
    }
    if total_entries == ZIP64_SENTINEL_U16
        || central_size == ZIP64_SENTINEL_U32
        || central_offset == ZIP64_SENTINEL_U32
    {
        return Err(ContainerError::UnsupportedZip64);
    }

    let count = usize::from(total_entries);
    if count > limits.max_entries {
        return Err(ContainerError::TooManyEntries {
            found: count,
            max: limits.max_entries,
        });
    }

    let cd_start = central_offset as usize;
    let cd_len = central_size as usize;
    let cd_end = cd_start
        .checked_add(cd_len)
        .ok_or(ContainerError::CentralDirectoryOutOfBounds)?;
    if cd_end > eocd {
        return Err(ContainerError::CentralDirectoryOutOfBounds);
    }

    let records = parse_central_directory(bytes, cd_start, cd_end, count)?;

    let mut project_json: Option<Vec<u8>> = None;
    let mut has_history_dag = false;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut data_spans: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
    let mut actual_total: u64 = 0;

    for record in &records {
        let index = record.index;
        let name = record.name.as_str();

        if record.method != METHOD_STORED {
            return Err(ContainerError::UnsupportedCompression {
                index,
                method: record.method,
            });
        }
        if record.flags & FLAG_ENCRYPTED != 0 {
            return Err(ContainerError::EncryptedEntryUnsupported {
                index,
                name: record.name.clone(),
            });
        }
        if record.flags & FLAG_DATA_DESCRIPTOR != 0 {
            return Err(ContainerError::UnsupportedDataDescriptor { index });
        }
        if record.compressed == ZIP64_SENTINEL_U32
            || record.uncompressed == ZIP64_SENTINEL_U32
            || record.local_header_offset == ZIP64_SENTINEL_U32
        {
            return Err(ContainerError::UnsupportedZip64);
        }

        let safe_name = super::normalize_entry_name(name)?;
        if is_unix_symlink(record) {
            return Err(ContainerError::SymlinkEntryUnsupported {
                index,
                name: record.name.clone(),
            });
        }
        let declared = u64::from(record.uncompressed);
        if declared > limits.max_entry_bytes {
            return Err(ContainerError::EntryTooLarge {
                declared,
                max: limits.max_entry_bytes,
            });
        }

        let located = verify_local_header_and_locate_data(bytes, record, &safe_name, cd_start)?;
        let actual = located.data.len() as u64;
        if actual > limits.max_entry_bytes {
            return Err(ContainerError::EntryActualTooLarge {
                actual,
                max: limits.max_entry_bytes,
            });
        }
        actual_total += actual;
        if actual_total > limits.max_total_bytes {
            return Err(ContainerError::ArchiveTooLarge {
                actual: actual_total,
                max: limits.max_total_bytes,
            });
        }
        let archive_bytes = bytes.len() as u64;
        if ratio_exceeded(actual_total, archive_bytes, limits.max_ratio) {
            return Err(ContainerError::ExpansionRatioExceeded {
                uncompressed: actual_total,
                compressed: archive_bytes,
                max_ratio: limits.max_ratio,
            });
        }
        register_data_span(&mut data_spans, &located, index)?;
        if record.compressed != record.uncompressed {
            return Err(ContainerError::StoredSizeMismatch {
                index,
                name: record.name.clone(),
                compressed: record.compressed,
                uncompressed: record.uncompressed,
            });
        }
        let actual_crc = crc32(located.data);
        if actual_crc != record.crc {
            return Err(ContainerError::CrcMismatch {
                index,
                name: record.name.clone(),
                declared: record.crc,
                actual: actual_crc,
            });
        }
        if !seen.insert(safe_name.to_ascii_lowercase()) {
            return Err(ContainerError::DuplicateEntryName { name: safe_name });
        }

        if safe_name == super::PROJECT_JSON_NAME {
            project_json = Some(located.data.to_vec());
        } else if safe_name == super::HISTORY_DAG_NAME {
            has_history_dag = true;
        }
    }

    let project_json = project_json.ok_or(ContainerError::MissingProjectJson)?;
    if !has_history_dag {
        return Err(ContainerError::MissingHistoryDag);
    }
    Ok(project_json)
}

/// 该记录是否声明为 Unix 符号链接。
fn is_unix_symlink(record: &CentralRecord) -> bool {
    let host = record.version_made_by >> 8;
    if host != 3 {
        return false;
    }
    (record.external_attributes >> 16) & UNIX_S_IFMT == UNIX_S_IFLNK
}

/// 校验 local header 与 central directory 完全一致，并返回条目数据切片及区间。
fn verify_local_header_and_locate_data<'a>(
    bytes: &'a [u8],
    record: &CentralRecord,
    safe_name: &str,
    central_start: usize,
) -> Result<LocatedData<'a>, ContainerError> {
    let index = record.index;
    let start = record.local_header_offset as usize;
    if start
        .checked_add(LOCAL_HEADER_LEN)
        .is_none_or(|end| end > bytes.len())
    {
        return Err(ContainerError::LocalHeaderOutOfBounds { index });
    }
    let mut reader = Reader::new(bytes, start);
    let signature = reader.u32()?;
    if signature != LOCAL_FILE_HEADER_SIGNATURE {
        return Err(ContainerError::BadLocalHeaderSignature {
            index,
            found: signature,
        });
    }
    let _version_needed = reader.u16()?;
    let flags = reader.u16()?;
    let method = reader.u16()?;
    let _time = reader.u16()?;
    let _date = reader.u16()?;
    let crc = reader.u32()?;
    let compressed = reader.u32()?;
    let uncompressed = reader.u32()?;
    let name_len = usize::from(reader.u16()?);
    let extra_len = usize::from(reader.u16()?);
    if reader
        .pos
        .checked_add(name_len + extra_len)
        .is_none_or(|end| end > bytes.len())
    {
        return Err(ContainerError::LocalHeaderOutOfBounds { index });
    }
    let local_name = reader.take(name_len)?;
    let _extra = reader.take(extra_len)?;

    if flags != record.flags
        || method != record.method
        || crc != record.crc
        || compressed != record.compressed
        || uncompressed != record.uncompressed
        || local_name != record.name.as_bytes()
        || local_name != safe_name.as_bytes()
    {
        return Err(ContainerError::LocalCentralMismatch {
            index,
            name: record.name.clone(),
        });
    }

    let data_start = reader.pos;
    let data_end = data_start
        .checked_add(record.compressed as usize)
        .ok_or(ContainerError::TruncatedEntryData { index })?;
    if data_end > central_start {
        return Err(ContainerError::EntryDataPastCentralDirectory {
            index,
            data_end,
            central_start,
        });
    }
    let data = bytes
        .get(data_start..data_end)
        .ok_or(ContainerError::TruncatedEntryData { index })?;
    Ok(LocatedData {
        data,
        start,
        end: data_end,
    })
}

/// 登记一个条目的 `[local_start, data_end)` 区段，并拒绝它与已登记区间的任意重叠。
fn register_data_span(
    spans: &mut BTreeMap<usize, (usize, usize)>,
    located: &LocatedData<'_>,
    index: usize,
) -> Result<(), ContainerError> {
    let start = located.start;
    let end = located.end;

    if let Some((_, first_index)) = spans.get(&start) {
        return Err(ContainerError::EntryDataOverlap {
            first_index: *first_index,
            second_index: index,
            offset: start,
        });
    }
    if let Some((_, (prev_end, prev_index))) = spans.range(..start).next_back()
        && *prev_end > start
    {
        return Err(ContainerError::EntryDataOverlap {
            first_index: *prev_index,
            second_index: index,
            offset: start,
        });
    }
    if let Some((next_start, (_, next_index))) = spans.range(start..).next()
        && end > *next_start
    {
        return Err(ContainerError::EntryDataOverlap {
            first_index: *next_index,
            second_index: index,
            offset: *next_start,
        });
    }

    spans.insert(start, (end, index));
    Ok(())
}

/// 累计膨胀比率是否超过上限。
fn ratio_exceeded(uncompressed: u64, compressed: u64, max_ratio: u64) -> bool {
    if compressed == 0 {
        return uncompressed > 0;
    }
    uncompressed > compressed.saturating_mul(max_ratio)
}

/// 依据文件头魔数判断载荷是否已是高熵压缩格式（FLAC/OGG/PNG/JPEG/MP3/MP4/ZIP/GZIP/ZSTD/WebP），
/// 对此类条目直接走 `STORED`，避免对数百 MB 音频资产白跑 `DeflateEncoder` 并分配临时大缓冲。
fn is_already_compressed_payload(raw: &[u8]) -> bool {
    if raw.len() < 4 {
        return false;
    }
    let head4 = &raw[..4];
    if head4 == b"fLaC"
        || head4 == b"OggS"
        || head4 == b"PK\x03\x04"
        || head4 == b"\x28\xb5\x2f\xfd"
    {
        return true;
    }
    if raw.starts_with(b"\x89PNG\r\n\x1a\n")
        || raw.starts_with(b"\xFF\xD8\xFF")
        || raw.starts_with(b"ID3")
        || raw.starts_with(b"\x1F\x8B")
    {
        return true;
    }
    if raw.len() >= 12 && head4 == b"RIFF" && &raw[8..12] == b"WEBP" {
        return true;
    }
    if raw.len() >= 8 && &raw[4..8] == b"ftyp" {
        return true;
    }
    // Raw MP3 frame sync (MPEG audio frame header without ID3 tag)
    raw[0] == 0xFF && (raw[1] & 0xE0) == 0xE0 && (raw[1] & 0x06) != 0 && (raw[2] & 0xF0) != 0xF0
}

fn prepare_deflate_entry(raw: &[u8]) -> (u32, Option<Vec<u8>>) {
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write as _;

    let crc = crc32(raw);
    if raw.len() <= 64 || is_already_compressed_payload(raw) {
        return (crc, None);
    }
    let mut deflated_buf: Vec<u8> = Vec::with_capacity(raw.len() / 2);
    let ok = {
        let mut enc = DeflateEncoder::new(&mut deflated_buf, Compression::fast());
        enc.write_all(raw).is_ok() && enc.finish().is_ok()
    };
    if ok && deflated_buf.len() < raw.len() {
        (crc, Some(deflated_buf))
    } else {
        (crc, None)
    }
}

/// 将条目流式写入 ZIP（可压缩条目自动并发 `DEFLATE`，已压缩音频/图像直接 `STORED`），
/// 不在内存中拼接整包字节缓冲，返回写出的总字节数。
pub(crate) fn write_zip_deflate_to<W: std::io::Write>(
    entries: &[ContainerEntry],
    writer: &mut W,
) -> Result<usize, ContainerError> {
    super::check_container_limits(
        entries.len(),
        entries.iter().map(|e| e.data.len() as u64),
        &super::ContainerLimits::default(),
    )?;

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut normalized: Vec<(String, &[u8])> = Vec::with_capacity(entries.len());
    let mut total_raw_bytes: u64 = 0;
    for entry in entries {
        let name = super::normalize_entry_name(&entry.name)?;
        let key = name.to_ascii_lowercase();
        if !seen.insert(key) {
            return Err(ContainerError::DuplicateEntryName { name });
        }
        total_raw_bytes = total_raw_bytes.saturating_add(entry.data.len() as u64);
        normalized.push((name, entry.data.as_slice()));
    }
    normalized.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

    let prepared: Vec<(u32, Option<Vec<u8>>)> =
        if normalized.len() <= 1 || total_raw_bytes < PARALLEL_CRC_MIN_BYTES {
            normalized
                .iter()
                .map(|(_, raw)| prepare_deflate_entry(raw))
                .collect()
        } else {
            let workers = std::thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(1)
                .min(MAX_CONTAINER_WORKERS)
                .min(normalized.len());
            if workers <= 1 {
                normalized
                    .iter()
                    .map(|(_, raw)| prepare_deflate_entry(raw))
                    .collect()
            } else {
                let next = AtomicUsize::new(0);
                let mut results: Vec<(u32, Option<Vec<u8>>)> =
                    (0..normalized.len()).map(|_| (0u32, None)).collect();
                std::thread::scope(|scope| {
                    let mut handles = Vec::with_capacity(workers - 1);
                    for _ in 1..workers {
                        handles.push(scope.spawn(|| {
                            let mut local = Vec::new();
                            loop {
                                let index = next.fetch_add(1, Ordering::Relaxed);
                                if index >= normalized.len() {
                                    break;
                                }
                                local.push((index, prepare_deflate_entry(normalized[index].1)));
                            }
                            local
                        }));
                    }
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= normalized.len() {
                            break;
                        }
                        results[index] = prepare_deflate_entry(normalized[index].1);
                    }
                    for handle in handles {
                        if let Ok(local) = handle.join() {
                            for (index, value) in local {
                                results[index] = value;
                            }
                        }
                    }
                });
                results
            }
        };

    let mut central: Vec<u8> = Vec::new();
    let mut offset: u64 = 0;

    for ((name, raw), (crc, deflated_buf)) in normalized.iter().zip(prepared.iter()) {
        let name_bytes = name.as_bytes();
        let name_len =
            u16::try_from(name_bytes.len()).map_err(|_| ContainerError::EntryNameTooLong {
                len: name_bytes.len(),
                max: usize::from(u16::MAX),
            })?;
        let uncompressed_size =
            u32::try_from(raw.len()).map_err(|_| ContainerError::EntryTooLarge {
                declared: raw.len() as u64,
                max: u64::from(u32::MAX),
            })?;
        let crc = *crc;
        let (method, payload): (u16, &[u8]) = match deflated_buf {
            Some(buf) => (METHOD_DEFLATE, buf.as_slice()),
            None => (METHOD_STORED, *raw),
        };

        let compressed_size =
            u32::try_from(payload.len()).map_err(|_| ContainerError::EntryTooLarge {
                declared: payload.len() as u64,
                max: u64::from(u32::MAX),
            })?;
        let local_offset = u32::try_from(offset).map_err(|_| ContainerError::UnsupportedZip64)?;

        let mut local_hdr = [0u8; LOCAL_HEADER_LEN];
        local_hdr[0..4].copy_from_slice(&LOCAL_FILE_HEADER_SIGNATURE.to_le_bytes());
        local_hdr[4..6].copy_from_slice(&VERSION_NEEDED.to_le_bytes());
        local_hdr[6..8].copy_from_slice(&FLAG_UTF8.to_le_bytes());
        local_hdr[8..10].copy_from_slice(&method.to_le_bytes());
        local_hdr[10..12].copy_from_slice(&DOS_TIME.to_le_bytes());
        local_hdr[12..14].copy_from_slice(&DOS_DATE.to_le_bytes());
        local_hdr[14..18].copy_from_slice(&crc.to_le_bytes());
        local_hdr[18..22].copy_from_slice(&compressed_size.to_le_bytes());
        local_hdr[22..26].copy_from_slice(&uncompressed_size.to_le_bytes());
        local_hdr[26..28].copy_from_slice(&name_len.to_le_bytes());
        local_hdr[28..30].copy_from_slice(&0u16.to_le_bytes());

        writer
            .write_all(&local_hdr)
            .and_then(|()| writer.write_all(name_bytes))
            .and_then(|()| writer.write_all(payload))
            .map_err(|_| ContainerError::TruncatedArchive)?;

        central.extend_from_slice(&CENTRAL_DIRECTORY_SIGNATURE.to_le_bytes());
        central.extend_from_slice(&VERSION_MADE_BY_UNIX.to_le_bytes());
        central.extend_from_slice(&VERSION_NEEDED.to_le_bytes());
        central.extend_from_slice(&FLAG_UTF8.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&DOS_TIME.to_le_bytes());
        central.extend_from_slice(&DOS_DATE.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&compressed_size.to_le_bytes());
        central.extend_from_slice(&uncompressed_size.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&UNIX_MODE_REGULAR_FILE.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);

        offset = offset
            .checked_add(LOCAL_HEADER_LEN as u64 + name_bytes.len() as u64 + payload.len() as u64)
            .ok_or(ContainerError::UnsupportedZip64)?;
    }

    let cd_offset = u32::try_from(offset).map_err(|_| ContainerError::UnsupportedZip64)?;
    let cd_size = u32::try_from(central.len()).map_err(|_| ContainerError::UnsupportedZip64)?;
    let entry_count =
        u16::try_from(normalized.len()).map_err(|_| ContainerError::TooManyEntries {
            found: normalized.len(),
            max: usize::from(u16::MAX),
        })?;

    let mut eocd = [0u8; EOCD_LEN];
    eocd[0..4].copy_from_slice(&EOCD_SIGNATURE.to_le_bytes());
    eocd[4..6].copy_from_slice(&0u16.to_le_bytes());
    eocd[6..8].copy_from_slice(&0u16.to_le_bytes());
    eocd[8..10].copy_from_slice(&entry_count.to_le_bytes());
    eocd[10..12].copy_from_slice(&entry_count.to_le_bytes());
    eocd[12..16].copy_from_slice(&cd_size.to_le_bytes());
    eocd[16..20].copy_from_slice(&cd_offset.to_le_bytes());
    eocd[20..22].copy_from_slice(&0u16.to_le_bytes());

    writer
        .write_all(&central)
        .and_then(|()| writer.write_all(&eocd))
        .map_err(|_| ContainerError::TruncatedArchive)?;

    let total = offset
        .checked_add(central.len() as u64 + EOCD_LEN as u64)
        .ok_or(ContainerError::UnsupportedZip64)?;
    usize::try_from(total).map_err(|_| ContainerError::UnsupportedZip64)
}

/// 从任意 `Read + Seek` 流式读取 `.yeban` 容器（同时支持 `STORED` 与 `DEFLATE`），
/// 严格执行单条/总量/膨胀比/CRC32 校验。
pub(crate) fn read_zip_from_reader<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
    limits: &ContainerLimits,
) -> Result<Vec<ContainerEntry>, ContainerError> {
    use flate2::read::DeflateDecoder;
    use std::io::{Read as _, SeekFrom};

    let archive_len = reader
        .seek(SeekFrom::End(0))
        .map_err(|_| ContainerError::TruncatedArchive)?;
    if archive_len < EOCD_LEN as u64 {
        return Err(ContainerError::EocdNotFound);
    }

    let tail_len = archive_len.min(EOCD_LEN as u64 + 65_535);
    let tail_start = archive_len - tail_len;
    reader
        .seek(SeekFrom::Start(tail_start))
        .map_err(|_| ContainerError::TruncatedArchive)?;
    let mut tail_buf = vec![0u8; tail_len as usize];
    reader
        .read_exact(&mut tail_buf)
        .map_err(|_| ContainerError::TruncatedArchive)?;

    let eocd_rel = find_eocd(&tail_buf)?;
    let mut eocd_reader = Reader::new(&tail_buf, eocd_rel);
    let _sig = eocd_reader.u32()?;
    let disk_number = eocd_reader.u16()?;
    let central_disk = eocd_reader.u16()?;
    let entries_on_disk = eocd_reader.u16()?;
    let total_entries = eocd_reader.u16()?;
    let central_size = eocd_reader.u32()?;
    let central_offset = eocd_reader.u32()?;
    if disk_number != 0 || central_disk != 0 || entries_on_disk != total_entries {
        return Err(ContainerError::UnsupportedMultiDisk);
    }
    if total_entries == u16::MAX
        || central_size == ZIP64_SENTINEL_U32
        || central_offset == ZIP64_SENTINEL_U32
    {
        return Err(ContainerError::UnsupportedZip64);
    }
    let count = usize::from(total_entries);
    if count > limits.max_entries {
        return Err(ContainerError::TooManyEntries {
            found: count,
            max: limits.max_entries,
        });
    }
    let cd_start = u64::from(central_offset);
    let cd_end = cd_start
        .checked_add(u64::from(central_size))
        .ok_or(ContainerError::CentralDirectoryOutOfBounds)?;
    if cd_end > tail_start + eocd_rel as u64 {
        return Err(ContainerError::CentralDirectoryOutOfBounds);
    }

    reader
        .seek(SeekFrom::Start(cd_start))
        .map_err(|_| ContainerError::TruncatedArchive)?;
    let mut cd_buf = vec![0u8; central_size as usize];
    reader
        .read_exact(&mut cd_buf)
        .map_err(|_| ContainerError::TruncatedArchive)?;
    let records = parse_central_directory(&cd_buf, 0, cd_buf.len(), count)?;

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut actual_total: u64 = 0;
    let mut out: Vec<ContainerEntry> = Vec::with_capacity(records.len());

    for record in &records {
        let index = record.index;
        if record.method != METHOD_STORED && record.method != METHOD_DEFLATE {
            return Err(ContainerError::UnsupportedCompression {
                index,
                method: record.method,
            });
        }
        if record.flags & FLAG_ENCRYPTED != 0 {
            return Err(ContainerError::EncryptedEntryUnsupported {
                index,
                name: record.name.clone(),
            });
        }
        if record.flags & FLAG_DATA_DESCRIPTOR != 0 {
            return Err(ContainerError::UnsupportedDataDescriptor { index });
        }
        if record.compressed == ZIP64_SENTINEL_U32
            || record.uncompressed == ZIP64_SENTINEL_U32
            || record.local_header_offset == ZIP64_SENTINEL_U32
        {
            return Err(ContainerError::UnsupportedZip64);
        }
        let safe_name = super::normalize_entry_name(&record.name)?;
        if is_unix_symlink(record) {
            return Err(ContainerError::SymlinkEntryUnsupported {
                index,
                name: record.name.clone(),
            });
        }
        let declared = u64::from(record.uncompressed);
        if declared > limits.max_entry_bytes {
            return Err(ContainerError::EntryTooLarge {
                declared,
                max: limits.max_entry_bytes,
            });
        }
        if record.method == METHOD_STORED && record.compressed != record.uncompressed {
            return Err(ContainerError::StoredSizeMismatch {
                index,
                name: record.name.clone(),
                compressed: record.compressed,
                uncompressed: record.uncompressed,
            });
        }

        let local_offset = u64::from(record.local_header_offset);
        if local_offset + LOCAL_HEADER_LEN as u64 > cd_start {
            return Err(ContainerError::LocalHeaderOutOfBounds { index });
        }
        reader
            .seek(SeekFrom::Start(local_offset))
            .map_err(|_| ContainerError::TruncatedArchive)?;
        let mut lhdr = [0u8; LOCAL_HEADER_LEN];
        reader
            .read_exact(&mut lhdr)
            .map_err(|_| ContainerError::TruncatedArchive)?;
        let mut lr = Reader::new(&lhdr, 0);
        if lr.u32()? != LOCAL_FILE_HEADER_SIGNATURE {
            return Err(ContainerError::LocalHeaderOutOfBounds { index });
        }
        let _ver = lr.u16()?;
        let _lflags = lr.u16()?;
        let lmethod = lr.u16()?;
        let _ltime = lr.u16()?;
        let _ldate = lr.u16()?;
        let _lcrc = lr.u32()?;
        let _lcomp = lr.u32()?;
        let _luncomp = lr.u32()?;
        let lname_len = lr.u16()?;
        let lextra_len = lr.u16()?;
        if lmethod != record.method {
            return Err(ContainerError::LocalCentralMismatch {
                index,
                name: record.name.clone(),
            });
        }
        let data_start =
            local_offset + LOCAL_HEADER_LEN as u64 + u64::from(lname_len) + u64::from(lextra_len);
        let data_end = data_start + u64::from(record.compressed);
        if data_end > cd_start {
            return Err(ContainerError::TruncatedArchive);
        }
        reader
            .seek(SeekFrom::Start(data_start))
            .map_err(|_| ContainerError::TruncatedArchive)?;
        let mut raw_comp = vec![0u8; record.compressed as usize];
        reader
            .read_exact(&mut raw_comp)
            .map_err(|_| ContainerError::TruncatedArchive)?;

        let data = if record.method == METHOD_STORED {
            raw_comp
        } else {
            let mut decoder =
                DeflateDecoder::new(raw_comp.as_slice()).take(limits.max_entry_bytes + 1);
            let mut decoded = Vec::with_capacity(record.uncompressed.min(1024 * 1024) as usize);
            decoder
                .read_to_end(&mut decoded)
                .map_err(|_| ContainerError::TruncatedArchive)?;
            decoded
        };

        let actual = data.len() as u64;
        if actual > limits.max_entry_bytes {
            return Err(ContainerError::EntryActualTooLarge {
                actual,
                max: limits.max_entry_bytes,
            });
        }
        actual_total += actual;
        if actual_total > limits.max_total_bytes {
            return Err(ContainerError::ArchiveTooLarge {
                actual: actual_total,
                max: limits.max_total_bytes,
            });
        }
        if ratio_exceeded(actual_total, archive_len, limits.max_ratio) {
            return Err(ContainerError::ExpansionRatioExceeded {
                uncompressed: actual_total,
                compressed: archive_len,
                max_ratio: limits.max_ratio,
            });
        }
        let actual_crc = crc32(&data);
        if actual_crc != record.crc {
            return Err(ContainerError::CrcMismatch {
                index,
                name: record.name.clone(),
                declared: record.crc,
                actual: actual_crc,
            });
        }
        if !seen.insert(safe_name.to_ascii_lowercase()) {
            return Err(ContainerError::DuplicateEntryName { name: safe_name });
        }
        out.push(ContainerEntry {
            name: safe_name,
            data,
        });
    }

    Ok(out)
}

/// 流式读取并校验一个 `.yeban` 容器，条目数据直接读入各自的 owned 缓冲
/// （T-FIX-2020297）：与 [`read_zip_borrowed`] 同口径校验（本地头与中央目录
/// 全字段比对、数据区段重叠拒绝、CRC/SHA-256 并发批校验），但不要求调用方
/// 先把整包文件读成一份 `Vec<u8>`——大工程打开时资产字节只驻留一份，
/// 峰值不再是「整包 + 资产拷贝」双份。仅支持 `stored`（与 borrowed 路径
/// 一致；`deflate` 容器仍由 [`read_zip_from_reader`] 的通用入口处理）。
pub(crate) fn read_zip_owned_from_reader<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
    limits: &ContainerLimits,
    sha256_prefix: Option<&str>,
) -> Result<Vec<(ContainerEntry, Option<crate::ids::AssetHash>)>, ContainerError> {
    use std::io::SeekFrom;

    let archive_len = reader
        .seek(SeekFrom::End(0))
        .map_err(|_| ContainerError::TruncatedArchive)?;
    if archive_len < EOCD_LEN as u64 {
        return Err(ContainerError::EocdNotFound);
    }
    let tail_len = archive_len.min(EOCD_LEN as u64 + EOCD_MAX_COMMENT as u64);
    let tail_start = archive_len - tail_len;
    reader
        .seek(SeekFrom::Start(tail_start))
        .map_err(|_| ContainerError::TruncatedArchive)?;
    let mut tail_buf = vec![0u8; tail_len as usize];
    reader
        .read_exact(&mut tail_buf)
        .map_err(|_| ContainerError::TruncatedArchive)?;
    let eocd_rel = find_eocd(&tail_buf)?;
    let mut tail = Reader::new(&tail_buf, eocd_rel);
    let _signature = tail.u32()?;
    let disk_number = tail.u16()?;
    let central_disk = tail.u16()?;
    let entries_on_disk = tail.u16()?;
    let total_entries = tail.u16()?;
    let central_size = tail.u32()?;
    let central_offset = tail.u32()?;
    let _comment_len = tail.u16()?;
    if disk_number != 0 || central_disk != 0 || entries_on_disk != total_entries {
        return Err(ContainerError::UnsupportedMultiDisk);
    }
    if total_entries == ZIP64_SENTINEL_U16
        || central_size == ZIP64_SENTINEL_U32
        || central_offset == ZIP64_SENTINEL_U32
    {
        return Err(ContainerError::UnsupportedZip64);
    }
    let count = usize::from(total_entries);
    if count > limits.max_entries {
        return Err(ContainerError::TooManyEntries {
            found: count,
            max: limits.max_entries,
        });
    }
    let cd_start = u64::from(central_offset);
    let cd_end = cd_start
        .checked_add(u64::from(central_size))
        .ok_or(ContainerError::CentralDirectoryOutOfBounds)?;
    if cd_end > tail_start + eocd_rel as u64 {
        return Err(ContainerError::CentralDirectoryOutOfBounds);
    }
    reader
        .seek(SeekFrom::Start(cd_start))
        .map_err(|_| ContainerError::TruncatedArchive)?;
    let mut cd_buf = vec![0u8; central_size as usize];
    reader
        .read_exact(&mut cd_buf)
        .map_err(|_| ContainerError::TruncatedArchive)?;
    let records = parse_central_directory(&cd_buf, 0, cd_buf.len(), count)?;
    drop(cd_buf);
    drop(tail_buf);

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut data_spans: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
    let mut actual_total: u64 = 0;
    let mut validated: Vec<(usize, String, String, u32, bool, Vec<u8>)> =
        Vec::with_capacity(records.len());

    for record in &records {
        let index = record.index;
        if record.method != METHOD_STORED {
            return Err(ContainerError::UnsupportedCompression {
                index,
                method: record.method,
            });
        }
        if record.flags & FLAG_ENCRYPTED != 0 {
            return Err(ContainerError::EncryptedEntryUnsupported {
                index,
                name: record.name.clone(),
            });
        }
        if record.flags & FLAG_DATA_DESCRIPTOR != 0 {
            return Err(ContainerError::UnsupportedDataDescriptor { index });
        }
        if record.compressed == ZIP64_SENTINEL_U32
            || record.uncompressed == ZIP64_SENTINEL_U32
            || record.local_header_offset == ZIP64_SENTINEL_U32
        {
            return Err(ContainerError::UnsupportedZip64);
        }
        let safe_name = super::normalize_entry_name(&record.name)?;
        if is_unix_symlink(record) {
            return Err(ContainerError::SymlinkEntryUnsupported {
                index,
                name: record.name.clone(),
            });
        }
        let declared = u64::from(record.uncompressed);
        if declared > limits.max_entry_bytes {
            return Err(ContainerError::EntryTooLarge {
                declared,
                max: limits.max_entry_bytes,
            });
        }
        if record.compressed != record.uncompressed {
            return Err(ContainerError::StoredSizeMismatch {
                index,
                name: record.name.clone(),
                compressed: record.compressed,
                uncompressed: record.uncompressed,
            });
        }

        // 本地头全字段比对（与 borrowed 路径 verify_local_header_and_locate_data 同口径）。
        let local_offset = u64::from(record.local_header_offset);
        reader
            .seek(SeekFrom::Start(local_offset))
            .map_err(|_| ContainerError::TruncatedArchive)?;
        let mut lhdr = [0u8; LOCAL_HEADER_LEN];
        reader
            .read_exact(&mut lhdr)
            .map_err(|_| ContainerError::LocalHeaderOutOfBounds { index })?;
        let mut lr = Reader::new(&lhdr, 0);
        let signature = lr.u32()?;
        if signature != LOCAL_FILE_HEADER_SIGNATURE {
            return Err(ContainerError::BadLocalHeaderSignature {
                index,
                found: signature,
            });
        }
        let _version_needed = lr.u16()?;
        let flags = lr.u16()?;
        let method = lr.u16()?;
        let _time = lr.u16()?;
        let _date = lr.u16()?;
        let crc = lr.u32()?;
        let compressed = lr.u32()?;
        let uncompressed = lr.u32()?;
        let name_len = usize::from(lr.u16()?);
        let extra_len = usize::from(lr.u16()?);
        let mut name_extra = vec![0u8; name_len + extra_len];
        reader
            .read_exact(&mut name_extra)
            .map_err(|_| ContainerError::LocalHeaderOutOfBounds { index })?;
        let local_name = &name_extra[..name_len];
        if flags != record.flags
            || method != record.method
            || crc != record.crc
            || compressed != record.compressed
            || uncompressed != record.uncompressed
            || local_name != record.name.as_bytes()
            || local_name != safe_name.as_bytes()
        {
            return Err(ContainerError::LocalCentralMismatch {
                index,
                name: record.name.clone(),
            });
        }
        let data_start =
            local_offset + LOCAL_HEADER_LEN as u64 + name_len as u64 + extra_len as u64;
        let data_end = data_start
            .checked_add(u64::from(record.compressed))
            .ok_or(ContainerError::TruncatedEntryData { index })?;
        if data_end > cd_start {
            return Err(ContainerError::EntryDataPastCentralDirectory {
                index,
                data_end: usize::try_from(data_end).unwrap_or(usize::MAX),
                central_start: usize::try_from(cd_start).unwrap_or(usize::MAX),
            });
        }
        let located = LocatedData {
            data: &[],
            start: usize::try_from(local_offset).unwrap_or(usize::MAX),
            end: usize::try_from(data_end).unwrap_or(usize::MAX),
        };
        register_data_span(&mut data_spans, &located, index)?;

        let actual = u64::from(record.compressed);
        if actual > limits.max_entry_bytes {
            return Err(ContainerError::EntryActualTooLarge {
                actual,
                max: limits.max_entry_bytes,
            });
        }
        actual_total += actual;
        if actual_total > limits.max_total_bytes {
            return Err(ContainerError::ArchiveTooLarge {
                actual: actual_total,
                max: limits.max_total_bytes,
            });
        }
        if ratio_exceeded(actual_total, archive_len, limits.max_ratio) {
            return Err(ContainerError::ExpansionRatioExceeded {
                uncompressed: actual_total,
                compressed: archive_len,
                max_ratio: limits.max_ratio,
            });
        }

        // 数据直接读入 owned 缓冲（精确容量，无倍增拷贝）；reader 已位于 data_start。
        let mut data = vec![0u8; record.compressed as usize];
        reader
            .read_exact(&mut data)
            .map_err(|_| ContainerError::TruncatedEntryData { index })?;
        let is_duplicate = !seen.insert(safe_name.to_ascii_lowercase());
        validated.push((
            index,
            record.name.clone(),
            safe_name,
            record.crc,
            is_duplicate,
            data,
        ));
    }

    let hash_items: Vec<(&[u8], bool)> = validated
        .iter()
        .map(|(_, _, safe_name, _, _, data)| {
            (
                data.as_slice(),
                sha256_prefix.is_some_and(|prefix| safe_name.starts_with(prefix)),
            )
        })
        .collect();
    let checks = compute_crc32_and_sha256_batch(&hash_items, actual_total);
    let mut entries: Vec<(ContainerEntry, Option<crate::ids::AssetHash>)> =
        Vec::with_capacity(validated.len());
    for ((index, raw_name, safe_name, expected_crc, is_duplicate, data), (actual_crc, sha256)) in
        validated.into_iter().zip(checks)
    {
        let _ = index;
        if actual_crc != expected_crc {
            return Err(ContainerError::CrcMismatch {
                index,
                name: raw_name,
                declared: expected_crc,
                actual: actual_crc,
            });
        }
        if is_duplicate {
            return Err(ContainerError::DuplicateEntryName { name: safe_name });
        }
        entries.push((
            ContainerEntry {
                name: safe_name,
                data,
            },
            sha256,
        ));
    }
    Ok(entries)
}

/// 流式探测工程容器并仅将 `project.json` 读入内存（非 `project.json` 条目通过 64 KiB 复用缓冲
/// 增量校验 CRC-32，避免模板扫描时把数百 MB 音频资产读入整包 `Vec<u8>`）。
pub(crate) fn read_project_json_without_assets_from_reader<R: std::io::Read + std::io::Seek>(
    reader: &mut R,
    limits: &ContainerLimits,
) -> Result<Vec<u8>, ContainerError> {
    use std::io::SeekFrom;

    let archive_len = reader
        .seek(SeekFrom::End(0))
        .map_err(|_| ContainerError::TruncatedArchive)?;
    if archive_len < EOCD_LEN as u64 {
        return Err(ContainerError::EocdNotFound);
    }

    let tail_len = archive_len.min(EOCD_LEN as u64 + 65_535);
    let tail_start = archive_len - tail_len;
    reader
        .seek(SeekFrom::Start(tail_start))
        .map_err(|_| ContainerError::TruncatedArchive)?;
    let mut tail_buf = vec![0u8; tail_len as usize];
    reader
        .read_exact(&mut tail_buf)
        .map_err(|_| ContainerError::TruncatedArchive)?;

    let eocd_rel = find_eocd(&tail_buf)?;
    let mut eocd_reader = Reader::new(&tail_buf, eocd_rel);
    let _sig = eocd_reader.u32()?;
    let disk_number = eocd_reader.u16()?;
    let central_disk = eocd_reader.u16()?;
    let entries_on_disk = eocd_reader.u16()?;
    let total_entries = eocd_reader.u16()?;
    let central_size = eocd_reader.u32()?;
    let central_offset = eocd_reader.u32()?;
    if disk_number != 0 || central_disk != 0 || entries_on_disk != total_entries {
        return Err(ContainerError::UnsupportedMultiDisk);
    }
    if total_entries == ZIP64_SENTINEL_U16
        || central_size == ZIP64_SENTINEL_U32
        || central_offset == ZIP64_SENTINEL_U32
    {
        return Err(ContainerError::UnsupportedZip64);
    }
    let count = usize::from(total_entries);
    if count > limits.max_entries {
        return Err(ContainerError::TooManyEntries {
            found: count,
            max: limits.max_entries,
        });
    }
    let cd_start = u64::from(central_offset);
    let cd_end = cd_start
        .checked_add(u64::from(central_size))
        .ok_or(ContainerError::CentralDirectoryOutOfBounds)?;
    if cd_end > tail_start + eocd_rel as u64 {
        return Err(ContainerError::CentralDirectoryOutOfBounds);
    }

    reader
        .seek(SeekFrom::Start(cd_start))
        .map_err(|_| ContainerError::TruncatedArchive)?;
    let mut cd_buf = vec![0u8; central_size as usize];
    reader
        .read_exact(&mut cd_buf)
        .map_err(|_| ContainerError::TruncatedArchive)?;
    let records = parse_central_directory(&cd_buf, 0, cd_buf.len(), count)?;

    let mut project_json: Option<Vec<u8>> = None;
    let mut has_history_dag = false;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut data_spans: BTreeMap<u64, (u64, usize)> = BTreeMap::new();
    let mut actual_total: u64 = 0;
    let mut stream_buf = vec![0u8; 64 * 1024];

    for record in &records {
        let index = record.index;
        if record.method != METHOD_STORED {
            return Err(ContainerError::UnsupportedCompression {
                index,
                method: record.method,
            });
        }
        if record.flags & FLAG_ENCRYPTED != 0 {
            return Err(ContainerError::EncryptedEntryUnsupported {
                index,
                name: record.name.clone(),
            });
        }
        if record.flags & FLAG_DATA_DESCRIPTOR != 0 {
            return Err(ContainerError::UnsupportedDataDescriptor { index });
        }
        if record.compressed == ZIP64_SENTINEL_U32
            || record.uncompressed == ZIP64_SENTINEL_U32
            || record.local_header_offset == ZIP64_SENTINEL_U32
        {
            return Err(ContainerError::UnsupportedZip64);
        }

        let safe_name = super::normalize_entry_name(&record.name)?;
        if is_unix_symlink(record) {
            return Err(ContainerError::SymlinkEntryUnsupported {
                index,
                name: record.name.clone(),
            });
        }
        let declared = u64::from(record.uncompressed);
        if declared > limits.max_entry_bytes {
            return Err(ContainerError::EntryTooLarge {
                declared,
                max: limits.max_entry_bytes,
            });
        }

        let local_offset = u64::from(record.local_header_offset);
        if local_offset
            .checked_add(LOCAL_HEADER_LEN as u64)
            .is_none_or(|end| end > archive_len)
        {
            return Err(ContainerError::LocalHeaderOutOfBounds { index });
        }
        reader
            .seek(SeekFrom::Start(local_offset))
            .map_err(|_| ContainerError::TruncatedArchive)?;
        let mut lhdr = [0u8; LOCAL_HEADER_LEN];
        reader
            .read_exact(&mut lhdr)
            .map_err(|_| ContainerError::TruncatedArchive)?;
        let mut lr = Reader::new(&lhdr, 0);
        let signature = lr.u32()?;
        if signature != LOCAL_FILE_HEADER_SIGNATURE {
            return Err(ContainerError::BadLocalHeaderSignature {
                index,
                found: signature,
            });
        }
        let _ver = lr.u16()?;
        let lflags = lr.u16()?;
        let lmethod = lr.u16()?;
        let _ltime = lr.u16()?;
        let _ldate = lr.u16()?;
        let lcrc = lr.u32()?;
        let lcomp = lr.u32()?;
        let luncomp = lr.u32()?;
        let lname_len = usize::from(lr.u16()?);
        let lextra_len = usize::from(lr.u16()?);
        let name_end = local_offset
            .checked_add(LOCAL_HEADER_LEN as u64 + lname_len as u64 + lextra_len as u64)
            .ok_or(ContainerError::LocalHeaderOutOfBounds { index })?;
        if name_end > archive_len {
            return Err(ContainerError::LocalHeaderOutOfBounds { index });
        }
        let mut lname_bytes = vec![0u8; lname_len];
        reader
            .read_exact(&mut lname_bytes)
            .map_err(|_| ContainerError::TruncatedArchive)?;
        if lflags != record.flags
            || lmethod != record.method
            || lcrc != record.crc
            || lcomp != record.compressed
            || luncomp != record.uncompressed
            || lname_bytes != record.name.as_bytes()
            || lname_bytes != safe_name.as_bytes()
        {
            return Err(ContainerError::LocalCentralMismatch {
                index,
                name: record.name.clone(),
            });
        }

        let data_start = name_end;
        let data_len = u64::from(record.compressed);
        let data_end = data_start
            .checked_add(data_len)
            .ok_or(ContainerError::TruncatedEntryData { index })?;
        if data_end > cd_start {
            return Err(ContainerError::EntryDataPastCentralDirectory {
                index,
                data_end: usize::try_from(data_end).unwrap_or(usize::MAX),
                central_start: usize::try_from(cd_start).unwrap_or(usize::MAX),
            });
        }
        if data_len > limits.max_entry_bytes {
            return Err(ContainerError::EntryActualTooLarge {
                actual: data_len,
                max: limits.max_entry_bytes,
            });
        }
        actual_total += data_len;
        if actual_total > limits.max_total_bytes {
            return Err(ContainerError::ArchiveTooLarge {
                actual: actual_total,
                max: limits.max_total_bytes,
            });
        }
        if ratio_exceeded(actual_total, archive_len, limits.max_ratio) {
            return Err(ContainerError::ExpansionRatioExceeded {
                uncompressed: actual_total,
                compressed: archive_len,
                max_ratio: limits.max_ratio,
            });
        }
        if let Some((_, first_index)) = data_spans.get(&local_offset) {
            return Err(ContainerError::EntryDataOverlap {
                first_index: *first_index,
                second_index: index,
                offset: usize::try_from(local_offset).unwrap_or(usize::MAX),
            });
        }
        if let Some((_, &(prev_end, prev_index))) = data_spans.range(..local_offset).next_back()
            && prev_end > local_offset
        {
            return Err(ContainerError::EntryDataOverlap {
                first_index: prev_index,
                second_index: index,
                offset: usize::try_from(local_offset).unwrap_or(usize::MAX),
            });
        }
        if let Some((&next_start, &(_, next_index))) = data_spans.range(local_offset..).next()
            && data_end > next_start
        {
            return Err(ContainerError::EntryDataOverlap {
                first_index: next_index,
                second_index: index,
                offset: usize::try_from(next_start).unwrap_or(usize::MAX),
            });
        }
        data_spans.insert(local_offset, (data_end, index));
        if record.compressed != record.uncompressed {
            return Err(ContainerError::StoredSizeMismatch {
                index,
                name: record.name.clone(),
                compressed: record.compressed,
                uncompressed: record.uncompressed,
            });
        }

        if lextra_len > 0 {
            reader
                .seek(SeekFrom::Start(data_start))
                .map_err(|_| ContainerError::TruncatedArchive)?;
        }
        let actual_crc = if safe_name == super::PROJECT_JSON_NAME {
            let mut data = vec![0u8; record.compressed as usize];
            reader
                .read_exact(&mut data)
                .map_err(|_| ContainerError::TruncatedArchive)?;
            let crc = crc32(&data);
            project_json = Some(data);
            crc
        } else {
            let mut rem = data_len;
            let mut crc_state = 0xFFFF_FFFFu32;
            while rem > 0 {
                let take = (rem as usize).min(stream_buf.len());
                reader
                    .read_exact(&mut stream_buf[..take])
                    .map_err(|_| ContainerError::TruncatedArchive)?;
                crc_state = crc32_update(crc_state, &stream_buf[..take]);
                rem -= take as u64;
            }
            crc_state ^ 0xFFFF_FFFFu32
        };
        if actual_crc != record.crc {
            return Err(ContainerError::CrcMismatch {
                index,
                name: record.name.clone(),
                declared: record.crc,
                actual: actual_crc,
            });
        }
        if !seen.insert(safe_name.to_ascii_lowercase()) {
            return Err(ContainerError::DuplicateEntryName { name: safe_name });
        }
        if safe_name == super::HISTORY_DAG_NAME {
            has_history_dag = true;
        }
    }

    let project_json = project_json.ok_or(ContainerError::MissingProjectJson)?;
    if !has_history_dag {
        return Err(ContainerError::MissingHistoryDag);
    }
    Ok(project_json)
}
