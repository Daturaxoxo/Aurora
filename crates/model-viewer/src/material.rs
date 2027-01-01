// Ported from CUE4Parse (Apache-2.0):
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Exports/Material/UMaterialInterface.cs
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Exports/Material/UMaterialInstance.cs
// https://github.com/FabianFG/CUE4Parse/blob/master/CUE4Parse/UE4/Assets/Exports/Material/UMaterial.cs

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail, ensure};
use rayon::prelude::*;

use crate::archive::Reader;
use crate::properties::{self, Native, PropCtx, Property, Value};
use crate::vfs::{Vfs, normalize_path};

const SCALAR: usize = 0;
const VECTOR: usize = 1;
const TEXTURE: usize = 3;
const MAX_CHAIN: usize = 32;

type ParamKey = (String, Option<i32>);

#[derive(Debug, Clone, Default)]
pub struct MaterialData {
    pub path: String,
    pub chain: Vec<String>,
    pub blend_mode: String,
    pub shading_model: String,
    pub opacity_mask_clip: f32,
    pub two_sided: bool,
    pub textures: Vec<TextureParam>,
    pub scalars: Vec<ScalarParam>,
    pub vectors: Vec<VectorParam>,
}

#[derive(Debug, Clone)]
pub struct TextureParam {
    pub name: String,
    pub layer: Option<i32>,
    pub texture: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct ScalarParam {
    pub name: String,
    pub layer: Option<i32>,
    pub value: f32,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct VectorParam {
    pub name: String,
    pub layer: Option<i32>,
    pub value: [f32; 4],
    pub source: String,
}

trait Param {
    fn key(&self) -> (&str, Option<i32>);
}

macro_rules! impl_param {
    ($($t:ty),*) => {$(
        impl Param for $t {
            fn key(&self) -> (&str, Option<i32>) {
                (&self.name, self.layer)
            }
        }
    )*};
}
impl_param!(TextureParam, ScalarParam, VectorParam);

fn push<T: Param>(out: &mut Vec<T>, param: T) {
    if !out.iter().any(|p| p.key() == param.key()) {
        out.push(param);
    }
}

#[derive(Default, Clone)]
struct Base {
    blend_mode: Option<String>,
    shading_model: Option<String>,
    opacity_mask_clip: Option<f32>,
    two_sided: Option<bool>,
}

impl Base {
    fn fill(&mut self, other: Base) {
        self.blend_mode = self.blend_mode.take().or(other.blend_mode);
        self.shading_model = self.shading_model.take().or(other.shading_model);
        self.opacity_mask_clip = self.opacity_mask_clip.or(other.opacity_mask_clip);
        self.two_sided = self.two_sided.or(other.two_sided);
    }
}

fn param_info(info: &[Property]) -> Result<ParamKey> {
    let name = properties::find(info, "Name")
        .and_then(Value::as_name)
        .context("material parameter without a name")?
        .to_string();
    let association = properties::find(info, "Association")
        .and_then(Value::as_name)
        .map(enum_value)
        .unwrap_or("GlobalParameter");
    let layer = match association {
        "GlobalParameter" => None,
        "LayerParameter" => Some(
            properties::find(info, "Index")
                .and_then(Value::as_i64)
                .and_then(|i| i32::try_from(i).ok())
                .context("layer parameter without an index")?,
        ),
        other => bail!("{name}: unsupported material parameter association {other}"),
    };
    Ok((name, layer))
}

fn enum_value(s: &str) -> &str {
    s.rsplit_once("::").map_or(s, |(_, v)| v)
}

fn linear_color(v: &Value) -> Option<[f32; 4]> {
    match v {
        Value::Native(Native::LinearColor(c)) => Some(*c),
        _ => None,
    }
}

#[derive(Default)]
pub struct Cache(Mutex<HashMap<String, Arc<Link>>>);

impl Cache {
    fn get(&self, path: &str) -> Option<Arc<Link>> {
        self.0.lock().ok()?.get(path).cloned()
    }

    fn insert(&self, path: String, link: Arc<Link>) {
        if let Ok(mut links) = self.0.lock() {
            links.insert(path, link);
        }
    }
}

struct Link {
    data: MaterialData,
    base: Base,
    parent: Option<String>,
}

pub fn preload(vfs: &Vfs, paths: impl Iterator<Item = String>) {
    let mut paths: HashSet<String> = paths.map(|p| normalize_path(&p)).collect();
    for _ in 0..MAX_CHAIN {
        paths = paths
            .par_iter()
            .filter_map(|path| load_link(vfs, path).ok()?.parent.clone())
            .collect();
    }
}

fn load_link(vfs: &Vfs, path: &str) -> Result<Arc<Link>> {
    if let Some(link) = vfs.materials.get(path) {
        return Ok(link);
    }
    
    let link = Arc::new(read_link(vfs, path)?);
    vfs.materials.insert(path.to_string(), link.clone());
    
    Ok(link)
}

fn read_link(vfs: &Vfs, path: &str) -> Result<Link> {
    let mut data = MaterialData::default();
    let pkg = vfs.load_package(path)?;
    let export = pkg.find_export(&["MaterialInstanceConstant", "Material"])?;
    let class = pkg.export_class(export);
    let bytes = pkg.export_data(export)?;
    let mut r = Reader::new(bytes);
    let ctx = PropCtx {
        pkg: &pkg,
        usmap: vfs.usmap(),
    };
    
    let props = ctx
        .read_object(&mut r, &class, pkg.header.exports[export].object_flags)
        .with_context(|| format!("{path}: {class} properties"))?;
    if class.eq_ignore_ascii_case("Material") {
        if r.bool32()
            .with_context(|| format!("{path}: bSavedCachedExpressionData"))?
        {
            let cached = ctx
                .read_struct_props(&mut r, "MaterialCachedExpressionData")
                .with_context(|| format!("{path}: CachedExpressionData"))?;
            read_cached(&mut data, &cached, path)
                .with_context(|| format!("{path}: CachedExpressionData parameters"))?;
        }
        
        return Ok(Link {
            data,
            base: material_base(&props),
            parent: None,
        });
    }
    
    read_instance(&mut data, &pkg, &props, path)
        .with_context(|| format!("{path}: parameter values"))?;
    let parent = properties::find(&props, "Parent")
        .and_then(Value::as_object)
        .and_then(|i| pkg.object_path(i))
        .map(|p| normalize_path(&p))
        .with_context(|| format!("{path}: material instance has no parent"))?;

    Ok(Link {
        data,
        base: instance_overrides(&props),
        parent: Some(parent),
    })
}

pub fn read(vfs: &Vfs, material_path: &str) -> Result<MaterialData> {
    let mut data = MaterialData {
        path: normalize_path(material_path),
        ..Default::default()
    };
    let mut base = Base::default();
    let mut next = Some(data.path.clone());
    while let Some(path) = next.take() {
        ensure!(
            data.chain.len() < MAX_CHAIN,
            "material parent chain too long"
        );
        ensure!(
            !data.chain.iter().any(|c| c.eq_ignore_ascii_case(&path)),
            "material parent cycle at {path}"
        );
        data.chain.push(path.clone());
        let link = load_link(vfs, &path)?;
        base.fill(link.base.clone());
        for param in &link.data.textures {
            push(&mut data.textures, param.clone());
        }
        for param in &link.data.scalars {
            push(&mut data.scalars, param.clone());
        }
        for param in &link.data.vectors {
            push(&mut data.vectors, param.clone());
        }
        next = link.parent.clone();
    }
    data.blend_mode = base.blend_mode.unwrap_or_else(|| "BLEND_Opaque".into());
    data.shading_model = base
        .shading_model
        .unwrap_or_else(|| "MSM_DefaultLit".into());
    data.opacity_mask_clip = base.opacity_mask_clip.unwrap_or(0.3333);
    data.two_sided = base.two_sided.unwrap_or(false);
    Ok(data)
}

fn material_base(props: &[Property]) -> Base {
    Base {
        blend_mode: Some(
            properties::find(props, "BlendMode")
                .and_then(Value::as_name)
                .map_or("BLEND_Opaque", enum_value)
                .to_string(),
        ),
        shading_model: Some(
            properties::find(props, "ShadingModel")
                .and_then(Value::as_name)
                .map_or("MSM_DefaultLit", enum_value)
                .to_string(),
        ),
        opacity_mask_clip: Some(
            properties::find(props, "OpacityMaskClipValue")
                .and_then(Value::as_f64)
                .map_or(0.3333, |v| v as f32),
        ),
        two_sided: Some(
            properties::find(props, "TwoSided")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ),
    }
}

fn instance_overrides(props: &[Property]) -> Base {
    let Some(o) = properties::find(props, "BasePropertyOverrides").and_then(Value::as_struct)
    else {
        return Base::default();
    };
    let flag = |name: &str| {
        properties::find(o, name)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    Base {
        blend_mode: flag("bOverride_BlendMode").then(|| {
            properties::find(o, "BlendMode")
                .and_then(Value::as_name)
                .map_or("BLEND_Opaque", enum_value)
                .to_string()
        }),
        shading_model: flag("bOverride_ShadingModel").then(|| {
            properties::find(o, "ShadingModel")
                .and_then(Value::as_name)
                .map_or("MSM_DefaultLit", enum_value)
                .to_string()
        }),
        opacity_mask_clip: flag("bOverride_OpacityMaskClipValue").then(|| {
            properties::find(o, "OpacityMaskClipValue")
                .and_then(Value::as_f64)
                .map_or(0.0, |v| v as f32)
        }),
        two_sided: flag("bOverride_TwoSided").then(|| {
            properties::find(o, "TwoSided")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        }),
    }
}

fn instance_params<'a>(
    props: &'a [Property],
    name: &str,
) -> impl Iterator<Item = Result<(ParamKey, &'a Value)>> {
    properties::find(props, name)
        .and_then(Value::as_array)
        .unwrap_or(&[])
        .iter()
        .filter_map(|v| {
            let fields = v.as_struct()?;
            let value = properties::find(fields, "ParameterValue")?;
            Some(
                properties::find(fields, "ParameterInfo")
                    .and_then(Value::as_struct)
                    .context("parameter value without ParameterInfo")
                    .and_then(param_info)
                    .map(|key| (key, value)),
            )
        })
}

fn read_instance(
    data: &mut MaterialData,
    pkg: &crate::Package,
    props: &[Property],
    source: &str,
) -> Result<()> {
    for p in instance_params(props, "TextureParameterValues") {
        let ((name, layer), value) = p?;
        let texture = value.as_object().and_then(|i| pkg.object_path(i));
        push(
            &mut data.textures,
            TextureParam {
                name,
                layer,
                texture,
                source: source.to_string(),
            },
        );
    }
    for p in instance_params(props, "ScalarParameterValues") {
        let ((name, layer), value) = p?;
        let value = value.as_f64().context("scalar parameter is not a number")? as f32;
        push(
            &mut data.scalars,
            ScalarParam {
                name,
                layer,
                value,
                source: source.to_string(),
            },
        );
    }
    for p in instance_params(props, "VectorParameterValues") {
        let ((name, layer), value) = p?;
        let value = linear_color(value).context("vector parameter is not a LinearColor")?;
        push(
            &mut data.vectors,
            VectorParam {
                name,
                layer,
                value,
                source: source.to_string(),
            },
        );
    }
    Ok(())
}

fn cached_entries<'a>(
    cached: &'a [Property],
    kind: usize,
    values: &str,
) -> Result<Vec<(ParamKey, &'a Value)>> {
    let infos = cached
        .iter()
        .find(|p| p.name == "RuntimeEntries" && p.array_index as usize == kind)
        .and_then(|p| p.value.as_struct())
        .and_then(|e| properties::find(e, "ParameterInfoSet"))
        .and_then(Value::as_array)
        .unwrap_or(&[]);
    let values = properties::find(cached, values)
        .and_then(Value::as_array)
        .unwrap_or(&[]);
    ensure!(
        infos.len() == values.len(),
        "{} parameters of type {kind} but {} values",
        infos.len(),
        values.len()
    );
    infos
        .iter()
        .zip(values)
        .map(|(info, value)| {
            let info = info
                .as_struct()
                .context("ParameterInfoSet entry is not a struct")?;
            Ok((param_info(info)?, value))
        })
        .collect()
}

fn read_cached(data: &mut MaterialData, cached: &[Property], source: &str) -> Result<()> {
    for ((name, layer), value) in cached_entries(cached, TEXTURE, "TextureValues")? {
        let texture = match value {
            Value::SoftObject(s) if !s.is_empty() => Some(s.clone()),
            Value::SoftObject(_) => None,
            _ => bail!("{name}: texture value is not a soft object path"),
        };
        push(
            &mut data.textures,
            TextureParam {
                name,
                layer,
                texture,
                source: source.to_string(),
            },
        );
    }
    for ((name, layer), value) in cached_entries(cached, SCALAR, "ScalarValues")? {
        let value = value
            .as_f64()
            .with_context(|| format!("{name}: scalar value is not a number"))?
            as f32;
        push(
            &mut data.scalars,
            ScalarParam {
                name,
                layer,
                value,
                source: source.to_string(),
            },
        );
    }
    for ((name, layer), value) in cached_entries(cached, VECTOR, "VectorValues")? {
        let value = linear_color(value)
            .with_context(|| format!("{name}: vector value is not a LinearColor"))?;
        push(
            &mut data.vectors,
            VectorParam {
                name,
                layer,
                value,
                source: source.to_string(),
            },
        );
    }
    Ok(())
}
