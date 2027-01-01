use super::{Addon, CATALOG_DIR, Record, catalog, installed, manifest, record_key, set_enabled};
use crate::storage::Progress;
use crate::{ENGINES, Engine, mods};

use anyhow::{Context, Result, ensure};
use jwalk::WalkDir;
use log::*;
use shared::config::{self, File, key};
use shared::{downloads, migrate};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const RECORD_FILE: &str = "addon.md5";
const DISABLED_SUFFIX: &str = ".disabled";
const SKIPPED: &[&str] = &[
    "auadd", "md5", "zip", "rar", "7z", "tar", "gz", "bz2", "xz", "zst", "lz4",
];
const PAKS: &[&str] = &[
    "HideUI_UserID_P",
    "Disable_RedDot_P",
    "ModPack_P",
    "ModPack_Launcher_P",
    "UtilityPack_P",
    "NTE_InteractiveMap_999_P",
    "HTO_TrafficOverhaul_P",
    "pakchunk0-CameraUnlock-WindowsClient_99_P",
    "HUDControl_99_P",
    "SPInteractiveMap_99_P",
    "ReadableText_99_P",
    "ReadableText_Table_P",
    "MoreLikeAAA_99_P",
    "OSnowSP_99_P",
    "OSnowSP_Lua_99_P",
    "HideUID_99_P",
];

struct Item {
    engine: &'static dyn Engine,
    addon: Addon,
    record: Record,
    enabled: bool,
    files: Vec<(PathBuf, PathBuf, u64)>,
}

pub fn pending() -> Option<Vec<String>> {
    if config::get_or(&File::State, migrate::ADDONS_MIGRATED, false) {
        return None;
    }

    let (items, _) = plan(&bin()?);
    let mut names: Vec<String> = items.into_iter().map(|item| item.addon.name).collect();
    names.sort();
    names.dedup();
    Some(names)
}

pub fn migrate(progress: impl Fn(Progress)) -> Option<(usize, Vec<String>)> {
    let bin = bin()?;
    info!("looking for Aurora V2 addons in {}", bin.display());

    let (items, mut failed) = plan(&bin);
    let size: u64 = items
        .iter()
        .flat_map(|item| &item.files)
        .map(|(.., size)| size)
        .sum();
    let (mut started, mut imported) = (0, 0);
    for (item, current) in items.iter().zip(1..) {
        let report = |done: u64| {
            progress(Progress {
                current,
                total: items.len(),
                name: item.addon.name.clone(),
                value: done as f32 / size.max(1) as f32,
                finishing: false,
            })
        };
        let staged = config::root()
            .join("downloads")
            .join(format!("{:016x}", fastrand::u64(..)));
        match import(item, &staged, started, report) {
            Ok(()) => imported += 1,
            Err(e) => {
                error!("could not import the V2 addon {}: {e:#}", item.addon.name);
                failed.push(item.addon.name.clone());
                let _ = fs::remove_dir_all(&staged);
            }
        }
        started += item.files.iter().map(|(.., size)| size).sum::<u64>();
    }

    config::set(&File::State, migrate::ADDONS_MIGRATED, true);
    config::flush();
    info!("imported {imported} addons from Aurora V2");
    Some((imported, failed))
}

fn bin() -> Option<PathBuf> {
    let location = migrate::v2_location()?;
    #[cfg(not(windows))]
    if location
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("appimage"))
    {
        return Some(dirs::data_dir()?.join("Aurora").join("Bin"));
    }
    Some(location.parent()?.join("Bin")).filter(|bin| bin.is_dir())
}

fn plan(bin: &Path) -> (Vec<Item>, Vec<String>) {
    let (mut items, mut failed) = (Vec::new(), Vec::new());
    for &engine in ENGINES.iter().filter(|engine| engine.addons().is_some()) {
        let id = engine.id();
        let mut dir = bin.join(id).join(CATALOG_DIR);
        if id == migrate::GAME && !dir.is_dir() {
            dir = bin.join(CATALOG_DIR);
        }

        let installed = installed(id);
        for addon in catalog(engine) {
            let source = dir.join(&addon.folder);
            if installed.contains_key(&addon.folder) || !source.is_dir() {
                continue;
            }
            let name = addon.name.clone();
            match read(engine, addon, &source) {
                Ok(Some(item)) => items.push(item),
                Ok(None) => {}
                Err(e) => {
                    warn!("could not read the V2 addon {}: {e:#}", source.display());
                    failed.push(name);
                }
            }
        }
    }

    (items, failed)
}

fn read(engine: &'static dyn Engine, addon: Addon, source: &Path) -> Result<Option<Item>> {
    let naming = engine.mod_manager().context("no mod manager")?.naming();
    let mut enabled = true;
    let mut files = Vec::new();
    for entry in WalkDir::new(source).skip_hidden(false) {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let from = entry.path();
        let mut to = from.strip_prefix(source)?.to_path_buf();
        if top_level(&to) {
            if let Some(name) = mods::name(&to).strip_suffix(DISABLED_SUFFIX) {
                enabled = false;
                to = name.into();
                if source.join(&to).exists() {
                    continue;
                }
            }
            if SKIPPED.iter().any(|ext| has_extension(&to, ext)) {
                continue;
            }
        }
        files.push((from, to, entry.metadata()?.len()));
    }

    let is_pak = |path: &Path| mods::is_mod_file(path, &naming);
    if files.iter().any(|(_, to, _)| is_pak(to)) {
        files.retain(|(_, to, _)| {
            let name = to.file_stem().unwrap_or_default();
            top_level(to)
                && is_pak(to)
                && addon.uses(to)
                && PAKS.iter().any(|pak| name.eq_ignore_ascii_case(pak))
        });
    } else if let Some(url) = addon.url("").map(Path::new)
        && !downloads::is_archive(url)
    {
        files.retain(|(_, to, _)| Some(to.as_os_str()) == url.file_name());
    }

    let record = source.join(RECORD_FILE);
    let usable = files
        .iter()
        .any(|(_, to, _)| top_level(to) && (is_pak(to) || has_extension(to, "asi")));
    if !usable {
        ensure!(!record.is_file(), "it has no paks or plugins");
        return Ok(None);
    }

    let text = fs::read_to_string(&record).unwrap_or_default();
    let mut lines = text.lines().map(str::trim);
    let mut hash = lines.next().unwrap_or_default();
    if !addon.files.is_empty() {
        hash = hash.split(',').next().unwrap_or_default();
    }
    let version = lines
        .next()
        .filter(|version| !version.is_empty())
        .map(String::from)
        .or_else(|| Some(manifest(source)?.version))
        .unwrap_or_default();
    let variant = migrate::v2_variant(engine.id())
        .filter(|variant| addon.files.iter().any(|(label, _)| label == variant))
        .unwrap_or_default();

    Ok(Some(Item {
        engine,
        record: Record {
            version,
            hash: hash.into(),
            variant,
        },
        addon,
        enabled,
        files,
    }))
}

fn import(item: &Item, staged: &Path, mut done: u64, report: impl Fn(u64)) -> Result<()> {
    report(done);
    for (from, to, size) in &item.files {
        let target = staged.join(to);
        fs::create_dir_all(target.parent().context("no addon folder")?)?;
        fs::copy(from, &target).with_context(|| format!("could not copy {}", from.display()))?;
        done += size;
        report(done);
    }

    let id = item.engine.id();
    let folder = &item.addon.folder;
    let dir = item
        .engine
        .addons()
        .context("no addon support")?
        .addons_dir();
    let target = dir.join(folder);
    fs::create_dir_all(&dir)?;
    if target.exists() {
        fs::remove_dir_all(&target).context("could not replace the old files")?;
    }
    fs::rename(staged, &target).context("could not move the addon into place")?;

    let game = File::game(id);
    if !item.record.variant.is_empty() {
        let mut variants: BTreeMap<String, String> =
            config::get(&game, key::ADDONS_VARIANTS).unwrap_or_default();
        variants
            .entry(folder.clone())
            .or_insert_with(|| item.record.variant.clone());
        config::set(&game, key::ADDONS_VARIANTS, variants);
    }
    set_enabled(id, folder, item.enabled);
    config::set(&game, &record_key(folder), &item.record);
    info!(
        "imported the V2 addon {} to {}",
        item.addon.name,
        target.display()
    );
    Ok(())
}

fn top_level(path: &Path) -> bool {
    path.components().count() == 1
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
}
