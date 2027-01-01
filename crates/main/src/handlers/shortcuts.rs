use crate::{Confirm, Console, Hotkey, MainWindow, Menu, Preferences, Shortcuts};
use shared::config::{self, File, Value, key};
use slint::winit_030::winit::event::{ElementState, KeyEvent, MouseButton, WindowEvent};
use slint::winit_030::winit::keyboard::{Key, ModifiersState, NamedKey};
use slint::winit_030::{EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::Cell;
use std::rc::Rc;

fn key_name(key: &Key) -> Option<String> {
    let name = match key {
        Key::Named(named) => match named {
            NamedKey::Enter => "Enter",
            NamedKey::Tab => "Tab",
            NamedKey::Backspace => "Backspace",
            NamedKey::Space => "Space",
            NamedKey::Insert => "Insert",
            NamedKey::Delete => "Delete",
            NamedKey::Home => "Home",
            NamedKey::End => "End",
            NamedKey::PageUp => "Page Up",
            NamedKey::PageDown => "Page Down",
            NamedKey::ArrowUp => "Up",
            NamedKey::ArrowDown => "Down",
            NamedKey::ArrowLeft => "Left",
            NamedKey::ArrowRight => "Right",
            NamedKey::F1 => "F1",
            NamedKey::F2 => "F2",
            NamedKey::F3 => "F3",
            NamedKey::F4 => "F4",
            NamedKey::F5 => "F5",
            NamedKey::F6 => "F6",
            NamedKey::F7 => "F7",
            NamedKey::F8 => "F8",
            NamedKey::F9 => "F9",
            NamedKey::F10 => "F10",
            NamedKey::F11 => "F11",
            NamedKey::F12 => "F12",
            _ => return None,
        }
        .to_string(),
        Key::Character(text) => match text.as_str() {
            "." => "Period".to_string(),
            "," => "Comma".to_string(),
            " " => "Space".to_string(),
            other => other.to_uppercase(),
        },
        _ => return None,
    };
    Some(name)
}

fn pressed(main_window: &MainWindow, index: usize, name: &str, modifiers: ModifiersState) -> bool {
    let Some(hotkey): Option<Hotkey> = main_window
        .global::<Shortcuts>()
        .get_bindings()
        .row_data(index)
    else {
        return false;
    };

    !hotkey.key.is_empty()
        && hotkey.key == name
        && hotkey.ctrl == modifiers.control_key()
        && hotkey.shift == modifiers.shift_key()
        && hotkey.alt == modifiers.alt_key()
        && hotkey.meta == modifiers.super_key()
}

fn handle(
    main_window: &MainWindow,
    event: &KeyEvent,
    modifiers: ModifiersState,
    escape_closes: bool,
) -> EventResult {
    if event.state != ElementState::Pressed || main_window.global::<Shortcuts>().get_recording() {
        return EventResult::Propagate;
    }

    let console = main_window.global::<Console>();

    if event.logical_key == Key::Named(NamedKey::Escape) {
        if escape_closes {
            console.invoke_close();
            return EventResult::PreventDefault;
        }
        return EventResult::Propagate;
    }

    let Some(name) = key_name(&event.logical_key) else {
        return EventResult::Propagate;
    };

    if main_window.global::<Preferences>().get_advanced_options()
        && pressed(main_window, 1, &name, modifiers)
    {
        if !event.repeat {
            console.invoke_toggle();
        }
        return EventResult::PreventDefault;
    }

    EventResult::Propagate
}

pub fn listen(
    window: &slint::Window,
    main: slint::Weak<MainWindow>,
    escape_closes: impl Fn(&MainWindow) -> bool + 'static,
) {
    let modifiers = Rc::new(Cell::new(ModifiersState::empty()));
    window.on_winit_window_event(move |window, event| match event {
        WindowEvent::ModifiersChanged(state) => {
            modifiers.set(state.state());
            EventResult::Propagate
        }
        WindowEvent::ScaleFactorChanged { .. } => {
            let main = main.clone();
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                if let Some(w) = main.upgrade() {
                    crate::handlers::pages::mods::rescale(&w);
                }
            });
            EventResult::Propagate
        }
        WindowEvent::HoveredFile(_) | WindowEvent::HoveredFileCancelled | WindowEvent::DroppedFile(_) => {
            if let Some(w) = main.upgrade().filter(|w| std::ptr::eq(w.window(), window)) {
                match event {
                    WindowEvent::HoveredFile(path) => crate::handlers::pages::mods::hover(&w, Some(path)),
                    WindowEvent::DroppedFile(path) => crate::handlers::pages::mods::dropped(&w, path),
                    _ => crate::handlers::pages::mods::hover(&w, None),
                }
            }
            EventResult::Propagate
        }
        WindowEvent::MouseInput {
            state: ElementState::Pressed,
            button: button @ (MouseButton::Back | MouseButton::Forward),
            ..
        } => match main.upgrade().filter(|w| std::ptr::eq(w.window(), window)) {
            Some(w)
                if crate::handlers::pages::mods::navigate(&w, *button == MouseButton::Forward)
                    || crate::handlers::pages::browser::navigate(&w, *button == MouseButton::Forward) =>
            {
                EventResult::PreventDefault
            }
            _ => EventResult::Propagate,
        },
        WindowEvent::MouseInput { button: MouseButton::Left, .. } => {
            if let Some(w) = main.upgrade() {
                w.global::<Confirm>().set_shift_click(modifiers.get().shift_key());
            }
            EventResult::Propagate
        }
        WindowEvent::KeyboardInput { event, .. } => {
            main.upgrade().map_or(EventResult::Propagate, |w| {
                if event.state == ElementState::Pressed && !event.repeat {
                    w.global::<Confirm>().set_shift_click(false);
                }
                handle(&w, event, modifiers.get(), escape_closes(&w))
            })
        }
        _ => EventResult::Propagate,
    });
}

pub fn register(main_window: &MainWindow) {
    if let Some(Value::Table(defaults)) = config::default::<Value>(&File::Settings, key::HOTKEYS) {
        let defaults: Vec<Hotkey> = defaults
            .values()
            .map(|value| parse(value.as_str().unwrap_or_default()))
            .collect();
        main_window
            .global::<Shortcuts>()
            .set_defaults(ModelRc::new(VecModel::from(defaults)));
    }

    listen(main_window.window(), main_window.as_weak(), |w| {
        let console = w.global::<Console>();
        console.get_open() && !console.get_detached() && !w.global::<Menu>().get_open()
    });
}

pub fn format(hotkey: &Hotkey) -> String {
    if hotkey.key.is_empty() {
        return String::new();
    }
    let mut text = String::new();
    for (held, name) in [
        (hotkey.ctrl, "Ctrl+"),
        (hotkey.shift, "Shift+"),
        (hotkey.alt, "Alt+"),
        (hotkey.meta, "Meta+"),
    ] {
        if held {
            text.push_str(name);
        }
    }
    text.push_str(&hotkey.key);
    text
}

pub fn parse(text: &str) -> Hotkey {
    let mut hotkey = Hotkey::default();
    let mut rest = text.trim();
    loop {
        if let Some(next) = rest.strip_prefix("Ctrl+") {
            hotkey.ctrl = true;
            rest = next;
        } else if let Some(next) = rest.strip_prefix("Shift+") {
            hotkey.shift = true;
            rest = next;
        } else if let Some(next) = rest.strip_prefix("Alt+") {
            hotkey.alt = true;
            rest = next;
        } else if let Some(next) = rest.strip_prefix("Meta+") {
            hotkey.meta = true;
            rest = next;
        } else {
            break;
        }
    }
    hotkey.key = rest.into();
    hotkey
}
