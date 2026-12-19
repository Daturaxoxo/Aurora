use crate::{Aabb, MeshData, OverlayId, Vfs};
use anyhow::{Context, Result, bail};
use log::warn;
use std::collections::HashMap;

const MAX_TEXTURE_SIZE: u32 = 2048;
const BASE_COLOR_PARAM: &str = "BaseColor";
const MASKED_BLEND: &str = "BLEND_Masked";

#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct PreviewVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

#[derive(Debug, Clone)]
pub struct PreviewDraw {
    pub first_index: u32,
    pub index_count: u32,
    pub texture: Option<usize>,
    pub alpha_clip: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct PreviewTexture {
    pub width: u32,
    pub height: u32,
    pub srgb: bool,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct PreviewModel {
    pub name: String,
    pub vertices: Vec<PreviewVertex>,
    pub indices: Vec<u32>,
    pub draws: Vec<PreviewDraw>,
    pub textures: Vec<PreviewTexture>,
    pub bounds: Aabb,
}

struct SlotLook {
    texture: Option<usize>,
    alpha_clip: Option<f32>,
}

impl Vfs {
    pub fn load_preview(&self, overlay: OverlayId) -> Result<PreviewModel> {
        let mesh = self.load_overlay_mesh(overlay)?;
        let lod = mesh.lods.first().context("mesh has no LODs")?;
        let uvs = lod.uvs.first();
        let vertices = lod
            .positions
            .iter()
            .enumerate()
            .map(|(i, &position)| PreviewVertex {
                position,
                normal: lod.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]),
                uv: uvs.and_then(|c| c.get(i)).copied().unwrap_or_default(),
            })
            .collect();

        let mut textures = Vec::new();
        let mut by_path = HashMap::new();
        let looks: Vec<SlotLook> = mesh
            .materials
            .iter()
            .map(|slot| match &slot.material_path {
                Some(path) => self.slot_look(path, &mut textures, &mut by_path),
                None => SlotLook {
                    texture: None,
                    alpha_clip: None,
                },
            })
            .collect();

        let draws = lod
            .sections
            .iter()
            .map(|s| {
                let look = looks.get(s.material_index as usize);
                PreviewDraw {
                    first_index: s.first_index,
                    index_count: s.index_count,
                    texture: look.and_then(|l| l.texture),
                    alpha_clip: look.and_then(|l| l.alpha_clip),
                }
            })
            .collect();

        Ok(PreviewModel {
            name: mesh.name.clone(),
            vertices,
            indices: lod.indices.clone(),
            draws,
            textures,
            bounds: mesh.bounds,
        })
    }

    fn load_overlay_mesh(&self, overlay: OverlayId) -> Result<MeshData> {
        let mut skeletal = None;
        let mut fixed = None;
        for entry in self.overlay_entries(overlay) {
            let Ok(pkg) = self.load_package(&entry.path) else {
                continue;
            };
            if skeletal.is_none() && pkg.find_export(&["SkeletalMesh"]).is_ok() {
                skeletal = Some(entry.path.clone());
            } else if fixed.is_none() && pkg.find_export(&["StaticMesh"]).is_ok() {
                fixed = Some(entry.path.clone());
            }
        }
        match (skeletal, fixed) {
            (Some(path), _) => self.load_skeletal_mesh(&path),
            (None, Some(path)) => self.load_static_mesh(&path),
            (None, None) => bail!("the mod contains no SkeletalMesh or StaticMesh"),
        }
    }

    fn slot_look(
        &self,
        material_path: &str,
        textures: &mut Vec<PreviewTexture>,
        by_path: &mut HashMap<String, Option<usize>>,
    ) -> SlotLook {
        let material = match self.load_material(material_path) {
            Ok(m) => m,
            Err(e) => {
                warn!("preview: {e:#}");
                return SlotLook {
                    texture: None,
                    alpha_clip: None,
                };
            }
        };
        let alpha_clip =
            (material.blend_mode == MASKED_BLEND).then_some(material.opacity_mask_clip);
        let texture_path = material
            .textures
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(BASE_COLOR_PARAM))
            .and_then(|t| t.texture.clone());
        let texture = texture_path.and_then(|path| {
            *by_path
                .entry(path.clone())
                .or_insert_with(|| match self.load_preview_texture(&path) {
                    Ok(t) => {
                        textures.push(t);
                        Some(textures.len() - 1)
                    }
                    Err(e) => {
                        warn!("preview: {e:#}");
                        None
                    }
                })
        });
        SlotLook {
            texture,
            alpha_clip,
        }
    }

    fn load_preview_texture(&self, path: &str) -> Result<PreviewTexture> {
        let tex = self.load_texture(path)?;
        let mip = tex
            .mips
            .iter()
            .position(|m| m.width.max(m.height) <= MAX_TEXTURE_SIZE)
            .unwrap_or(tex.mips.len().saturating_sub(1));
        let m = tex
            .mips
            .get(mip)
            .with_context(|| format!("{path}: no mips"))?;
        Ok(PreviewTexture {
            width: m.width,
            height: m.height,
            srgb: tex.srgb,
            rgba: tex
                .decode_rgba8(mip)
                .with_context(|| format!("{path}: decode"))?,
        })
    }
}
