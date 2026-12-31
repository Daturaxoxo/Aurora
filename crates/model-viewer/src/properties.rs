// Ported from CUE4Parse (Apache-2.0):
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Exports/UObject.cs
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Objects/FPropertyTag.cs
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Objects/FPropertyTagData.cs
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Objects/Properties/
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Objects/FScriptStruct.cs
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Objects/Unversioned/
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Objects/Engine/Material/MaterialLayersFunctionsTree.cs

use std::fmt;

use anyhow::{Context, Result, bail, ensure};

use crate::archive::Reader;
use crate::package::Package;
use crate::usmap::Usmap;
use crate::version::{Custom, gates, ue5};

#[derive(Debug, Clone, Default)]
pub struct PropType {
    pub kind: String,
    pub struct_name: Option<String>,
    pub enum_name: Option<String>,
    pub inner: Option<Box<PropType>>,
    pub value: Option<Box<PropType>>,
    pub bool_value: Option<bool>,
}

impl PropType {
    pub fn new(kind: &str) -> Self {
        Self {
            kind: kind.to_string(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone)]
pub enum Value {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f32),
    Double(f64),
    Byte(u8),
    Enum(String),
    Name(String),
    Str(String),
    Text(String),
    Object(i32),
    SoftObject(String),
    FieldPath(Vec<String>),
    Delegate(i32, String),
    Native(Native),
    Struct(String, Vec<Property>),
    Array(Vec<Value>),
    Set(Vec<Value>),
    Map(Vec<(Value, Value)>),
    Optional(Option<Box<Value>>),
    Skipped(String, usize),
}

#[derive(Debug, Clone)]
pub enum Native {
    Vector([f64; 3]),
    Vector2([f64; 2]),
    Vector4([f64; 4]),
    Rotator([f64; 3]),
    Quat([f64; 4]),
    Color([u8; 4]),
    LinearColor([f32; 4]),
    Box([f64; 3], [f64; 3], bool),
    Box2([f64; 2], [f64; 2], bool),
    Sphere([f64; 3], f64),
    Plane([f64; 4]),
    Guid([u8; 16]),
    IntPoint([i32; 2]),
    IntVector([i32; 3]),
    Ints(Vec<i64>),
    Floats(Vec<f64>),
    PerPlatformInt(i32),
    PerPlatformFloat(f32),
    PerPlatformBool(bool),
    PerQualityInt(i32),
    PerQualityFloat(f32),
    Tags(Vec<String>),
    Matrix(Box<[f64; 16]>),
    Skipped,
}

#[derive(Debug, Clone)]
pub struct Property {
    pub name: String,
    pub array_index: u32,
    pub value: Value,
}

pub struct PropCtx<'a> {
    pub pkg: &'a Package,
    pub usmap: Option<&'a Usmap>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Zero,
    Normal,
    Inner,
    Map,
}

pub fn find<'a>(props: &'a [Property], name: &str) -> Option<&'a Value> {
    props
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .map(|p| &p.value)
}

impl Value {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v),
            Value::UInt(v) => i64::try_from(*v).ok(),
            Value::Byte(v) => Some(i64::from(*v)),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Float(v) => Some(f64::from(*v)),
            Value::Double(v) => Some(*v),
            _ => self.as_i64().map(|v| v as f64),
        }
    }
    pub fn as_name(&self) -> Option<&str> {
        match self {
            Value::Name(s) | Value::Enum(s) | Value::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_object(&self) -> Option<i32> {
        match self {
            Value::Object(i) => Some(*i),
            _ => None,
        }
    }
    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(v) | Value::Set(v) => Some(v),
            _ => None,
        }
    }
    pub fn as_struct(&self) -> Option<&[Property]> {
        match self {
            Value::Struct(_, p) => Some(p),
            _ => None,
        }
    }
}

impl<'a> PropCtx<'a> {
    pub fn read_object(
        &self,
        r: &mut Reader,
        class: &str,
        object_flags: u32,
    ) -> Result<Vec<Property>> {
        let props = if self.pkg.unversioned_properties() {
            self.read_unversioned(r, class)?
        } else {
            if self.pkg.versions.ue5 >= ue5::PROPERTY_TAG_EXTENSION_AND_OVERRIDABLE_SERIALIZATION {
                let control = r.u8()?;
                if control & 0x02 != 0 {
                    r.u8()?;
                }
            }
            self.read_tagged(r)?
        };
        if object_flags & crate::package::RF_CLASS_DEFAULT_OBJECT == 0 && r.bool32()? {
            r.guid()?;
        }
        Ok(props)
    }

    fn read_unversioned(&self, r: &mut Reader, struct_name: &str) -> Result<Vec<Property>> {
        let usmap = self
            .usmap
            .context("package uses unversioned properties but no usmap was provided")?;
        let mut fragments = Vec::new();
        let mut zero_bits = 0usize;
        loop {
            let packed = r.u16()?;
            let skip = (packed & 0x7f) as usize;
            let has_zero = packed & 0x80 != 0;
            let is_last = packed & 0x100 != 0;
            let values = (packed >> 9) as usize;
            if has_zero {
                zero_bits += values;
            }
            fragments.push((skip, has_zero, values));
            ensure!(fragments.len() <= 4096, "unversioned header too long");
            if is_last {
                break;
            }
        }
        let zero_mask: Vec<u8> = if zero_bits == 0 {
            Vec::new()
        } else if zero_bits <= 8 {
            r.bytes(1)?.to_vec()
        } else if zero_bits <= 16 {
            r.bytes(2)?.to_vec()
        } else {
            r.bytes(zero_bits.div_ceil(32) * 4)?.to_vec()
        };
        let mut out = Vec::new();
        let mut schema = 0usize;
        let mut zero_index = 0usize;
        for (skip, has_zero, values) in fragments {
            schema += skip;
            for _ in 0..values {
                let is_zero = has_zero && {
                    let bit = zero_mask
                        .get(zero_index / 8)
                        .map(|b| (b >> (zero_index % 8)) & 1 == 1)
                        .unwrap_or(false);
                    zero_index += 1;
                    bit
                };
                let info = usmap.property(struct_name, schema);
                match info {
                    Some(info) => {
                        let mode = if is_zero { Mode::Zero } else { Mode::Normal };
                        let value = self.read_value(r, &info.ty, mode, 0).with_context(|| {
                            format!("{struct_name}.{} ({})", info.name, info.ty.kind)
                        })?;
                        out.push(Property {
                            name: info.name.clone(),
                            array_index: info.array_index,
                            value,
                        });
                    }
                    None if is_zero => {}
                    None => bail!(
                        "{struct_name}: unknown unversioned property index {schema} (usmap mismatch?)"
                    ),
                }
                schema += 1;
            }
        }
        Ok(out)
    }

    fn read_tagged(&self, r: &mut Reader) -> Result<Vec<Property>> {
        let mut out = Vec::new();
        loop {
            let name = self.pkg.read_name(r)?;
            if name == "None" {
                break;
            }
            ensure!(out.len() < 65536, "too many tagged properties");
            let complete = self.pkg.versions.ue5 >= ue5::PROPERTY_TAG_COMPLETE_TYPE_NAME;
            let (ty, size, array_index) = if complete {
                let ty = self.read_type_name(r)?;
                let size = r.i32()?;
                let flags = r.u8()?;
                let array_index = if flags & 0x01 != 0 { r.i32()? } else { 0 };
                if flags & 0x02 != 0 {
                    r.guid()?;
                }
                if flags & 0x04 != 0 {
                    let ext = r.u8()?;
                    if ext & 0x02 != 0 {
                        r.u8()?;
                        r.bool8()?;
                    }
                }
                let mut ty = ty;
                if ty.kind == "BoolProperty" {
                    ty.bool_value = Some(flags & 0x10 != 0);
                }
                if flags & 0x20 != 0 {
                    ensure!(size >= 0, "negative property size {size}");
                    out.push(Property {
                        name,
                        array_index: array_index as u32,
                        value: Value::Skipped(ty.kind.clone(), size as usize),
                    });
                    r.skip(size as usize)?;
                    continue;
                }
                (ty, size, array_index)
            } else {
                bail!("tagged property format before UE5 1012 is not supported");
            };
            ensure!(size >= 0, "negative property size {size} for {name}");
            let size = size as usize;
            let start = r.pos();
            let end = start
                .checked_add(size)
                .filter(|&e| e <= r.len())
                .with_context(|| format!("property {name} size {size} exceeds data"))?;
            let value = match self.read_value(r, &ty, Mode::Normal, 0) {
                Ok(v) if r.pos() == end => v,
                Ok(_) | Err(_) => Value::Skipped(ty.kind.clone(), size),
            };
            r.seek(end)?;
            out.push(Property {
                name,
                array_index: array_index as u32,
                value,
            });
        }
        Ok(out)
    }

    fn read_type_name(&self, r: &mut Reader) -> Result<PropType> {
        let mut nodes = Vec::new();
        let mut remaining: i64 = 1;
        while remaining > 0 {
            let name = self.pkg.read_name(r)?;
            let inner = r.i32()?;
            ensure!(
                (0..=64).contains(&inner),
                "invalid type name inner count {inner}"
            );
            remaining += i64::from(inner) - 1;
            nodes.push((name, inner as usize));
            ensure!(nodes.len() <= 256, "type name too long");
        }
        Ok(build_type(&nodes))
    }

    fn read_value(&self, r: &mut Reader, ty: &PropType, mode: Mode, depth: u32) -> Result<Value> {
        ensure!(depth < 64, "property nesting too deep");
        let zero = mode == Mode::Zero;
        let unversioned = self.pkg.unversioned_properties();
        Ok(match ty.kind.as_str() {
            "BoolProperty" => match mode {
                Mode::Zero => Value::Bool(ty.bool_value.unwrap_or(false)),
                Mode::Normal if !unversioned => Value::Bool(ty.bool_value.unwrap_or(false)),
                _ => Value::Bool(r.bool8()?),
            },
            "ByteProperty" => {
                if zero {
                    Value::Byte(0)
                } else if ty
                    .enum_name
                    .as_deref()
                    .is_some_and(|e| !e.eq_ignore_ascii_case("None"))
                    && !unversioned
                {
                    Value::Enum(self.pkg.read_name(r)?)
                } else {
                    let v = r.u8()?;
                    match (&ty.enum_name, self.usmap) {
                        (Some(e), Some(u)) if unversioned => Value::Enum(
                            u.enum_value(e, i64::from(v))
                                .unwrap_or_else(|| v.to_string()),
                        ),
                        _ => Value::Byte(v),
                    }
                }
            }
            "EnumProperty" => {
                if zero {
                    Value::Enum(self.enum_name(ty, 0))
                } else if unversioned {
                    let raw = match &ty.inner {
                        Some(inner) => self
                            .read_value(r, inner, Mode::Normal, depth + 1)?
                            .as_i64()
                            .unwrap_or(0),
                        None => i64::from(r.u8()?),
                    };
                    Value::Enum(self.enum_name(ty, raw))
                } else {
                    Value::Enum(self.pkg.read_name(r)?)
                }
            }
            "Int8Property" => Value::Int(if zero { 0 } else { i64::from(r.i8()?) }),
            "Int16Property" => Value::Int(if zero { 0 } else { i64::from(r.i16()?) }),
            "IntProperty" => Value::Int(if zero { 0 } else { i64::from(r.i32()?) }),
            "Int64Property" => Value::Int(if zero { 0 } else { r.i64()? }),
            "UInt16Property" => Value::UInt(if zero { 0 } else { u64::from(r.u16()?) }),
            "UInt32Property" => Value::UInt(if zero { 0 } else { u64::from(r.u32()?) }),
            "UInt64Property" => Value::UInt(if zero { 0 } else { r.u64()? }),
            "FloatProperty" => Value::Float(if zero { 0.0 } else { r.f32()? }),
            "DoubleProperty" => Value::Double(if zero { 0.0 } else { r.f64()? }),
            "NameProperty" => Value::Name(if zero {
                "None".into()
            } else {
                self.pkg.read_name(r)?
            }),
            "StrProperty" | "VerseStringProperty" => {
                Value::Str(if zero { String::new() } else { r.fstring()? })
            }
            "Utf8StrProperty" | "AnsiStrProperty" => Value::Str(if zero {
                String::new()
            } else {
                r.utf8_string()?
            }),
            "TextProperty" => Value::Text(if zero {
                String::new()
            } else {
                self.read_text(r)?
            }),
            "ObjectProperty"
            | "ClassProperty"
            | "WeakObjectProperty"
            | "InterfaceProperty"
            | "VerseDynamicProperty" => Value::Object(if zero { 0 } else { r.i32()? }),
            "LazyObjectProperty" => {
                if !zero {
                    r.guid()?;
                }
                Value::Object(0)
            }
            "SoftObjectProperty" | "SoftClassProperty" | "AssetObjectProperty" => {
                Value::SoftObject(if zero {
                    String::new()
                } else {
                    self.read_soft_path(r)?
                })
            }
            "FieldPathProperty" => {
                if zero {
                    Value::FieldPath(Vec::new())
                } else {
                    let path = r.vec(8, |r| self.pkg.read_name(r))?;
                    let v = &self.pkg.versions;
                    if v.custom(Custom::FortniteMain)
                        >= gates::FORTNITE_FFIELDPATH_OWNER_SERIALIZATION
                        || v.custom(Custom::Release)
                            >= gates::RELEASE_FFIELDPATH_OWNER_SERIALIZATION
                    {
                        r.i32()?;
                    }
                    Value::FieldPath(path)
                }
            }
            "DelegateProperty" | "VerseFunctionProperty" => {
                if zero {
                    Value::Delegate(0, "None".into())
                } else {
                    let obj = r.i32()?;
                    Value::Delegate(obj, self.pkg.read_name(r)?)
                }
            }
            "MulticastDelegateProperty"
            | "MulticastInlineDelegateProperty"
            | "MulticastSparseDelegateProperty" => {
                if zero {
                    Value::Array(Vec::new())
                } else {
                    Value::Array(r.vec(12, |r| {
                        let obj = r.i32()?;
                        Ok(Value::Delegate(obj, self.pkg.read_name(r)?))
                    })?)
                }
            }
            "ArrayProperty" => {
                if zero {
                    Value::Array(Vec::new())
                } else {
                    let inner = ty
                        .inner
                        .as_deref()
                        .context("ArrayProperty without inner type")?;
                    let n = r.count(1)?;
                    let mut items = Vec::with_capacity(n.min(r.remaining()));
                    for _ in 0..n {
                        items.push(self.read_value(r, inner, Mode::Inner, depth + 1)?);
                    }
                    Value::Array(items)
                }
            }
            "SetProperty" => {
                if zero {
                    Value::Set(Vec::new())
                } else {
                    let inner = ty
                        .inner
                        .as_deref()
                        .context("SetProperty without inner type")?;
                    let removed = r.count(1)?;
                    for _ in 0..removed {
                        self.read_value(r, inner, Mode::Inner, depth + 1)?;
                    }
                    let n = r.count(1)?;
                    let mut items = Vec::with_capacity(n.min(r.remaining()));
                    for _ in 0..n {
                        items.push(self.read_value(r, inner, Mode::Inner, depth + 1)?);
                    }
                    Value::Set(items)
                }
            }
            "MapProperty" => {
                if zero {
                    Value::Map(Vec::new())
                } else {
                    let key = ty
                        .inner
                        .as_deref()
                        .context("MapProperty without key type")?;
                    let val = ty
                        .value
                        .as_deref()
                        .context("MapProperty without value type")?;
                    let removed = r.count(1)?;
                    for _ in 0..removed {
                        self.read_value(r, key, Mode::Map, depth + 1)?;
                    }
                    let n = r.count(1)?;
                    let mut items = Vec::with_capacity(n.min(r.remaining()));
                    for _ in 0..n {
                        let k = self.read_value(r, key, Mode::Map, depth + 1)?;
                        let v = self.read_value(r, val, Mode::Map, depth + 1)?;
                        items.push((k, v));
                    }
                    Value::Map(items)
                }
            }
            "OptionalProperty" => {
                let inner = ty
                    .inner
                    .as_deref()
                    .context("OptionalProperty without inner type")?;
                if zero || !r.bool32()? {
                    Value::Optional(None)
                } else {
                    Value::Optional(Some(Box::new(self.read_value(
                        r,
                        inner,
                        Mode::Inner,
                        depth + 1,
                    )?)))
                }
            }
            "StructProperty" => {
                let name = ty
                    .struct_name
                    .as_deref()
                    .context("StructProperty without struct type")?;
                self.read_struct(r, name, zero, depth)?
            }
            other => bail!("unsupported property type {other}"),
        })
    }

    fn enum_name(&self, ty: &PropType, raw: i64) -> String {
        let name = ty
            .enum_name
            .as_deref()
            .and_then(|e| self.usmap.and_then(|u| u.enum_value(e, raw)));
        match (name, &ty.enum_name) {
            (Some(n), Some(e)) if !n.contains("::") => format!("{e}::{n}"),
            (Some(n), _) => n.to_string(),
            (None, _) => raw.to_string(),
        }
    }

    fn read_soft_path(&self, r: &mut Reader) -> Result<String> {
        let v = &self.pkg.versions;
        ensure!(
            v.ue5 >= ue5::FSOFTOBJECTPATH_REMOVE_ASSET_PATH_FNAMES,
            "soft object path format before UE5 1007 is not supported"
        );
        let package = self.pkg.read_name(r)?;
        let asset = self.pkg.read_name(r)?;
        let sub = if v.custom(Custom::FortniteMain) < gates::FORTNITE_SOFTOBJECTPATH_UTF8_SUBPATHS {
            r.fstring()?
        } else {
            r.utf8_string()?
        };
        let mut out = if package == "None" {
            String::new()
        } else {
            package
        };
        if asset != "None" && !out.is_empty() {
            out.push('.');
            out.push_str(&asset);
        }
        if !sub.is_empty() {
            out.push(':');
            out.push_str(&sub);
        }
        Ok(out)
    }

    fn read_text(&self, r: &mut Reader) -> Result<String> {
        r.u32()?;
        let history = r.i8()?;
        match history {
            -1 => {
                if self.pkg.versions.custom(Custom::Editor)
                    >= gates::EDITOR_CULTURE_INVARIANT_TEXT_KEY_STABILITY
                    && r.bool32()?
                {
                    return r.fstring();
                }
                Ok(String::new())
            }
            0 => {
                r.fstring()?;
                r.fstring()?;
                let source = r.fstring()?;
                if !self.pkg.filter_editor_only() {
                    bail!("FText dev notes in editor packages are not supported");
                }
                Ok(source)
            }
            11 => {
                let table = self.pkg.read_name(r)?;
                let key = r.fstring()?;
                Ok(format!("{table}:{key}"))
            }
            h => bail!("unsupported FText history type {h}"),
        }
    }

    fn real(&self, r: &mut Reader) -> Result<f64> {
        if self.pkg.versions.lwc() {
            r.f64()
        } else {
            Ok(f64::from(r.f32()?))
        }
    }

    fn reals<const N: usize>(&self, r: &mut Reader) -> Result<[f64; N]> {
        let mut out = [0.0; N];
        for v in &mut out {
            *v = self.real(r)?;
        }
        Ok(out)
    }

    pub fn read_struct_props(&self, r: &mut Reader, name: &str) -> Result<Vec<Property>> {
        match self.read_struct(r, name, false, 0)? {
            Value::Struct(_, props) => Ok(props),
            _ => bail!("{name} is a native struct"),
        }
    }

    fn read_struct(&self, r: &mut Reader, name: &str, zero: bool, depth: u32) -> Result<Value> {
        if let Some(native) = self.read_native(r, name, zero)? {
            return Ok(Value::Native(native));
        }
        if zero {
            return Ok(Value::Struct(name.to_string(), Vec::new()));
        }
        let props = if self.pkg.unversioned_properties() {
            ensure!(depth < 48, "struct nesting too deep");
            self.read_unversioned(r, name)?
        } else {
            self.read_tagged(r)?
        };
        Ok(Value::Struct(name.to_string(), props))
    }

    fn read_native(&self, r: &mut Reader, name: &str, zero: bool) -> Result<Option<Native>> {
        macro_rules! z {
            ($zero:expr, $read:expr) => {
                if zero { $zero } else { $read }
            };
        }
        Ok(Some(match name {
            "Vector" => Native::Vector(z!([0.0; 3], self.reals(r)?)),
            "Vector2D" => Native::Vector2(z!([0.0; 2], self.reals(r)?)),
            "Vector4" => Native::Vector4(z!([0.0; 4], self.reals(r)?)),
            "Rotator" => Native::Rotator(z!([0.0; 3], self.reals(r)?)),
            "Quat" => Native::Quat(z!([0.0; 4], self.reals(r)?)),
            "Plane" => Native::Plane(z!([0.0; 4], self.reals(r)?)),
            "Vector3f" => Native::Floats(z!(vec![0.0; 3], read_f32s(r, 3)?)),
            "Vector2f" => Native::Floats(z!(vec![0.0; 2], read_f32s(r, 2)?)),
            "Vector4f" | "Quat4f" | "Plane4f" => Native::Floats(z!(vec![0.0; 4], read_f32s(r, 4)?)),
            "Vector3d" => Native::Floats(z!(vec![0.0; 3], read_f64s(r, 3)?)),
            "Vector4d" | "Quat4d" | "Plane4d" => Native::Floats(z!(vec![0.0; 4], read_f64s(r, 4)?)),
            "Rotator3f" => Native::Floats(z!(vec![0.0; 3], read_f32s(r, 3)?)),
            "Rotator3d" => Native::Floats(z!(vec![0.0; 3], read_f64s(r, 3)?)),
            "Sphere" => z!(Native::Sphere([0.0; 3], 0.0), {
                let c = self.reals(r)?;
                Native::Sphere(c, self.real(r)?)
            }),
            "Box" => z!(Native::Box([0.0; 3], [0.0; 3], false), {
                let min = self.reals(r)?;
                let max = self.reals(r)?;
                Native::Box(min, max, r.u8()? != 0)
            }),
            "Box2D" => z!(Native::Box2([0.0; 2], [0.0; 2], false), {
                let min = self.reals(r)?;
                let max = self.reals(r)?;
                Native::Box2(min, max, r.u8()? != 0)
            }),
            "Box3f" => Native::Floats(z!(vec![0.0; 6], {
                let v = read_f32s(r, 6)?;
                r.u8()?;
                v
            })),
            "Box2f" => Native::Floats(z!(vec![0.0; 4], {
                let v = read_f32s(r, 4)?;
                r.u8()?;
                v
            })),
            "Color" => Native::Color(z!([0; 4], r.array()?)),
            "LinearColor" => Native::LinearColor(z!([0.0; 4], {
                let v = read_f32s(r, 4)?;
                [v[0] as f32, v[1] as f32, v[2] as f32, v[3] as f32]
            })),
            "Guid" | "GUID" => Native::Guid(z!([0; 16], r.guid()?)),
            "IntPoint" | "Int32Point" | "IntVector2" | "Int32Vector2" => {
                Native::IntPoint(z!([0; 2], [r.i32()?, r.i32()?]))
            }
            "IntVector" => Native::IntVector(z!([0; 3], [r.i32()?, r.i32()?, r.i32()?])),
            "IntVector4" | "UintVector4" | "Uint32Vector4" => {
                Native::Ints(z!(vec![0; 4], read_i32s(r, 4)?))
            }
            "UintVector2" | "Uint32Point" => Native::Ints(z!(vec![0; 2], read_i32s(r, 2)?)),
            "UintVector" => Native::Ints(z!(vec![0; 3], read_i32s(r, 3)?)),
            "FrameNumber" => Native::Ints(z!(vec![0], read_i32s(r, 1)?)),
            "DateTime" | "Timespan" => Native::Ints(z!(vec![0], vec![r.i64()?])),
            "Matrix" => Native::Matrix(Box::new(z!([0.0; 16], self.reals(r)?))),
            "Matrix44f" => Native::Matrix(Box::new(z!([0.0; 16], {
                let v = read_f32s(r, 16)?;
                let mut m = [0.0; 16];
                m.copy_from_slice(&v);
                m
            }))),
            "PerPlatformInt" => Native::PerPlatformInt(z!(0, self.per_platform(r, |r| r.i32())?)),
            "PerPlatformFloat" => {
                Native::PerPlatformFloat(z!(0.0, self.per_platform(r, |r| r.f32())?))
            }
            "PerPlatformBool" => {
                Native::PerPlatformBool(z!(false, self.per_platform(r, |r| r.bool32())?))
            }
            "PerQualityLevelInt" => Native::PerQualityInt(z!(0, per_quality(r, |r| r.i32())?)),
            "PerQualityLevelFloat" => {
                Native::PerQualityFloat(z!(0.0, per_quality(r, |r| r.f32())?))
            }
            "GameplayTagContainer" => {
                Native::Tags(z!(Vec::new(), r.vec(8, |r| self.pkg.read_name(r))?))
            }
            "SoftObjectPath"
            | "SoftClassPath"
            | "StringAssetReference"
            | "StringClassReference" => {
                return Ok(Some(Native::Tags(vec![z!(
                    String::new(),
                    self.read_soft_path(r)?
                )])));
            }
            "MaterialLayersFunctionsTree" => {
                if !zero {
                    let nodes = r.count(16)?;
                    r.bytes(nodes * 16)?;
                    let payloads = r.count(8)?;
                    r.bytes(payloads * 8)?;
                    r.i32()?;
                }
                Native::Skipped
            }
            "SkeletalMeshSamplingLODBuiltData" => {
                if !zero {
                    crate::render::skip_weighted_random_sampler(r)?;
                }
                Native::Skipped
            }
            "SkeletalMeshSamplingRegionBuiltData" => {
                if !zero {
                    let triangles = r.count(4)?;
                    r.skip(triangles * 4)?;
                    let bones = r.count(4)?;
                    r.skip(bones * 4)?;
                    crate::render::skip_weighted_random_sampler(r)?;
                    let vertices = r.count(4)?;
                    r.skip(vertices * 4)?;
                }
                Native::Skipped
            }
            _ => return Ok(None),
        }))
    }

    fn per_platform<T>(&self, r: &mut Reader, f: impl Fn(&mut Reader) -> Result<T>) -> Result<T> {
        let cooked = r.bool32()?;
        let value = f(r)?;
        if !cooked {
            let n = r.count(8)?;
            for _ in 0..n {
                self.pkg.read_name(r)?;
                f(r)?;
            }
        }
        Ok(value)
    }
}

fn per_quality<T>(r: &mut Reader, f: impl Fn(&mut Reader) -> Result<T>) -> Result<T> {
    r.bool32()?;
    let value = f(r)?;
    let n = r.count(8)?;
    for _ in 0..n {
        r.i32()?;
        f(r)?;
    }
    Ok(value)
}

fn read_f32s(r: &mut Reader, n: usize) -> Result<Vec<f64>> {
    (0..n).map(|_| r.f32().map(f64::from)).collect()
}

fn read_f64s(r: &mut Reader, n: usize) -> Result<Vec<f64>> {
    (0..n).map(|_| r.f64()).collect()
}

fn read_i32s(r: &mut Reader, n: usize) -> Result<Vec<i64>> {
    (0..n).map(|_| r.i32().map(i64::from)).collect()
}

fn parameter(nodes: &[(String, usize)], index: usize) -> Option<&[(String, usize)]> {
    let (_, count) = nodes.first()?;
    if index >= *count {
        return None;
    }
    let mut param = 1usize;
    let mut skip = index;
    while skip > 0 {
        skip = skip - 1 + nodes.get(param)?.1;
        param += 1;
    }
    nodes.get(param..)
}

fn build_type(nodes: &[(String, usize)]) -> PropType {
    let kind = nodes.first().map(|n| n.0.as_str()).unwrap_or("None");
    let mut ty = PropType::new(kind);
    let first_name = |i: usize| {
        parameter(nodes, i)
            .and_then(|p| p.first())
            .map(|n| n.0.clone())
    };
    match kind {
        "StructProperty" => ty.struct_name = first_name(0),
        "ByteProperty" | "EnumProperty" => {
            ty.enum_name = first_name(0);
            if kind == "EnumProperty" {
                ty.inner = parameter(nodes, 1).map(|p| Box::new(build_type(p)));
            }
        }
        "ArrayProperty" | "SetProperty" | "OptionalProperty" => {
            ty.inner = parameter(nodes, 0).map(|p| Box::new(build_type(p)));
        }
        "MapProperty" => {
            ty.inner = parameter(nodes, 0).map(|p| Box::new(build_type(p)));
            ty.value = parameter(nodes, 1).map(|p| Box::new(build_type(p)));
        }
        _ => {}
    }
    ty
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Bool(v) => write!(f, "{v}"),
            Value::Int(v) => write!(f, "{v}"),
            Value::UInt(v) => write!(f, "{v}"),
            Value::Float(v) => write!(f, "{v}"),
            Value::Double(v) => write!(f, "{v}"),
            Value::Byte(v) => write!(f, "{v}"),
            Value::Enum(v) | Value::Name(v) => write!(f, "{v}"),
            Value::Str(v) | Value::Text(v) => write!(f, "{v:?}"),
            Value::Object(i) => write!(f, "Object({i})"),
            Value::SoftObject(p) => write!(f, "SoftObject({p})"),
            Value::FieldPath(p) => write!(f, "FieldPath({})", p.join(".")),
            Value::Delegate(o, n) => write!(f, "Delegate({o}, {n})"),
            Value::Native(n) => write!(f, "{n:?}"),
            Value::Struct(name, props) => {
                write!(f, "{name} {{ ")?;
                for (i, p) in props.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{}: {}", p.name, p.value)?;
                }
                write!(f, " }}")
            }
            Value::Array(v) | Value::Set(v) => {
                write!(f, "[")?;
                for (i, item) in v.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    if i >= 16 {
                        write!(f, "... ({} total)", v.len())?;
                        break;
                    }
                    write!(f, "{item}")?;
                }
                write!(f, "]")
            }
            Value::Map(v) => {
                write!(f, "{{")?;
                for (i, (k, val)) in v.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    if i >= 16 {
                        write!(f, "... ({} total)", v.len())?;
                        break;
                    }
                    write!(f, "{k}: {val}")?;
                }
                write!(f, "}}")
            }
            Value::Optional(None) => write!(f, "None"),
            Value::Optional(Some(v)) => write!(f, "Some({v})"),
            Value::Skipped(kind, size) => write!(f, "<{kind}, {size} bytes, not decoded>"),
        }
    }
}
