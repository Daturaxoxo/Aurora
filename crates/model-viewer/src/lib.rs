mod archive;
mod blueprint;
mod bulk;
mod character;
mod gl_preview;
mod layers;
mod material;
mod menu;
mod mesh;
mod package;
mod pak;
mod parts;
mod preview;
mod properties;
mod render;
mod skeletal_mesh;
mod static_mesh;
mod texture;
mod usmap;
mod version;
mod vfs;

use anyhow::Context;
pub use material::{MaterialData, ScalarParam, TextureParam, VectorParam};
pub use mesh::{
    Aabb, Bone, LodData, MAX_INFLUENCES, MaterialSlot, MeshData, Morph, MorphDelta, Section,
    Skeleton, SkinData, Transform,
};
pub use texture::{Mip, TexFormat, TextureData};

pub use gl_preview::{GlPreview, OrbitCamera};
pub use glow;
use mesh::MeshDetail;
pub use preview::{
    Outfit, Outfits, PreviewDraw, PreviewModel, PreviewPixels, PreviewTexture, PreviewVertex,
    Switch,
};

pub use package::{ObjectRef, Package};
pub use properties::{Native, Property, Value};
pub use version::Game;
pub use vfs::{OverlayId, Vfs, normalize_path};

#[derive(Debug, Clone)]
pub struct Unsupported(pub String);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unsupported: {}", self.0)
    }
}

impl std::error::Error for Unsupported {}

#[derive(Debug, Clone)]
pub struct AssetEntry {
    pub path: String,
    pub layer: std::sync::Arc<str>,
}

#[derive(Debug, Clone)]
pub struct RawPackage {
    pub game: Game,
    pub path: String,
    pub uasset: Vec<u8>,
    pub uexp: Vec<u8>,
    pub ubulk: Option<Vec<u8>>,
    pub uptnl: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct ExportInfo {
    pub index: usize,
    pub name: String,
    pub class: String,
    pub outer: Option<String>,
    pub serial_size: i64,
    pub properties: Result<Vec<Property>, String>,
}

impl Vfs {
    pub fn load_package(&self, path: &str) -> anyhow::Result<Package> {
        Package::parse(self.read_package(path)?)
    }

    pub fn load_static_mesh(&self, path: &str) -> anyhow::Result<MeshData> {
        self.read_static_mesh(&self.load_package(path)?, MeshDetail::Full)
    }

    pub(crate) fn read_static_mesh(
        &self,
        pkg: &Package,
        detail: MeshDetail,
    ) -> anyhow::Result<MeshData> {
        let path = &pkg.path;
        let export = pkg.find_export(&["StaticMesh"])?;
        let data = pkg.export_data(export)?;
        let mut r = archive::Reader::new(data);
        let ctx = properties::PropCtx {
            pkg,
            usmap: self.usmap(),
        };
        let props = ctx
            .read_object(
                &mut r,
                "StaticMesh",
                pkg.header.exports[export].object_flags,
            )
            .with_context(|| format!("{path}: StaticMesh properties"))?;
        static_mesh::read(pkg, export, &props, &mut r, detail)
            .with_context(|| format!("{path}: StaticMesh render data"))
    }

    pub fn load_skeletal_mesh(&self, path: &str) -> anyhow::Result<MeshData> {
        self.read_skeletal_mesh(&self.load_package(path)?, MeshDetail::Full)
    }

    pub(crate) fn read_skeletal_mesh(
        &self,
        pkg: &Package,
        detail: MeshDetail,
    ) -> anyhow::Result<MeshData> {
        let path = &pkg.path;
        let export = pkg.find_export(&["SkeletalMesh"])?;
        let data = pkg.export_data(export)?;
        let mut r = archive::Reader::new(data);
        let ctx = properties::PropCtx {
            pkg,
            usmap: self.usmap(),
        };
        let props = ctx
            .read_object(
                &mut r,
                "SkeletalMesh",
                pkg.header.exports[export].object_flags,
            )
            .with_context(|| format!("{path}: SkeletalMesh properties"))?;
        skeletal_mesh::read(pkg, export, &props, &mut r, detail)
            .with_context(|| format!("{path}: SkeletalMesh render data"))
    }

    pub fn load_material(&self, path: &str) -> anyhow::Result<MaterialData> {
        material::read(self, path).with_context(|| format!("{path}: material"))
    }

    pub fn load_texture(&self, path: &str) -> anyhow::Result<TextureData> {
        self.read_texture(path, None)
    }

    pub(crate) fn read_texture(
        &self,
        path: &str,
        max_size: Option<u32>,
    ) -> anyhow::Result<TextureData> {
        let pkg = self.load_package(path)?;
        let export = pkg.find_export(&["Texture2D", "CurveLinearColorAtlas"])?;
        let class = pkg.export_class(export);
        let data = pkg.export_data(export)?;
        let mut r = archive::Reader::new(data);
        let ctx = properties::PropCtx {
            pkg: &pkg,
            usmap: self.usmap(),
        };
        let props = ctx
            .read_object(&mut r, &class, pkg.header.exports[export].object_flags)
            .with_context(|| format!("{path}: Texture2D properties"))?;
        texture::read(&pkg, &props, &mut r, max_size)
            .with_context(|| format!("{path}: Texture2D platform data"))
    }

    pub fn dump_exports(&self, path: &str) -> anyhow::Result<(Package, Vec<ExportInfo>)> {
        let pkg = self.load_package(path)?;
        let ctx = properties::PropCtx {
            pkg: &pkg,
            usmap: self.usmap(),
        };
        let mut out = Vec::new();
        for (i, e) in pkg.header.exports.iter().enumerate() {
            let class = pkg.export_class(i);
            let props = pkg
                .export_data(i)
                .and_then(|data| {
                    ctx.read_object(&mut archive::Reader::new(data), &class, e.object_flags)
                })
                .map_err(|err| format!("{err:#}"));
            out.push(ExportInfo {
                index: i,
                name: e.object_name.clone(),
                class,
                outer: pkg.resolve(e.outer_index).map(|o| o.name),
                serial_size: e.serial_size,
                properties: props,
            });
        }
        Ok((pkg, out))
    }
}
