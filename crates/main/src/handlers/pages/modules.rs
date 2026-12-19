use crate::handlers::toasts;
use crate::{
    MainWindow, ModuleDetail, ModuleImport, ModuleRow, ModuleWarning, Modules, Strings, ToastKind,
    ToastStyle,
};
use engine::modules::modules_dir;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use log::*;
use pelite::image::{IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR, IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT};
use pelite::{FileMap, PeFile};
use sha2::{Digest, Sha256};
use shared::config::{self, File, Table, Value, key};
use slint::{ComponentHandle, Model, ModelRc, VecModel, Weak};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

const EXTENSIONS: &[&str] = &["asi", "dll"];
const DISABLED: &str = ".disabled";
const PROXIES: &[&str] = &[
    "version",
    "dbghelp",
    "winmm",
    "winhttp",
    "wininet",
    "dwmapi",
    "dxgi",
    "d3d8",
    "d3d9",
    "d3d10",
    "d3d11",
    "d3d12",
    "dsound",
    "dinput8",
    "xinput1_3",
    "xinput1_4",
    "xinput9_1_0",
    "opengl32",
    "vulkan-1",
    "msimg32",
    "winspool",
];
const RECORD_FIELDS: [&str; 4] = ["name", "note", "hash", "added"];

type Stamp = (u64, Option<SystemTime>);

#[derive(Clone, Default)]
struct Record {
    name: String,
    note: String,
    hash: String,
    added: String,
}

#[derive(Clone, Default)]
enum Signature {
    #[default]
    Unsigned,
    Untrusted,
    Trusted(String),
}

#[derive(Clone, Default)]
struct Info {
    valid: bool,
    x64: bool,
    managed: bool,
    built: Option<i64>,
    company: String,
    product: String,
    description: String,
    version: String,
    imports: Vec<(String, bool)>,
    hash: String,
    signature: Signature,
}

struct Module {
    file: String,
    size: u64,
    enabled: bool,
    record: Record,
    info: Option<Info>,
    warns: Vec<Warn>,
}

#[derive(Clone, Copy, PartialEq)]
enum Warn {
    Invalid,
    Arch,
    Managed,
    Loader,
    Proxy,
    Changed,
    Untrusted,
}

impl Warn {
    fn danger(self) -> bool {
        matches!(
            self,
            Warn::Invalid | Warn::Arch | Warn::Managed | Warn::Loader
        )
    }
}

#[derive(Default)]
struct State {
    game: String,
    proxy: Option<String>,
    list: Vec<Module>,
    selected: Option<usize>,
    query: String,
    rows: Rc<VecModel<ModuleRow>>,
    warnings: Rc<VecModel<ModuleWarning>>,
    imports: Rc<VecModel<ModuleImport>>,
    clipboard: Option<arboard::Clipboard>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

static CACHE: LazyLock<Mutex<HashMap<PathBuf, (Stamp, Info)>>> = LazyLock::new(Mutex::default);

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    let modules = main_window.global::<Modules>();
    STATE.with_borrow(|state| {
        modules.set_rows(ModelRc::from(state.rows.clone()));
        modules.set_warnings(ModelRc::from(state.warnings.clone()));
        modules.set_imports(ModelRc::from(state.imports.clone()));
    });
    let weak = main_window.as_weak();
    modules.on_refresh(on(&weak, refresh));
    modules.on_add(on(&weak, add));
    modules.on_copy_hash(on(&weak, copy_hash));
    modules.on_select(on_index(&weak, |w, index| select(w, Some(index))));
    modules.on_toggle(on_index(&weak, |_, index| toggle(index)));
    modules.on_delete(on_index(&weak, delete));
    modules.on_export(on_index(&weak, export));
    modules.on_reveal(on_index(&weak, |_, index| reveal(index)));
    modules.on_act(on_index(&weak, act));
    modules.on_search(|query| search(&query));
    modules.on_save_note(|text| save_note(&text));
    modules.on_rename(move |index, name| {
        if let (Some(w), Ok(index)) = (weak.upgrade(), usize::try_from(index)) {
            rename(&w, index, name.trim());
        }
    });
}

pub fn refresh(main_window: &MainWindow) {
    let Some(game) = engine::active_id() else {
        return;
    };
    let dir = modules_dir(game);
    let restored = restore_disabled(&dir);
    let mut records = records(game);
    let enabled: Vec<String> =
        config::get(&File::game(game), key::MODULES_ENABLED).unwrap_or_default();
    let proxy = loader_proxy(game);
    let today = ZonedDateTime::now().date().to_string();

    let cache = CACHE.lock().ok();
    let mut list: Vec<Module> = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let file = entry.file_name().to_string_lossy().into_owned();
            if !is_module(&file) {
                return None;
            }
            let path = dir.join(&file);
            let stamp = stamp(&path);
            let info = cache
                .as_ref()
                .and_then(|cache| cache.get(&path))
                .filter(|(cached, _)| *cached == stamp)
                .map(|(_, info)| info.clone());
            let record = records.remove(&file);
            let enabled =
                enabled.contains(&file) || (record.is_none() && !restored.contains(&file));
            let record = record.unwrap_or_else(|| Record {
                name: stem(&file),
                added: today.clone(),
                ..Record::default()
            });
            let mut module = Module {
                file,
                size: stamp.0,
                enabled,
                record,
                info,
                warns: Vec::new(),
            };
            module.warns = warnings(&module, proxy.as_deref());
            Some(module)
        })
        .collect();
    drop(cache);
    list.sort_by_key(|module| module.record.name.to_lowercase());

    STATE.with_borrow_mut(|state| {
        let same = state.game == game;
        let selected = state
            .selected
            .filter(|_| same)
            .and_then(|index| state.list.get(index))
            .map(|module| module.file.clone());
        if !same {
            state.query.clear();
        }
        state.game = game.to_string();
        state.proxy = proxy;
        state.list = list;
        state.selected = selected
            .and_then(|file| state.list.iter().position(|module| module.file == file))
            .or((!state.list.is_empty()).then_some(0));
        state.rows.set_vec(
            state
                .list
                .iter()
                .map(|module| row(module, &state.query))
                .collect::<Vec<_>>(),
        );
        save(state);
    });
    main_window.global::<Modules>().set_renaming(-1);
    show(main_window);
    inspect_all(main_window, game);
}

// [PRIVATE]
fn on(weak: &Weak<MainWindow>, run: fn(&MainWindow)) -> impl Fn() + 'static {
    let weak = weak.clone();
    move || {
        if let Some(w) = weak.upgrade() {
            run(&w);
        }
    }
}

fn on_index(weak: &Weak<MainWindow>, run: fn(&MainWindow, usize)) -> impl Fn(i32) + 'static {
    let weak = weak.clone();
    move |index| {
        if let (Some(w), Ok(index)) = (weak.upgrade(), usize::try_from(index)) {
            run(&w, index);
        }
    }
}

fn is_module(file: &str) -> bool {
    Path::new(file).extension().is_some_and(|ext| {
        EXTENSIONS
            .iter()
            .any(|known| ext.eq_ignore_ascii_case(known))
    })
}

fn stem(file: &str) -> String {
    Path::new(file)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.to_string())
}

fn extension(file: &str) -> String {
    Path::new(file)
        .extension()
        .map(|ext| ext.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn stamp(path: &Path) -> Stamp {
    fs::metadata(path)
        .map(|meta| (meta.len(), meta.modified().ok()))
        .unwrap_or_default()
}

fn restore_disabled(dir: &Path) -> Vec<String> {
    let mut restored = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(file) = name
            .len()
            .checked_sub(DISABLED.len())
            .filter(|end| {
                name.get(*end..)
                    .is_some_and(|tail| tail.eq_ignore_ascii_case(DISABLED))
            })
            .map(|end| &name[..end])
        else {
            continue;
        };
        if !is_module(file) || dir.join(file).exists() {
            continue;
        }
        match fs::rename(entry.path(), dir.join(file)) {
            Ok(()) => restored.push(file.to_string()),
            Err(e) => warn!("could not restore the disabled module {name}: {e}"),
        }
    }
    restored
}

fn records(game: &str) -> HashMap<String, Record> {
    let table: Table = config::get(&File::game(game), key::MODULES_FILES).unwrap_or_default();
    table
        .iter()
        .filter_map(|(file, entry)| {
            let entry = entry.as_table()?;
            let [name, note, hash, added] = RECORD_FIELDS.map(|field| {
                entry
                    .get(field)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            });
            Some((
                file.clone(),
                Record {
                    name,
                    note,
                    hash,
                    added,
                },
            ))
        })
        .collect()
}

fn save(state: &State) {
    let file = File::game(&state.game);
    let records: Table = state
        .list
        .iter()
        .map(|module| {
            let record = &module.record;
            let entry: Table = RECORD_FIELDS
                .into_iter()
                .zip([&record.name, &record.note, &record.hash, &record.added])
                .filter(|(_, value)| !value.is_empty())
                .map(|(field, value)| (field.to_string(), Value::String(value.clone())))
                .collect();
            (module.file.clone(), Value::Table(entry))
        })
        .collect();
    let enabled: Vec<&str> = state
        .list
        .iter()
        .filter(|module| module.enabled)
        .map(|module| module.file.as_str())
        .collect();
    config::set(&file, key::MODULES_FILES, records);
    config::set(&file, key::MODULES_ENABLED, enabled);
}

fn loader_proxy(game: &str) -> Option<String> {
    let provider: String = config::setting(game, key::LOADER_PROVIDER)?;
    (provider == "everlight")
        .then(|| config::setting(game, key::LOADER_PROXY))
        .flatten()
}

fn warnings(module: &Module, proxy: Option<&str>) -> Vec<Warn> {
    let Some(info) = &module.info else {
        return Vec::new();
    };
    if !info.valid {
        return vec![Warn::Invalid];
    }
    let mut list = Vec::new();
    if info.managed {
        list.push(Warn::Managed);
    } else if !info.x64 {
        list.push(Warn::Arch);
    }
    let stem = stem(&module.file).to_lowercase();
    if proxy.is_some_and(|proxy| proxy.eq_ignore_ascii_case(&stem)) {
        list.push(Warn::Loader);
    } else if PROXIES.contains(&stem.as_str()) {
        list.push(Warn::Proxy);
    }
    if !module.record.hash.is_empty() && !info.hash.is_empty() && module.record.hash != info.hash {
        list.push(Warn::Changed);
    }
    if matches!(info.signature, Signature::Untrusted) {
        list.push(Warn::Untrusted);
    }
    list
}

fn display_name(module: &Module) -> String {
    if module.record.name.is_empty() {
        stem(&module.file)
    } else {
        module.record.name.clone()
    }
}

fn row(module: &Module, query: &str) -> ModuleRow {
    let name = display_name(module);
    ModuleRow {
        shown: query.is_empty()
            || name.to_lowercase().contains(query)
            || module.file.to_lowercase().contains(query),
        name: name.into(),
        file: module.file.as_str().into(),
        size: size_text(module.size).into(),
        enabled: module.enabled,
        alert: if module.warns.iter().any(|warn| warn.danger()) {
            2
        } else if module.warns.is_empty() {
            0
        } else {
            1
        },
    }
}

fn update_row(state: &State, index: usize) {
    if let Some(module) = state.list.get(index) {
        state.rows.set_row_data(index, row(module, &state.query));
    }
}

fn edit(index: usize, change: impl FnOnce(&mut Module) -> bool) -> bool {
    STATE.with_borrow_mut(|state| {
        let changed = state.list.get_mut(index).is_some_and(change);
        if changed {
            save(state);
            update_row(state, index);
        }
        changed
    })
}

fn path_at(index: usize) -> Option<PathBuf> {
    STATE.with_borrow(|state| {
        state
            .list
            .get(index)
            .map(|module| modules_dir(&state.game).join(&module.file))
    })
}

fn show(main_window: &MainWindow) {
    let modules = main_window.global::<Modules>();
    let strings = main_window.global::<Strings>();
    STATE.with_borrow(|state| {
        let Some((index, module)) = state
            .selected
            .and_then(|index| Some((index, state.list.get(index)?)))
        else {
            modules.set_selected(-1);
            modules.set_detail(ModuleDetail::default());
            modules.set_note("".into());
            state.warnings.set_vec(Vec::new());
            state.imports.set_vec(Vec::new());
            return;
        };
        let info = module.info.as_ref();
        let unknown = strings.get_modules_unknown().to_string();
        let name = display_name(module);
        let byline: Vec<String> = info
            .map(|info| {
                [
                    info.company.clone(),
                    if info.version.is_empty() {
                        String::new()
                    } else {
                        format!("{}{}", strings.get_modules_version(), info.version)
                    },
                ]
            })
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect();
        let badge = extension(&module.file).to_uppercase();
        let kind = match info {
            Some(info) if info.valid => format!(
                "{badge} · {}",
                if info.managed {
                    ".NET"
                } else if info.x64 {
                    "x64"
                } else {
                    "x86"
                }
            ),
            Some(_) => unknown.clone(),
            None => String::new(),
        };
        let (signature, signed) = match info.map(|info| &info.signature) {
            Some(Signature::Trusted(name)) if !name.is_empty() => {
                (format!("{} {name}", strings.get_modules_signed_by()), 2)
            }
            Some(Signature::Trusted(_)) => (strings.get_modules_signed().to_string(), 2),
            Some(Signature::Untrusted) => (strings.get_modules_signed_untrusted().to_string(), 1),
            _ => (strings.get_modules_unsigned().to_string(), 0),
        };
        let description = info
            .map(|info| {
                if info.description.is_empty() {
                    info.product.clone()
                } else {
                    info.description.clone()
                }
            })
            .filter(|text| !text.is_empty() && !text.eq_ignore_ascii_case(&name))
            .unwrap_or_default();
        let hash = info.map(|info| info.hash.clone()).unwrap_or_default();
        let hash_short = if hash.len() > 12 {
            format!("{}…{}", &hash[..6], &hash[hash.len() - 6..])
        } else {
            hash.clone()
        };
        modules.set_selected(index as i32);
        modules.set_detail(ModuleDetail {
            name: name.into(),
            file: module.file.as_str().into(),
            byline: byline.join(" · ").into(),
            description: description.into(),
            badge: badge.into(),
            kind: kind.into(),
            size: size_text(module.size).into(),
            signature: signature.into(),
            signed,
            built: info
                .and_then(|info| info.built)
                .map(built_text)
                .unwrap_or_else(|| unknown.clone())
                .into(),
            added: date_text(&module.record.added).unwrap_or(unknown).into(),
            hash_short: hash_short.into(),
            hash: hash.into(),
            loading: info.is_none(),
        });
        if modules.get_note() != module.record.note.as_str() {
            modules.set_note(module.record.note.as_str().into());
        }
        let proxy = state.proxy.as_deref().unwrap_or_default();
        state.warnings.set_vec(
            module
                .warns
                .iter()
                .map(|warn| warning_row(&strings, *warn, &module.file, proxy))
                .collect::<Vec<_>>(),
        );
        let imports = info.map(|info| info.imports.as_slice()).unwrap_or_default();
        state.imports.set_vec(
            imports
                .iter()
                .map(|(name, system)| ModuleImport {
                    name: name.as_str().into(),
                    system: *system,
                })
                .collect::<Vec<_>>(),
        );
    });
}

fn warning_row(strings: &Strings<'_>, warn: Warn, file: &str, proxy: &str) -> ModuleWarning {
    let (text, hint, action) = match warn {
        Warn::Invalid => (
            strings.get_modules_invalid(),
            strings.get_modules_invalid_hint(),
            Default::default(),
        ),
        Warn::Arch => (
            strings.get_modules_arch(),
            strings.get_modules_arch_hint(),
            Default::default(),
        ),
        Warn::Managed => (
            strings.get_modules_managed(),
            strings.get_modules_managed_hint(),
            Default::default(),
        ),
        Warn::Loader => (
            strings.get_modules_loader(),
            strings
                .get_modules_loader_hint()
                .replace("{name}", &format!("{proxy}.dll"))
                .into(),
            Default::default(),
        ),
        Warn::Proxy => (
            strings.get_modules_proxy(),
            strings
                .get_modules_proxy_hint()
                .replace("{name}", &file.to_lowercase())
                .into(),
            Default::default(),
        ),
        Warn::Changed => (
            strings.get_modules_changed(),
            strings.get_modules_changed_hint(),
            strings.get_modules_accept(),
        ),
        Warn::Untrusted => (
            strings.get_modules_untrusted(),
            strings.get_modules_untrusted_hint(),
            Default::default(),
        ),
    };
    ModuleWarning {
        text,
        hint,
        danger: warn.danger(),
        action,
    }
}

fn size_text(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes.div_ceil(1024)),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

fn built_text(seconds: i64) -> String {
    Timestamp::from_second(seconds)
        .map(|stamp| {
            stamp
                .to_zoned_datetime(TimeZone::system())
                .strftime("%-d %b %Y")
                .to_string()
        })
        .unwrap_or_default()
}

fn date_text(text: &str) -> Option<String> {
    text.parse::<Date>()
        .ok()
        .map(|date| date.strftime("%-d %b %Y").to_string())
}

fn system_dll(name: &str) -> bool {
    let name = name.to_lowercase();
    name.starts_with("api-ms-win-")
        || name.starts_with("ext-ms-")
        || std::env::var_os("SystemRoot")
            .is_some_and(|root| Path::new(&root).join("System32").join(&name).is_file())
}

fn select(main_window: &MainWindow, index: Option<usize>) {
    STATE.with_borrow_mut(|state| state.selected = index.filter(|index| *index < state.list.len()));
    show(main_window);
}

fn add(main_window: &MainWindow) {
    let Some(game) = engine::active_id() else {
        return;
    };
    let dir = modules_dir(game);
    let weak = main_window.as_weak();
    std::thread::spawn(move || {
        let Some(paths) = rfd::FileDialog::new()
            .add_filter("Modules", EXTENSIONS)
            .pick_files()
        else {
            return;
        };
        let mut skipped = false;
        let mut failures = Vec::new();
        let mut last = None;
        for path in paths {
            let source = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !is_module(&source) {
                skipped = true;
                continue;
            }
            let file = unique(&dir, &source);
            match fs::create_dir_all(&dir).and_then(|()| fs::copy(&path, dir.join(&file))) {
                Ok(_) => {
                    info!("added the module {} as {file}", path.display());
                    last = Some(file);
                }
                Err(e) => {
                    error!("could not add the module {}: {e}", path.display());
                    failures.push(e.to_string());
                }
            }
        }
        let _ = weak.upgrade_in_event_loop(move |w| {
            let strings = w.global::<Strings>();
            if skipped {
                toasts::show(
                    &w,
                    ToastKind::Warning,
                    ToastStyle::Card,
                    &strings.get_modules_skipped(),
                    &strings.get_modules_skipped_hint(),
                );
            }
            for failure in failures {
                toasts::show(
                    &w,
                    ToastKind::Danger,
                    ToastStyle::Card,
                    &strings.get_modules_add_failed(),
                    &failure,
                );
            }
            refresh(&w);
            if let Some(file) = last {
                let index = STATE
                    .with_borrow(|state| state.list.iter().position(|module| module.file == file));
                select(&w, index);
            }
        });
    });
}

fn unique(dir: &Path, file: &str) -> String {
    let (stem, extension) = (stem(file), extension(file));
    (1..)
        .map(|n| {
            if n == 1 {
                file.to_string()
            } else {
                format!("{stem} ({n}).{extension}")
            }
        })
        .find(|name| !dir.join(name).exists())
        .unwrap_or_default()
}

fn toggle(index: usize) {
    edit(index, |module| {
        module.enabled = !module.enabled;
        true
    });
}

fn rename(main_window: &MainWindow, index: usize, name: &str) {
    main_window.global::<Modules>().set_renaming(-1);
    let renamed = edit(index, |module| {
        let name = if name.is_empty() {
            stem(&module.file)
        } else {
            name.chars().take(64).collect()
        };
        (module.record.name != name)
            .then(|| module.record.name = name)
            .is_some()
    });
    if renamed {
        show(main_window);
    }
}

fn delete(main_window: &MainWindow, index: usize) {
    let Some(path) = path_at(index) else { return };
    if let Err(e) = fs::remove_file(&path) {
        error!("could not delete the module {}: {e}", path.display());
        toasts::show(
            main_window,
            ToastKind::Danger,
            ToastStyle::Card,
            &main_window.global::<Strings>().get_modules_delete_failed(),
            &e.to_string(),
        );
        return;
    }
    let selected = STATE.with_borrow_mut(|state| {
        state.list.remove(index);
        state.rows.remove(index);
        save(state);
        let count = state.list.len();
        state
            .selected
            .map(|selected| {
                if selected > index || selected == count {
                    selected.saturating_sub(1)
                } else {
                    selected
                }
            })
            .filter(|_| count > 0)
    });
    select(main_window, selected);
}

fn export(main_window: &MainWindow, index: usize) {
    let Some(source) = path_at(index) else { return };
    let file = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let weak = main_window.as_weak();
    std::thread::spawn(move || {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Module", &[extension(&file)])
            .set_file_name(&file)
            .save_file()
        else {
            return;
        };
        if let Err(e) = fs::copy(&source, &path) {
            error!(
                "could not export the module {file} to {}: {e}",
                path.display()
            );
            let message = e.to_string();
            let _ = weak.upgrade_in_event_loop(move |w| {
                toasts::show(
                    &w,
                    ToastKind::Danger,
                    ToastStyle::Card,
                    &w.global::<Strings>().get_modules_export_failed(),
                    &message,
                );
            });
        }
    });
}

fn reveal(index: usize) {
    let Some(path) = path_at(index) else { return };
    #[cfg(windows)]
    let result = std::process::Command::new("explorer")
        .arg(format!("/select,{}", path.display()))
        .spawn()
        .map(drop);
    #[cfg(not(windows))]
    let result = open::that_detached(path.parent().unwrap_or(&path));
    if let Err(e) = result {
        warn!("could not show {} in its folder: {e}", path.display());
    }
}

fn search(query: &str) {
    STATE.with_borrow_mut(|state| {
        state.query = query.trim().to_lowercase();
        for (index, module) in state.list.iter().enumerate() {
            let fresh = row(module, &state.query);
            if state
                .rows
                .row_data(index)
                .is_some_and(|old| old.shown != fresh.shown)
            {
                state.rows.set_row_data(index, fresh);
            }
        }
    });
}

fn save_note(text: &str) {
    let Some(index) = STATE.with_borrow(|state| state.selected) else {
        return;
    };
    edit(index, |module| {
        (module.record.note != text)
            .then(|| module.record.note = text.to_string())
            .is_some()
    });
}

fn copy_hash(main_window: &MainWindow) {
    let hash = main_window
        .global::<Modules>()
        .get_detail()
        .hash
        .to_string();
    if hash.is_empty() {
        return;
    }
    let copied = STATE.with_borrow_mut(|state| {
        if state.clipboard.is_none() {
            state.clipboard = arboard::Clipboard::new()
                .inspect_err(|e| error!("could not open the clipboard: {e}"))
                .ok();
        }
        state.clipboard.as_mut().is_some_and(|clipboard| {
            clipboard
                .set_text(hash)
                .inspect_err(|e| error!("could not copy the hash: {e}"))
                .is_ok()
        })
    });
    if copied {
        toasts::show(
            main_window,
            ToastKind::Success,
            ToastStyle::Pill,
            &main_window.global::<Strings>().get_modules_copied(),
            "",
        );
    }
}

fn act(main_window: &MainWindow, index: usize) {
    let Some(selected) = STATE.with_borrow(|state| state.selected) else {
        return;
    };
    let accepted = edit(selected, |module| {
        let Some(info) = module
            .info
            .as_ref()
            .filter(|_| module.warns.get(index) == Some(&Warn::Changed))
        else {
            return false;
        };
        module.record.hash = info.hash.clone();
        module.warns.retain(|warn| *warn != Warn::Changed);
        true
    });
    if accepted {
        show(main_window);
    }
}

fn inspect_all(main_window: &MainWindow, game: &str) {
    let dir = modules_dir(game);
    let pending: Vec<String> = STATE.with_borrow(|state| {
        state
            .list
            .iter()
            .filter(|module| module.info.is_none())
            .map(|module| module.file.clone())
            .collect()
    });
    if pending.is_empty() {
        return;
    }
    let weak = main_window.as_weak();
    let game = game.to_string();
    std::thread::spawn(move || {
        for file in pending {
            let path = dir.join(&file);
            let info = inspect(&path);
            if let Ok(mut cache) = CACHE.lock() {
                cache.insert(path.clone(), (stamp(&path), info.clone()));
            }
            let game = game.clone();
            let _ = weak.upgrade_in_event_loop(move |w| apply(&w, &game, &file, info));
        }
    });
}

fn apply(main_window: &MainWindow, game: &str, file: &str, info: Info) {
    let selected = STATE.with_borrow_mut(|state| {
        if state.game != game {
            return false;
        }
        let Some(index) = state.list.iter().position(|module| module.file == file) else {
            return false;
        };
        let module = &mut state.list[index];
        if module.record.hash.is_empty() {
            module.record.hash = info.hash.clone();
        }
        module.info = Some(info);
        module.warns = warnings(module, state.proxy.as_deref());
        save(state);
        update_row(state, index);
        state.selected == Some(index)
    });
    if selected {
        show(main_window);
    }
}

fn inspect(path: &Path) -> Info {
    let Ok(map) = FileMap::open(path) else {
        return Info::default();
    };
    let data = map.as_ref();
    let mut info = Info {
        hash: Sha256::digest(data)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        signature: signature(path),
        ..Info::default()
    };
    let Ok(pe) = PeFile::from_bytes(data) else {
        return info;
    };
    let header = pe.file_header();
    let directory = |index: usize| {
        pe.data_directory()
            .get(index)
            .map(|entry| entry.VirtualAddress)
            .filter(|rva| *rva != 0)
    };
    let now = Timestamp::now().as_second();
    info.valid = true;
    info.x64 = header.Machine == 0x8664;
    info.managed = directory(IMAGE_DIRECTORY_ENTRY_COM_DESCRIPTOR).is_some();
    info.built = Some(header.TimeDateStamp as i64)
        .filter(|stamp| (946_684_800..now + 86_400).contains(stamp));

    let mut names: Vec<String> = pe
        .imports()
        .into_iter()
        .flatten()
        .filter_map(|import| Some(import.dll_name().ok()?.to_string()))
        .collect();
    if let Some(start) = directory(IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT) {
        for at in (start..).step_by(32).take(1024) {
            let Ok(&[attributes, name, ..]) = pe.derva_slice::<u32>(at, 8) else {
                break;
            };
            if name == 0 {
                break;
            }
            if let Some(name) = (attributes & 1 != 0)
                .then(|| pe.derva_c_str(name).ok())
                .flatten()
            {
                names.push(name.to_string());
            }
        }
    }
    for name in names {
        if !info
            .imports
            .iter()
            .any(|(other, _)| other.eq_ignore_ascii_case(&name))
        {
            let system = system_dll(&name);
            info.imports.push((name, system));
        }
    }

    let Some(version) = pe
        .resources()
        .ok()
        .and_then(|resources| resources.version_info().ok())
        .map(|version| version.file_info())
    else {
        return info;
    };
    let strings = version
        .strings
        .iter()
        .find(|(language, _)| language.lang_id == 0x0409)
        .or(version.strings.iter().next())
        .map(|(_, strings)| strings);
    let text = |name: &str| {
        strings
            .and_then(|strings| strings.get(name))
            .map(|text| text.trim().to_string())
            .unwrap_or_default()
    };
    info.company = text("CompanyName");
    info.product = text("ProductName");
    info.description = text("FileDescription");
    let number = version
        .fixed
        .and_then(|fixed| {
            [&fixed.dwProductVersion, &fixed.dwFileVersion]
                .into_iter()
                .map(|v| [v.Major, v.Minor, v.Patch, v.Build])
                .find(|parts| parts.iter().any(|part| *part != 0))
        })
        .map(|parts| {
            let shown = (3..=4)
                .rev()
                .find(|shown| parts[shown - 1] != 0)
                .unwrap_or(2);
            parts[..shown]
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(".")
        });
    info.version = number.unwrap_or_else(|| {
        Some(text("ProductVersion"))
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| text("FileVersion"))
    });
    info
}

#[cfg(windows)]
fn signature(path: &Path) -> Signature {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::Cryptography::{
        CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW,
    };
    use windows_sys::Win32::Security::WinTrust::*;

    const NO_SIGNATURE: [u32; 3] = [0x800b_0100, 0x800b_0003, 0x800b_0001];

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide.as_ptr(),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL | WTD_REVOCATION_CHECK_NONE,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let status =
        unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) } as u32;
    let signer = unsafe {
        let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
        let signer = if provider.is_null() {
            std::ptr::null_mut()
        } else {
            WTHelperGetProvSignerFromChain(provider, 0, 0, 0)
        };
        let cert = if signer.is_null() {
            std::ptr::null_mut()
        } else {
            WTHelperGetProvCertFromChain(signer, 0)
        };
        if cert.is_null() || (*cert).pCert.is_null() {
            String::new()
        } else {
            let mut buffer = [0u16; 256];
            let length = CertGetNameStringW(
                (*cert).pCert,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                0,
                std::ptr::null(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
            );
            String::from_utf16_lossy(&buffer[..(length as usize).saturating_sub(1)])
        }
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (&raw mut data).cast()) };
    match status {
        0 => Signature::Trusted(signer),
        status if NO_SIGNATURE.contains(&status) => Signature::Unsigned,
        _ if signer.is_empty() => Signature::Unsigned,
        _ => Signature::Untrusted,
    }
}

#[cfg(not(windows))]
fn signature(_path: &Path) -> Signature {
    Signature::Unsigned
}
