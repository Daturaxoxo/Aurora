macro_rules! handler {
    ($w:ident, || $body:expr) => { handler!($w, | | $body) };
    ($w:ident, |$($arg:ident),*| $body:expr) => {{
        let weak = $w.as_weak();
        move |$($arg),*| {
            if let Some(window) = weak.upgrade() {
                let $w = &window;
                $body
            }
        }
    }};
}

pub mod addons;
pub mod browser;
pub mod console;
pub mod downloads;
pub mod games;
pub mod home;
pub mod lua;
pub mod mods;
pub mod modules;
pub mod settings;
