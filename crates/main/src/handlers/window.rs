use crate::MainWindow;
use slint::ComponentHandle;
use slint::winit_030::WinitWindowAccessor;

pub fn register(main_window: &MainWindow) {
    let weak = main_window.as_weak();
    main_window.on_minimize_window(move || {
        if let Some(w) = weak.upgrade() {
            w.window().with_winit_window(|winit| winit.set_minimized(true));
        }
    });

    let weak = main_window.as_weak();
    main_window.on_close_window(move || {
        if let Some(w) = weak.upgrade() {
            let _ = w.hide();
        }
    });
}
