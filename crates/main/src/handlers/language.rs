use crate::{
    Greeting, LANGUAGES, Languages, MainWindow, MenuOption, Preferences, Session, Strings,
    apply_strings,
};
use log::*;
use shared::config::{Table, Value};
use slint::{ComponentHandle, Global, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;
const CHECK_INTERVAL: Duration = Duration::from_millis(250);
const FALLBACK: &str = "en";

struct Loaded {
    index: i32,
    chosen: HashMap<String, Value>,
    english: HashMap<String, Value>,
}

impl Loaded {
    fn find<T>(&self, key: &str, convert: impl Fn(&Value) -> Option<T>) -> Option<T> {
        self.chosen
            .get(key)
            .and_then(&convert)
            .or_else(|| self.english.get(key).and_then(&convert))
    }
}

thread_local! {
    static LOADED: RefCell<Option<Loaded>> = const { RefCell::new(None) };
}

// [PUBLIC]
pub fn register(main_window: &MainWindow) -> Timer {
    let options: Vec<MenuOption> = LANGUAGES
        .iter()
        .map(|(_, name, _)| MenuOption {
            text: (*name).into(),
            ..Default::default()
        })
        .collect();
    main_window
        .global::<Languages>()
        .set_options(ModelRc::new(VecModel::from(options)));
    switch(main_window);

    let weak = main_window.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, CHECK_INTERVAL, move || {
        if let Some(w) = weak.upgrade()
            && w.global::<Preferences>().get_language() != loaded()
        {
            switch(&w);
        }
    });
    timer
}

pub fn apply<C>(window: &C)
where
    C: ComponentHandle,
    for<'a> Strings<'a>: Global<'a, C>,
{
    LOADED.with_borrow(|loaded| {
        let Some(loaded) = loaded else { return };
        apply_strings(
            window,
            |key| loaded.find(key, |value| value.as_str().map(SharedString::from)),
            |key| loaded.find(key, Value::as_bool),
            |key| loaded.find(key, greetings),
        );
    });
}

pub fn loaded() -> i32 {
    LOADED.with_borrow(|loaded| loaded.as_ref().map_or(-1, |loaded| loaded.index))
}

// [PRIVATE]
fn switch(main_window: &MainWindow) {
    let index = main_window.global::<Preferences>().get_language();
    let code = usize::try_from(index)
        .ok()
        .and_then(|index| LANGUAGES.get(index))
        .map_or(FALLBACK, |(code, _, _)| code);
    let chosen = parse(code).unwrap_or_else(|| {
        warn!("Language \"{code}\" isn't bundled, using English");
        HashMap::new()
    });
    let english = parse(FALLBACK).unwrap_or_default();

    LOADED.set(Some(Loaded {
        index,
        chosen,
        english,
    }));
    apply(main_window);
    crate::handlers::config::loader_options(main_window);
    main_window.global::<Session>().invoke_pick_greeting();
    info!("Language set to {code}");
}

fn parse(code: &str) -> Option<HashMap<String, Value>> {
    let (_, _, source) = LANGUAGES.iter().find(|(name, _, _)| *name == code)?;
    let table: Table = source
        .parse()
        .inspect_err(|e| error!("Failed to read the {code} language file: {e}"))
        .ok()?;
    Some(
        table
            .into_iter()
            .filter_map(|(section, keys)| match keys {
                Value::Table(keys) => Some((section, keys)),
                _ => None,
            })
            .flat_map(|(section, keys)| {
                keys.into_iter()
                    .map(move |(key, value)| (format!("{section}-{key}"), value))
            })
            .collect(),
    )
}

fn greetings(value: &Value) -> Option<ModelRc<Greeting>> {
    let items = value
        .as_array()?
        .iter()
        .map(|item| {
            Some(Greeting {
                before: item.get("before")?.as_str()?.into(),
                after: item.get("after")?.as_str()?.into(),
                named: item.get("named")?.as_bool()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(ModelRc::new(VecModel::from(items)))
}
