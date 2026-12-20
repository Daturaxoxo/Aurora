use crate::{
    AppWindow, LaunchConfig, LaunchKey, LaunchOption, LaunchOptions, MainWindow, OptionKind,
    SearchEntry, SettingsSearch,
};
use log::*;
use shared::config::{self, File, Table, Value, key};
use shared::migrate;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    main_window.global::<AppWindow>().on_reset_data(|| {
        if !config::reset_data(&[migrate::MIGRATED]) {
            warn!("some of Aurora's data could not be deleted");
        }
        restart();
    });

    let weak = main_window.as_weak();
    main_window
        .global::<SettingsSearch>()
        .on_search(move |query| {
            if let Some(w) = weak.upgrade() {
                search(&w, query.as_str());
            }
        });

    let options = main_window.global::<LaunchOptions>();
    let draft: Rc<VecModel<LaunchOption>> = Rc::new(VecModel::default());
    options.set_draft(ModelRc::from(draft.clone()));

    let weak = main_window.as_weak();
    let model = draft.clone();
    options.on_load(move || {
        let Some(w) = weak.upgrade() else { return };
        let options = w.global::<LaunchOptions>();
        model.set_vec(options.get_saved().iter().collect::<Vec<_>>());
        options.set_dirty(false);
        refresh(&w, &model, false);
    });

    let weak = main_window.as_weak();
    options.on_begin(move || {
        let Some(w) = weak.upgrade() else { return };
        let options = w.global::<LaunchOptions>();
        options.invoke_load();
        options.set_open(true);
    });

    let weak = main_window.as_weak();
    let model = draft.clone();
    options.on_add(move |index| {
        let Some(w) = weak.upgrade() else { return };
        let Some(key) = w
            .global::<LaunchOptions>()
            .get_catalog()
            .row_data(index as usize)
        else {
            return;
        };
        if model.iter().any(|option| option.key == key.key) {
            return;
        }
        model.push(LaunchOption {
            key: key.key,
            value: SharedString::new(),
            enabled: true,
            kind: key.kind,
            description: key.description,
            placeholder: key.placeholder,
        });
        refresh(&w, &model, true);
    });

    let weak = main_window.as_weak();
    let model = draft.clone();
    options.on_add_custom(move |text| {
        let Some(w) = weak.upgrade() else { return };
        let text = text.trim();
        if text.is_empty() || model.iter().any(|option| option.key == text) {
            return;
        }
        model.push(LaunchOption {
            key: text.into(),
            value: SharedString::new(),
            enabled: true,
            kind: OptionKind::Flag,
            description: SharedString::new(),
            placeholder: SharedString::new(),
        });
        refresh(&w, &model, true);
    });

    let weak = main_window.as_weak();
    let model = draft.clone();
    options.on_remove(move |index| {
        let Some(w) = weak.upgrade() else { return };
        if (index as usize) < model.row_count() {
            model.remove(index as usize);
            refresh(&w, &model, true);
        }
    });

    let weak = main_window.as_weak();
    let model = draft.clone();
    options.on_set_value(move |index, value| {
        let Some(w) = weak.upgrade() else { return };
        if let Some(mut option) = model.row_data(index as usize) {
            option.value = limit(option.kind, &value).into();
            model.set_row_data(index as usize, option);
            refresh(&w, &model, true);
        }
    });

    let weak = main_window.as_weak();
    let model = draft.clone();
    options.on_set_enabled(move |index, enabled| {
        let Some(w) = weak.upgrade() else { return };
        if let Some(mut option) = model.row_data(index as usize) {
            option.enabled = enabled;
            model.set_row_data(index as usize, option);
            refresh(&w, &model, true);
        }
    });

    let weak = main_window.as_weak();
    let model = draft.clone();
    options.on_save(move || {
        let Some(w) = weak.upgrade() else { return };
        let options = w.global::<LaunchOptions>();
        options.set_saved(ModelRc::new(VecModel::from(
            model.iter().collect::<Vec<_>>(),
        )));
        options.set_dirty(false);
        options.set_open(false);
        save_launch(&w);
    });

    let weak = main_window.as_weak();
    options.on_discard(move || {
        let Some(w) = weak.upgrade() else { return };
        let options = w.global::<LaunchOptions>();
        options.invoke_load();
        options.set_open(false);
    });

    let model = draft.clone();
    options.on_export(move || {
        let text = to_lines(model.iter()).join(
            "
",
        );
        std::thread::spawn(move || {
            let Some(path) = rfd::FileDialog::new()
                .add_filter("Launch options", &["txt"])
                .set_file_name("launch-options.txt")
                .save_file()
            else {
                return;
            };
            if let Err(e) = std::fs::write(&path, text) {
                warn!("failed to export launch options to {}: {e}", path.display());
            }
        });
    });

    let weak = main_window.as_weak();
    options.on_import(move || {
        let weak = weak.clone();
        std::thread::spawn(move || {
            let Some(path) = rfd::FileDialog::new()
                .add_filter("Launch options", &["txt"])
                .pick_file()
            else {
                return;
            };
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(e) => {
                    warn!("failed to read launch options from {}: {e}", path.display());
                    return;
                }
            };
            let _ = weak.upgrade_in_event_loop(move |w| {
                let options = w.global::<LaunchOptions>();
                let draft = options.get_draft();
                let Some(model) = draft.as_any().downcast_ref::<VecModel<LaunchOption>>() else {
                    return;
                };
                let catalog: Vec<LaunchKey> = options.get_catalog().iter().collect();
                model.set_vec(from_text(&text, &catalog));
                refresh(&w, model, true);
            });
        });
    });

    let model = draft.clone();
    options.on_has(move |key, _| model.iter().any(|option| option.key == key));

    let profiles: Rc<VecModel<LaunchConfig>> = Rc::new(VecModel::default());
    options.set_profiles(ModelRc::from(profiles.clone()));

    let weak = main_window.as_weak();
    let model = profiles.clone();
    options.on_save_profile(move |config| {
        let Some(w) = weak.upgrade() else { return };
        if model.iter().any(|profile| profile.id == config.id) {
            return;
        }
        model.push(config);
        let options = w.global::<LaunchOptions>();
        options.set_revision(options.get_revision() + 1);
        save_launch(&w);
    });

    let model = profiles.clone();
    options.on_has_profile(move |id, _| model.iter().any(|profile| profile.id == id));

    let weak = main_window.as_weak();
    options.on_matches(move |index, query| {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let Some(w) = weak.upgrade() else {
            return false;
        };
        w.global::<LaunchOptions>()
            .get_catalog()
            .row_data(index as usize)
            .is_some_and(|key| {
                key.key.to_lowercase().contains(&query)
                    || key.description.to_lowercase().contains(&query)
            })
    });

    load_launch(main_window, read_launch(launch_file()));
}

pub(super) struct LaunchData {
    lines: String,
    profiles: Vec<Table>,
}

pub(super) fn read_launch(file: Option<File>) -> LaunchData {
    let lines: Vec<String> = file
        .as_ref()
        .and_then(|file| config::get(file, key::LAUNCH_OPTIONS))
        .unwrap_or_default();
    let profiles = file
        .as_ref()
        .and_then(|file| config::get(file, key::LAUNCH_PROFILES))
        .unwrap_or_default();
    
    LaunchData {
        lines: lines.join("\n"),
        profiles,
    }
}

pub(super) fn load_launch(main_window: &MainWindow, data: LaunchData) {
    let options = main_window.global::<LaunchOptions>();
    let catalog: Vec<LaunchKey> = options.get_catalog().iter().collect();
    options.set_saved(ModelRc::new(VecModel::from(from_text(
        &data.lines,
        &catalog,
    ))));
    
    if let Some(model) = options
        .get_profiles()
        .as_any()
        .downcast_ref::<VecModel<LaunchConfig>>()
    {
        model.set_vec(
            data.profiles
                .iter()
                .map(|profile| profile_from(profile, &catalog))
                .collect::<Vec<_>>(),
        );
    }
    
    options.set_revision(options.get_revision() + 1);
    options.invoke_load();
}

// [PRIVATE]
fn restart() {
    match std::env::current_exe().and_then(|exe| std::process::Command::new(exe).spawn()) {
        Ok(_) => info!("restarting Aurora"),
        Err(e) => error!("could not restart Aurora, start it again manually: {e}"),
    }
    let _ = slint::quit_event_loop();
}

fn search(main_window: &MainWindow, query: &str) {
    let search = main_window.global::<SettingsSearch>();
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut found: Vec<(i32, i32, usize, SearchEntry)> = Vec::new();
    if !words.is_empty() {
        for (order, entry) in search.get_index().iter().enumerate() {
            let title = entry.title.to_lowercase();
            let haystack = format!(
                "{} {} {} {}",
                title,
                entry.description.to_lowercase(),
                entry.keywords.to_lowercase(),
                entry.section.to_lowercase()
            );
            if !words.iter().all(|word| haystack.contains(word.as_str())) {
                continue;
            }
            let score = words
                .iter()
                .map(|word| {
                    if title.starts_with(word.as_str()) {
                        3
                    } else if title.contains(word.as_str()) {
                        2
                    } else {
                        0
                    }
                })
                .sum::<i32>();
            found.push((entry.tab, -score, order, entry));
        }
    }
    found.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
    let mut counts = vec![0; 10];
    for (tab, ..) in &found {
        if let Some(count) = counts.get_mut(*tab as usize) {
            *count += 1;
        }
    }
    let results: Vec<SearchEntry> = found.into_iter().map(|(.., entry)| entry).collect();
    search.set_results(ModelRc::new(VecModel::from(results)));
    search.set_counts(ModelRc::new(VecModel::from(counts)));
    search.set_selected(0);
}

fn launch_file() -> Option<File> {
    engine::active_id().map(File::launch)
}

fn save_launch(main_window: &MainWindow) {
    let Some(file) = launch_file() else { return };
    let options = main_window.global::<LaunchOptions>();
    config::set(
        &file,
        key::LAUNCH_OPTIONS,
        to_lines(options.get_saved().iter()),
    );
    config::set(
        &file,
        key::LAUNCH_PROFILES,
        options
            .get_profiles()
            .iter()
            .map(|profile| profile_to(&profile))
            .collect::<Vec<_>>(),
    );
}

fn profile_to(profile: &LaunchConfig) -> Value {
    let mut table = Table::new();
    table.insert("id".into(), Value::String(profile.id.to_string()));
    table.insert("name".into(), Value::String(profile.name.to_string()));
    table.insert("author".into(), Value::String(profile.author.to_string()));
    table.insert(
        "description".into(),
        Value::String(profile.description.to_string()),
    );
    table.insert("verified".into(), Value::Boolean(profile.verified));
    table.insert(
        "options".into(),
        Value::Array(
            to_lines(profile.options.iter())
                .into_iter()
                .map(Value::String)
                .collect(),
        ),
    );
    Value::Table(table)
}

fn profile_from(table: &Table, catalog: &[LaunchKey]) -> LaunchConfig {
    let text = |name: &str| {
        SharedString::from(table.get(name).and_then(Value::as_str).unwrap_or_default())
    };
    let lines: Vec<&str> = table
        .get("options")
        .and_then(Value::as_array)
        .map(|lines| lines.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    LaunchConfig {
        id: text("id"),
        name: text("name"),
        author: text("author"),
        description: text("description"),
        verified: table
            .get("verified")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        options: ModelRc::new(VecModel::from(from_text(&lines.join("\n"), catalog))),
    }
}

fn to_lines(options: impl Iterator<Item = LaunchOption>) -> Vec<String> {
    options
        .map(|option| {
            let line = match option.kind {
                OptionKind::Flag => option.key.to_string(),
                _ => format!("{}={}", option.key, option.value),
            };
            if option.enabled {
                line
            } else {
                format!("# {line}")
            }
        })
        .collect()
}

fn from_text(text: &str, catalog: &[LaunchKey]) -> Vec<LaunchOption> {
    let mut options: Vec<LaunchOption> = Vec::new();
    for raw in text.lines() {
        let mut line = raw.trim();
        let enabled = !line.starts_with('#');
        line = line.trim_start_matches('#').trim();
        if line.is_empty() {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .map_or((line, ""), |(k, v)| (k.trim(), v.trim().trim_matches('"')));
        if options.iter().any(|option| option.key == key) {
            continue;
        }
        let known = catalog.iter().find(|entry| entry.key == key);
        let kind = known.map_or(OptionKind::Flag, |entry| entry.kind);
        options.push(LaunchOption {
            key: key.into(),
            value: limit(kind, value).into(),
            enabled,
            kind,
            description: known.map_or_else(SharedString::new, |entry| entry.description.clone()),
            placeholder: known.map_or_else(SharedString::new, |entry| entry.placeholder.clone()),
        });
    }
    options
}

fn limit(kind: OptionKind, value: &str) -> String {
    match kind {
        OptionKind::Number => {
            let digits: String = value.chars().filter(char::is_ascii_digit).take(7).collect();
            if digits.is_empty() {
                digits
            } else {
                digits
                    .parse::<u32>()
                    .unwrap_or(0)
                    .min(1_000_000)
                    .to_string()
            }
        }
        OptionKind::Text => value.chars().take(256).collect(),
        _ => value.to_string(),
    }
}

fn refresh(main_window: &MainWindow, model: &VecModel<LaunchOption>, changed: bool) {
    let options = main_window.global::<LaunchOptions>();
    let line: Vec<String> = model
        .iter()
        .filter(|option| option.enabled)
        .map(|option| match option.kind {
            OptionKind::Flag => option.key.to_string(),
            OptionKind::Text => format!("{}=\"{}\"", option.key, option.value),
            _ => format!("{}={}", option.key, option.value),
        })
        .collect();
    options.set_preview(line.join(" ").into());
    options.set_revision(options.get_revision() + 1);
    if changed {
        options.set_dirty(true);
    }
}
