use crate::bridge::PopupSpec;
use crate::classes::pages::sanitize_download_filename;
use crate::classes::toast::ToastHandler;
use crate::runtime::{self, MutationGuard};
use crate::translations::tr;
use crate::{AddonItem, MainWindow};
use anyhow::{Context, Result};
use backend::classes::addons::payload_files;
use log::*;
use once_cell::sync::Lazy;
use serde_json::{Map, Value};
use shared::archive::{ARCHIVE_EXTENSIONS, extract_archive};
use shared::classes::gamebanana::api::GameBananaApi;
use shared::classes::gamebanana::types::GbModFile;
use shared::classes::games::{Game, InstallationFacts, find_game, identity::GameId};
use shared::config::{self, ProfileKey, ProfilePatch};
use shared::utils;
use shared::utils::get_cache_dir;
use slint::{Model, VecModel};
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};

static PENDING_DELETE: Mutex<Option<usize>> = Mutex::new(None);
static AUTO_UPDATE_GATE: Mutex<AutoUpdateGate> = Mutex::new(AutoUpdateGate {
    confirmed: false,
    running: None,
    updated: Vec::new(),
});

struct AutoUpdateGate {
    confirmed: bool,
    running: Option<u64>,
    updated: Vec<GameId>,
}

const UPDATE_GUARD_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Clone)]
struct Scope {
    game: &'static dyn Game,
    generation: u64,
    installation: Option<InstallationFacts>,
    dir: PathBuf,
}

impl Scope {
    fn of(context: &runtime::GameContext) -> Option<Self> {
        context.game().addons()?;
        Some(Self {
            game: context.game(),
            generation: context.generation(),
            installation: context.installation().cloned(),
            dir: context.payload()?.addons().to_path_buf(),
        })
    }

    fn current() -> Option<Self> {
        let context = runtime::get().ok()?.snapshot().context?;
        Self::of(&context)
    }

    fn guarded() -> Result<(MutationGuard, Self)> {
        let guard = runtime::get()?.try_begin_mutation()?;
        let scope = Self::of(guard.context()).ok_or_else(|| {
            anyhow::anyhow!(
                "{} has no addons",
                guard.context().game().descriptor().display_name
            )
        })?;
        Ok((guard, scope))
    }

    fn is_shown_game(&self) -> bool {
        Self::current().is_some_and(|current| {
            current.id() == self.id()
                && current.dir == self.dir
                && current.installation == self.installation
        })
    }

    fn id(&self) -> &GameId {
        &self.game.descriptor().id
    }
}

static IMAGES_CLIENT: Lazy<reqwest::blocking::Client> = Lazy::new(|| {
    reqwest::blocking::Client::builder()
        .user_agent(format!("AuroraLauncher/{}", utils::get_local_version()))
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|e| {
            warn!("Addons manager could not build the image client, falling back to default: {e}");
            reqwest::blocking::Client::default()
        })
});

static DOWNLOAD_CLIENT: Lazy<reqwest::blocking::Client> = Lazy::new(|| {
    reqwest::blocking::Client::builder()
        .user_agent(format!("AuroraLauncher/{}", utils::get_local_version()))
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(None)
        .build()
        .unwrap_or_else(|e| {
            warn!(
                "Addons manager could not build the download client, falling back to default: {e}"
            );
            reqwest::blocking::Client::default()
        })
});

static GAMEBANANA_API: Lazy<GameBananaApi> = Lazy::new(GameBananaApi::new);

fn config_key(game: &dyn Game, name: &str) -> Option<&'static str> {
    game.addons()?
        .shipped_addons()
        .iter()
        .find(|addon| addon.matches(name))
        .map(|addon| addon.config_key)
}

fn preferences(game: &dyn Game, key: ProfileKey) -> Value {
    match config::read_profile(&game.descriptor().id) {
        Ok(profile) => profile.value(key, game),
        Err(e) => {
            error!(
                "Addons manager could not read the {} profile: {e:#}",
                game.descriptor().id
            );
            Value::Object(Map::new())
        }
    }
}

fn set_preference(game: &dyn Game, key: ProfileKey, addon_key: &str, value: Option<Value>) -> bool {
    let mut preferences = match preferences(game, key) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    match value {
        Some(value) => preferences.insert(addon_key.to_string(), value),
        None => preferences.remove(addon_key),
    };

    config::update_profile(
        &game.descriptor().id,
        &ProfilePatch::new().set(key, Value::Object(preferences)),
    )
    .map_err(|e| error!("Addons manager could not save {}: {e:#}", key.as_str()))
    .is_ok()
}

fn decoded_thumb(bytes: &[u8]) -> anyhow::Result<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(bytes)?;
    let img = if img.width() > 1024 || img.height() > 1024 {
        img.thumbnail(1024, 1024)
    } else {
        img
    };
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((rgba.into_raw(), w, h))
}

#[derive(Debug, Clone, Default)]
struct AddonData {
    file_name: String,
    url: String,
    md5: String,
}

impl AddonData {
    const fn new(file_name: String, url: String, md5: String) -> Self {
        Self {
            file_name,
            url,
            md5,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct AddonVariant {
    label: String,
    urls: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct Addon {
    folder: PathBuf,
    name: String,
    author: String,
    version: String,
    latest_version: String,
    description: String,
    variants: Vec<AddonVariant>,
    install_data: Vec<AddonData>,
    link: String,
    file_matches: Vec<String>,
    file_excludes: Vec<String>,
    version_from_link: Option<bool>,
    image_url: String,
    installed: bool,
    enabled: bool,
    update_available: bool,
    broken: bool,
}

pub struct AddonsHandler;

impl AddonsHandler {
    pub fn setup(window: &slint::Weak<MainWindow>) {
        info!("Addon Manager setup() called");
        Self::bind(window);
        info!("Addon Manager setup() complete");
    }
    pub fn reload(window: &slint::Weak<MainWindow>) {
        let ww = window.clone();
        std::thread::spawn(move || {
            let Some(scope) = Scope::current() else {
                Self::show(&ww, None, Vec::new());
                return;
            };
            let addons = Self::scan(&scope);
            Self::show(&ww, Some(scope), addons);
        });
    }

    fn show(window: &slint::Weak<MainWindow>, scope: Option<Scope>, addons: Vec<Addon>) {
        let auto_updates = scope.as_ref().map_or(Value::Null, |scope| {
            preferences(scope.game, ProfileKey::AddonAutoUpdates)
        });
        let ww = window.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if scope.as_ref().is_some_and(|s| !s.is_shown_game()) {
                debug!("Addons manager skipped a reload for a superseded game");
                return;
            }
            let Some(w) = ww.upgrade() else {
                error!("Addons manager could not load: window handle is dead");
                return;
            };

            let slint_items: Vec<AddonItem> = scope.as_ref().map_or_default(|scope| {
                addons
                    .iter()
                    .map(|addon| Self::to_slint_item(scope, addon, &auto_updates))
                    .collect()
            });

            w.set_addons(Rc::new(VecModel::from(slint_items)).into());
            Self::fetch_images_async(&ww, addons);
        });
    }

    pub fn context_committed(window: &slint::Weak<MainWindow>, game: &GameId) {
        Self::admit_auto_updates(window, Some(game));
    }

    pub fn startup_confirmed(window: &slint::Weak<MainWindow>) {
        AUTO_UPDATE_GATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .confirmed = true;
        let game = Scope::current().map(|scope| scope.id().clone());
        Self::admit_auto_updates(window, game.as_ref());
    }

    fn admit_auto_updates(window: &slint::Weak<MainWindow>, game: Option<&GameId>) {
        let Some(game) = game
            .filter(|game| find_game(game.as_str()).is_some_and(|game| game.addons().is_some()))
        else {
            return;
        };
        let Ok(switches) = runtime::get().map(runtime::GameRuntime::switch_count) else {
            return;
        };
        let admitted = {
            let mut gate = AUTO_UPDATE_GATE
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let admitted =
                gate.confirmed && gate.running != Some(switches) && !gate.updated.contains(game);
            if admitted {
                gate.running = Some(switches);
            }
            admitted
        };
        if admitted {
            Self::run_auto_updates(window, game.clone(), switches);
        }
    }

    fn run_auto_updates(window: &slint::Weak<MainWindow>, game: GameId, switches: u64) {
        let ww = window.clone();
        std::thread::spawn(move || {
            let cancelled = || !runtime::get().is_ok_and(|r| r.switch_count() == switches);
            let updates_dir = std::env::temp_dir().join("Aurora/AddonUpdates");
            let own_prefix = format!("{}-", std::process::id());
            Self::remove_stale_staging(&updates_dir, &own_prefix);
            let staging = updates_dir.join(format!("{own_prefix}{switches}"));

            let finished = Self::auto_update(&ww, &game, &staging, &cancelled);
            if staging.exists()
                && let Err(e) = fs::remove_dir_all(&staging)
            {
                warn!("Could not remove '{}': {e}", staging.display());
            }

            let mut gate = AUTO_UPDATE_GATE
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if finished {
                gate.updated.push(game);
            } else {
                info!("Automatic addon updates for {game} stopped, they resume with the game");
            }
            if gate.running == Some(switches) {
                gate.running = None;
            }
        });
    }

    fn remove_stale_staging(updates_dir: &Path, own_prefix: &str) {
        for entry in fs::read_dir(updates_dir).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with(own_prefix) {
                continue;
            }
            if let Err(e) = fs::remove_dir_all(entry.path()) {
                warn!("Could not remove '{}': {e}", entry.path().display());
            }
        }
    }

    fn auto_update(
        window: &slint::Weak<MainWindow>,
        game: &GameId,
        staging: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> bool {
        let Some(scope) = Scope::current().filter(|scope| scope.id() == game) else {
            return false;
        };
        let mut addons = Self::scan(&scope);
        if cancelled() {
            return false;
        }

        let auto_updates = preferences(scope.game, ProfileKey::AddonAutoUpdates);
        let mut failures = Vec::new();

        for (index, addon) in addons.iter_mut().enumerate() {
            if !addon.installed
                || !addon.update_available
                || !(addon.broken
                    || Self::auto_update_enabled(scope.game, &auto_updates, &addon.name))
                || Self::is_unavailable(&scope, addon)
            {
                continue;
            }

            let result =
                Self::stage(addon, &staging.join(index.to_string()), cancelled).and_then(|files| {
                    let (_guard, scope) = Self::update_guard(game, cancelled)?;
                    Self::install_staged(&scope, addon, &files)
                });
            if cancelled() {
                return false;
            }
            match result {
                Ok(()) => {
                    addon.update_available = false;
                    addon.broken = false;
                    addon.version.clone_from(&addon.latest_version);
                    info!("Auto-updated addon '{}'", addon.name);
                }
                Err(e) => {
                    error!("Could not auto-update addon '{}': {e:#}", addon.name);
                    failures.push(format!("{}: {e}", addon.name));
                }
            }
        }

        let (guard, scope) = match Self::update_guard(game, cancelled) {
            Ok(guarded) => guarded,
            Err(e) => {
                info!("Could not finish the automatic addon updates for {game}: {e:#}");
                return false;
            }
        };
        let local = Self::scan_local(&scope);
        Self::persist_enabled(&scope, &local);
        drop(guard);

        for addon in &mut addons {
            if let Some(local) = local.iter().find(|l| l.folder == addon.folder) {
                addon.installed = local.installed;
                addon.enabled = local.enabled;
            }
        }
        if !failures.is_empty() {
            ToastHandler::show(
                window,
                format!("Failed to auto-update: {}", failures.join("; ")),
                "error",
            );
        }
        Self::show(window, Some(scope), addons);
        true
    }

    fn update_guard(game: &GameId, cancelled: &dyn Fn() -> bool) -> Result<(MutationGuard, Scope)> {
        let guard = runtime::get()?.wait_for_mutation(UPDATE_GUARD_WAIT)?;
        let scope = Scope::of(guard.context())
            .filter(|scope| scope.id() == game && !cancelled())
            .ok_or_else(|| anyhow::anyhow!("the selected game changed"))?;
        Ok((guard, scope))
    }

    fn stage(addon: &Addon, staging: &Path, cancelled: &dyn Fn() -> bool) -> Result<Vec<PathBuf>> {
        if addon.install_data.is_empty() {
            return Err(anyhow::anyhow!(
                "there are no files to download for this addon"
            ));
        }
        addon
            .install_data
            .iter()
            .enumerate()
            .map(|(index, data)| {
                Self::download_to(
                    &data.file_name,
                    &data.url,
                    &staging.join(index.to_string()),
                    cancelled,
                )
            })
            .collect()
    }

    fn install_staged(scope: &Scope, addon: &Addon, files: &[PathBuf]) -> Result<()> {
        let local = Self::scan_local(scope)
            .into_iter()
            .find(|local| local.folder == addon.folder && local.installed)
            .ok_or_else(|| anyhow::anyhow!("it was removed while its update was downloading"))?;
        let (installed, _) = Self::install_record(&addon.folder);
        if installed == Self::combined_md5(&addon.install_data)
            && !Self::has_nested_paks(&addon.folder)
        {
            debug!("'{}' was already updated by hand", addon.name);
            return Ok(());
        }

        if !local.enabled {
            Self::set_enabled(addon, true);
        }
        let result = Self::install_files(scope.game, addon, |index, _| {
            let file = &files[index];
            let name = file.file_name().context("the download has no file name")?;
            let dest = addon.folder.join(name);
            Self::move_into_place(file, &dest)?;
            Ok(dest)
        });
        if !local.enabled {
            Self::set_enabled(addon, false);
        }
        result
    }

    fn set_auto_update(game: &dyn Game, name: &str, enabled: bool) -> bool {
        let Some(addon_key) = config_key(game, name) else {
            error!("Could not persist auto-update for unknown addon '{name}'");
            return false;
        };
        set_preference(
            game,
            ProfileKey::AddonAutoUpdates,
            addon_key,
            enabled.then_some(Value::Bool(true)),
        )
    }

    fn add_variant_url(variants: &mut Vec<AddonVariant>, label: &str, url: &str) {
        if label.is_empty() || url.is_empty() {
            warn!("Addons: ignoring a VARIANT with an empty label or url");
            return;
        }

        if let Some(variant) = variants.iter_mut().find(|v| v.label == label) {
            variant.urls.push(url.to_string());
        } else {
            variants.push(AddonVariant {
                label: label.to_string(),
                urls: vec![url.to_string()],
            });
        }
    }

    fn selected_variant<'a>(game: &dyn Game, addon: &'a Addon) -> Option<&'a AddonVariant> {
        let key = config_key(game, &addon.name)?;
        let preferences = preferences(game, ProfileKey::AddonVariants);
        let label = preferences.get(key)?.as_str()?;
        addon.variants.iter().find(|v| v.label == label)
    }

    fn variant_files(variant: &AddonVariant) -> Vec<AddonData> {
        variant
            .urls
            .iter()
            .map(|url| Self::direct_file(url))
            .collect()
    }

    fn set_variant(game: &dyn Game, name: &str, label: Option<&str>) -> bool {
        let Some(addon_key) = config_key(game, name) else {
            error!("Could not persist the selected variant for unknown addon '{name}'");
            return false;
        };
        set_preference(
            game,
            ProfileKey::AddonVariants,
            addon_key,
            label.map(Value::from),
        )
    }

    fn auto_update_enabled(game: &dyn Game, preferences: &Value, name: &str) -> bool {
        config_key(game, name)
            .and_then(|addon_key| preferences.get(addon_key))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    fn image_cache_dir() -> PathBuf {
        get_cache_dir().join("Addons")
    }

    fn cache_filename(url: &str) -> String {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        url.hash(&mut hasher);
        let hash = hasher.finish();
        let ext = url
            .rsplit('.')
            .next()
            .filter(|e| e.len() <= 5 && e.chars().all(char::is_alphanumeric))
            .unwrap_or("img");
        format!("{hash:016x}.{ext}")
    }

    fn load_image_cached(url: &str) -> anyhow::Result<(Vec<u8>, u32, u32)> {
        let cache_dir = Self::image_cache_dir();
        let cache_path = cache_dir.join(Self::cache_filename(url));

        if cache_path.exists() {
            return decoded_thumb(&std::fs::read(&cache_path)?);
        }

        let bytes = IMAGES_CLIENT.get(url).send()?.bytes()?;

        if let Err(e) = std::fs::create_dir_all(&cache_dir) {
            warn!(
                "Addons manager could not create cache dir '{}': {e}",
                cache_dir.display()
            );
        } else if let Err(e) = std::fs::write(&cache_path, &bytes) {
            warn!(
                "Addons manager could not write cache file '{}': {e}",
                cache_path.display()
            );
        } else {
            debug!("[Addons] cached image to '{}'", cache_path.display());
        }

        decoded_thumb(&bytes)
    }

    fn fetch_images_async(window: &slint::Weak<MainWindow>, addons: Vec<Addon>) {
        let image_jobs: Vec<(usize, String)> = addons
            .into_iter()
            .enumerate()
            .filter(|(_, a)| !a.image_url.is_empty())
            .map(|(i, a)| (i, a.image_url))
            .collect();

        for (index, url) in image_jobs {
            let ww = window.clone();
            std::thread::spawn(move || {
                let rgba_data = Self::load_image_cached(&url)
                    .map_err(|e| {
                        warn!(
                            "Addons manager could not load image {index}: failed for '{url}': {e}"
                        );
                    })
                    .ok();

                let Some((raw, w, h)) = rgba_data else { return };

                let _ = slint::invoke_from_event_loop(move || {
                    let buffer =
                        slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&raw, w, h);
                    let image = slint::Image::from_rgba8(buffer);

                    if let Some(ui) = ww.upgrade() {
                        let model = ui.get_addons();
                        if let Some(row) = model.row_data(index) {
                            let mut updated = row;
                            updated.image = image;
                            model.set_row_data(index, updated);
                        }
                    }
                });
            });
        }
    }

    fn run_action(ww: &slint::Weak<MainWindow>, index: i32, variant: Option<usize>) {
        let Ok(i) = usize::try_from(index) else {
            return;
        };
        let Some(win) = ww.upgrade() else { return };
        let model = win.get_addons();
        let Some(mut row) = model.row_data(i) else {
            return;
        };
        if row.installing {
            return;
        }

        let (guard, scope) = match Scope::guarded() {
            Ok(guarded) => guarded,
            Err(e) => {
                ToastHandler::show(ww, e.to_string(), "warning");
                return;
            }
        };

        let is_toggle = row.installed && !row.update_available;
        row.installing = true;
        if is_toggle {
            row.enabled = !row.enabled;
        }
        model.set_row_data(i, row);
        let ww = ww.clone();
        std::thread::spawn(move || {
            let updated = if is_toggle {
                let mut addons = Self::scan_local(&scope);
                if let Some(addon) = addons.get_mut(i) {
                    Self::set_enabled(addon, !addon.enabled);
                }
                let addons = Self::scan_local(&scope);
                Self::persist_enabled(&scope, &addons);
                addons.into_iter().nth(i)
            } else {
                let mut addons = Self::scan(&scope);
                if let Some(addon) = addons.get_mut(i) {
                    match Self::install_selected(scope.game, addon, variant) {
                        Err(e) => {
                            error!(
                                "Addons manager could not install addon '{}': {e}",
                                addon.name
                            );
                            ToastHandler::show(
                                &ww,
                                format!("Failed to install {}: {e}", addon.name),
                                "error",
                            );
                        }
                        Ok(()) => {
                            ToastHandler::show(
                                &ww,
                                format!("{} installed successfully.", addon.name),
                                "success",
                            );
                        }
                    }
                }
                let addons = Self::scan(&scope);
                Self::persist_enabled(&scope, &addons);
                addons.into_iter().nth(i)
            };
            drop(guard);

            let generation = scope.generation;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(win) = ww.upgrade() else {
                    error!("Could not reload addons: window handle is dead");
                    return;
                };

                let model = win.get_addons();
                if let Some(mut row) = model.row_data(i) {
                    if let Some(addon) =
                        updated.filter(|_| runtime::is_current_generation(generation))
                    {
                        row.installed = addon.installed;
                        row.enabled = addon.enabled;
                        if !is_toggle {
                            row.version = addon.version.into();
                            row.update_available = addon.update_available;
                        }
                    }
                    row.installing = false;
                    model.set_row_data(i, row);
                }
            });
        });
    }

    fn install_selected(game: &dyn Game, addon: &mut Addon, variant: Option<usize>) -> Result<()> {
        if let Some(chosen) = variant.and_then(|v| addon.variants.get(v)).cloned() {
            addon.install_data = Self::variant_files(&chosen);
            if !Self::set_variant(game, &addon.name, Some(&chosen.label)) {
                warn!(
                    "Addons manager could not remember variant '{}' for '{}'",
                    chosen.label, addon.name
                );
            }
        } else if !addon.variants.is_empty() && !addon.installed {
            return Err(anyhow::anyhow!("no version was selected"));
        }

        let was_disabled = addon.installed && !addon.enabled;
        if was_disabled {
            Self::set_enabled(addon, true);
        }
        let result = Self::install(game, addon);
        if was_disabled {
            Self::set_enabled(addon, false);
        }
        result
    }

    fn bind(window: &slint::Weak<MainWindow>) {
        let w = window.unwrap();

        let ww = window.clone();
        w.on_addon_action(move |index| Self::run_action(&ww, index, None));

        let ww = window.clone();
        w.on_addon_install_variant(move |index, variant| {
            let Ok(variant) = usize::try_from(variant) else {
                return;
            };
            Self::run_action(&ww, index, Some(variant));
        });

        let ww = window.clone();
        w.on_addon_auto_update(move |index| {
            let Ok(i) = usize::try_from(index) else {
                return;
            };

            let Some(win) = ww.upgrade() else { return };
            let model = win.get_addons();
            let Some(mut row) = model.row_data(i) else {
                return;
            };

            if !row.installed || row.unavailable || row.installing {
                return;
            }

            let Some(scope) = Scope::current() else {
                return;
            };
            let enabled = !row.auto_update;
            if Self::set_auto_update(scope.game, row.name.as_str(), enabled) {
                row.auto_update = enabled;
                model.set_row_data(i, row);
            } else {
                ToastHandler::show(&ww, "Failed to save the auto-update setting.", "error");
            }
        });

        let ww = window.clone();
        w.on_addon_open_link(move |index| {
            let Ok(i) = usize::try_from(index) else {
                return;
            };

            let Some(win) = ww.upgrade() else { return };
            let Some(row) = win.get_addons().row_data(i) else {
                return;
            };

            if row.link.is_empty() {
                return;
            }

            if let Err(e) = open::that(row.link.as_str()) {
                error!("Addons manager could not open link '{}': {e}", row.link);
            }
        });

        let ww = window.clone();
        w.on_addon_delete(move |index| {
            let Ok(i) = usize::try_from(index) else {
                return;
            };

            let Some(win) = ww.upgrade() else { return };
            let Some(row) = win.get_addons().row_data(i) else {
                return;
            };

            if !row.installed || row.installing {
                return;
            }

            *PENDING_DELETE.lock().unwrap() = Some(i);

            PopupSpec {
                id: "addon-delete".to_owned(),
                kind: "danger".to_owned(),
                title: tr("popup.addon-delete.title"),
                message: tr("popup.addon-delete.message"),
                subject: row.name.to_string(),
                ..PopupSpec::default()
            }
            .apply(&win);
        });

        info!("Addons bind() complete");
    }

    pub fn confirm_delete(window: &slint::Weak<MainWindow>) {
        let Some(i) = PENDING_DELETE.lock().unwrap().take() else {
            return;
        };

        let Some(win) = window.upgrade() else { return };
        let (guard, scope) = match Scope::guarded() {
            Ok(guarded) => guarded,
            Err(e) => {
                ToastHandler::show(window, e.to_string(), "warning");
                return;
            }
        };
        let model = win.get_addons();
        let Some(mut row) = model.row_data(i) else {
            return;
        };
        row.installing = true;
        model.set_row_data(i, row);

        let ww = window.clone();
        std::thread::spawn(move || {
            let addons = Self::scan_local(&scope);
            let result = addons.get(i).map_or_else(
                || Err(anyhow::anyhow!("addon no longer exists")),
                |addon| Self::delete(addon).map(|()| addon.name.clone()),
            );

            let auto_update_reset = match &result {
                Ok(name) => {
                    if !Self::set_variant(scope.game, name, None) {
                        warn!("Could not forget the selected variant of '{name}'");
                    }
                    let reset = Self::set_auto_update(scope.game, name, false);
                    if reset {
                        ToastHandler::show(&ww, format!("{name} deleted."), "success");
                    } else {
                        ToastHandler::show(
                            &ww,
                            format!(
                                "{name} was deleted, but its auto-update setting could not be reset."
                            ),
                            "error",
                        );
                    }
                    reset
                }
                Err(e) => {
                    ToastHandler::show(&ww, format!("Failed to delete addon: {e}"), "error");
                    false
                }
            };

            let addons = Self::scan_local(&scope);
            Self::persist_enabled(&scope, &addons);
            drop(guard);
            let updated = addons.into_iter().nth(i);

            let generation = scope.generation;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(win) = ww.upgrade() else {
                    error!("Could not reload addons: window handle is dead");
                    return;
                };

                let model = win.get_addons();
                if let Some(mut row) = model.row_data(i) {
                    if let Some(addon) =
                        updated.filter(|_| runtime::is_current_generation(generation))
                    {
                        row.installed = addon.installed;
                        row.enabled = addon.enabled;
                        row.update_available = addon.update_available;
                        if auto_update_reset {
                            row.auto_update = false;
                        }
                    }
                    row.installing = false;
                    model.set_row_data(i, row);
                }
            });
        });
    }

    fn delete(addon: &Addon) -> Result<()> {
        let entries = fs::read_dir(&addon.folder)
            .with_context(|| format!("reading '{}'", addon.folder.display()))?;

        let mut failures: Vec<String> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("auadd"))
            {
                continue;
            }

            let removed = if path.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };

            if let Err(e) = removed {
                error!("Could not delete '{}': {e}", path.display());
                failures.push(format!("{}: {e}", path.display()));
            } else {
                debug!("Deleted addon file '{}'", path.display());
            }
        }

        if failures.is_empty() {
            info!("Deleted addon '{}'", addon.name);
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "{} file(s) could not be removed: {}",
                failures.len(),
                failures.join("; ")
            ))
        }
    }

    fn scan(scope: &Scope) -> Vec<Addon> {
        Self::scan_impl(scope, true)
    }

    fn scan_local(scope: &Scope) -> Vec<Addon> {
        Self::scan_impl(scope, false)
    }

    fn scan_impl(scope: &Scope, fetch_remote: bool) -> Vec<Addon> {
        let addon_dir = &scope.dir;
        let mut addons = Vec::new();
        let shipped = scope.game.addons().map_or(&[][..], |a| a.shipped_addons());

        let entries = match std::fs::read_dir(addon_dir) {
            Ok(e) => e,
            Err(e) => {
                warn!(
                    "Addons scan: could not read '{}', keeping the existing config: {e}",
                    addon_dir.display()
                );
                return addons;
            }
        };

        for entry in entries.flatten() {
            let folder = entry.path();
            if !folder.is_dir() {
                continue;
            }

            let auadd_path = std::fs::read_dir(&folder).ok().and_then(|entries| {
                entries.flatten().map(|e| e.path()).find(|p| {
                    p.is_file()
                        && p.extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("auadd"))
                })
            });
            let Some(auadd_path) = auadd_path else {
                warn!(
                    "Addons scan: skipping '{}' - no .auadd file",
                    folder.display()
                );
                continue;
            };
            let Ok(contents) = std::fs::read_to_string(&auadd_path) else {
                warn!(
                    "Addons scan: skipping '{}' - could not read '{}'",
                    folder.display(),
                    auadd_path.display()
                );
                continue;
            };

            let mut addon = Addon {
                folder: folder.clone(),
                ..Default::default()
            };
            let mut file_urls: Vec<String> = Vec::new();

            for line in contents.lines() {
                let Some((key, value)) = line.split_once('|') else {
                    continue;
                };
                match key.trim() {
                    "NAME" => addon.name = value.trim().to_string(),
                    "AUTHOR" => addon.author = value.trim().to_string(),
                    "VERSION" => addon.version = value.trim().to_string(),
                    "DESCRIPTION" => addon.description = value.trim().to_string(),
                    "LINK" => addon.link = value.trim().to_string(),
                    "GET_VERSION_FROM_LINK" => match value.trim().to_ascii_lowercase().as_str() {
                        "true" => addon.version_from_link = Some(true),
                        "false" => addon.version_from_link = Some(false),
                        other => warn!(
                            "Addons scan: invalid GET_VERSION_FROM_LINK '{other}' in '{}', expected a boolean",
                            auadd_path.display()
                        ),
                    },
                    "FILE" => file_urls.push(value.trim().to_string()),
                    "FILE_MATCH" => addon.file_matches.push(value.trim().to_ascii_lowercase()),
                    "FILE_EXCLUDE" => addon.file_excludes.push(value.trim().to_ascii_lowercase()),
                    "VARIANT" => match value.split_once('|') {
                        Some((label, url)) => {
                            Self::add_variant_url(&mut addon.variants, label.trim(), url.trim());
                        }
                        None => warn!(
                            "Addons scan: malformed VARIANT '{}' in '{}', expected 'label|url'",
                            value.trim(),
                            auadd_path.display()
                        ),
                    },
                    "IMAGE" => addon.image_url = value.trim().to_string(),
                    other => warn!(
                        "Addons scan: unknown field '{other}' in '{}'",
                        auadd_path.display()
                    ),
                }
            }

            let payload_files = payload_files(&folder);
            addon.installed = !payload_files.is_empty();

            addon.enabled = addon.installed
                && payload_files
                    .iter()
                    .all(|f| !f.to_string_lossy().ends_with(".disabled"));

            if fetch_remote {
                let link_only = addon.variants.is_empty() && file_urls.is_empty();
                let want_link_version = addon.version_from_link.unwrap_or(link_only);
                let mut link_version: Option<String> = None;

                addon.install_data = if !addon.variants.is_empty() {
                    addon
                        .installed
                        .then(|| Self::selected_variant(scope.game, &addon))
                        .flatten()
                        .map_or_default(Self::variant_files)
                } else if file_urls.is_empty() {
                    let (files, version) = Self::fetch_gamebanana_files(&addon);
                    link_version = version;
                    files
                } else {
                    file_urls.iter().map(|url| Self::direct_file(url)).collect()
                };

                if want_link_version {
                    if !link_only {
                        link_version = Self::fetch_link_version(&addon);
                    }
                    match link_version.map(|v| v.trim().to_string()) {
                        Some(version) if !version.is_empty() => addon.version = version,
                        _ => debug!(
                            "Addons scan: no version from the link for '{}', using the local version instead which is '{}'",
                            addon.name, addon.version
                        ),
                    }
                }
            }

            addon.latest_version.clone_from(&addon.version);
            if addon.installed {
                let (local_hash, local_version) = Self::install_record(&folder);
                let remote_hash = Self::combined_md5(&addon.install_data);
                let has_excluded_files = !addon.file_excludes.is_empty()
                    && local_hash.split(',').count() > addon.install_data.len();
                addon.broken = !remote_hash.is_empty()
                    && (has_excluded_files || Self::has_nested_paks(&folder));
                addon.update_available =
                    addon.broken || (!remote_hash.is_empty() && local_hash != remote_hash);
                if !local_version.is_empty() {
                    addon.version = local_version;
                }
            }

            if config_key(scope.game, &addon.name).is_none() {
                error!("Unknown addon name: {}", addon.name);
                continue;
            }

            addons.push(addon);
        }

        addons.sort_by_key(|addon| {
            shipped
                .iter()
                .position(|shipped| shipped.matches(&addon.name))
        });

        addons
    }

    fn persist_enabled(scope: &Scope, addons: &[Addon]) {
        let shipped = scope.game.addons().map_or(&[][..], |a| a.shipped_addons());
        let patch = shipped
            .iter()
            .filter_map(|shipped| {
                let key = ProfileKey::from_key(shipped.config_key)?;
                let addon = addons.iter().find(|addon| shipped.matches(&addon.name))?;
                Some((key, addon.enabled))
            })
            .fold(ProfilePatch::new(), |patch, (key, enabled)| {
                patch.set(key, enabled)
            });

        if let Err(e) = config::update_profile(scope.id(), &patch) {
            warn!(
                "Addons manager could not save which addons are enabled for {}: {e:#}",
                scope.id()
            );
        }
    }

    fn install_record(folder: &Path) -> (String, String) {
        let record = fs::read_to_string(folder.join("addon.md5")).unwrap_or_default();
        let mut lines = record.lines().map(|line| line.trim().to_string());
        (
            lines.next().unwrap_or_default(),
            lines.next().unwrap_or_default(),
        )
    }

    fn has_nested_paks(folder: &Path) -> bool {
        fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .any(|path| path.is_dir() && Self::has_paks(&path))
    }

    fn has_paks(folder: &Path) -> bool {
        utils::read_dir_recursive(&folder.to_path_buf())
            .iter()
            .any(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("pak"))
            })
    }

    fn combined_md5(install_data: &[AddonData]) -> String {
        if install_data.is_empty() || install_data.iter().any(|d| d.md5.trim().is_empty()) {
            return String::new();
        }

        install_data
            .iter()
            .map(|d| d.md5.trim())
            .collect::<Vec<_>>()
            .join(",")
    }

    fn fetch_gamebanana_files(addon: &Addon) -> (Vec<AddonData>, Option<String>) {
        if addon.link.is_empty() {
            warn!(
                "Addons scan: '{}' has neither a FILE nor a LINK field",
                addon.name
            );
            return (Vec::new(), None);
        }

        let mod_files = crate::classes::pages::gbbrowser::runtime().block_on(async {
            GAMEBANANA_API
                .get_mod_files_and_version(
                    addon
                        .link
                        .split('/')
                        .next_back()
                        .unwrap_or("0")
                        .parse()
                        .unwrap_or(0),
                )
                .await
        });

        mod_files.map_or_else(
            || {
                warn!(
                    "Addons scan: could not fetch mod files for '{}'",
                    addon.name
                );
                (Vec::new(), None)
            },
            |(mut files, mut version)| {
                files.retain(|f| {
                    let name = f.name.to_ascii_lowercase();
                    !addon.file_excludes.iter().any(|e| name.contains(e))
                });
                let files = if addon.file_matches.is_empty() {
                    files
                } else {
                    Self::newest_matches(addon, &files)
                };
                if !addon.file_matches.is_empty() || !addon.file_excludes.is_empty() {
                    version = files
                        .iter()
                        .find_map(|f| f.version.clone().filter(|v| !v.trim().is_empty()))
                        .or(version);
                }
                let data = files
                    .into_iter()
                    .map(|f| AddonData::new(f.name, f.url, f.md5))
                    .collect();
                (data, version)
            },
        )
    }

    fn newest_matches(addon: &Addon, files: &[GbModFile]) -> Vec<GbModFile> {
        let mut picked: Vec<GbModFile> = Vec::new();
        for pattern in &addon.file_matches {
            let newest = files
                .iter()
                .filter(|f| !f.is_archived && f.name.to_ascii_lowercase().contains(pattern))
                .max_by_key(|f| f.id);
            match newest {
                Some(file) if !picked.iter().any(|p| p.id == file.id) => picked.push(file.clone()),
                Some(_) => {}
                None => warn!(
                    "Addons scan: no file on the GameBanana page of '{}' matches '{pattern}'",
                    addon.name
                ),
            }
        }
        picked
    }

    fn fetch_link_version(addon: &Addon) -> Option<String> {
        if addon.link.is_empty() {
            warn!(
                "Addons scan: '{}' wants its version from the link but has no LINK field, using local version",
                addon.name
            );
            return None;
        }
        Self::fetch_gamebanana_files(addon).1
    }

    fn direct_file(url: &str) -> AddonData {
        let file_name = url
            .split('/')
            .next_back()
            .and_then(|s| s.split(['?', '#']).next())
            .unwrap_or_default()
            .to_string();

        AddonData::new(file_name, url.to_string(), Self::remote_etag(url))
    }

    fn remote_etag(url: &str) -> String {
        let etag = DOWNLOAD_CLIENT
            .head(url)
            .timeout(std::time::Duration::from_secs(30))
            .send()
            .map(|r| {
                r.headers()
                    .get(reqwest::header::ETAG)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .trim_start_matches("W/")
                    .trim_matches('"')
                    .to_string()
            });

        match etag {
            Ok(tag) => tag,
            Err(e) => {
                warn!("Addons scan: could not read ETag for '{url}': {e}");
                String::new()
            }
        }
    }

    fn install(game: &dyn Game, addon: &Addon) -> Result<()> {
        Self::install_files(game, addon, |_, data| {
            Self::download_file(&data.file_name, &data.url, &addon.folder)
        })
    }

    fn install_files(
        game: &dyn Game,
        addon: &Addon,
        fetch: impl Fn(usize, &AddonData) -> Result<PathBuf>,
    ) -> Result<()> {
        if addon.install_data.is_empty() {
            return Err(anyhow::anyhow!(
                "there are no files to download for this addon"
            ));
        }

        let kept = Self::persisted_files(game, addon);
        let mut failures: Vec<String> = Vec::new();
        for (index, data) in addon.install_data.iter().enumerate() {
            debug!(
                "Installing addon: fetching '{}' → '{}'",
                data.file_name,
                addon.folder.display()
            );
            match fetch(index, data) {
                Ok(dest) => {
                    if dest
                        .extension()
                        .is_some_and(|e| ARCHIVE_EXTENSIONS.contains(&e.to_str().unwrap_or("")))
                    {
                        let unpacked = Self::unpack(&dest, &addon.folder, kept);
                        Self::remove_partial(&dest);
                        if let Err(e) = unpacked {
                            error!(
                                "Could not install addon: failed to extract '{}': {e}",
                                dest.display()
                            );
                            failures.push(format!("{}: {e}", data.file_name));
                            continue;
                        }
                        info!("Installed addon: extracted '{}'", dest.display());
                    }
                    info!("Installed addon: saved '{}'", dest.display());
                }
                Err(e) => {
                    error!(
                        "Could not install addon: failed to download '{}': {e}",
                        data.file_name
                    );
                    failures.push(format!("{}: {e}", data.file_name));
                }
            }
        }

        if failures.is_empty() {
            Self::remove_leftovers(&addon.folder);
            let md5 = Self::combined_md5(&addon.install_data);
            if !md5.is_empty()
                && let Err(e) = fs::write(
                    addon.folder.join("addon.md5"),
                    format!("{md5}\n{}", addon.latest_version),
                )
            {
                warn!(
                    "Installed addon: could not record the hash for '{}': {e}",
                    addon.name
                );
            }
            Ok(())
        } else {
            Err(anyhow::anyhow!(
                "{} of {} file(s) failed to install: {}",
                failures.len(),
                addon.install_data.len(),
                failures.join("; ")
            ))
        }
    }

    fn persisted_files(game: &dyn Game, addon: &Addon) -> &'static [&'static str] {
        let Some(key) = config_key(game, &addon.name) else {
            return &[];
        };
        game.addons()
            .and_then(|a| a.overlay_addons().iter().find(|o| o.config_key == key))
            .map_or(&[], |overlay| overlay.persist)
    }

    fn remove_leftovers(folder: &Path) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let removed = if path.is_dir() {
                if !Self::has_paks(&path) {
                    continue;
                }
                fs::remove_dir_all(&path)
            } else if path.extension().is_some_and(|ext| {
                ARCHIVE_EXTENSIONS
                    .iter()
                    .any(|archive| ext.eq_ignore_ascii_case(archive))
            }) {
                fs::remove_file(&path)
            } else {
                continue;
            };
            if let Err(e) = removed {
                warn!(
                    "Installed addon: could not remove '{}': {e}",
                    path.display()
                );
            }
        }
    }

    fn unpack(archive: &Path, folder: &Path, kept: &[&str]) -> Result<()> {
        let staging = std::env::temp_dir().join("Aurora/Unpack");
        if staging.exists() {
            fs::remove_dir_all(&staging)?;
        }
        fs::create_dir_all(&staging)?;

        let result = extract_archive(archive, staging.as_path())
            .and_then(|()| Self::tidy_unpacked(&staging))
            .and_then(|()| Self::merge_unpacked(&staging, folder, kept));
        if let Err(e) = fs::remove_dir_all(&staging) {
            warn!("Could not remove '{}': {e}", staging.display());
        }
        result
    }

    fn merge_unpacked(staging: &Path, folder: &Path, kept: &[&str]) -> Result<()> {
        for entry in fs::read_dir(staging)? {
            let entry = entry?;
            let name = entry.file_name();
            let dest = folder.join(&name);
            if dest.exists() && kept.iter().any(|k| name.eq_ignore_ascii_case(k)) {
                info!("Installed addon: kept the existing '{}'", dest.display());
                continue;
            }
            Self::merge_move(&entry.path(), &dest)?;
        }
        Ok(())
    }

    fn tidy_unpacked(folder: &Path) -> Result<()> {
        Self::flatten_wrapper_folders(folder)?;

        let files = fs::read_dir(folder)?.collect::<Vec<_>>();
        for file in files {
            let path = file?.path();
            let extension = path.extension().unwrap_or_default();
            let name = path
                .file_name()
                .with_context(|| "install download file: couldn't get path file name")?
                .to_str()
                .with_context(|| "install download file: couldn't get path file name as str")?;
            if extension == "txt" {
                fs::remove_file(&path)?;
            }

            // HACK: Red dots has 2 folders, need to get files from the "Disable" folder
            if name == "Muted" {
                fs::remove_dir_all(&path)?;
            }
            if name == "Disable" {
                let files = fs::read_dir(&path)?.collect::<Vec<_>>();
                for file in files {
                    let path = file?.path();
                    // put them in the parent
                    // ayooo chill rook wtf?? consent??
                    fs::rename(&path, folder.join(path.file_name().unwrap()))?;
                }

                fs::remove_dir_all(&path)?;
            }

            // HACK: Hide UID also has 2 other mods inside, remove those
            // wow what a hack -daturas
            if name.contains("PingStatus") || name.contains("PhoneFunctions") {
                fs::remove_file(&path)?;
            }
        }

        Ok(())
    }

    fn flatten_wrapper_folders(folder: &Path) -> Result<()> {
        const MAX_DEPTH: usize = 4;

        for _ in 0..MAX_DEPTH {
            let mut wrappers = Vec::new();
            for entry in fs::read_dir(folder)? {
                let path = entry?.path();
                if path.is_dir() {
                    wrappers.push(path);
                } else if !Self::is_ignored_for_flattening(&path) {
                    return Ok(());
                }
            }

            let [wrapper] = wrappers.as_slice() else {
                return Ok(());
            };

            let children = fs::read_dir(wrapper)?
                .map(|entry| entry.map(|e| e.path()))
                .collect::<std::io::Result<Vec<_>>>()?;

            if children
                .iter()
                .any(|child| child.file_name() == wrapper.file_name())
            {
                warn!(
                    "Installed addon: not flattening '{}', it contains an entry of the same name",
                    wrapper.display()
                );
                return Ok(());
            }

            for child in &children {
                if let Some(name) = child.file_name() {
                    Self::merge_move(child, &folder.join(name))?;
                }
            }
            fs::remove_dir_all(wrapper)?;
            info!(
                "Installed addon: moved the contents of '{}' up into '{}'",
                wrapper.display(),
                folder.display()
            );
        }

        Ok(())
    }

    fn is_ignored_for_flattening(path: &Path) -> bool {
        path.extension().is_some_and(|ext| {
            ["auadd", "md5", "txt"]
                .iter()
                .chain(ARCHIVE_EXTENSIONS.iter())
                .any(|ignored| ext.eq_ignore_ascii_case(ignored))
        })
    }

    fn merge_move(src: &Path, dst: &Path) -> Result<()> {
        if src.is_dir() {
            fs::create_dir_all(dst)?;
            for entry in fs::read_dir(src)? {
                let entry = entry?;
                Self::merge_move(&entry.path(), &dst.join(entry.file_name()))?;
            }
            fs::remove_dir(src)?;
        } else {
            if dst.exists() {
                fs::remove_file(dst)?;
            }
            Self::move_into_place(src, dst)?;
        }

        Ok(())
    }

    const DOWNLOAD_MAX_ATTEMPTS: u32 = 4;

    fn download_file(file_name: &str, url: &str, dest_folder: &Path) -> anyhow::Result<PathBuf> {
        let temp_dir = std::env::temp_dir().join("Aurora/Addons");
        let temp_path = Self::download_to(file_name, url, &temp_dir, &|| false)?;
        let name = temp_path
            .file_name()
            .context("the download has no file name")?;
        let dest = dest_folder.join(name);
        Self::move_into_place(&temp_path, &dest).inspect_err(|_| {
            Self::remove_partial(&temp_path);
        })?;
        Ok(dest)
    }

    fn download_to(
        file_name: &str,
        url: &str,
        temp_dir: &Path,
        cancelled: &dyn Fn() -> bool,
    ) -> anyhow::Result<PathBuf> {
        let file_name = sanitize_download_filename(file_name)
            .with_context(|| format!("refusing to download to unsafe file name '{file_name}'"))?;

        std::fs::create_dir_all(temp_dir)
            .with_context(|| format!("creating '{}'", temp_dir.display()))?;
        let temp_path = temp_dir.join(&file_name);

        let mut last_err = None;
        for attempt in 1..=Self::DOWNLOAD_MAX_ATTEMPTS {
            match Self::stream_to_file(url, &temp_path, cancelled) {
                Ok(()) => return Ok(temp_path),
                Err(e) if cancelled() => {
                    Self::remove_partial(&temp_path);
                    return Err(e);
                }
                Err(e) => {
                    warn!(
                        "Addon download attempt {attempt}/{} failed for '{file_name}': {e:#}",
                        Self::DOWNLOAD_MAX_ATTEMPTS
                    );
                    Self::remove_partial(&temp_path);
                    last_err = Some(e);
                    if attempt < Self::DOWNLOAD_MAX_ATTEMPTS {
                        std::thread::sleep(std::time::Duration::from_millis(
                            500 * u64::from(attempt),
                        ));
                    }
                }
            }
        }

        Err(anyhow::anyhow!(
            "failed to download '{file_name}' after {} attempts: {}",
            Self::DOWNLOAD_MAX_ATTEMPTS,
            last_err.map_or_default(|e| format!("{e:#}"))
        ))
    }

    fn stream_to_file(url: &str, path: &Path, cancelled: &dyn Fn() -> bool) -> anyhow::Result<()> {
        let mut response = DOWNLOAD_CLIENT
            .get(url)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)?;
        let mut file =
            fs::File::create(path).with_context(|| format!("creating '{}'", path.display()))?;
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            if cancelled() {
                return Err(anyhow::anyhow!("the download was cancelled"));
            }
            let read = match response.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => read,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            file.write_all(&chunk[..read])?;
        }
        file.sync_all()
            .with_context(|| format!("writing '{}' to disk", path.display()))?;
        Ok(())
    }

    fn remove_partial(path: &Path) {
        if path.exists()
            && let Err(e) = fs::remove_file(path)
        {
            warn!("Addon download: could not remove '{}': {e}", path.display());
        }
    }

    fn move_into_place(from: &Path, to: &Path) -> Result<()> {
        if fs::rename(from, to).is_ok() {
            return Ok(());
        }

        fs::copy(from, to)
            .with_context(|| format!("moving '{}' to '{}'", from.display(), to.display()))?;

        if let Err(e) = fs::remove_file(from) {
            warn!(
                "Addon download: could not remove '{}' after moving it: {e}",
                from.display()
            );
        }

        Ok(())
    }

    fn set_enabled(addon: &Addon, enable: bool) {
        for file in payload_files(&addon.folder) {
            let path_str = file.to_string_lossy().into_owned();

            if enable {
                if let Some(stripped) = path_str.strip_suffix(".disabled") {
                    if Path::new(stripped).exists() {
                        Self::remove_partial(&file);
                    } else if let Err(e) = std::fs::rename(&file, stripped) {
                        error!(
                            "Could not enable addon: failed to rename '{}': {e}",
                            file.display()
                        );
                    } else {
                        debug!("Enabled addon: renamed '{}' → '{stripped}'", file.display());
                    }
                }
            } else if !path_str.ends_with(".disabled") {
                let new_path = format!("{path_str}.disabled");
                if let Err(e) = std::fs::rename(&file, &new_path) {
                    error!(
                        "Could not disable addon: failed to rename '{}': {e}",
                        file.display()
                    );
                } else {
                    debug!(
                        "Disabled addon: renamed '{}' → '{new_path}'",
                        file.display()
                    );
                }
            }
        }
    }

    fn is_unavailable(scope: &Scope, addon: &Addon) -> bool {
        let Some(support) = scope.game.addons() else {
            return true;
        };
        config_key(scope.game, &addon.name).is_some_and(|config_key| {
            !support.is_available(config_key, scope.installation.as_ref())
        })
    }

    fn to_slint_item(scope: &Scope, addon: &Addon, auto_updates: &Value) -> AddonItem {
        let unavailable = Self::is_unavailable(scope, addon);

        AddonItem {
            name: addon.name.clone().into(),
            author: addon.author.clone().into(),
            version: addon.version.clone().into(),
            description: addon.description.clone().into(),
            variants: Rc::new(VecModel::from(
                addon
                    .variants
                    .iter()
                    .map(|v| slint::SharedString::from(v.label.as_str()))
                    .collect::<Vec<_>>(),
            ))
            .into(),
            link: addon.link.clone().into(),
            image: slint::Image::default(),
            installed: addon.installed,
            enabled: addon.enabled,
            update_available: addon.update_available,
            auto_update: Self::auto_update_enabled(scope.game, auto_updates, &addon.name),
            installing: false,
            unavailable,
        }
    }
}
