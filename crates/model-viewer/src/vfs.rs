use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use backend::retoc::{self, AesKeys, SharedStore, ZenReader};
use log::{info, warn};

use crate::material;
use crate::pak::{self, PakFile};
use crate::usmap::Usmap;
use crate::{AssetEntry, Game, RawPackage};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OverlayId(u64);

const BASE_DIRS: [&str; 3] = ["PatchPaks", "TagPatchPaks", "Paks"];
const REQUIRED_BASE_DIR: &str = "Paks";
const DISABLED_EXTENSION: &str = "disabled";

// Relative to the Content directory
const SP_DOWNLOAD_DIRS: [&str; 2] = ["../Saved/Paks", "../Saved/PersistentDownloadDir/Paks"];
const SP_SKIPPED_PREFIXES: [&str; 3] = ["Audio-", "DLC-", "Text-"];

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
    fn build(layers: &[&Layer], group: Group) -> Self {
        let mut index = Index::default();
        for (layer_idx, layer) in layers.iter().enumerate() {
            for pkg in &layer.zen_packages {
                let location = Location::Zen(pkg.package_id);
                index.insert(pkg.game_path.clone(), &layer.name, location);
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

struct ModMount {
    dir: PathBuf,
    whole_mod: OverlayId,
    pak: Option<(String, OverlayId)>,
}

pub struct Vfs {
    pub game: Game,
    pub base: Vec<Layer>,
    pub base_index: Index,
    pub base_aliases: HashMap<String, u64>,
    pub overlays: Vec<(OverlayId, Layer)>,
    pub overlay_index: Index,
    pub next_overlay: u64,
    pub usmap: Option<Arc<Usmap>>,
    pub zen: Option<ZenReader>,
    pub mod_mount: Option<ModMount>,
    pub materials: material::Cache,
}

impl Vfs {
    pub fn mount(
        game: Game,
        content_dir: &Path,
        keys: Option<&AesKeys>,
        usmap: Option<&Path>,
    ) -> Result<Self> {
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
        let base = match game {
            Game::Nte => open_base_dirs(content_dir, keys)?,
            Game::SilverPalace => vec![open_sp_base(content_dir, keys)?],
        };
        let mut base_aliases = HashMap::new();
        for store in base.iter().filter_map(|l| l.store.as_deref()) {
            for pkg in retoc::renamed_packages(store) {
                base_aliases.insert(pkg.game_path.to_ascii_lowercase(), pkg.package_id);
            }
        }
        let base_index = Index::build(&base.iter().collect::<Vec<_>>(), Group::Base);
        let mut vfs = Self {
            game,
            base,
            base_index,
            base_aliases,
            overlays: Vec::new(),
            overlay_index: Index::default(),
            next_overlay: 0,
            usmap,
            zen: None,
            mod_mount: None,
            materials: material::Cache::default(),
        };
        vfs.rebuild_overlays();
        Ok(vfs)
    }

    pub fn add_overlay(&mut self, dir: &Path, keys: Option<&AesKeys>) -> Result<OverlayId> {
        let layer = open_overlay_dir(dir, keys)?;
        let id = self.push_overlay(layer);
        self.rebuild_overlays();
        Ok(id)
    }

    pub fn add_overlay_pak(
        &mut self,
        dir: &Path,
        pak: &str,
        keys: Option<&AesKeys>,
    ) -> Result<OverlayId> {
        let layer = open_overlay_pak(dir, pak, keys)?;
        let id = self.push_overlay(layer);
        self.rebuild_overlays();
        Ok(id)
    }

    pub(crate) fn mount_mod(&mut self, dir: &Path) -> Result<OverlayId> {
        self.unmount_mod();
        let whole_mod = self.add_overlay(dir, None)?;
        self.mod_mount = Some(ModMount {
            dir: dir.to_path_buf(),
            whole_mod,
            pak: None,
        });
        Ok(whole_mod)
    }

    pub(crate) fn mount_mod_pak(&mut self, dir: &Path, pak: &str) -> Result<OverlayId> {
        if self.mod_mount.as_ref().is_none_or(|m| m.dir != dir) {
            self.mount_mod(dir)?;
        }
        let mounted = self.mod_mount.as_ref().and_then(|m| m.pak.as_ref());
        if let Some((name, id)) = mounted
            && name == pak
        {
            return Ok(*id);
        }
        let previous = mounted.map(|(_, id)| *id);
        let layer = open_overlay_pak(dir, pak, None)?;
        self.overlays.retain(|(id, _)| Some(*id) != previous);
        let id = self.push_overlay(layer);
        self.rebuild_overlays();
        if let Some(mount) = &mut self.mod_mount {
            mount.pak = Some((pak.to_string(), id));
        }
        Ok(id)
    }

    pub fn unmount_mod(&mut self) {
        let Some(mount) = self.mod_mount.take() else {
            return;
        };
        let pak = mount.pak.map(|(_, id)| id);
        self.overlays
            .retain(|(id, _)| *id != mount.whole_mod && Some(*id) != pak);
        self.rebuild_overlays();
    }

    fn push_overlay(&mut self, layer: Layer) -> OverlayId {
        let id = OverlayId(self.next_overlay);
        self.next_overlay += 1;
        self.overlays.push((id, layer));
        id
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

    pub(crate) fn overlay_paks(&self, id: OverlayId) -> Result<BTreeMap<String, Vec<String>>> {
        let (_, layer) = self
            .overlays
            .iter()
            .find(|(oid, _)| *oid == id)
            .with_context(|| format!("overlay {id:?} is not mounted"))?;
        let mut paks: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if let Some(store) = layer.store.as_deref() {
            for (name, packages) in retoc::container_packages(store) {
                paks.entry(name)
                    .or_default()
                    .extend(packages.into_iter().map(|p| p.game_path));
            }
        }
        for pak in &layer.paks {
            let pak_path = enabled_path(&pak.path);
            let Some(stem) = pak_path.file_stem() else {
                continue;
            };
            let paths = paks.entry(stem.to_string_lossy().into_owned()).or_default();
            for (mounted_lower, mounted) in pak.mounted_files() {
                if mounted_lower.ends_with(".uasset")
                    && let Some(path) = retoc::mount_path_to_game_path(mounted)
                {
                    paths.push(path);
                }
            }
        }
        Ok(paks)
    }

    pub(crate) fn overlay_scripts(&self) -> Vec<String> {
        let paks = self.overlays.iter().flat_map(|(_, layer)| &layer.paks);
        paks.flat_map(|pak| {
            pak.mounted_files()
                .filter(|(path, _)| path.ends_with(".lua") || path.ends_with(".luac"))
                .filter_map(move |(path, _)| pak.read_mounted(path).ok().flatten())
        })
        .map(|data| String::from_utf8_lossy(&data).into_owned())
        .collect()
    }

    pub(crate) fn game(&self) -> Game {
        self.game
    }

    pub fn usmap(&self) -> Option<&Usmap> {
        self.usmap.as_deref()
    }

    fn rebuild_overlays(&mut self) {
        let overlays: Vec<&Layer> = self.overlays.iter().rev().map(|(_, l)| l).collect();
        self.overlay_index = Index::build(&overlays, Group::Overlay);
        self.materials = material::Cache::default();
        let stores: Vec<SharedStore> = self
            .overlays
            .iter()
            .rev()
            .map(|(_, l)| l)
            .chain(self.base.iter())
            .filter_map(|l| l.store.clone())
            .collect();
        let previous = self.zen.take();
        self.zen = (!stores.is_empty()).then(|| {
            ZenReader::new(
                Box::new(retoc::LayeredStore::new(stores)),
                self.game.engine_version(),
                previous.as_ref(),
            )
        });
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
                    game: self.game,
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
                    game: self.game,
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

fn open_base_dirs(content_dir: &Path, keys: Option<&AesKeys>) -> Result<Vec<Layer>> {
    let mut base = Vec::new();
    for sub in BASE_DIRS {
        let dir = content_dir.join(sub);
        if sub != REQUIRED_BASE_DIR && !dir.is_dir() {
            continue;
        }
        base.push(open_layer_dir(&dir, keys, &format!("base:{sub}"))?);
    }
    Ok(base)
}

fn open_sp_base(content_dir: &Path, keys: Option<&AesKeys>) -> Result<Layer> {
    let mut dirs = vec![content_dir.join(REQUIRED_BASE_DIR)];
    for sub in SP_DOWNLOAD_DIRS {
        let Ok(entries) = std::fs::read_dir(content_dir.join(sub)) else {
            continue;
        };
        dirs.extend(
            entries
                .filter_map(|e| e.ok())
                .filter(|e| {
                    let name = e.file_name();
                    let name = name.to_string_lossy();
                    !SP_SKIPPED_PREFIXES.iter().any(|p| name.starts_with(p))
                })
                .map(|e| e.path())
                .filter(|p| p.is_dir()),
        );
    }
    let mut utocs = Vec::new();
    for dir in dirs {
        utocs.extend(
            std::fs::read_dir(&dir)
                .with_context(|| format!("failed to list {}", dir.display()))?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    p.extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("utoc"))
                }),
        );
    }
    let containers = retoc::open_containers(&utocs, keys);
    if containers.is_empty() {
        bail!(
            "no readable IoStore containers for {}",
            content_dir.display()
        );
    }
    info!(
        "mounted base: {} of {} IoStore containers",
        containers.len(),
        utocs.len()
    );
    let store: SharedStore = Arc::new(retoc::LayeredStore::new(containers));
    Ok(Layer {
        name: Arc::from("base"),
        zen_packages: Vec::new(),
        store: Some(store),
        paks: Vec::new(),
    })
}

fn open_overlay_dir(dir: &Path, keys: Option<&AesKeys>) -> Result<Layer> {
    let files = files_recursive(dir)?;
    open_overlay_files(&files, keys, &format!("overlay:{}", dir.display()))
}

fn open_overlay_pak(dir: &Path, pak: &str, keys: Option<&AesKeys>) -> Result<Layer> {
    let mut files = files_recursive(dir)?;
    files.retain(|p| {
        enabled_path(p)
            .file_stem()
            .is_some_and(|s| s.to_string_lossy() == pak)
    });
    let name = format!("overlay:{}", dir.join(pak).display());
    open_overlay_files(&files, keys, &name)
}

fn open_overlay_files(files: &[PathBuf], keys: Option<&AesKeys>, name: &str) -> Result<Layer> {
    let utocs: Vec<PathBuf> = files
        .iter()
        .filter(|p| has_extension(p, "utoc"))
        .cloned()
        .collect();
    let containers = retoc::open_containers(&utocs, keys);
    if containers.is_empty() && !utocs.is_empty() {
        bail!("no readable IoStore containers for {name}");
    }
    let store = (!containers.is_empty())
        .then(|| Arc::new(retoc::LayeredStore::new(containers)) as SharedStore);
    let mut layer = build_layer(files, store, keys, name);
    if let Some(store) = layer.store.as_deref() {
        layer.zen_packages = retoc::list_packages(store);
    }
    Ok(layer)
}

fn open_layer_dir(dir: &Path, keys: Option<&AesKeys>, name: &str) -> Result<Layer> {
    let files: Vec<PathBuf> = std::fs::read_dir(dir)
        .with_context(|| format!("failed to list {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| !has_extension(p, DISABLED_EXTENSION))
        .collect();
    let store = files
        .iter()
        .any(|p| has_extension(p, "utoc"))
        .then(|| retoc::open_layer(dir, keys))
        .transpose()?;
    Ok(build_layer(&files, store, keys, name))
}

fn files_recursive(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let entries =
            std::fs::read_dir(&dir).with_context(|| format!("failed to list {}", dir.display()))?;
        for entry in entries.filter_map(|e| e.ok()) {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                dirs.push(entry.path());
            } else {
                files.push(entry.path());
            }
        }
    }
    Ok(files)
}

fn enabled_path(path: &Path) -> PathBuf {
    if has_extension(path, DISABLED_EXTENSION) {
        path.with_extension("")
    } else {
        path.to_path_buf()
    }
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|x| x.eq_ignore_ascii_case(extension))
}

fn build_layer(
    files: &[PathBuf],
    store: Option<SharedStore>,
    keys: Option<&AesKeys>,
    name: &str,
) -> Layer {
    let mut pak_paths: Vec<&PathBuf> = files
        .iter()
        .filter(|p| has_extension(&enabled_path(p), "pak"))
        .collect();
    pak_paths.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    let mut paks = Vec::new();
    for path in pak_paths {
        if let Ok(Some(v)) = pak::footer_version(path)
            && v == crate::version::pak::UTF8_PAK_DIRECTORY
        {
            info!(
                "skipping {}: pak v{v} (holds no packages in this game; its IndexOffset is stored +1)",
                path.display()
            );
            continue;
        }
        match PakFile::open(path, keys.map(AesKeys::main)) {
            Ok(p) => paks.push(p),
            Err(e) => warn!("skipping {}: {e}", path.display()),
        }
    }
    info!(
        "mounted {name}: {} IoStore containers, {} readable .pak files",
        store.as_deref().map_or(0, |s| s.child_containers().count()),
        paks.len()
    );
    Layer {
        name: Arc::from(name),
        store,
        zen_packages: Vec::new(),
        paks,
    }
}
