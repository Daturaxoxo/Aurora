use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use backend::retoc::{self, SharedStore, ZenReader};
use log::{info, warn};

use crate::pak::{self, PakFile};
use crate::usmap::Usmap;
use crate::{AssetEntry, RawPackage};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OverlayId(u64);

const BASE_DIRS: [&str; 3] = ["PatchPaks", "TagPatchPaks", "Paks"];
const REQUIRED_BASE_DIR: &str = "Paks";

struct Layer {
    name: Arc<str>,
    store: Option<SharedStore>,
    zen_packages: Vec<retoc::ZenPackageEntry>,
    paks: Vec<PakFile>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Base,
    Overlay,
}

enum Location {
    Zen(u64),
    Pak(Box<PakLocation>),
}

enum Found<'a> {
    Zen(u64),
    Pak(&'a PakLocation),
}

struct PakLocation {
    group: Group,
    layer: usize,
    pak: usize,
    mounted: String,
}

#[derive(Default)]
struct Index {
    entries: Vec<AssetEntry>,
    locations: Vec<Location>,
    by_hash: HashMap<u64, u32>,
    collisions: HashMap<String, u32>,
}

impl Index {
    fn build(layers: &mut [&mut Layer], group: Group, keep_packages: bool) -> Self {
        let mut index = Index::default();
        for (layer_idx, layer) in layers.iter_mut().enumerate() {
            let packages = if keep_packages {
                layer.zen_packages.clone()
            } else {
                std::mem::take(&mut layer.zen_packages)
            };
            for pkg in packages {
                index.insert(pkg.game_path, &layer.name, Location::Zen(pkg.package_id));
            }
            for (pak_idx, pak) in layer.paks.iter().enumerate() {
                for (mounted_lower, mounted) in pak.mounted_files() {
                    if !(mounted_lower.ends_with(".uasset") || mounted_lower.ends_with(".umap")) {
                        continue;
                    }
                    let Some(game_path) = retoc::mount_path_to_game_path(mounted) else {
                        continue;
                    };
                    let location = Location::Pak(Box::new(PakLocation {
                        group,
                        layer: layer_idx,
                        pak: pak_idx,
                        mounted: mounted_lower.to_string(),
                    }));
                    index.insert(game_path, &layer.name, location);
                }
            }
        }
        index.entries.shrink_to_fit();
        index.locations.shrink_to_fit();
        index.by_hash.shrink_to_fit();
        index
    }

    fn insert(&mut self, path: String, layer: &Arc<str>, location: Location) {
        let next = self.entries.len() as u32;
        let hash = path_hash(&path);
        match self.by_hash.get(&hash) {
            Some(&i) if self.entries[i as usize].path.eq_ignore_ascii_case(&path) => return,
            Some(_) => {
                let key = path.to_ascii_lowercase();
                if self.collisions.contains_key(&key) {
                    return;
                }
                self.collisions.insert(key, next);
            }
            None => {
                self.by_hash.insert(hash, next);
            }
        }
        self.entries.push(AssetEntry {
            path,
            layer: layer.clone(),
        });
        self.locations.push(location);
    }

    fn find(&self, path: &str) -> Option<usize> {
        if let Some(&i) = self.by_hash.get(&path_hash(path))
            && self.entries[i as usize].path.eq_ignore_ascii_case(path)
        {
            return Some(i as usize);
        }
        if self.collisions.is_empty() {
            return None;
        }
        self.collisions
            .get(&path.to_ascii_lowercase())
            .map(|&i| i as usize)
    }
}

fn path_hash(path: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path.bytes() {
        h ^= u64::from(b.to_ascii_lowercase());
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

pub struct Vfs {
    base: Vec<Layer>,
    base_index: Index,
    base_aliases: HashMap<String, u64>,
    overlays: Vec<(OverlayId, Layer)>,
    overlay_index: Index,
    next_overlay: u64,
    usmap: Option<Arc<Usmap>>,
    zen: Option<ZenReader>,
}

impl Vfs {
    pub fn mount(content_dir: &Path, aes_key: Option<&str>, usmap: Option<&Path>) -> Result<Self> {
        let usmap = match usmap {
            Some(p) => {
                let data = std::fs::read(p)
                    .with_context(|| format!("failed to read usmap {}", p.display()))?;
                let parsed = Usmap::parse(&data)
                    .with_context(|| format!("failed to parse usmap {}", p.display()))?;
                info!("loaded usmap with {} structs", parsed.struct_count());
                Some(Arc::new(parsed))
            }
            None => None,
        };
        let mut base = Vec::new();
        for sub in BASE_DIRS {
            let dir = content_dir.join(sub);
            if sub != REQUIRED_BASE_DIR && !dir.is_dir() {
                continue;
            }
            base.push(open_layer_dir(&dir, aes_key, &format!("base:{sub}"))?);
        }
        let mut base_aliases = HashMap::new();
        for layer in &mut base {
            for pkg in std::mem::take(&mut layer.zen_packages) {
                if retoc::package_id_from_path(&pkg.game_path) != pkg.package_id {
                    base_aliases.insert(pkg.game_path.to_ascii_lowercase(), pkg.package_id);
                }
            }
        }
        base_aliases.shrink_to_fit();
        let base_index = Index::build(&mut base.iter_mut().collect::<Vec<_>>(), Group::Base, false);
        let mut vfs = Self {
            base,
            base_index,
            base_aliases,
            overlays: Vec::new(),
            overlay_index: Index::default(),
            next_overlay: 0,
            usmap,
            zen: None,
        };
        vfs.rebuild_overlays();
        Ok(vfs)
    }

    pub fn add_overlay(&mut self, dir: &Path, aes_key: Option<&str>) -> Result<OverlayId> {
        let id = OverlayId(self.next_overlay);
        self.next_overlay += 1;
        let layer = open_layer_dir(dir, aes_key, &format!("overlay:{}", dir.display()))?;
        self.overlays.push((id, layer));
        self.rebuild_overlays();
        Ok(id)
    }

    pub fn remove_overlay(&mut self, id: OverlayId) -> Result<()> {
        let before = self.overlays.len();
        self.overlays.retain(|(oid, _)| *oid != id);
        if self.overlays.len() == before {
            bail!("overlay {id:?} is not mounted");
        }
        self.rebuild_overlays();
        Ok(())
    }

    pub fn overlay_entries(&self, id: OverlayId) -> impl Iterator<Item = &AssetEntry> {
        let name = self
            .overlays
            .iter()
            .find(|(oid, _)| *oid == id)
            .map(|(_, l)| l.name.clone());
        self.overlay_index
            .entries
            .iter()
            .filter(move |e| name.as_ref().is_some_and(|n| Arc::ptr_eq(n, &e.layer)))
    }

    pub fn usmap(&self) -> Option<&Usmap> {
        self.usmap.as_deref()
    }

    fn rebuild_overlays(&mut self) {
        let mut overlays: Vec<&mut Layer> =
            self.overlays.iter_mut().rev().map(|(_, l)| l).collect();
        self.overlay_index = Index::build(&mut overlays, Group::Overlay, true);
        let stores: Vec<SharedStore> = self
            .overlays
            .iter()
            .rev()
            .map(|(_, l)| l)
            .chain(self.base.iter())
            .filter_map(|l| l.store.clone())
            .collect();
        self.zen = (!stores.is_empty())
            .then(|| ZenReader::new(Box::new(retoc::LayeredStore::new(stores))));
    }

    pub fn list(&self) -> impl Iterator<Item = AssetEntry> + '_ {
        let base_zen = self.base.iter().flat_map(move |layer| {
            layer
                .store
                .as_deref()
                .into_iter()
                .flat_map(retoc::packages)
                .filter(move |pkg| {
                    self.locate(&pkg.game_path).is_some_and(|(e, found)| {
                        Arc::ptr_eq(&e.layer, &layer.name)
                            && matches!(found, Found::Zen(id) if id == pkg.package_id)
                    })
                })
                .map(move |pkg| AssetEntry {
                    path: pkg.game_path,
                    layer: layer.name.clone(),
                })
        });
        let base_paks = self
            .base_index
            .entries
            .iter()
            .zip(&self.base_index.locations)
            .filter(move |(e, loc)| {
                let Location::Pak(own) = loc else {
                    return false;
                };
                matches!(self.locate(&e.path), Some((_, Found::Pak(found))) if std::ptr::eq(found, &**own))
            })
            .map(|(e, _)| e.clone());
        self.overlay_index
            .entries
            .iter()
            .cloned()
            .chain(base_zen)
            .chain(base_paks)
    }

    fn locate(&self, path: &str) -> Option<(AssetEntry, Found<'_>)> {
        if let Some(i) = self.overlay_index.find(path) {
            return Some((
                self.overlay_index.entries[i].clone(),
                found(&self.overlay_index.locations[i]),
            ));
        }
        let zen = self.locate_base_zen(path);
        let pak = self.base_index.find(path).and_then(|i| {
            let Location::Pak(loc) = &self.base_index.locations[i] else {
                return None;
            };
            Some((&self.base_index.entries[i], &**loc))
        });
        match (zen, pak) {
            (Some((layer, entry, id)), Some((_, loc))) if layer <= loc.layer => {
                Some((entry, Found::Zen(id)))
            }
            (_, Some((entry, loc))) => Some((entry.clone(), Found::Pak(loc))),
            (Some((_, entry, id)), None) => Some((entry, Found::Zen(id))),
            (None, None) => None,
        }
    }

    fn locate_base_zen(&self, path: &str) -> Option<(usize, AssetEntry, u64)> {
        let id = self
            .base_aliases
            .get(&path.to_ascii_lowercase())
            .copied()
            .unwrap_or_else(|| retoc::package_id_from_path(path));
        self.base.iter().enumerate().find_map(|(i, layer)| {
            let game_path = retoc::package_path(layer.store.as_deref()?, id)?;
            Some((
                i,
                AssetEntry {
                    path: game_path,
                    layer: layer.name.clone(),
                },
                id,
            ))
        })
    }

    pub fn resolve_path(&self, path: &str) -> Option<AssetEntry> {
        self.locate(&normalize_path(path)).map(|(e, _)| e)
    }

    pub fn read_package(&self, path: &str) -> Result<RawPackage> {
        let normalized = normalize_path(path);
        let (entry, location) = self
            .locate(&normalized)
            .with_context(|| format!("package {normalized} not found"))?;
        let game_path = entry.path;
        match location {
            Found::Zen(package_id) => {
                let zen = self.zen.as_ref().context("no IoStore containers mounted")?;
                let files = zen.read_legacy(package_id, &game_path)?;
                Ok(RawPackage {
                    path: game_path,
                    uasset: files.uasset,
                    uexp: files.uexp,
                    ubulk: files.ubulk.or(files.mubulk),
                    uptnl: files.uptnl,
                })
            }
            Found::Pak(loc) => {
                let layer = match loc.group {
                    Group::Base => self.base.get(loc.layer),
                    Group::Overlay => self.overlays.iter().rev().nth(loc.layer).map(|(_, l)| l),
                };
                let pak = layer
                    .and_then(|l| l.paks.get(loc.pak))
                    .context("pak layer vanished")?;
                let mounted = loc.mounted.as_str();
                let stem = mounted
                    .strip_suffix(".uasset")
                    .or_else(|| mounted.strip_suffix(".umap"))
                    .unwrap_or(mounted);
                let uasset = pak
                    .read_mounted(mounted)?
                    .context("uasset entry vanished")?;
                let uexp = pak
                    .read_mounted(&format!("{stem}.uexp"))?
                    .with_context(|| format!("{game_path}: missing .uexp"))?;
                Ok(RawPackage {
                    path: game_path,
                    uasset,
                    uexp,
                    ubulk: pak.read_mounted(&format!("{stem}.ubulk"))?,
                    uptnl: pak.read_mounted(&format!("{stem}.uptnl"))?,
                })
            }
        }
    }
}

fn found(location: &Location) -> Found<'_> {
    match location {
        Location::Zen(id) => Found::Zen(*id),
        Location::Pak(loc) => Found::Pak(loc),
    }
}

pub fn normalize_path(path: &str) -> String {
    let mut p = path.trim().replace('\\', "/");
    for ext in [".uasset", ".umap", ".uexp", ".ubulk"] {
        let cut = p.len().saturating_sub(ext.len());
        if cut > 0
            && p.get(cut..)
                .is_some_and(|tail| tail.eq_ignore_ascii_case(ext))
        {
            p.truncate(cut);
        }
    }
    if let Some(slash) = p.rfind('/')
        && let Some(dot) = p[slash..].find('.')
    {
        p.truncate(slash + dot);
    }
    if !p.starts_with('/') {
        p.insert(0, '/');
    }
    p
}

fn open_layer_dir(dir: &Path, aes_key: Option<&str>, name: &str) -> Result<Layer> {
    if !dir.is_dir() {
        bail!("{} is not a directory", dir.display());
    }
    let has_utoc = std::fs::read_dir(dir)
        .with_context(|| format!("failed to list {}", dir.display()))?
        .filter_map(|e| e.ok())
        .any(|e| {
            e.path()
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("utoc"))
        });
    let store = if has_utoc {
        Some(retoc::open_layer(dir, aes_key)?)
    } else {
        None
    };
    let zen_packages = store
        .as_deref()
        .map(retoc::list_packages)
        .unwrap_or_default();

    let mut pak_paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("failed to list {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pak")))
        .collect();
    pak_paths.sort();
    pak_paths.reverse();
    let mut paks = Vec::new();
    for path in pak_paths {
        if let Ok(Some(v)) = pak::footer_version(&path)
            && v == crate::version::pak::UTF8_PAK_DIRECTORY
        {
            info!(
                "skipping {}: pak v{v} (holds no packages in this game; its IndexOffset is stored +1)",
                path.display()
            );
            continue;
        }
        match PakFile::open(&path, aes_key) {
            Ok(p) => paks.push(p),
            Err(e) => warn!("skipping {}: {e}", path.display()),
        }
    }
    info!(
        "mounted {name}: {} IoStore packages, {} readable .pak files",
        zen_packages.len(),
        paks.len()
    );
    Ok(Layer {
        name: Arc::from(name),
        store,
        zen_packages,
        paks,
    })
}
