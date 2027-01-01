// Ported from CUE4Parse (Apache-2.0):
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Exports/Texture/

use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;

use crate::archive::Reader;
use crate::package::Package;
use crate::properties::{self, Property};
use crate::render::{StripFlags, half_to_f32};
use crate::{Unsupported, bulk};

const PLACEHOLDER_DERIVED_DATA_SIZE: usize = 16;
const BIT_CUBEMAP: u32 = 1 << 31;
const BIT_HAS_OPT_DATA: u32 = 1 << 30;
const BIT_HAS_CPU_COPY: u32 = 1 << 29;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexFormat {
    Bc1,
    Bc3,
    Bc4,
    Bc5,
    Bc6hUf16,
    Bc7,
    Bgra8,
    G8,
    R16f,
    Rgba16f,
    Rgba32f,
}

impl TexFormat {
    fn from_pixel_format(name: &str) -> Option<Self> {
        Some(match name {
            "PF_DXT1" => Self::Bc1,
            "PF_DXT5" => Self::Bc3,
            "PF_BC4" => Self::Bc4,
            "PF_BC5" => Self::Bc5,
            "PF_BC6H" => Self::Bc6hUf16,
            "PF_BC7" => Self::Bc7,
            "PF_B8G8R8A8" => Self::Bgra8,
            "PF_G8" => Self::G8,
            "PF_R16F" => Self::R16f,
            "PF_FloatRGBA" => Self::Rgba16f,
            "PF_A32B32G32R32F" => Self::Rgba32f,
            _ => return None,
        })
    }

    fn block(self) -> (usize, usize) {
        match self {
            Self::Bc1 | Self::Bc4 => (4, 8),
            Self::Bc3 | Self::Bc5 | Self::Bc6hUf16 | Self::Bc7 => (4, 16),
            Self::Bgra8 => (1, 4),
            Self::G8 => (1, 1),
            Self::R16f => (1, 2),
            Self::Rgba16f => (1, 8),
            Self::Rgba32f => (1, 16),
        }
    }

    pub fn is_bc_color(self) -> bool {
        matches!(self, Self::Bc1 | Self::Bc3 | Self::Bc7)
    }

    pub fn mip_size(self, width: u32, height: u32) -> usize {
        let (dim, bytes) = self.block();
        (width as usize).div_ceil(dim) * (height as usize).div_ceil(dim) * bytes
    }
}

#[derive(Debug, Clone)]
pub struct Mip {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct TextureData {
    pub width: u32,
    pub height: u32,
    pub format: TexFormat,
    pub srgb: bool,
    pub mips: Vec<Mip>,
}

impl TextureData {
    pub fn has_all_mips(&self) -> bool {
        self.mips.len() as u32 == self.width.max(self.height).ilog2() + 1
            && self.mips.iter().enumerate().all(|(i, m)| {
                m.width == (self.width >> i).max(1) && m.height == (self.height >> i).max(1)
            })
    }

    pub fn decode_rgba8(&self, mip: usize) -> Result<Vec<u8>> {
        let m = self
            .mips
            .get(mip)
            .with_context(|| format!("mip {mip} out of range ({} mips)", self.mips.len()))?;
        decode_rgba8(self.format, m)
    }
}

pub fn read<'a>(
    pkg: &'a Package,
    props: &[Property],
    r: &mut Reader<'a>,
    max_size: Option<u32>,
) -> Result<TextureData> {
    pkg.versions.ensure_supported("Texture2D")?;
    let texture_strip = StripFlags::read(r)?;
    ensure!(
        texture_strip.editor_stripped(),
        Unsupported("Texture with editor data".into())
    );
    let _texture2d_strip = StripFlags::read(r)?;
    let cooked = r.bool32()?;
    ensure!(
        cooked && pkg.filter_editor_only(),
        Unsupported("Texture2D without cooked platform data".into())
    );
    let serialize_mip_data = r.bool32()?;

    let mut first = None;
    loop {
        let pixel_format = pkg.read_name(r)?;
        if pixel_format == "None" {
            break;
        }
        let before = r.pos();
        let skip = r.i64()?;
        let skip_to = i64::try_from(before)
            .ok()
            .and_then(|b| b.checked_add(skip))
            .and_then(|e| usize::try_from(e).ok())
            .with_context(|| format!("invalid platform data skip offset {skip} at {before}"))?;
        if first.is_none() {
            let data = platform_data(pkg, r, serialize_mip_data, max_size)
                .with_context(|| format!("{pixel_format} platform data"))?;
            ensure!(
                r.pos() == skip_to,
                "{pixel_format} platform data ended at {}, expected {skip_to}",
                r.pos()
            );
            first = Some(data);
        } else {
            r.seek(skip_to)?;
        }
    }
    let (format, mips) = first.context("Texture2D has no cooked platform data")?;
    let srgb = properties::find(props, "SRGB")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    Ok(TextureData {
        width: mips[0].width,
        height: mips[0].height,
        format,
        srgb,
        mips,
    })
}

fn platform_data<'a>(
    pkg: &'a Package,
    r: &mut Reader<'a>,
    serialize_mip_data: bool,
    max_size: Option<u32>,
) -> Result<(TexFormat, Vec<Mip>)> {
    let using_derived_data = r.bool8()?;
    ensure!(
        !using_derived_data,
        Unsupported("texture platform data stored in derived data".into())
    );
    r.skip(PLACEHOLDER_DERIVED_DATA_SIZE - 1)?;
    dim(r.i32()?, "SizeX")?;
    dim(r.i32()?, "SizeY")?;
    let packed = r.u32()?;
    let pixel_format = r.fstring()?;
    let format = TexFormat::from_pixel_format(&pixel_format)
        .ok_or_else(|| Unsupported(format!("pixel format {pixel_format}")))?;
    ensure!(
        packed & BIT_CUBEMAP == 0,
        Unsupported("cubemap platform data".into())
    );
    if packed & BIT_HAS_OPT_DATA != 0 {
        let _ext_data = r.u32()?;
        let _num_mips_in_tail = r.u32()?;
    }
    if packed & BIT_HAS_CPU_COPY != 0 {
        r.skip(3 * 4)?;
        let _format = r.u8()?;
        let _gamma = r.u8()?;
        let len = r.i64()?;
        let len = usize::try_from(len).with_context(|| format!("invalid CPU copy size {len}"))?;
        r.skip(len)?;
    }
    let _first_mip_to_serialize = r.i32()?;
    let mip_count = r.count(12)?;
    let mut mips = Vec::with_capacity(mip_count);
    for i in 0..mip_count {
        let data = if serialize_mip_data {
            bulk::read(pkg, r).with_context(|| format!("mip {i} bulk data"))?
        } else {
            &[]
        };
        let w = dim(r.i32()?, "mip SizeX")?;
        let h = dim(r.i32()?, "mip SizeY")?;
        let z = r.i32()?;
        ensure!(z == 1, "mip {i} has depth {z}");
        mips.push((w, h, data));
    }
    if r.bool32()? {
        bail!(Unsupported("virtual texture".into()));
    }
    ensure!(
        serialize_mip_data,
        Unsupported("texture without serialized mip data".into())
    );
    let mut stored = Vec::with_capacity(mips.len());
    for (i, (w, h, data)) in mips.into_iter().enumerate() {
        if data.is_empty() {
            continue;
        }
        let expected = format.mip_size(w, h);
        ensure!(
            data.len() == expected,
            "mip {i} ({w}x{h} {format:?}) holds {} bytes, expected {expected}",
            data.len()
        );
        stored.push((w, h, data));
    }
    ensure!(!stored.is_empty(), "texture has no mip data");
    if let Some(max_size) = max_size {
        let keep = stored
            .iter()
            .position(|(w, h, _)| *w.max(h) <= max_size)
            .unwrap_or(stored.len() - 1);
        stored.drain(..keep);
    }
    let out = stored
        .into_iter()
        .map(|(width, height, data)| Mip {
            width,
            height,
            data: data.to_vec(),
        })
        .collect();
    Ok((format, out))
}

fn dim(v: i32, what: &str) -> Result<u32> {
    u32::try_from(v)
        .ok()
        .filter(|&v| v > 0 && v <= 1 << 16)
        .with_context(|| format!("invalid {what} {v}"))
}

type BlockDecoder = fn(&[u8], usize, usize, &mut [u32]) -> Result<(), &'static str>;

fn decode_blocks(format: TexFormat, m: &Mip, decode: BlockDecoder) -> Result<Vec<u8>> {
    let (w, h) = (m.width as usize, m.height as usize);
    if w == 0 || h == 0 {
        return Ok(Vec::new());
    }
    let (dim, block_bytes) = format.block();
    let mut out = vec![0u8; w * h * 4];
    out.par_chunks_mut(w * dim * 4)
        .zip(m.data.par_chunks(w.div_ceil(dim) * block_bytes))
        .try_for_each_init(
            || vec![0u32; w * dim],
            |pixels, (rows, blocks)| {
                decode(blocks, w, rows.len() / (w * 4), pixels)?;
                for (rgba, pixel) in rows.as_chunks_mut::<4>().0.iter_mut().zip(pixels.iter()) {
                    let [b, g, r, a] = pixel.to_le_bytes();
                    *rgba = [r, g, b, a];
                }
                Ok::<(), &'static str>(())
            },
        )
        .map_err(|e| anyhow::anyhow!("{format:?} decode failed: {e}"))?;
    Ok(out)
}

pub(crate) fn decode_rgba8(format: TexFormat, m: &Mip) -> Result<Vec<u8>> {
    let expected = format.mip_size(m.width, m.height);
    ensure!(
        m.data.len() >= expected,
        "mip holds {} bytes, expected {expected}",
        m.data.len()
    );
    let block_decoder: Option<BlockDecoder> = match format {
        TexFormat::Bc1 => Some(texture2ddecoder::decode_bc1),
        TexFormat::Bc3 => Some(texture2ddecoder::decode_bc3),
        TexFormat::Bc4 => Some(texture2ddecoder::decode_bc4),
        TexFormat::Bc5 => Some(texture2ddecoder::decode_bc5),
        TexFormat::Bc6hUf16 => Some(texture2ddecoder::decode_bc6_unsigned),
        TexFormat::Bc7 => Some(texture2ddecoder::decode_bc7),
        _ => None,
    };
    if let Some(decode) = block_decoder {
        return decode_blocks(format, m, decode);
    }
    let mut out = Vec::with_capacity(m.width as usize * m.height as usize * 4);
    let unorm = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    match format {
        TexFormat::Bc1
        | TexFormat::Bc3
        | TexFormat::Bc4
        | TexFormat::Bc5
        | TexFormat::Bc6hUf16
        | TexFormat::Bc7 => {}
        TexFormat::Bgra8 => {
            for c in m.data[..expected].as_chunks::<4>().0 {
                out.extend_from_slice(&[c[2], c[1], c[0], c[3]]);
            }
        }
        TexFormat::G8 => {
            for &g in &m.data[..expected] {
                out.extend_from_slice(&[g, g, g, 255]);
            }
        }
        TexFormat::R16f => {
            for c in m.data[..expected].as_chunks::<2>().0 {
                let v = unorm(half_to_f32(u16::from_le_bytes(*c)));
                out.extend_from_slice(&[v, v, v, 255]);
            }
        }
        TexFormat::Rgba16f => {
            for c in m.data[..expected].as_chunks::<2>().0 {
                out.push(unorm(half_to_f32(u16::from_le_bytes(*c))));
            }
        }
        TexFormat::Rgba32f => {
            for c in m.data[..expected].as_chunks::<4>().0 {
                out.push(unorm(f32::from_le_bytes(*c)));
            }
        }
    }
    Ok(out)
}
