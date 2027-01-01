use crate::handlers::toasts;
use crate::{Lua, LuaEdit, LuaScript, MainWindow, Strings, Theme, ToastKind, ToastStyle};
use engine::LuaScripting;
use engine::lua::{runtime_dir, scripts_dir, standalone};
use log::*;
use shared::config::{File, key};
use shared::downloads;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel, Weak};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const RESERVED: &[&str] = &["keybinds", "shared"];
const INDENT: &str = "    ";
const TEMPLATE: &str = "-- Scripts use the UE4SS Lua API: https://docs.ue4ss.com/lua-api.html\n-- Aurora adds its own on top: Aurora.Log, Aurora.Config, Aurora.OnKey, Aurora.Every, Aurora.After\n\n";

struct Script {
    name: String,
    saved: String,
    draft: Option<String>,
}

#[derive(Default)]
struct Scripts {
    game: String,
    list: Vec<Script>,
    selected: Option<usize>,
    query: String,
    lines: usize,
    view: (usize, usize),
    painted: (usize, usize),
    model: Rc<VecModel<LuaScript>>,
}

thread_local! {
    static INSTALLING: RefCell<Option<String>> = const { RefCell::new(None) };
    static SIZES: RefCell<HashMap<String, Option<u64>>> = RefCell::new(HashMap::new());
    static SCRIPTS: RefCell<Scripts> = RefCell::new(Scripts::default());
}

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    let weak = main_window.as_weak();
    main_window.global::<Lua>().on_install(move || {
        if let Some(w) = weak.upgrade() {
            install(&w);
        }
    });

    let lua = main_window.global::<Lua>();
    lua.set_scripts(SCRIPTS.with_borrow(|scripts| ModelRc::from(scripts.model.clone())));
    let weak = main_window.as_weak();
    lua.on_refresh(on(&weak, refresh));
    lua.on_save(on(&weak, save));
    lua.on_revert(on(&weak, revert));
    lua.on_create(on(&weak, create));
    lua.on_import(on(&weak, import));
    lua.on_open_external(on(&weak, open_external));
    lua.on_select(on_index(&weak, |w, index| select(w, Some(index))));
    lua.on_toggle(on_index(&weak, toggle));
    lua.on_delete(on_index(&weak, delete));
    lua.on_export(on_index(&weak, |w, index| export(w, index, false)));
    lua.on_export_ue4ss(on_index(&weak, |w, index| export(w, index, true)));
    lua.on_reveal(on_index(&weak, reveal));
    let w = weak.clone();
    lua.on_changed_text(move |text| {
        if let Some(w) = w.upgrade() {
            changed_text(&w, text);
        }
    });
    let w = weak.clone();
    lua.on_rename(move |index, name| {
        if let Some(w) = w.upgrade() {
            rename(&w, index as usize, name.trim());
        }
    });
    lua.on_indent(|text, anchor, cursor, outdent| indent(&text, anchor, cursor, outdent));
    lua.on_newline(|text, anchor, cursor| newline(&text, anchor, cursor));
    let w = weak.clone();
    lua.on_scrolled(move |first, count| {
        if let Some(w) = w.upgrade() {
            scrolled(&w, first.max(0) as usize, count.max(0) as usize);
        }
    });
    let w = weak.clone();
    lua.on_search(move |query| {
        if let Some(w) = w.upgrade() {
            search(&w, &query);
        }
    });
    refresh(main_window);
}

pub fn refresh(main_window: &MainWindow) {
    let lua = main_window.global::<Lua>();
    let Some(id) = engine::active_id() else {
        return;
    };
    let busy = INSTALLING.with_borrow(|installing| installing.as_deref() == Some(id));
    let installed =
        scripting(id).is_some_and(|scripting| runtime_dir(id).join(scripting.marker()).exists());
    lua.set_installed(installed);
    lua.set_location(short(&runtime_dir(id)).into());
    lua.set_size(
        SIZES
            .with_borrow(|sizes| sizes.get(id).copied().flatten())
            .map(megabytes)
            .unwrap_or_default()
            .into(),
    );
    if !installed {
        fetch_size(main_window, id);
    }
    load_scripts(main_window, id);
    lua.set_installing(busy);
    if !busy {
        lua.set_extracting(false);
        lua.set_progress(0.0);
        lua.set_received("".into());
        lua.set_error("".into());
    }
}

// [PRIVATE]
fn fetch_size(main_window: &MainWindow, id: &str) {
    let Some(url) = scripting(id).map(LuaScripting::runtime_url) else {
        return;
    };
    if !downloads::online() || SIZES.with_borrow(|sizes| sizes.contains_key(id)) {
        return;
    }
    SIZES.with_borrow_mut(|sizes| sizes.insert(id.to_string(), None));
    let weak = main_window.as_weak();
    let id = id.to_string();
    std::thread::spawn(move || {
        let size = downloads::size(url);
        let _ = slint::invoke_from_event_loop(move || match size {
            Ok(size) => {
                SIZES.with_borrow_mut(|sizes| sizes.insert(id.clone(), Some(size)));
                if let Some(w) = weak.upgrade() {
                    refresh(&w);
                }
            }
            Err(e) => {
                warn!("could not get the Lua runtime size for {id}: {e}");
                SIZES.with_borrow_mut(|sizes| sizes.remove(&id));
            }
        });
    });
}

fn scripting(id: &str) -> Option<&'static dyn LuaScripting> {
    engine::get(id)?.lua()
}

fn short(path: &Path) -> String {
    let root = shared::config::root();
    match path.strip_prefix(&root) {
        Ok(rest) => PathBuf::from("Aurora").join(rest).display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

fn install(main_window: &MainWindow) {
    let Some(id) = engine::active_id() else {
        return;
    };
    if INSTALLING.with_borrow(Option::is_some) {
        return;
    }
    let strings = main_window.global::<Strings>();
    if !downloads::online() {
        toasts::show(
            main_window,
            ToastKind::Warning,
            ToastStyle::Card,
            &strings.get_lua_offline(),
            &strings.get_lua_offline_hint(),
        );
        return;
    }
    let lua = main_window.global::<Lua>();
    let Some((url, marker)) =
        scripting(id).map(|scripting| (scripting.runtime_url(), scripting.marker()))
    else {
        lua.set_error(strings.get_lua_unavailable());
        return;
    };

    INSTALLING.with_borrow_mut(|installing| *installing = Some(id.to_string()));
    lua.set_installing(true);
    lua.set_extracting(false);
    lua.set_progress(0.0);
    lua.set_received("".into());
    lua.set_error("".into());

    let weak = main_window.as_weak();
    let of = strings.get_lua_of().to_string();
    std::thread::spawn(move || {
        let result = download(url, marker, id, &weak, &of);
        let _ = slint::invoke_from_event_loop(move || finish(&weak, id, result));
    });
}

fn download(
    url: &str,
    marker: &str,
    id: &str,
    weak: &Weak<MainWindow>,
    of: &str,
) -> std::io::Result<()> {
    let target = runtime_dir(id);
    let parent = target.parent().map(PathBuf::from).unwrap_or_default();
    let archive = parent.join("lua.zip.part");
    let staging = parent.join("lua.part");

    info!("downloading Lua runtime for {id} from {url}");
    downloads::fetch(url, &archive, |received, total| {
        let text = match total {
            Some(total) => format!("{} {of} {}", megabytes(received), megabytes(total)),
            None => megabytes(received),
        };
        let progress = total.map_or(0.0, |total| received as f32 / total.max(1) as f32);
        report(weak, id, move |lua| {
            lua.set_progress(progress);
            lua.set_received(text.into());
        });
    })?;

    report(weak, id, |lua| lua.set_extracting(true));
    let _ = fs::remove_dir_all(&staging);
    let extracted = downloads::extract(&archive, &staging);
    let _ = fs::remove_file(&archive);
    extracted?;
    if !staging.join(marker).exists() {
        let _ = fs::remove_dir_all(&staging);
        return Err(std::io::Error::other(format!(
            "the download has no {marker}"
        )));
    }
    let _ = fs::remove_dir_all(&target);
    fs::rename(&staging, &target)
}

fn finish(weak: &Weak<MainWindow>, id: &str, result: std::io::Result<()>) {
    INSTALLING.with_borrow_mut(|installing| *installing = None);
    let Some(w) = weak.upgrade() else { return };
    refresh(&w);
    let strings = w.global::<Strings>();
    match result {
        Ok(()) => {
            info!("installed the Lua runtime for {id}");
            toasts::show(
                &w,
                ToastKind::Success,
                ToastStyle::Card,
                &strings.get_lua_installed(),
                &strings.get_lua_installed_hint(),
            );
        }
        Err(e) => {
            error!("could not install the Lua runtime for {id}: {e}");
            if engine::active_id() == Some(id) {
                w.global::<Lua>()
                    .set_error(format!("{}: {e}", strings.get_lua_failed()).into());
            }
        }
    }
}

fn report(weak: &Weak<MainWindow>, id: &str, change: impl FnOnce(&Lua<'_>) + Send + 'static) {
    let weak = weak.clone();
    let id = id.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        let Some(w) = weak.upgrade() else { return };
        if engine::active_id() == Some(id.as_str()) {
            change(&w.global::<Lua>());
        }
    });
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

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

fn load_scripts(main_window: &MainWindow, id: &str) {
    let mut found: Vec<Script> = fs::read_dir(scripts_dir(id))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("lua"))
        })
        .filter_map(|path| {
            let name = path.file_stem()?.to_string_lossy().into_owned();
            let saved = String::from_utf8_lossy(&fs::read(&path).ok()?).into_owned();
            Some(Script {
                name,
                saved,
                draft: None,
            })
        })
        .collect();
    found.sort_by_key(|script| script.name.to_lowercase());

    let enabled = enabled(id);
    SCRIPTS.with_borrow_mut(|scripts| {
        let same = scripts.game == id;
        let selected = scripts
            .selected
            .filter(|_| same)
            .and_then(|index| scripts.list.get(index))
            .map(|script| script.name.clone());
        if same {
            for script in &mut found {
                if let Some(old) = scripts.list.iter_mut().find(|old| old.name == script.name) {
                    script.draft = old.draft.take();
                }
            }
        } else {
            scripts.query.clear();
        }
        scripts.game = id.to_string();
        scripts.list = found;
        scripts.selected = selected
            .and_then(|name| scripts.list.iter().position(|script| script.name == name))
            .or((!scripts.list.is_empty()).then_some(0));
        let rows: Vec<LuaScript> = scripts
            .list
            .iter()
            .map(|script| row(script, &enabled, &scripts.query))
            .collect();
        scripts.model.set_vec(rows);
    });
    main_window.global::<Lua>().set_renaming(-1);
    show(main_window);
}

fn row(script: &Script, enabled: &[String], query: &str) -> LuaScript {
    LuaScript {
        name: script.name.as_str().into(),
        enabled: enabled.contains(&script.name),
        size: kilobytes(script.draft.as_deref().unwrap_or(&script.saved).len()).into(),
        edited: script.draft.is_some(),
        shown: query.is_empty() || script.name.to_lowercase().contains(query),
    }
}

fn update_row(index: usize, change: impl FnOnce(&mut LuaScript)) {
    SCRIPTS.with_borrow(|scripts| {
        if let Some(mut row) = scripts.model.row_data(index) {
            change(&mut row);
            scripts.model.set_row_data(index, row);
        }
    });
}

fn show(main_window: &MainWindow) {
    let lua = main_window.global::<Lua>();
    let (selected, text, edited) = SCRIPTS.with_borrow(|scripts| {
        match scripts
            .selected
            .and_then(|index| scripts.list.get(index).map(|script| (index, script)))
        {
            Some((index, script)) => (
                index as i32,
                script.draft.clone().unwrap_or_else(|| script.saved.clone()),
                script.draft.is_some(),
            ),
            None => (-1, String::new(), false),
        }
    });
    lua.set_selected(selected);
    lua.set_edited(edited);
    set_lines(main_window, &text, true);
    highlight(main_window, &text);
    lua.set_draft(text.into());
}

fn set_lines(main_window: &MainWindow, text: &str, force: bool) {
    let count = text.matches('\n').count() + 1;
    let changed =
        SCRIPTS.with_borrow_mut(|scripts| std::mem::replace(&mut scripts.lines, count) != count);
    if changed || force {
        let numbers: Vec<String> = (1..=count).map(|line| line.to_string()).collect();
        main_window
            .global::<Lua>()
            .set_line_numbers(numbers.join("\n").into());
        main_window.global::<Lua>().set_lines(count as i32);
    }
}

fn select(main_window: &MainWindow, index: Option<usize>) {
    SCRIPTS.with_borrow_mut(|scripts| {
        scripts.selected = index.filter(|index| *index < scripts.list.len())
    });
    show(main_window);
}

fn changed_text(main_window: &MainWindow, text: SharedString) {
    let update = SCRIPTS.with_borrow_mut(|scripts| {
        let index = scripts.selected?;
        let script = scripts.list.get_mut(index)?;
        script.draft = (script.saved != text.as_str()).then(|| text.to_string());
        Some((index, script.draft.is_some(), kilobytes(text.len())))
    });
    let Some((index, edited, size)) = update else {
        return;
    };
    let changed = SCRIPTS.with_borrow(|scripts| {
        scripts
            .model
            .row_data(index)
            .is_some_and(|row| row.edited != edited || row.size != size.as_str())
    });
    if changed {
        update_row(index, |row| {
            row.edited = edited;
            row.size = size.into();
        });
    }
    main_window.global::<Lua>().set_edited(edited);
    set_lines(main_window, &text, false);
    highlight(main_window, &text);
}

fn save(main_window: &MainWindow) {
    let Some((index, name, text)) = SCRIPTS.with_borrow(|scripts| {
        let index = scripts.selected?;
        let script = scripts.list.get(index)?;
        Some((index, script.name.clone(), script.draft.clone()?))
    }) else {
        return;
    };
    let game = SCRIPTS.with_borrow(|scripts| scripts.game.clone());
    if let Err(e) = fs::write(script_path(&game, &name), &text) {
        error!("could not save the Lua script {name}: {e}");
        warn_toast(
            main_window,
            &main_window.global::<Strings>().get_lua_save_failed(),
            &e.to_string(),
        );
        return;
    }
    SCRIPTS.with_borrow_mut(|scripts| {
        if let Some(script) = scripts.list.get_mut(index) {
            script.saved = text;
            script.draft = None;
        }
    });
    update_row(index, |row| row.edited = false);
    main_window.global::<Lua>().set_edited(false);
}

fn revert(main_window: &MainWindow) {
    SCRIPTS.with_borrow_mut(|scripts| {
        if let Some(script) = scripts
            .selected
            .and_then(|index| scripts.list.get_mut(index))
        {
            script.draft = None;
        }
    });
    if let Some(index) = SCRIPTS.with_borrow(|scripts| scripts.selected) {
        let enabled = enabled(&current_game());
        SCRIPTS.with_borrow(|scripts| {
            scripts
                .model
                .set_row_data(index, row(&scripts.list[index], &enabled, &scripts.query))
        });
    }
    show(main_window);
}

fn create(main_window: &MainWindow) {
    let game = current_game();
    let base = main_window
        .global::<Strings>()
        .get_lua_new_name()
        .to_string();
    let name = unique(&game, &base);
    if let Err(e) = fs::create_dir_all(scripts_dir(&game))
        .and_then(|()| fs::write(script_path(&game, &name), TEMPLATE))
    {
        error!("could not create the Lua script {name}: {e}");
        warn_toast(
            main_window,
            &main_window.global::<Strings>().get_lua_save_failed(),
            &e.to_string(),
        );
        return;
    }
    let enabled = enabled(&game);
    let index = SCRIPTS.with_borrow_mut(|scripts| {
        let script = Script {
            name,
            saved: TEMPLATE.to_string(),
            draft: None,
        };
        scripts.model.push(row(&script, &enabled, ""));
        scripts.list.push(script);
        scripts.list.len() - 1
    });
    if SCRIPTS.with_borrow(|scripts| !scripts.query.is_empty()) {
        main_window.global::<Lua>().invoke_search("".into());
    }
    select(main_window, Some(index));
    main_window.global::<Lua>().set_renaming(index as i32);
}

fn import(main_window: &MainWindow) {
    let weak = main_window.as_weak();
    std::thread::spawn(move || {
        let Some(paths) = rfd::FileDialog::new()
            .add_filter("Lua", &["lua"])
            .pick_files()
        else {
            return;
        };
        let _ = weak.upgrade_in_event_loop(move |w| {
            let game = current_game();
            let mut last = None;
            for path in paths {
                let base = path
                    .file_stem()
                    .map(|stem| clean(&stem.to_string_lossy()))
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| "Script".into());
                let name = unique(&game, &base);
                match fs::create_dir_all(scripts_dir(&game))
                    .and_then(|()| fs::copy(&path, script_path(&game, &name)))
                {
                    Ok(_) => last = Some(name),
                    Err(e) => {
                        error!("could not import {}: {e}", path.display());
                        warn_toast(
                            &w,
                            &w.global::<Strings>().get_lua_import_failed(),
                            &e.to_string(),
                        );
                    }
                }
            }
            load_scripts(&w, &game);
            if let Some(name) = last {
                let index = SCRIPTS.with_borrow(|scripts| {
                    scripts.list.iter().position(|script| script.name == name)
                });
                select(&w, index);
            }
        });
    });
}

fn toggle(_main_window: &MainWindow, index: usize) {
    let game = current_game();
    let Some(name) =
        SCRIPTS.with_borrow(|scripts| scripts.list.get(index).map(|script| script.name.clone()))
    else {
        return;
    };
    let mut list = enabled(&game);
    let on = !list.contains(&name);
    if on {
        list.push(name);
    } else {
        list.retain(|other| *other != name);
    }
    shared::config::set(&File::game(&game), key::LUA_ENABLED, list);
    update_row(index, |row| row.enabled = on);
}

fn rename(main_window: &MainWindow, index: usize, name: &str) {
    main_window.global::<Lua>().set_renaming(-1);
    let game = current_game();
    let Some(old) =
        SCRIPTS.with_borrow(|scripts| scripts.list.get(index).map(|script| script.name.clone()))
    else {
        return;
    };
    if name == old || name.is_empty() {
        return;
    }
    let strings = main_window.global::<Strings>();
    if clean(name) != name {
        warn_toast(
            main_window,
            &strings.get_lua_name_invalid(),
            &strings.get_lua_name_invalid_hint(),
        );
        return;
    }
    if RESERVED.contains(&name.to_lowercase().as_str()) {
        warn_toast(
            main_window,
            &strings.get_lua_name_reserved(),
            &strings.get_lua_name_reserved_hint(),
        );
        return;
    }
    let taken = SCRIPTS.with_borrow(|scripts| {
        scripts
            .list
            .iter()
            .enumerate()
            .any(|(other, script)| other != index && script.name.eq_ignore_ascii_case(name))
    });
    if taken {
        warn_toast(
            main_window,
            &strings.get_lua_name_taken(),
            &strings.get_lua_name_taken_hint(),
        );
        return;
    }
    if let Err(e) = fs::rename(script_path(&game, &old), script_path(&game, name)) {
        error!("could not rename the Lua script {old} to {name}: {e}");
        warn_toast(
            main_window,
            &strings.get_lua_rename_failed(),
            &e.to_string(),
        );
        return;
    }
    let mut list = enabled(&game);
    if let Some(entry) = list.iter_mut().find(|entry| **entry == old) {
        *entry = name.to_string();
        shared::config::set(&File::game(&game), key::LUA_ENABLED, list);
    }
    SCRIPTS.with_borrow_mut(|scripts| {
        if let Some(script) = scripts.list.get_mut(index) {
            script.name = name.to_string();
        }
    });
    update_row(index, |row| row.name = name.into());
}

fn delete(main_window: &MainWindow, index: usize) {
    let game = current_game();
    let Some(name) =
        SCRIPTS.with_borrow(|scripts| scripts.list.get(index).map(|script| script.name.clone()))
    else {
        return;
    };
    if let Err(e) = fs::remove_file(script_path(&game, &name)) {
        error!("could not delete the Lua script {name}: {e}");
        warn_toast(
            main_window,
            &main_window.global::<Strings>().get_lua_delete_failed(),
            &e.to_string(),
        );
        return;
    }
    let mut list = enabled(&game);
    if list.contains(&name) {
        list.retain(|other| *other != name);
        shared::config::set(&File::game(&game), key::LUA_ENABLED, list);
    }
    let selected = SCRIPTS.with_borrow_mut(|scripts| {
        scripts.list.remove(index);
        scripts.model.remove(index);
        let count = scripts.list.len();
        scripts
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

fn export(main_window: &MainWindow, index: usize, ue4ss: bool) {
    let Some((name, text)) = SCRIPTS.with_borrow(|scripts| {
        scripts
            .list
            .get(index)
            .map(|script| (script.name.clone(), script.saved.clone()))
    }) else {
        return;
    };
    let text = if ue4ss { standalone(&text) } else { text };
    let weak = main_window.as_weak();
    std::thread::spawn(move || {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Lua", &["lua"])
            .set_file_name(format!("{name}.lua"))
            .save_file()
        else {
            return;
        };
        if let Err(e) = fs::write(&path, text) {
            error!(
                "could not export the Lua script {name} to {}: {e}",
                path.display()
            );
            let message = e.to_string();
            let _ = weak.upgrade_in_event_loop(move |w| {
                warn_toast(&w, &w.global::<Strings>().get_lua_export_failed(), &message)
            });
        }
    });
}

fn reveal(_main_window: &MainWindow, index: usize) {
    let game = current_game();
    let Some(name) =
        SCRIPTS.with_borrow(|scripts| scripts.list.get(index).map(|script| script.name.clone()))
    else {
        return;
    };
    let path = script_path(&game, &name);
    #[cfg(windows)]
    let result = std::process::Command::new("explorer")
        .arg(format!("/select,{}", path.display()))
        .spawn()
        .map(drop);
    #[cfg(not(windows))]
    let result = open::that_detached(scripts_dir(&game));
    if let Err(e) = result {
        warn!("could not show {} in its folder: {e}", path.display());
    }
}

fn open_external(_main_window: &MainWindow) {
    let game = current_game();
    let Some(name) = SCRIPTS.with_borrow(|scripts| {
        scripts
            .selected
            .and_then(|index| scripts.list.get(index))
            .map(|script| script.name.clone())
    }) else {
        return;
    };
    let path = script_path(&game, &name);
    if let Err(e) = open::that_detached(&path) {
        warn!("could not open {}: {e}", path.display());
    }
}

fn search(_main_window: &MainWindow, query: &str) {
    let query = query.trim().to_lowercase();
    SCRIPTS.with_borrow_mut(|scripts| {
        scripts.query = query.clone();
        for (index, script) in scripts.list.iter().enumerate() {
            let shown = query.is_empty() || script.name.to_lowercase().contains(&query);
            if let Some(mut row) = scripts
                .model
                .row_data(index)
                .filter(|row| row.shown != shown)
            {
                row.shown = shown;
                scripts.model.set_row_data(index, row);
            }
        }
    });
}

fn enabled(game: &str) -> Vec<String> {
    shared::config::get(&File::game(game), key::LUA_ENABLED).unwrap_or_default()
}

fn current_game() -> String {
    SCRIPTS.with_borrow(|scripts| scripts.game.clone())
}

fn script_path(game: &str, name: &str) -> PathBuf {
    scripts_dir(game).join(format!("{name}.lua"))
}

fn unique(game: &str, base: &str) -> String {
    let taken = |name: &str| {
        RESERVED.contains(&name.to_lowercase().as_str())
            || SCRIPTS.with_borrow(|scripts| {
                scripts
                    .list
                    .iter()
                    .any(|script| script.name.eq_ignore_ascii_case(name))
            })
            || script_path(game, name).exists()
    };
    (1..)
        .map(|n| {
            if n == 1 {
                base.to_string()
            } else {
                format!("{base} {n}")
            }
        })
        .find(|name| !taken(name))
        .unwrap_or_default()
}

fn clean(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '(' | ')' | '.'))
        .collect::<String>()
        .trim()
        .trim_end_matches('.')
        .chars()
        .take(64)
        .collect()
}

fn kilobytes(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

fn warn_toast(main_window: &MainWindow, title: &str, message: &str) {
    toasts::show(
        main_window,
        ToastKind::Warning,
        ToastStyle::Card,
        title,
        message,
    );
}

fn offset(text: &str, value: i32) -> usize {
    let mut at = usize::try_from(value).unwrap_or(0).min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |found| found + 1)
}

fn edit(text: String, anchor: usize, cursor: usize) -> LuaEdit {
    LuaEdit {
        text: text.into(),
        anchor: anchor as i32,
        cursor: cursor as i32,
    }
}

fn indent(text: &str, anchor: i32, cursor: i32, outdent: bool) -> LuaEdit {
    let (anchor, cursor) = (offset(text, anchor), offset(text, cursor));
    let (start, end) = (anchor.min(cursor), anchor.max(cursor));
    if start == end && !outdent {
        let mut out = String::with_capacity(text.len() + INDENT.len());
        out.push_str(&text[..start]);
        out.push_str(INDENT);
        out.push_str(&text[start..]);
        return edit(out, start + INDENT.len(), start + INDENT.len());
    }

    let first = line_start(text, start);
    let last = if end > start && line_start(text, end) == end {
        end - 1
    } else {
        end
    };
    let block_end = text[last..]
        .find('\n')
        .map_or(text.len(), |found| last + found);
    let mut block = String::new();
    let mut shift_start = 0isize;
    for (index, line) in text[first..block_end].split('\n').enumerate() {
        if index > 0 {
            block.push('\n');
        }
        if outdent {
            let removed = if line.starts_with('\t') {
                1
            } else {
                line.len() - line.trim_start_matches(' ').len()
            }
            .min(INDENT.len());
            if index == 0 {
                shift_start = -(removed.min(start - first) as isize);
            }
            block.push_str(&line[removed..]);
        } else {
            if index == 0 {
                shift_start = INDENT.len() as isize;
            }
            block.push_str(INDENT);
            block.push_str(line);
        }
    }
    let grown = block.len() as isize - (block_end - first) as isize;
    let out = format!("{}{}{}", &text[..first], block, &text[block_end..]);
    if start == end {
        let at = (start as isize + shift_start).max(first as isize) as usize;
        return edit(out, at, at);
    }
    let new_start = (start as isize + shift_start).max(first as isize) as usize;
    let new_end = (end as isize + grown).max(new_start as isize) as usize;
    if anchor <= cursor {
        edit(out, new_start, new_end)
    } else {
        edit(out, new_end, new_start)
    }
}

fn newline(text: &str, anchor: i32, cursor: i32) -> LuaEdit {
    let (anchor, cursor) = (offset(text, anchor), offset(text, cursor));
    let (start, end) = (anchor.min(cursor), anchor.max(cursor));
    let line = &text[line_start(text, start)..start];
    let mut insert = String::from("\n");
    insert.push_str(&line[..line.len() - line.trim_start().len()]);
    let trimmed = line.trim_end();
    let opens = ["then", "do", "else", "repeat", "{", "("]
        .iter()
        .any(|word| trimmed.ends_with(word))
        || (trimmed.ends_with(')') && trimmed.contains("function"));
    if opens {
        insert.push_str(INDENT);
    }
    let out = format!("{}{}{}", &text[..start], insert, &text[end..]);
    let at = start + insert.len();
    edit(out, at, at)
}

const MARGIN: usize = 40;
const KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "for", "function", "goto", "if", "in", "local",
    "not", "or", "repeat", "return", "then", "until", "while",
];
const CONSTANTS: &[&str] = &["nil", "true", "false", "self"];

#[derive(Clone, Copy, PartialEq)]
enum Token {
    Plain,
    Keyword,
    String,
    Number,
    Comment,
    Function,
    Constant,
}

fn highlight(main_window: &MainWindow, text: &str) {
    let theme = main_window.global::<Theme>();
    let hex = |color: slint::Color| {
        format!(
            "#{:02x}{:02x}{:02x}{:02x}",
            color.red(),
            color.green(),
            color.blue(),
            color.alpha()
        )
    };
    let colors = [
        String::new(),
        hex(theme.get_code_keyword()),
        hex(theme.get_code_string()),
        hex(theme.get_code_number()),
        hex(theme.get_code_comment()),
        hex(theme.get_code_function()),
        hex(theme.get_code_constant()),
    ];
    let (first, count) = SCRIPTS.with_borrow(|scripts| scripts.view);
    let start = first.saturating_sub(MARGIN);
    let end = first + count.max(1) + MARGIN;
    SCRIPTS.with_borrow_mut(|scripts| scripts.painted = (start, end));
    let lua = main_window.global::<Lua>();
    let markup = markup(&tokens(text), &colors, start, end);
    let styled = slint::StyledText::from_markdown(&markup).unwrap_or_else(|e| {
        warn!("could not highlight the script: {e}");
        let plain: Vec<&str> = text.split('\n').skip(start).take(end - start).collect();
        slint::StyledText::from_plain_text(&plain.join("\n"))
    });
    lua.set_highlight_first(start as i32);
    lua.set_highlighted(styled);
}

pub fn repaint(main_window: &MainWindow) {
    let (first, count) = SCRIPTS.with_borrow_mut(|scripts| {
        scripts.painted = (0, 0);
        scripts.view
    });
    scrolled(main_window, first, count);
}

fn scrolled(main_window: &MainWindow, first: usize, count: usize) {
    let (start, end) = SCRIPTS.with_borrow_mut(|scripts| {
        scripts.view = (first, count);
        scripts.painted
    });
    let inside = first >= start + MARGIN / 4 || start == 0;
    let fits = first + count + MARGIN / 4 <= end;
    if inside && fits && end > start {
        return;
    }
    let text = SCRIPTS.with_borrow(|scripts| {
        let script = scripts.selected.and_then(|index| scripts.list.get(index))?;
        Some(script.draft.clone().unwrap_or_else(|| script.saved.clone()))
    });
    if let Some(text) = text {
        highlight(main_window, &text);
    }
}

fn tokens(text: &str) -> Vec<(Token, &str)> {
    let bytes = text.as_bytes();
    let mut out: Vec<(Token, &str)> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        let c = bytes[at];
        let token = if text[at..].starts_with("--") {
            at += 2;
            match long_bracket(&text[at..]) {
                Some(level) => at = close_long(text, at, level),
                None => at = text[at..].find('\n').map_or(text.len(), |found| at + found),
            }
            Token::Comment
        } else if c == b'"' || c == b'\'' {
            at += 1;
            while at < bytes.len() && bytes[at] != c && bytes[at] != b'\n' {
                at += if bytes[at] == b'\\' { 2 } else { 1 };
            }
            at = (at + 1).min(bytes.len());
            Token::String
        } else if let Some(level) = long_bracket(&text[at..]) {
            at = close_long(text, at, level);
            Token::String
        } else if c.is_ascii_digit()
            || (c == b'.' && bytes.get(at + 1).is_some_and(u8::is_ascii_digit))
        {
            while at < bytes.len()
                && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'.' || bytes[at] == b'_')
            {
                at += 1;
            }
            Token::Number
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while at < bytes.len() && (bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_') {
                at += 1;
            }
            let word = &text[start..at];
            let next = text[at..].trim_start_matches([' ', '\t']).chars().next();
            if KEYWORDS.contains(&word) {
                Token::Keyword
            } else if CONSTANTS.contains(&word) {
                Token::Constant
            } else if matches!(next, Some('(' | '"' | '\'' | '{')) {
                Token::Function
            } else {
                Token::Plain
            }
        } else {
            at += text[at..].chars().next().map_or(1, char::len_utf8);
            Token::Plain
        };
        match out.last_mut() {
            Some((last, slice)) if *last == token && token == Token::Plain => {
                *slice = &text[start - slice.len()..at]
            }
            _ => out.push((token, &text[start..at])),
        }
    }
    out
}

fn long_bracket(text: &str) -> Option<usize> {
    let rest = text.strip_prefix('[')?;
    let level = rest.len() - rest.trim_start_matches('=').len();
    rest[level..].starts_with('[').then_some(level)
}

fn close_long(text: &str, at: usize, level: usize) -> usize {
    let close = format!("]{}]", "=".repeat(level));
    let open = level + 2;
    text[at + open..]
        .find(&close)
        .map_or(text.len(), |found| at + open + found + close.len())
}

fn markup(tokens: &[(Token, &str)], colors: &[String], start: usize, end: usize) -> String {
    let mut out = String::new();
    let mut line = 0;
    let mut line_empty = true;
    let mut leading = true;
    'outer: for (token, slice) in tokens {
        for (index, part) in slice.split('\n').enumerate() {
            if index > 0 {
                if line >= start {
                    if line_empty {
                        out.push('\u{a0}');
                    }
                    if line + 1 < end {
                        out.push('\n');
                    }
                }
                line += 1;
                line_empty = true;
                leading = true;
                if line >= end {
                    break 'outer;
                }
            }
            if part.is_empty() || line < start {
                continue;
            }
            let color = &colors[*token as usize];
            if !color.is_empty() {
                out.push_str("<font color=\"");
                out.push_str(color);
                out.push_str("\">");
            }
            for c in part.chars() {
                match c {
                    ' ' if leading => out.push('\u{a0}'),
                    '\t' => out.push_str("\u{a0}\u{a0}\u{a0}\u{a0}"),
                    '\r' => {}
                    c if c.is_ascii_punctuation() => {
                        out.push('\\');
                        out.push(c);
                        leading = false;
                    }
                    c => {
                        out.push(c);
                        leading = leading && c == ' ';
                    }
                }
            }
            if !color.is_empty() {
                out.push_str("</font>");
            }
            line_empty = false;
        }
    }
    if line >= start && line < end && line_empty {
        out.push('\u{a0}');
    }
    out
}
