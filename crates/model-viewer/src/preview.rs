use crate::blueprint::{MaterialOverride, Script, ScriptedOutfit, SlotOverrides, Wardrobe};
use crate::character::{self, Character};
use crate::layers::LayerScript;
use crate::material;
use crate::menu::MeshMenu;
use crate::mesh::MeshDetail;
use crate::parts;
use crate::texture::{Mip, TexFormat};
use crate::{Aabb, MeshData, OverlayId, Package, Vfs};
use anyhow::{Context, Result, anyhow, ensure};
use log::warn;
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

const MAX_TEXTURE_SIZE: u32 = 2048;
const MASKED_BLEND: &str = "BLEND_Masked";
const PART_SUFFIX: &str = "_p";
const STATE_SUFFIX: &str = "_State01";
const ATTACHMENT_RATIO: usize = 10;
const MIN_COMBINED_OUTFITS: usize = 8;
const SKIRT_LENGTH: &str = "Skirt length";
const NO_MESH: &str = "the mod contains no mesh and no character textures";
const OVERLAY_BLENDS: [&str; 2] = ["BLEND_Additive", "BLEND_Modulate"];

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
    pub pixels: PreviewPixels,
}

#[derive(Debug, Clone)]
pub enum PreviewPixels {
    Rgba8(Vec<u8>),
    Blocks(TexFormat, Vec<Mip>),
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

#[derive(Debug, Clone)]
pub struct Outfit {
    pub name: Option<String>,
    meshes: Vec<String>,
    script: Option<ScriptedOutfit>,
    wardrobe: Option<Choices>,
    layers: Option<Layers>,
    menu: Option<Menu>,
}

#[derive(Debug, Clone)]
struct Menu {
    script: Arc<MeshMenu>,
    chosen: Vec<usize>,
}

#[derive(Debug, Clone)]
struct Layers {
    script: Arc<LayerScript>,
    tab: usize,
    on: Vec<bool>,
    length: usize,
}

impl Layers {
    fn switches(&self) -> Vec<Switch> {
        let Some(tab) = self.script.tabs.get(self.tab) else {
            return Vec::new();
        };
        
        let mut switches: Vec<Switch> = tab
            .pieces
            .iter()
            .zip(&self.on)
            .enumerate()
            .map(|(toggle, (piece, on))| Switch {
                toggle,
                name: piece.name.clone(),
                count: 2,
                index: usize::from(!on),
            })
            .collect();

        if tab.lengths > 1 {
            switches.push(Switch {
                toggle: self.on.len(),
                name: SKIRT_LENGTH.to_string(),
                count: tab.lengths,
                index: self.length,
            });
        }

        switches
    }

    fn choose(&mut self, toggle: usize, option: usize) {
        match self.on.get_mut(toggle) {
            Some(on) => *on = option == 0,
            None => self.length = option,
        }
    }

    fn meshes(&self) -> Result<Vec<String>> {
        let tab = self.script.tabs.get(self.tab).context(NO_MESH)?;
        self.script.meshes(tab, &self.on, self.length)
    }
}

#[derive(Debug, Clone)]
struct Choices {
    wardrobe: Arc<Wardrobe>,
    meshes: Vec<String>,
    chosen: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct Switch {
    pub toggle: usize,
    pub name: String,
    pub count: usize,
    pub index: usize,
}

impl Outfit {
    pub fn switches(&self) -> Vec<Switch> {
        if let Some(layers) = &self.layers {
            return layers.switches();
        }

        if let Some(menu) = &self.menu {
            let choices = menu.script.choices.iter().zip(&menu.chosen);
            return choices
                .enumerate()
                .map(|(toggle, (choice, &index))| Switch {
                    toggle,
                    name: choice.name.clone(),
                    count: choice.options.len(),
                    index,
                })
                .collect();
        }

        let Some(Choices {
            wardrobe,
            meshes,
            chosen,
        }) = &self.wardrobe
        else {
            return Vec::new();
        };

        let current = wardrobe.overrides(meshes, chosen);
        wardrobe
            .toggles
            .iter()
            .zip(chosen)
            .enumerate()
            .filter(|(toggle, _)| {
                wardrobe
                    .alternatives(*toggle, chosen)
                    .any(|other| wardrobe.overrides(meshes, &other) != current)
            })
            .map(|(toggle, (t, &index))| Switch {
                toggle,
                name: t.name.clone(),
                count: t.values.len(),
                index,
            })
            .collect()
    }

    pub fn choose(&mut self, toggle: usize, option: usize) {
        if let Some(layers) = &mut self.layers {
            layers.choose(toggle, option);
            return;
        }

        let chosen = match (&mut self.menu, &mut self.wardrobe) {
            (Some(menu), _) => &mut menu.chosen,
            (None, Some(choices)) => &mut choices.chosen,
            (None, None) => return,
        };
        if let Some(chosen) = chosen.get_mut(toggle) {
            *chosen = option;
        }
    }

    fn overrides(&self) -> HashMap<String, SlotOverrides> {
        let mut all = self
            .wardrobe
            .as_ref()
            .map(|c| c.wardrobe.overrides(&c.meshes, &c.chosen))
            .unwrap_or_default();
        for mesh in &self.meshes {
            let Some(scripted) = self.script.as_ref().and_then(|s| s.overrides(mesh)) else {
                continue;
            };
            let slots = all.entry(mesh.clone()).or_default();
            for (slot, change) in scripted {
                let hidden = slots.get(slot).is_some_and(|s| s.hidden);
                slots.insert(
                    *slot,
                    MaterialOverride {
                        hidden,
                        ..change.clone()
                    },
                );
            }
        }

        all
    }
}

#[derive(Debug, Clone)]
pub struct Outfits {
    pub list: Vec<Outfit>,
    pub default: usize,
    pub parts: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MeshKind {
    Skeletal,
    Static,
}

#[derive(Default)]
struct SlotLook {
    texture: Option<String>,
    alpha_clip: Option<f32>,
    hidden: bool,
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

fn package_kind(pkg: &Package) -> Option<MeshKind> {
    if pkg.export_of_class(&["SkeletalMesh"]).is_some() {
        Some(MeshKind::Skeletal)
    } else if pkg.export_of_class(&["StaticMesh"]).is_some() {
        Some(MeshKind::Static)
    } else {
        None
    }
}

fn part_groups<'a>(paths: &[&'a str]) -> Vec<Vec<&'a str>> {
    let mut groups: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for path in paths {
        let mut key = path.to_ascii_lowercase();
        let stem = key.trim_end_matches(|c: char| c.is_ascii_digit());
        if stem.len() < key.len() && stem.ends_with(PART_SUFFIX) {
            key.truncate(stem.len());
        }
        groups.entry(key).or_default().push(path);
    }
    groups.into_values().collect()
}

fn outfit_name(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    let name = name.strip_prefix("SK_").unwrap_or(name);
    let name = name.strip_prefix("player_").unwrap_or(name);
    let name = name.strip_suffix("_Body01").unwrap_or(name);
    let name = name.strip_suffix("_skin").unwrap_or(name);
    name.to_string()
}

fn group_outfit(group: &[&str]) -> Outfit {
    let path = group.first().copied().unwrap_or_default();
    let stem = path.trim_end_matches(|c: char| c.is_ascii_digit());
    let name = if group.len() > 1 {
        &stem[..stem.len().saturating_sub(PART_SUFFIX.len())]
    } else {
        path
    };
    Outfit {
        name: Some(outfit_name(name)),
        meshes: group.iter().map(|p| p.to_string()).collect(),
        script: None,
        wardrobe: None,
        layers: None,
        menu: None,
    }
}

fn menu_outfit(character: &Character, mod_meshes: &[&str], script: &Script) -> Option<Outfit> {
    let (menu, chosen, meshes) = script.menus.iter().find_map(|menu| {
        let chosen = menu.defaults();
        let meshes = menu.meshes(&chosen);
        let picks_body = meshes.iter().any(|mesh| {
            character::is_body(mesh) && mod_meshes.iter().any(|m| m.eq_ignore_ascii_case(mesh))
        });
        picks_body.then_some((menu, chosen, meshes))
    })?;

    let mut slots = character.clone();
    for slot in &script.always_hidden {
        slots.remove(slot);
    }
    for mesh in &meshes {
        slots.remove(character::slot_of(mesh).unwrap_or(character::BODY));
    }

    Some(Outfit {
        name: None,
        meshes: slots.meshes().map(str::to_string).collect(),
        script: None,
        wardrobe: None,
        layers: None,
        menu: Some(Menu {
            script: Arc::new(menu.clone()),
            chosen,
        }),
    })
}

fn used_slots(mesh: &MeshData) -> impl Iterator<Item = usize> + '_ {
    let sections = mesh.lods.first().map_or(&[][..], |l| &l.sections);
    sections.iter().map(|s| s.material_index as usize)
}

fn slot_material<'a>(
    mesh: &'a MeshData,
    overrides: Option<&'a SlotOverrides>,
    slot: usize,
) -> Option<&'a String> {
    let changed = overrides.and_then(|o| o.get(&slot));
    if changed.is_some_and(|c| c.hidden) {
        return None;
    }

    changed
        .and_then(|c| c.material.as_ref())
        .or(mesh.materials.get(slot)?.material_path.as_ref())
}

fn same_look(a: &MeshData, b: &MeshData) -> bool {
    let (Some(x), Some(y)) = (a.lods.first(), b.lods.first()) else {
        return false;
    };

    a.materials == b.materials
        && x.sections == y.sections
        && x.indices == y.indices
        && x.positions == y.positions
        && x.uvs == y.uvs
}

impl Vfs {
    pub fn mod_paks(&mut self, dir: &Path) -> Result<Vec<String>> {
        let overlay = self.mount_mod(dir)?;
        let names = self.overlay_paks(overlay).map(|paks| {
            let names = |shows: &(dyn Fn(&str) -> bool + Sync)| -> Vec<String> {
                paks.par_iter()
                    .filter(|(_, paths)| paths.par_iter().any(|p| shows(p)))
                    .map(|(name, _)| name.clone())
                    .collect()
            };
            let with_mesh = names(&|p| self.mesh_kind(p).is_some());
            if with_mesh.is_empty() {
                names(&|p| Character::from_path(self, p).is_some())
            } else {
                with_mesh
            }
        });
        let names = names?;
        ensure!(!names.is_empty(), NO_MESH);
        Ok(names)
    }

    pub fn pak_outfits(&mut self, dir: &Path, pak: &str) -> Result<Outfits> {
        self.with_pak(dir, pak, Self::outfits)
    }

    pub fn load_outfit(&mut self, dir: &Path, pak: &str, outfit: &Outfit) -> Result<PreviewModel> {
        self.with_pak(dir, pak, |vfs, _| vfs.load_preview(outfit))
    }

    fn with_pak<T>(
        &mut self,
        dir: &Path,
        pak: &str,
        read: impl FnOnce(&Self, OverlayId) -> Result<T>,
    ) -> Result<T> {
        let overlay = self.mount_mod_pak(dir, pak)?;
        read(self, overlay)
    }

    fn load_preview(&self, outfit: &Outfit) -> Result<PreviewModel> {
        let mut paths = match (&outfit.layers, &outfit.menu) {
            (Some(layers), _) => layers.meshes()?,
            (None, Some(menu)) => menu.script.meshes(&menu.chosen),
            (None, None) => Vec::new(),
        };
        paths.extend(outfit.meshes.iter().cloned());
        let mut parts = Vec::with_capacity(paths.len());
        let mut error = None;
        let meshes: Vec<_> = paths.par_iter().map(|path| self.load_mesh(path)).collect();
        for (path, mesh) in paths.iter().zip(meshes) {
            match mesh {
                Ok(m) => parts.push((path, m)),
                Err(e) => {
                    warn!("preview: {e:#}");
                    error = Some(e);
                }
            }
        }
        let Some((_, first)) = parts.first() else {
            return Err(error.unwrap_or_else(|| anyhow!(NO_MESH)));
        };
        let mut model = PreviewModel {
            name: first.name.clone(),
            vertices: Vec::new(),
            indices: Vec::new(),
            draws: Vec::new(),
            textures: Vec::new(),
            bounds: first.bounds,
        };
        let mut texture_paths = Vec::new();
        let overrides = outfit.overrides();
        let materials = parts.iter().flat_map(|(path, part)| {
            let overrides = overrides.get(path.as_str());
            used_slots(part).filter_map(move |i| slot_material(part, overrides, i).cloned())
        });
        material::preload(self, materials);
        for (path, part) in &parts {
            self.append_part(
                &mut model,
                part,
                overrides.get(path.as_str()),
                &mut texture_paths,
            )?;
        }
        self.load_textures(&mut model, &texture_paths);
        Ok(model)
    }

    fn load_textures(&self, model: &mut PreviewModel, paths: &[String]) {
        let loaded: Vec<_> = paths
            .par_iter()
            .map(|path| self.load_preview_texture(path))
            .collect();
        let mut indices = Vec::with_capacity(paths.len());
        for texture in loaded {
            indices.push(match texture {
                Ok(t) => {
                    model.textures.push(t);
                    Some(model.textures.len() - 1)
                }
                Err(e) => {
                    warn!("preview: {e:#}");
                    None
                }
            });
        }
        for draw in &mut model.draws {
            draw.texture = draw.texture.and_then(|i| indices[i]);
        }
    }

    fn append_part(
        &self,
        model: &mut PreviewModel,
        mesh: &MeshData,
        overrides: Option<&SlotOverrides>,
        texture_paths: &mut Vec<String>,
    ) -> Result<()> {
        let lod = mesh.lods.first().context("mesh has no LODs")?;
        let base_vertex = u32::try_from(model.vertices.len()).context("too many vertices")?;
        let base_index = u32::try_from(model.indices.len()).context("too many indices")?;
        let uvs = lod.uvs.first();
        model
            .vertices
            .extend(
                lod.positions
                    .iter()
                    .enumerate()
                    .map(|(i, &position)| PreviewVertex {
                        position,
                        normal: lod.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]),
                        uv: uvs.and_then(|c| c.get(i)).copied().unwrap_or_default(),
                    }),
            );
        model
            .indices
            .extend(lod.indices.iter().map(|i| i + base_vertex));

        let used: HashSet<usize> = used_slots(mesh).collect();
        let looks: Vec<SlotLook> = mesh
            .materials
            .par_iter()
            .enumerate()
            .map(|(i, _)| {
                if !used.contains(&i) {
                    return SlotLook::default();
                }
                let changed = overrides.and_then(|o| o.get(&i));
                if changed.is_some_and(|c| c.hidden) {
                    return SlotLook {
                        hidden: true,
                        ..Default::default()
                    };
                }
                match slot_material(mesh, overrides, i) {
                    Some(path) => self.slot_look(path, changed),
                    None => SlotLook::default(),
                }
            })
            .collect();
        model.draws.extend(lod.sections.iter().filter_map(|s| {
            let look = looks.get(s.material_index as usize);
            if look.is_some_and(|l| l.hidden) {
                return None;
            }
            Some(PreviewDraw {
                first_index: s.first_index + base_index,
                index_count: s.index_count,
                texture: look.and_then(|l| l.texture.as_ref()).map(|path| {
                    texture_paths
                        .iter()
                        .position(|p| p == path)
                        .unwrap_or_else(|| {
                            texture_paths.push(path.clone());
                            texture_paths.len() - 1
                        })
                }),
                alpha_clip: look.and_then(|l| l.alpha_clip),
            })
        }));
        for i in 0..3 {
            model.bounds.min[i] = model.bounds.min[i].min(mesh.bounds.min[i]);
            model.bounds.max[i] = model.bounds.max[i].max(mesh.bounds.max[i]);
        }
        Ok(())
    }

    fn mesh_kind(&self, path: &str) -> Option<MeshKind> {
        package_kind(&self.load_package(path).ok()?)
    }

    fn load_mesh(&self, path: &str) -> Result<MeshData> {
        let pkg = self.load_package(path)?;
        match package_kind(&pkg) {
            Some(MeshKind::Static) => self.read_static_mesh(&pkg, MeshDetail::Preview),
            _ => self.read_skeletal_mesh(&pkg, MeshDetail::Preview),
        }
    }

    fn outfits(&self, overlay: OverlayId) -> Result<Outfits> {
        let mut skeletal = Vec::new();
        let mut fixed = Vec::new();
        let mut script = Script::default();
        let paths: Vec<&str> = self
            .overlay_entries(overlay)
            .map(|e| e.path.as_str())
            .collect();
        let contents: Vec<_> = paths
            .par_iter()
            .map(|path| {
                let pkg = self.load_package(path).ok()?;
                Some(package_kind(&pkg).ok_or_else(|| Script::read(&pkg, self.usmap())))
            })
            .collect();
        for (path, content) in paths.iter().zip(contents) {
            match content {
                Some(Ok(MeshKind::Skeletal)) => skeletal.push(*path),
                Some(Ok(MeshKind::Static)) => fixed.push(*path),
                Some(Err(part)) => script.merge(part),
                None => {}
            }
        }
        let character = self
            .overlay_entries(overlay)
            .find_map(|e| Character::from_path(self, &e.path))
            .or_else(|| {
                skeletal
                    .iter()
                    .filter_map(|p| self.load_package(p).ok())
                    .find_map(|pkg| Character::from_skeleton(self, &pkg))
            });
        if let Some(character) = character {
            return self.character_outfits(&character, &skeletal, &script);
        }
        match self.largest_outfits(part_groups(&skeletal)) {
            Err(e) if !fixed.is_empty() => self.largest_outfits(part_groups(&fixed)).map_err(|_| e),
            outfits => outfits,
        }
    }

    fn character_outfits(
        &self,
        character: &Character,
        mod_meshes: &[&str],
        script: &Script,
    ) -> Result<Outfits> {
        if let Some(outfits) = self.layer_outfits(character, mod_meshes) {
            return Ok(outfits);
        }
        
        if let Some(outfit) = menu_outfit(character, mod_meshes, script) {
            return Ok(Outfits {
                list: vec![outfit],
                default: 0,
                parts: Vec::new(),
            });
        }

        let replaces_default =
            mod_meshes.is_empty() || mod_meshes.iter().any(|m| character.has_mesh(m));
        let mut groups = part_groups(mod_meshes);
        groups.retain(|group| {
            group.iter().all(|path| {
                let is_state_variant = path.contains(STATE_SUFFIX)
                    && mod_meshes.contains(&path.replace(STATE_SUFFIX, "").as_str());
                !character.has_mesh(path) && !is_state_variant
            })
        });
        let is_body = |group: &Vec<&str>| group.iter().all(|p| character::is_body(p));
        if replaces_default || groups.iter().any(is_body) {
            groups.retain(is_body);
        }

        let mut outfits = if replaces_default {
            Outfits {
                list: Vec::new(),
                default: 0,
                parts: Vec::new(),
            }
        } else {
            self.largest_outfits(groups.clone())?
        };
        if replaces_default {
            outfits.list.push(Outfit {
                name: None,
                meshes: Vec::new(),
                script: None,
                wardrobe: None,
                layers: None,
                menu: None,
            });
            outfits.list.extend(groups.iter().map(|g| group_outfit(g)));
            self.drop_copies(&mut outfits.list, character, script);
        }
        if let Some(split) = outfits.list.iter().position(|o| o.meshes.len() > 1) {
            outfits.default = split;
        }
        let split_folder = outfits
            .list
            .get(outfits.default)
            .filter(|o| o.meshes.len() > 1)
            .and_then(|o| o.meshes.first())
            .map(|path| folder(path).to_string());

        let accessories: Vec<(&'static str, &str, bool)> = mod_meshes
            .iter()
            .filter(|m| split_folder.as_deref() == Some(folder(m)))
            .filter_map(|m| {
                let slot = character::slot_of(m)?;
                let overridden = character
                    .mesh(slot)
                    .is_some_and(|p| mod_meshes.iter().any(|m| m.eq_ignore_ascii_case(p)));
                Some((slot, *m, overridden))
            })
            .collect();

        let wardrobe = (!script.wardrobe.is_empty()).then(|| Arc::new(script.wardrobe.clone()));
        for outfit in &mut outfits.list {
            let mut slots = character.clone();
            let is_default = outfit.meshes.is_empty();
            let is_split = outfit.meshes.len() > 1;
            for (slot, path, for_default) in &accessories {
                if (is_default && *for_default) || (is_split && !*for_default) {
                    slots.replace(slot, path);
                }
            }
            for slot in &script.always_hidden {
                slots.remove(slot);
            }

            let body = outfit.meshes.first().map(String::as_str);
            if !is_split
                && let Some(body) = body.or(character.mesh(character::BODY))
                && let Some(scripted) = script.outfit(body)
            {
                for (slot, path) in &scripted.components {
                    if self.resolve_path(path).is_some() {
                        slots.replace(slot, path);
                    }
                }
                for slot in &scripted.hidden {
                    slots.remove(slot);
                }
                outfit.script = Some(scripted.clone());
            }
            if let Some(path) = body {
                slots.remove(character::slot_of(path).unwrap_or(character::BODY));
            }
            outfit.meshes.extend(slots.meshes().map(str::to_string));
            outfit.wardrobe = wardrobe.as_ref().map(|wardrobe| Choices {
                wardrobe: wardrobe.clone(),
                meshes: outfit
                    .meshes
                    .iter()
                    .filter(|path| mod_meshes.iter().any(|m| m.eq_ignore_ascii_case(path)))
                    .cloned()
                    .collect(),
                chosen: wardrobe.defaults(),
            });
        }
        self.split_parts(&mut outfits);
        Ok(outfits)
    }

    fn layer_outfits(&self, character: &Character, mod_meshes: &[&str]) -> Option<Outfits> {
        let in_mod = |mesh: &str| mod_meshes.iter().any(|m| m.eq_ignore_ascii_case(mesh));
        let mut script = self
            .overlay_scripts()
            .into_iter()
            .flat_map(|script| LayerScript::find(&script))
            .find(|script| in_mod(&script.base))?;
        script
            .tabs
            .retain(|tab| tab.pieces.iter().any(|p| in_mod(&p.mesh)));
        
        let mut slots = character.clone();
        slots.remove(character::slot_of(&script.base).unwrap_or(character::BODY));
        let meshes: Vec<String> = slots.meshes().map(str::to_string).collect();
        let script = Arc::new(script);
        let list: Vec<Outfit> = script
            .tabs
            .iter()
            .enumerate()
            .map(|(tab, t)| Outfit {
                name: Some(t.name.clone()),
                meshes: meshes.clone(),
                script: None,
                wardrobe: None,
                layers: Some(Layers {
                    script: script.clone(),
                    tab,
                    on: t.pieces.iter().map(|p| p.on).collect(),
                    length: 0,
                }),
                menu: None,
            })
            .collect();
        
        (!list.is_empty()).then_some(Outfits {
            list,
            default: 0,
            parts: Vec::new(),
        })
    }

    fn drop_copies(&self, outfits: &mut Vec<Outfit>, character: &Character, script: &Script) {
        if outfits.len() < 2 {
            return;
        }
        
        let bodies: Vec<Option<MeshData>> = outfits
            .par_iter()
            .map(|outfit| {
                let path = match outfit.meshes.as_slice() {
                    [] => character.mesh(character::BODY)?,
                    [path] => path,
                    _ => return None,
                };
                if script.outfit(path).is_some() {
                    return None;
                }
                self.load_mesh(path).ok()
            })
            .collect();
        let is_copy = |at: usize| {
            let Some(body) = &bodies[at] else {
                return false;
            };
            bodies[..at].iter().flatten().any(|b| same_look(b, body))
        };
        let mut copies = (0..bodies.len()).map(is_copy);
        outfits.retain(|_| !copies.next().unwrap_or(false));
    }

    fn split_parts(&self, outfits: &mut Outfits) {
        if outfits.list.len() < MIN_COMBINED_OUTFITS {
            return;
        }
        let triangles = |outfit: &Outfit| -> Option<Vec<i64>> {
            let body = outfit.meshes.iter().find(|m| character::is_body(m))?;
            let mesh = self.load_mesh(body).ok()?;
            let mut counts = vec![0; mesh.materials.len()];
            for section in &mesh.lods.first()?.sections {
                *counts.get_mut(section.material_index as usize)? +=
                    i64::from(section.index_count / 3);
            }
            Some(counts)
        };
        let counts: Option<Vec<_>> = outfits.list.par_iter().map(triangles).collect();
        let Some(counts) = counts else {
            return;
        };
        if let Some((parts, order)) = parts::split(&counts, outfits.default) {
            outfits.list = order.iter().map(|&i| outfits.list[i].clone()).collect();
            outfits.default = 0;
            outfits.parts = parts;
        }
    }

    fn largest_outfits(&self, groups: Vec<Vec<&str>>) -> Result<Outfits> {
        let mut error = None;
        let mut sized = Vec::new();
        let counts: Vec<Vec<Result<usize>>> = groups
            .par_iter()
            .map(|group| {
                group
                    .par_iter()
                    .map(|path| {
                        self.load_mesh(path)
                            .map(|m| m.lods.first().map_or(0, |l| l.positions.len()))
                    })
                    .collect()
            })
            .collect();
        for (group, counts) in groups.into_iter().zip(counts) {
            let mut vertices = 0;
            for count in counts {
                match count {
                    Ok(count) => vertices += count,
                    Err(e) => {
                        warn!("preview: {e:#}");
                        error = Some(e);
                    }
                }
            }
            if vertices > 0 {
                sized.push((vertices, group));
            }
        }
        let Some(largest) = sized.iter().map(|(vertices, _)| *vertices).max() else {
            return Err(error.unwrap_or_else(|| anyhow!(NO_MESH)));
        };
        sized.retain(|(vertices, _)| vertices * ATTACHMENT_RATIO >= largest);
        Ok(Outfits {
            default: sized
                .iter()
                .position(|(vertices, _)| *vertices == largest)
                .unwrap_or_default(),
            list: sized.iter().map(|(_, group)| group_outfit(group)).collect(),
            parts: Vec::new(),
        })
    }

    fn slot_look(&self, material_path: &str, changed: Option<&MaterialOverride>) -> SlotLook {
        let material = match self.load_material(material_path) {
            Ok(m) => m,
            Err(e) => {
                warn!("preview: {e:#}");
                return SlotLook::default();
            }
        };
        if OVERLAY_BLENDS.contains(&material.blend_mode.as_str()) {
            return SlotLook {
                hidden: true,
                ..Default::default()
            };
        }
        let alpha_clip =
            (material.blend_mode == MASKED_BLEND).then_some(material.opacity_mask_clip);
        let base_color = self.game().base_color_param();
        let texture = changed
            .and_then(|c| c.textures.get(&base_color.to_ascii_lowercase()).cloned())
            .or_else(|| {
                material
                    .textures
                    .iter()
                    .find(|t| t.name.eq_ignore_ascii_case(base_color))
                    .and_then(|t| t.texture.clone())
            });
        SlotLook {
            texture,
            alpha_clip,
            hidden: false,
        }
    }

    fn load_preview_texture(&self, path: &str) -> Result<PreviewTexture> {
        let tex = self.read_texture(path, Some(MAX_TEXTURE_SIZE))?;
        let pixels = if tex.format.is_bc_color() && tex.has_all_mips() {
            PreviewPixels::Blocks(tex.format, tex.mips)
        } else {
            let rgba = tex
                .decode_rgba8(0)
                .with_context(|| format!("{path}: decode"))?;
            PreviewPixels::Rgba8(rgba)
        };
        Ok(PreviewTexture {
            width: tex.width,
            height: tex.height,
            srgb: tex.srgb,
            pixels,
        })
    }
}
