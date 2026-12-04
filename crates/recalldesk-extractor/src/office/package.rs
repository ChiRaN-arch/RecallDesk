use super::{OfficeError, Result, Work, add};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Cursor, Read},
};

#[derive(Debug)]
pub(crate) struct Entry {
    pub index: usize,
    pub size: u64,
    pub compressed: u64,
    crc: u32,
    method: u16,
    local: u64,
    central: u64,
}
pub(crate) struct Package<'a> {
    archive: zip::ZipArchive<Cursor<&'a [u8]>>,
    pub entries: BTreeMap<String, Entry>,
}

fn slice(bytes: &[u8], offset: usize, length: usize) -> Result<&[u8]> {
    bytes
        .get(offset..offset.checked_add(length).ok_or(OfficeError::Zip)?)
        .ok_or(OfficeError::Zip)
}
fn u16_at(bytes: &[u8], offset: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(
        slice(bytes, offset, 2)?
            .try_into()
            .map_err(|_| OfficeError::Zip)?,
    ))
}
fn u32_at(bytes: &[u8], offset: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(
        slice(bytes, offset, 4)?
            .try_into()
            .map_err(|_| OfficeError::Zip)?,
    ))
}
pub(crate) fn part_name(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 1024
        || !value.is_ascii()
        || value
            .bytes()
            .any(|b| b <= 32 || b >= 127 || b"\\:%?#<>|\"*".contains(&b))
        || value
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == ".." || c.ends_with('.') || c.ends_with(' '))
    {
        return Err(OfficeError::Path);
    }
    Ok(())
}
fn extra(mut bytes: &[u8]) -> Result<()> {
    while !bytes.is_empty() {
        let tag = u16_at(bytes, 0)?;
        let size = usize::from(u16_at(bytes, 2)?);
        // ZIP64, Unicode path aliases, and AES are outside this profile.
        if matches!(tag, 0x0001 | 0x0017 | 0x7075 | 0x9901) {
            return Err(OfficeError::Unsupported);
        }
        bytes = bytes
            .get(4..)
            .and_then(|b| b.get(size..))
            .ok_or(OfficeError::Zip)?;
    }
    Ok(())
}

impl<'a> Package<'a> {
    pub fn open(bytes: &'a [u8], work: &mut Work<'_>) -> Result<Self> {
        work.check()?;
        work.budget
            .reject_input_size(bytes.len() as u64)
            .map_err(|_| OfficeError::Limit)?;
        if bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]) {
            // CFB may contain either legacy Office or encrypted OOXML. Do not
            // guess which without a bounded compound-file parser.
            return Err(OfficeError::LegacyOrEncrypted);
        }
        // Preflight ZIP32 before ZipArchive allocates its central-directory map.
        // Exactly one EOCD, no SFX prefix, split disks, ZIP64, or trailing bytes.
        let low = bytes.len().saturating_sub(22 + 65535);
        let mut eocd = None;
        for offset in (low..bytes.len().saturating_sub(21)).rev() {
            if offset % 4096 == 0 {
                work.check()?;
            }
            if slice(bytes, offset, 4)? == b"PK\x05\x06"
                && offset + 22 + usize::from(u16_at(bytes, offset + 20)?) == bytes.len()
                && eocd.replace(offset).is_some()
            {
                return Err(OfficeError::Zip);
            }
        }
        let eocd = eocd.ok_or(OfficeError::Zip)?;
        let end = &bytes[eocd..];
        // ZipArchive performs its own backwards EOCD search and accepts some
        // trailing data. A second archive in a comment must never replace the
        // directory preflight validated, even before its map is allocated.
        let comment = slice(bytes, eocd + 22, usize::from(u16_at(end, 20)?))?;
        if comment
            .windows(4)
            .any(|v| matches!(v, b"PK\x05\x06" | b"PK\x06\x06" | b"PK\x06\x07"))
            || (eocd >= 20 && slice(bytes, eocd - 20, 4)? == b"PK\x06\x07")
        {
            return Err(OfficeError::Unsupported);
        }
        let count = u16_at(end, 10)?;
        if u16_at(end, 4)? != 0
            || u16_at(end, 6)? != 0
            || count != u16_at(end, 8)?
            || count == u16::MAX
        {
            return Err(OfficeError::Unsupported);
        }
        if u32::from(count) > work.budget.limits.max_archive_entries {
            return Err(OfficeError::Limit);
        }
        let central = u32_at(end, 16)? as usize;
        if central.checked_add(u32_at(end, 12)? as usize) != Some(eocd) {
            return Err(OfficeError::Zip);
        }
        let mut pos = central;
        let mut entries = BTreeMap::new();
        let mut folded = BTreeSet::new();
        let mut ranges = Vec::new();
        for index in 0..usize::from(count) {
            work.check()?;
            let header = slice(bytes, pos, 46)?;
            if &header[..4] != b"PK\x01\x02" {
                return Err(OfficeError::Zip);
            }
            let flags = u16_at(header, 8)?;
            if flags & (1 | 0x40 | 0x2000) != 0 {
                return Err(OfficeError::Encrypted);
            }
            if flags & !0x080e != 0 {
                return Err(OfficeError::Unsupported);
            }
            let method = u16_at(header, 10)?;
            if !matches!(method, 0 | 8)
                || !matches!(u16_at(header, 6)?, 10 | 20)
                || (method == 8 && u16_at(header, 6)? != 20)
                || (method == 0 && flags & 6 != 0)
            {
                return Err(OfficeError::Unsupported);
            }
            let compressed = u32_at(header, 20)?;
            let size = u32_at(header, 24)?;
            if compressed == u32::MAX || size == u32::MAX || u16_at(header, 34)? != 0 {
                return Err(OfficeError::Unsupported);
            }
            if u64::from(size) > work.budget.limits.max_archive_entry_bytes
                || u64::from(size)
                    > u64::from(compressed)
                        .checked_mul(u64::from(work.budget.limits.max_compression_ratio))
                        .ok_or(OfficeError::Limit)?
            {
                return Err(OfficeError::Limit);
            }
            let name_len = usize::from(u16_at(header, 28)?);
            let extra_len = usize::from(u16_at(header, 30)?);
            let comment_len = usize::from(u16_at(header, 32)?);
            let raw_name = slice(bytes, pos + 46, name_len)?;
            let name = std::str::from_utf8(raw_name).map_err(|_| OfficeError::Path)?;
            let canonical = name.strip_suffix('/').unwrap_or(name);
            part_name(canonical)?;
            if !folded.insert(canonical.to_ascii_lowercase()) {
                return Err(OfficeError::Path);
            }
            // Reject symlinks and other special Unix file types.
            let mode = (u32_at(header, 38)? >> 16) & 0xf000;
            if !matches!(mode, 0 | 0x8000 | 0x4000) || (mode == 0x4000 && !name.ends_with('/')) {
                return Err(OfficeError::Unsupported);
            }
            if name.ends_with('/') && (size != 0 || compressed != 0 || method != 0) {
                return Err(OfficeError::Zip);
            }
            extra(slice(bytes, pos + 46 + name_len, extra_len)?)?;
            let local = u32_at(header, 42)? as usize;
            let lh = slice(bytes, local, 30)?;
            if &lh[..4] != b"PK\x03\x04"
                || slice(lh, 4, 10)? != slice(header, 6, 10)?
                || usize::from(u16_at(lh, 26)?) != name_len
            {
                return Err(OfficeError::Zip);
            }
            if slice(bytes, local + 30, name_len)? != raw_name {
                return Err(OfficeError::Zip);
            }
            let le = usize::from(u16_at(lh, 28)?);
            extra(slice(bytes, local + 30 + name_len, le)?)?;
            let data = local
                .checked_add(30 + name_len + le)
                .ok_or(OfficeError::Zip)?;
            let mut data_end = data
                .checked_add(compressed as usize)
                .ok_or(OfficeError::Zip)?;
            if flags & 8 == 0 {
                if slice(lh, 14, 12)? != slice(header, 16, 12)? {
                    return Err(OfficeError::Zip);
                }
            } else {
                // Descriptor must agree with the central directory, with optional signature.
                if slice(bytes, data_end, 4)? == b"PK\x07\x08" {
                    data_end = data_end.checked_add(4).ok_or(OfficeError::Zip)?;
                }
                if slice(bytes, data_end, 12)? != slice(header, 16, 12)? {
                    return Err(OfficeError::Zip);
                }
                data_end = data_end.checked_add(12).ok_or(OfficeError::Zip)?;
                for (lo, ce) in [(14, 16), (18, 20), (22, 24)] {
                    let v = u32_at(lh, lo)?;
                    if v != 0 && v != u32_at(header, ce)? {
                        return Err(OfficeError::Zip);
                    }
                }
            }
            if data_end > central {
                return Err(OfficeError::Zip);
            }
            ranges.push((local, data_end));
            entries.insert(
                name.to_owned(),
                Entry {
                    index,
                    size: u64::from(size),
                    compressed: u64::from(compressed),
                    crc: u32_at(header, 16)?,
                    method,
                    local: local as u64,
                    central: pos as u64,
                },
            );
            pos = pos
                .checked_add(46 + name_len + extra_len + comment_len)
                .ok_or(OfficeError::Zip)?;
            if pos > eocd {
                return Err(OfficeError::Zip);
            }
        }
        if pos != eocd {
            return Err(OfficeError::Zip);
        }
        ranges.sort_unstable();
        let mut next = 0;
        for (start, end) in ranges {
            if start != next {
                return Err(OfficeError::Zip);
            }
            next = end;
        }
        if next != central {
            return Err(OfficeError::Zip);
        }
        // A file cannot also be a parent directory of another entry.
        let files: BTreeSet<_> = entries
            .keys()
            .filter(|n| !n.ends_with('/'))
            .map(|n| n.to_ascii_lowercase())
            .collect();
        let mut directories = BTreeMap::new();
        for name in entries.keys() {
            work.check()?;
            for (i, _) in name.match_indices('/') {
                let parent = &name[..i];
                let normalized = parent.to_ascii_lowercase();
                if files.contains(&normalized) {
                    return Err(OfficeError::Path);
                }
                if let Some(previous) = directories.insert(normalized, parent)
                    && previous != parent
                {
                    return Err(OfficeError::Path);
                }
            }
        }
        work.check()?;
        let archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| OfficeError::Zip)?;
        if archive.len() != entries.len() || archive.offset() != 0 || archive.comment() != comment {
            return Err(OfficeError::Zip);
        }
        Ok(Self { archive, entries })
    }

    pub fn read(&mut self, name: &str, work: &mut Work<'_>) -> Result<Vec<u8>> {
        work.check()?;
        let result = self.read_inner(name, work);
        if let Err(error) = result {
            work.failure = Some(error);
        }
        result
    }

    fn read_inner(&mut self, name: &str, work: &mut Work<'_>) -> Result<Vec<u8>> {
        work.check()?;
        let entry = self.entries.get(name).ok_or(OfficeError::Missing)?;
        let mut file = self
            .archive
            .by_index(entry.index)
            .map_err(|_| OfficeError::Zip)?;
        if file.name().map_err(|_| OfficeError::Zip)?.as_ref() != name
            || file.size() != entry.size
            || file.compressed_size() != entry.compressed
            || file.crc32() != entry.crc
            || file.header_start() != entry.local
            || file.central_header_start() != entry.central
            || file.compression()
                != if entry.method == 0 {
                    zip::CompressionMethod::Stored
                } else {
                    zip::CompressionMethod::Deflated
                }
        {
            return Err(OfficeError::Zip);
        }
        let ratio = entry
            .compressed
            .checked_mul(u64::from(work.budget.limits.max_compression_ratio))
            .ok_or(OfficeError::Limit)?;
        let mut output = Vec::new();
        let mut actual = 0u64;
        let mut buffer = [0u8; 4096];
        loop {
            work.check()?;
            // Read at most remaining allowance + one detection byte, never an
            // unrestricted read_to_end or a declared-size capacity reservation.
            let cap = work
                .budget
                .limits
                .max_archive_entry_bytes
                .min(entry.size)
                .min(ratio)
                .saturating_sub(actual)
                .min(
                    work.budget
                        .limits
                        .max_decompressed_bytes
                        .saturating_sub(work.decompressed),
                );
            let amount = usize::try_from(cap.min(4095) + 1).map_err(|_| OfficeError::Limit)?;
            let n = file
                .read(&mut buffer[..amount])
                .map_err(|_| OfficeError::Zip)?;
            if n == 0 {
                break;
            }
            add(
                &mut actual,
                n as u64,
                work.budget.limits.max_archive_entry_bytes.min(ratio),
            )?;
            add(
                &mut work.decompressed,
                n as u64,
                work.budget.limits.max_decompressed_bytes,
            )?;
            if actual > entry.size {
                return Err(OfficeError::Zip);
            }
            output.try_reserve(n).map_err(|_| OfficeError::Limit)?;
            output.extend_from_slice(&buffer[..n]);
        }
        if actual != entry.size {
            return Err(OfficeError::Zip);
        }
        work.check()?;
        Ok(output)
    }
}
