// Ported from CUE4Parse (Apache-2.0):
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/MappingsProvider/Usmap/UsmapParser.cs
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/MappingsProvider/Usmap/UsmapProperties.cs
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/MappingsProvider/MappingsSchema.cs

use std::borrow::Cow;
use std::collections::HashMap;

use anyhow::{Context, Result, bail, ensure};

use crate::archive::Reader;
use crate::properties::PropType;

const MAGIC: u16 = 0x30C4;
const VERSION_PACKAGE_VERSIONING: u8 = 1;
const VERSION_LONG_FNAME: u8 = 2;
const VERSION_LARGE_ENUMS: u8 = 3;
const VERSION_EXPLICIT_ENUM_VALUES: u8 = 4;
const VERSION_ENGINE_VERSIONING: u8 = 5;

const PROPERTY_KINDS: [&str; 39] = [
    "ByteProperty",
    "BoolProperty",
    "IntProperty",
    "FloatProperty",
    "ObjectProperty",
    "NameProperty",
    "DelegateProperty",
    "DoubleProperty",
    "ArrayProperty",
    "StructProperty",
    "StrProperty",
    "TextProperty",
    "InterfaceProperty",
    "MulticastDelegateProperty",
    "WeakObjectProperty",
    "LazyObjectProperty",
    "AssetObjectProperty",
    "SoftObjectProperty",
    "UInt64Property",
    "UInt32Property",
    "UInt16Property",
    "Int64Property",
    "Int16Property",
    "Int8Property",
    "MapProperty",
    "SetProperty",
    "EnumProperty",
    "FieldPathProperty",
    "OptionalProperty",
    "Utf8StrProperty",
    "AnsiStrProperty",
    "ClassProperty",
    "MulticastInlineDelegateProperty",
    "SoftClassProperty",
    "VerseStringProperty",
    "VerseDynamicProperty",
    "VerseFunctionProperty",
    "",
    "",
];

#[derive(Debug, Clone)]
pub struct MappedProperty {
    pub name: String,
    pub array_index: u32,
    pub ty: PropType,
}

#[derive(Debug, Default)]
struct NameIndex {
    by_hash: HashMap<u64, u32>,
    collisions: HashMap<String, u32>,
}

impl NameIndex {
    fn insert(
        &mut self,
        name: &str,
        offset: u32,
        replace: bool,
        names_equal: impl Fn(u32) -> bool,
    ) {
        let hash = name_hash(name);
        match self.by_hash.get(&hash) {
            None => {
                self.by_hash.insert(hash, offset);
            }
            Some(&existing) if names_equal(existing) => {
                if replace {
                    self.by_hash.insert(hash, offset);
                }
            }
            Some(_) => {
                let key = name.to_ascii_lowercase();
                if replace || !self.collisions.contains_key(&key) {
                    self.collisions.insert(key, offset);
                }
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct Usmap {
    version: u8,
    payload: Vec<u8>,
    names: Vec<u32>,
    structs: NameIndex,
    enums: NameIndex,
}

impl Usmap {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        ensure!(r.u16()? == MAGIC, "usmap has invalid magic");
        let version = r.u8()?;
        ensure!(
            version <= VERSION_ENGINE_VERSIONING,
            "unsupported usmap version {version}"
        );
        if version >= VERSION_PACKAGE_VERSIONING && r.bool32()? {
            if version >= VERSION_ENGINE_VERSIONING {
                r.u16()?;
                r.u16()?;
                r.u16()?;
                r.u32()?;
                r.fstring()?;
            }
            r.i32()?;
            r.i32()?;
            let n = r.count(20)?;
            r.skip(n * 20)?;
            r.u32()?;
        }
        let method = r.u8()?;
        let comp_size = r.u32()? as usize;
        let decomp_size = r.u32()? as usize;
        let compressed = r.bytes(comp_size).context("usmap payload truncated")?;
        let payload = match method {
            0 => {
                ensure!(comp_size == decomp_size, "uncompressed usmap size mismatch");
                compressed.to_vec()
            }
            1 => {
                let mut out = vec![0u8; decomp_size];
                backend::retoc::decompress_oodle(compressed, &mut out)
                    .context("usmap Oodle decompression failed")?;
                out
            }
            3 => {
                let mut out = vec![0u8; decomp_size];
                backend::retoc::decompress_zstd(compressed, &mut out)
                    .context("usmap Zstd decompression failed")?;
                out
            }
            2 => bail!("usmap Brotli compression is not supported"),
            m => bail!("unknown usmap compression method {m}"),
        };
        Self::parse_payload(payload, version).context("failed to parse usmap payload")
    }

    fn parse_payload(payload: Vec<u8>, version: u8) -> Result<Self> {
        let mut map = Self {
            version,
            payload,
            ..Self::default()
        };
        let data = std::mem::take(&mut map.payload);
        let mut r = Reader::new(&data);
        let name_count = r.u32()? as usize;
        ensure!(
            name_count <= r.remaining(),
            "usmap name count {name_count} too large"
        );
        map.names.reserve_exact(name_count);
        for _ in 0..name_count {
            map.names.push(r.pos() as u32);
            let len = map.name_len(&mut r)?;
            r.skip(len)?;
        }

        let enum_count = r.u32()? as usize;
        ensure!(
            enum_count <= r.remaining(),
            "usmap enum count {enum_count} too large"
        );
        let mut enums = NameIndex::default();
        for _ in 0..enum_count {
            let offset = r.pos() as u32;
            let enum_name = map
                .name_in(&data, &mut r)?
                .context("usmap enum without name")?;
            let n = map.enum_len(&mut r)?;
            r.skip(
                n * (4 + if version >= VERSION_EXPLICIT_ENUM_VALUES {
                    8
                } else {
                    0
                }),
            )?;
            enums.insert(&enum_name, offset, false, |other| {
                map.name_at_offset(&data, other)
                    .is_some_and(|o| o.eq_ignore_ascii_case(&enum_name))
            });
        }

        let struct_count = r.u32()? as usize;
        ensure!(
            struct_count <= r.remaining(),
            "usmap struct count {struct_count} too large"
        );
        let mut structs = NameIndex::default();
        for _ in 0..struct_count {
            let offset = r.pos() as u32;
            let struct_name = map
                .name_in(&data, &mut r)?
                .context("usmap struct without name")?;
            r.skip(4 + 2)?;
            let serializable = r.u16()? as usize;
            for _ in 0..serializable {
                r.skip(2 + 1 + 4)?;
                skip_type(&mut r, 0)?;
            }
            structs.insert(&struct_name, offset, true, |other| {
                map.name_at_offset(&data, other)
                    .is_some_and(|o| o.eq_ignore_ascii_case(&struct_name))
            });
        }
        enums.by_hash.shrink_to_fit();
        structs.by_hash.shrink_to_fit();
        map.enums = enums;
        map.structs = structs;
        map.payload = data;
        Ok(map)
    }

    fn name_len(&self, r: &mut Reader) -> Result<usize> {
        Ok(if self.version >= VERSION_LONG_FNAME {
            r.u16()? as usize
        } else {
            r.u8()? as usize
        })
    }

    fn enum_len(&self, r: &mut Reader) -> Result<usize> {
        Ok(if self.version >= VERSION_LARGE_ENUMS {
            r.u16()? as usize
        } else {
            r.u8()? as usize
        })
    }

    fn name_in<'d>(&self, data: &'d [u8], r: &mut Reader) -> Result<Option<Cow<'d, str>>> {
        let idx = r.i32()?;
        if idx == -1 {
            return Ok(None);
        }
        let offset = usize::try_from(idx)
            .ok()
            .and_then(|i| self.names.get(i))
            .with_context(|| format!("usmap name index {idx} out of range"))?;
        let mut nr = Reader::at(data, *offset as usize)?;
        let len = self.name_len(&mut nr)?;
        Ok(Some(String::from_utf8_lossy(nr.bytes(len)?)))
    }

    fn name_at_offset<'d>(&self, data: &'d [u8], offset: u32) -> Option<Cow<'d, str>> {
        let mut r = Reader::at(data, offset as usize).ok()?;
        self.name_in(data, &mut r).ok().flatten()
    }

    fn lookup(&self, index: &NameIndex, name: &str) -> Option<Reader<'_>> {
        let offset = match index.by_hash.get(&name_hash(name)) {
            Some(&o)
                if self
                    .name_at_offset(&self.payload, o)
                    .is_some_and(|n| n.eq_ignore_ascii_case(name)) =>
            {
                o
            }
            _ => *index.collisions.get(&name.to_ascii_lowercase())?,
        };
        Reader::at(&self.payload, offset as usize).ok()
    }

    pub fn property(&self, struct_name: &str, index: usize) -> Option<MappedProperty> {
        self.find_property(struct_name, index).ok().flatten()
    }

    fn find_property(&self, struct_name: &str, index: usize) -> Result<Option<MappedProperty>> {
        let mut current: Cow<str> = Cow::Owned(struct_name.to_string());
        let mut i = index;
        for _ in 0..256 {
            let Some(mut r) = self.lookup(&self.structs, &current) else {
                return Ok(None);
            };
            r.skip(4)?;
            let super_name = self.name_in(&self.payload, &mut r)?;
            let property_count = r.u16()? as usize;
            let serializable = r.u16()? as usize;
            let mut found = None;
            for _ in 0..serializable {
                let first = r.u16()? as usize;
                let array_dim = r.u8()?.max(1) as usize;
                let name_pos = r.pos();
                r.skip(4)?;
                if i >= first && i < first + array_dim {
                    let mut nr = Reader::at(&self.payload, name_pos)?;
                    let name = self
                        .name_in(&self.payload, &mut nr)?
                        .context("usmap property without name")?;
                    found = Some(MappedProperty {
                        name: name.into_owned(),
                        array_index: (i - first) as u32,
                        ty: self.parse_type(&mut r, 0)?,
                    });
                } else {
                    skip_type(&mut r, 0)?;
                }
            }
            if found.is_some() {
                return Ok(found);
            }
            if i < property_count {
                return Ok(None);
            }
            i -= property_count;
            let Some(super_name) = super_name else {
                return Ok(None);
            };
            current = Cow::Owned(super_name.into_owned());
        }
        Ok(None)
    }

    pub fn enum_value(&self, enum_name: &str, value: i64) -> Option<String> {
        let mut r = self.lookup(&self.enums, enum_name)?;
        r.skip(4).ok()?;
        let n = self.enum_len(&mut r).ok()?;
        let mut found = None;
        for j in 0..n {
            let v = if self.version >= VERSION_EXPLICIT_ENUM_VALUES {
                r.u64().ok()? as i64
            } else {
                j as i64
            };
            let name = self.name_in(&self.payload, &mut r).ok()?;
            if v == value {
                found = Some(name.map(Cow::into_owned).unwrap_or_default());
            }
        }
        found
    }

    pub fn struct_count(&self) -> usize {
        self.structs.by_hash.len() + self.structs.collisions.len()
    }

    fn parse_type(&self, r: &mut Reader, depth: u32) -> Result<PropType> {
        ensure!(depth < 32, "usmap property type nesting too deep");
        let kind_name = kind_name(r.u8()?)?;
        let mut ty = PropType::new(kind_name);
        let name = |r: &mut Reader| -> Result<Option<String>> {
            Ok(self.name_in(&self.payload, r)?.map(Cow::into_owned))
        };
        match kind_name {
            "EnumProperty" => {
                ty.inner = Some(Box::new(self.parse_type(r, depth + 1)?));
                ty.enum_name = name(r)?;
            }
            "StructProperty" => ty.struct_name = name(r)?,
            "SetProperty" | "ArrayProperty" | "OptionalProperty" => {
                ty.inner = Some(Box::new(self.parse_type(r, depth + 1)?));
            }
            "MapProperty" => {
                ty.inner = Some(Box::new(self.parse_type(r, depth + 1)?));
                ty.value = Some(Box::new(self.parse_type(r, depth + 1)?));
            }
            _ => {}
        }
        Ok(ty)
    }
}

fn kind_name(kind: u8) -> Result<&'static str> {
    PROPERTY_KINDS
        .get(kind as usize)
        .copied()
        .filter(|k| !k.is_empty())
        .with_context(|| format!("unknown usmap property type {kind}"))
}

fn skip_type(r: &mut Reader, depth: u32) -> Result<()> {
    ensure!(depth < 32, "usmap property type nesting too deep");
    match kind_name(r.u8()?)? {
        "EnumProperty" => {
            skip_type(r, depth + 1)?;
            r.skip(4)
        }
        "StructProperty" => r.skip(4),
        "SetProperty" | "ArrayProperty" | "OptionalProperty" => skip_type(r, depth + 1),
        "MapProperty" => {
            skip_type(r, depth + 1)?;
            skip_type(r, depth + 1)
        }
        _ => Ok(()),
    }
}

fn name_hash(name: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.bytes() {
        h ^= u64::from(b.to_ascii_lowercase());
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}
