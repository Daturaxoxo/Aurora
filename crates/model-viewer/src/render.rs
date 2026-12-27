// Ported from CUE4Parse (Apache-2.0):
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Objects/Engine/
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Objects/RenderCore/
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Objects/Meshes/FColorVertexBuffer.cs
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Exports/StaticMesh/FRawStaticIndexBuffer.cs
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Readers/FArchive.cs

use anyhow::{Context, Result, ensure};

use crate::archive::Reader;
use crate::version::{Custom, Versions, gates};

#[derive(Debug, Clone, Copy)]
pub struct StripFlags {
    global: u8,
    class: u8,
}

impl StripFlags {
    pub fn read(r: &mut Reader) -> Result<Self> {
        Ok(Self {
            global: r.u8()?,
            class: r.u8()?,
        })
    }

    pub fn editor_stripped(self) -> bool {
        self.global & 1 != 0
    }

    pub fn av_stripped(self) -> bool {
        self.global & 2 != 0
    }

    pub fn class_stripped(self, flag: u8) -> bool {
        self.class & flag != 0
    }
}

pub fn bulk_array_header(r: &mut Reader, expected_elem: Option<usize>) -> Result<(usize, usize)> {
    let at = r.pos();
    let elem = r.i32()?;
    let count = r.i32()?;
    ensure!(
        elem >= 0 && count >= 0,
        "invalid bulk array header ({elem} x {count}) at {at}"
    );
    let (elem, count) = (elem as usize, count as usize);
    if let Some(e) = expected_elem {
        ensure!(
            count == 0 || elem == e,
            "bulk array element size {elem} at {at}, expected {e}"
        );
    }
    ensure!(
        elem.checked_mul(count).is_some_and(|n| n <= r.remaining()),
        "bulk array {elem} x {count} at {at} exceeds remaining {} bytes",
        r.remaining()
    );
    Ok((elem, count))
}

pub fn skip_bulk_array(r: &mut Reader) -> Result<()> {
    let (elem, count) = bulk_array_header(r, None)?;
    r.skip(elem * count)
}

pub fn skip_box_sphere_bounds(r: &mut Reader, v: &Versions) -> Result<()> {
    r.skip(if v.lwc() { 7 * 8 } else { 7 * 4 })
}

pub fn packed_normal(r: &mut Reader, v: &Versions) -> Result<[f32; 4]> {
    let mut data = r.u32()?;
    if v.custom(Custom::Rendering) >= gates::RENDERING_INCREASE_NORMAL_PRECISION {
        data ^= 0x8080_8080;
    }
    let c = |shift: u32| ((data >> shift) & 0xff) as f32 / 127.5 - 1.0;
    Ok([c(0), c(8), c(16), c(24)])
}

pub fn packed_rgba16n(r: &mut Reader) -> Result<[f32; 4]> {
    let mut out = [0.0; 4];
    for o in &mut out {
        let x = r.u16()? ^ 0x8000;
        *o = (f32::from(x) - 32767.5) / 32767.5;
    }
    Ok(out)
}

pub fn half_to_f32(h: u16) -> f32 {
    const TWO_POW_MINUS_24: f32 = f32::from_bits(0x3380_0000);
    let sign = u32::from(h & 0x8000) << 16;
    let exp = u32::from((h >> 10) & 0x1f);
    let mant = u32::from(h & 0x3ff);
    match exp {
        0 => f32::from_bits((mant as f32 * TWO_POW_MINUS_24).to_bits() | sign),
        31 if mant == 0 => f32::from_bits(f32::INFINITY.to_bits() | sign),
        31 => f32::NAN,
        _ => f32::from_bits(sign | ((exp + 112) << 23) | (mant << 13)),
    }
}

pub fn color_vertex_buffer(r: &mut Reader) -> Result<Option<Vec<[u8; 4]>>> {
    let strip = StripFlags::read(r)?;
    let _stride = r.i32()?;
    let num = r.i32()?;
    ensure!(num >= 0, "negative color vertex count {num}");
    if strip.av_stripped() || num == 0 {
        return Ok(None);
    }
    let (_, count) = bulk_array_header(r, Some(4))?;
    ensure!(
        count == num as usize,
        "color buffer holds {count} colors, header says {num}"
    );
    let raw = r.bytes(count * 4)?;
    Ok(Some(
        raw.as_chunks::<4>()
            .0
            .iter()
            .map(|c| [c[2], c[1], c[0], c[3]])
            .collect(),
    ))
}

pub fn index_buffer(r: &mut Reader) -> Result<Vec<u32>> {
    let is_32bit = r.bool32()?;
    let (_, len) = bulk_array_header(r, Some(1))?;
    let raw = r.bytes(len)?;
    let _should_expand_to_32bit = r.bool32()?;
    let width = if is_32bit { 4 } else { 2 };
    ensure!(
        len % width == 0,
        "index buffer of {len} bytes is not a multiple of {width}"
    );
    Ok(if is_32bit {
        raw.as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect()
    } else {
        raw.as_chunks::<2>()
            .0
            .iter()
            .map(|c| u32::from(u16::from_le_bytes(*c)))
            .collect()
    })
}

pub fn skip_index_buffer(r: &mut Reader) -> Result<()> {
    let _is_32bit = r.bool32()?;
    let (_, len) = bulk_array_header(r, Some(1))?;
    r.skip(len)?;
    let _should_expand_to_32bit = r.bool32()?;
    Ok(())
}

pub fn skip_weighted_random_sampler(r: &mut Reader) -> Result<()> {
    let n = r.count(4)?;
    r.skip(n * 4)?;
    let n = r.count(4)?;
    r.skip(n * 4)?;
    r.skip(4).context("truncated weighted random sampler")
}
