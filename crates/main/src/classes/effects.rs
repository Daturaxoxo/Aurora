use crate::{Effects, LaunchState, MainWindow, Snowflake};
use chrono::{Datelike as _, NaiveDate};
use log::*;
use shared::config::{self, key};
use slint::{ComponentHandle as _, ModelRc, VecModel};
use std::cell::RefCell;
use std::time::{Duration, Instant};

// [CONFIG]
const FRAME: Duration = Duration::from_millis(33);
const MAX_STEP: f32 = 0.1;
const SNOWFLAKES: u16 = 140;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    Snow,
    StringLights,
    SnowCaps,
    SantaHat,
}

impl Effect {
    const fn needs_gpu(self) -> bool {
        matches!(self, Self::Snow)
    }
}

struct Season {
    effect: Effect,
    from: (u32, u32),
    until: (u32, u32),
}

const SEASONS: &[Season] = &[
    Season {
        effect: Effect::Snow,
        from: (12, 1),
        until: (1, 6),
    },
    Season {
        effect: Effect::StringLights,
        from: (12, 1),
        until: (1, 6),
    },
    Season {
        effect: Effect::SnowCaps,
        from: (12, 1),
        until: (1, 6),
    },
    Season {
        effect: Effect::SantaHat,
        from: (12, 1),
        until: (1, 6),
    },
];

impl Season {
    fn contains(&self, date: NaiveDate) -> bool {
        let day = (date.month(), date.day());
        if self.from <= self.until {
            self.from <= day && day <= self.until
        } else {
            day >= self.from || day <= self.until
        }
    }
}

thread_local! {
    static TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

pub struct EffectsHandler;

impl EffectsHandler {
    pub fn setup(window: &slint::Weak<MainWindow>, software_rendering: bool) {
        let Some(w) = window.upgrade() else {
            error!("[Effects] setup() failed - the window is gone");
            return;
        };

        let effects = active_on(chrono::Local::now().date_naive(), software_rendering);
        if effects.is_empty() {
            return;
        }

        let enabled = config::get(key::SEASONAL_EFFECTS).as_bool().unwrap_or(true);
        let global = w.global::<Effects>();
        global.set_available(true);
        global.set_enabled(enabled);

        let ww = window.clone();
        let toggled = effects.clone();
        global.on_enabled_changed(move |enabled| {
            info!("[Effects] seasonal effects changed to {enabled}");
            config::set(key::SEASONAL_EFFECTS, enabled);
            if let Some(w) = ww.upgrade() {
                apply(&w, if enabled { &toggled } else { &[] }, software_rendering);
            }
        });

        if enabled {
            apply(&w, &effects, software_rendering);
        }
    }
}

fn active_on(date: NaiveDate, software_rendering: bool) -> Vec<Effect> {
    SEASONS
        .iter()
        .filter(|season| season.contains(date))
        .map(|season| season.effect)
        .filter(|effect| !(software_rendering && effect.needs_gpu()))
        .collect()
}

fn apply(w: &MainWindow, effects: &[Effect], software_rendering: bool) {
    info!("[Effects] active: {effects:?}");
    let global = w.global::<Effects>();
    let flakes = if effects.contains(&Effect::Snow) {
        (0..SNOWFLAKES).map(snowflake).collect()
    } else {
        Vec::new()
    };
    global.set_snowflakes(ModelRc::new(VecModel::from(flakes)));
    global.set_string_lights(effects.contains(&Effect::StringLights));
    global.set_snow_caps(effects.contains(&Effect::SnowCaps));
    global.set_santa_hat(effects.contains(&Effect::SantaHat));

    let timer = (!effects.is_empty() && !software_rendering).then(|| animate(w));
    TIMER.with(|cell| *cell.borrow_mut() = timer);
}

fn animate(w: &MainWindow) -> slint::Timer {
    let ww = w.as_weak();
    let mut last = Instant::now();
    let timer = slint::Timer::default();

    timer.start(slint::TimerMode::Repeated, FRAME, move || {
        let step = last.elapsed().as_secs_f32().min(MAX_STEP);
        last = Instant::now();

        let Some(w) = ww.upgrade() else { return };
        let window = w.window();
        if !window.is_visible()
            || window.is_minimized()
            || w.get_launch_state() == LaunchState::Running
        {
            return;
        }

        let global = w.global::<Effects>();
        global.set_time(global.get_time() + step);
    });
    timer
}

fn snowflake(index: u16) -> Snowflake {
    let spread = |ratio: f32| (f32::from(index + 1) * ratio).fract();
    let depth = spread(0.754_878).powi(2);

    Snowflake {
        x: spread(0.618_034),
        y: spread(0.414_214),
        size: depth.mul_add(4.5, 2.5),
        speed: depth.mul_add(0.07, 0.035),
        sway: spread(0.324_718).mul_add(16.0, 6.0),
        phase: spread(0.236_068) * std::f32::consts::TAU,
        opacity: depth.mul_add(0.45, 0.4),
    }
}