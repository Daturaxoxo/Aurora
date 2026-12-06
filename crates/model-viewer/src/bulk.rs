// Ported from CUE4Parse (Apache-2.0):
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Objects/FByteBulkDataHeader.cs
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Objects/TBulkData.cs

use anyhow::{Context, Result, bail, ensure};

use crate::archive::Reader;
use crate::package::Package;

const PAYLOAD_AT_END_OF_FILE: u32 = 1 << 0;
const SERIALIZE_COMPRESSED_ZLIB: u32 = 1 << 1;
const COMPRESSED_LZO: u32 = 1 << 4;
const UNUSED: u32 = 1 << 5;
const FORCE_INLINE_PAYLOAD: u32 = 1 << 6;
const PAYLOAD_IN_SEPARATE_FILE: u32 = 1 << 8;
const OPTIONAL_PAYLOAD: u32 = 1 << 11;
const MEMORY_MAPPED_PAYLOAD: u32 = 1 << 12;
const SIZE_64BIT: u32 = 1 << 13;
const DUPLICATE_NON_OPTIONAL_PAYLOAD: u32 = 1 << 14;
const BAD_DATA_VERSION: u32 = 1 << 15;
const NO_OFFSET_FIX_UP: u32 = 1 << 16;

struct Header {
    flags: u32,
    size: u64,
    offset: i64,
}

fn read_header(pkg: &Package, r: &mut Reader) -> Result<Header> {
    if !pkg.header.data_resources.is_empty() {
        let index = r.i32()?;
        let res = usize::try_from(index)
            .ok()
            .and_then(|i| pkg.header.data_resources.get(i))
            .with_context(|| {
                format!(
                    "bulk data resource index {index} out of range ({} resources)",
                    pkg.header.data_resources.len()
                )
            })?;
        ensure!(
            res.serial_size >= 0,
            "negative bulk data size {}",
            res.serial_size
        );
        return Ok(Header {
            flags: res.legacy_bulk_data_flags,
            size: res.serial_size as u64,
            offset: res.serial_offset,
        });
    }
    let mut flags = r.u32()?;
    let wide = flags & SIZE_64BIT != 0;
    let _element_count = if wide { r.i64()? } else { i64::from(r.i32()?) };
    let size = if wide { r.u64()? } else { u64::from(r.u32()?) };
    let mut offset = r.i64()?;
    if flags & NO_OFFSET_FIX_UP == 0 {
        offset = offset
            .checked_add(pkg.header.bulk_data_start_offset)
            .context("bulk data offset overflow")?;
    }
    if flags & BAD_DATA_VERSION != 0 {
        r.skip(2)?;
        flags &= !BAD_DATA_VERSION;
    }
    if flags & DUPLICATE_NON_OPTIONAL_PAYLOAD != 0 {
        r.skip(4 + if wide { 8 } else { 4 } + 8)?;
    }
    Ok(Header {
        flags,
        size,
        offset,
    })
}

fn slice<'a>(data: &'a [u8], offset: i64, size: u64, what: &str) -> Result<&'a [u8]> {
    let start =
        usize::try_from(offset).with_context(|| format!("negative {what} offset {offset}"))?;
    let len = usize::try_from(size).context("bulk data size overflow")?;
    if data.len() == len {
        return Ok(data);
    }
    start
        .checked_add(len)
        .and_then(|end| data.get(start..end))
        .with_context(|| format!("{what} payload {start}+{len} exceeds {} bytes", data.len()))
}

pub fn read<'a>(pkg: &'a Package, r: &mut Reader<'a>) -> Result<&'a [u8]> {
    let h = read_header(pkg, r)?;
    if h.size == 0 || h.flags & UNUSED != 0 {
        return Ok(&[]);
    }
    if h.flags & (SERIALIZE_COMPRESSED_ZLIB | COMPRESSED_LZO) != 0 {
        bail!(
            "compressed bulk data (flags {:#x}) is not supported",
            h.flags
        );
    }
    if h.flags & FORCE_INLINE_PAYLOAD != 0 {
        let len = usize::try_from(h.size).context("bulk data size overflow")?;
        return r.bytes(len);
    }
    if h.flags & OPTIONAL_PAYLOAD != 0 {
        let data = pkg
            .uptnl
            .as_deref()
            .context("bulk data is in the optional payload (.uptnl), which is not available")?;
        return slice(data, h.offset, h.size, ".uptnl");
    }
    if h.flags & PAYLOAD_IN_SEPARATE_FILE != 0 {
        if h.flags & MEMORY_MAPPED_PAYLOAD != 0 {
            bail!("bulk data is in a memory-mapped payload (.m.ubulk), which is not supported");
        }
        let data = pkg
            .ubulk
            .as_deref()
            .context("bulk data is in a separate payload (.ubulk), which is not available")?;
        return slice(data, h.offset, h.size, ".ubulk");
    }
    if h.flags & PAYLOAD_AT_END_OF_FILE != 0 {
        return slice(&pkg.data, h.offset, h.size, "end-of-file");
    }
    let len = usize::try_from(h.size).context("bulk data size overflow")?;
    r.bytes(len)
}
