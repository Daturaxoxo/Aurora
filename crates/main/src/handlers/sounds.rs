use crate::{MainWindow, Preferences, Sounds};
use log::warn;
use rodio::{Decoder, DeviceSinkBuilder, Source};
use slint::{ComponentHandle, Weak};
use std::io::Cursor;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};

const TAP: &[u8] = include_bytes!("../../../frontend/assets/sounds/tap.wav");
const CLICK: &[u8] = include_bytes!("../../../frontend/assets/sounds/click.wav");
const POP: &[u8] = include_bytes!("../../../frontend/assets/sounds/pop.wav");
const GLASS: &[u8] = include_bytes!("../../../frontend/assets/sounds/glass.wav");
const WOOD: &[u8] = include_bytes!("../../../frontend/assets/sounds/wood.wav");
const KEY: &[u8] = include_bytes!("../../../frontend/assets/sounds/key.wav");

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    main_window
        .global::<Sounds>()
        .on_play(player_for(main_window.as_weak()));
}

pub fn player_for(weak: Weak<MainWindow>) -> impl Fn() + 'static {
    move || {
        let Some(w) = weak.upgrade() else { return };
        let preferences = w.global::<Preferences>();
        let sound = match preferences.get_button_sound() {
            1 => TAP,
            2 => CLICK,
            3 => POP,
            4 => GLASS,
            5 => WOOD,
            6 => KEY,
            _ => return,
        };
        let volume = preferences.get_button_volume() / 100.0;
        if volume > 0.0 {
            let _ = player().send((sound, volume));
        }
    }
}

pub fn pop(main_window: &MainWindow) {
    let volume = main_window.global::<Preferences>().get_button_volume() / 100.0;
    if volume > 0.0 {
        let _ = player().send((POP, volume));
    }
}

// [PRIVATE]
fn player() -> &'static Sender<(&'static [u8], f32)> {
    static PLAYER: OnceLock<Sender<(&'static [u8], f32)>> = OnceLock::new();
    PLAYER.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<(&'static [u8], f32)>();
        let spawned = std::thread::Builder::new()
            .name("sounds".into())
            .spawn(move || {
                let mut sink = match DeviceSinkBuilder::open_default_sink() {
                    Ok(sink) => sink,
                    Err(e) => {
                        warn!("button sounds are off, no audio device: {e}");
                        while receiver.recv().is_ok() {}
                        return;
                    }
                };
                sink.log_on_drop(false);
                while let Ok((sound, volume)) = receiver.recv() {
                    match Decoder::new(Cursor::new(sound)) {
                        Ok(source) => sink.mixer().add(source.amplify(volume)),
                        Err(e) => warn!("could not play button sound: {e}"),
                    }
                }
            });
        if let Err(e) = spawned {
            warn!("could not start the sound thread: {e}");
        }
        sender
    })
}
