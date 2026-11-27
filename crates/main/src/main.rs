mod handlers {
    pub mod fonts;
}
mod library {
    pub mod effects;
}

use handlers::fonts;
use library::effects;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    fonts::register_cjk_fallbacks();
    let main_window = MainWindow::new()?;

    let weak = main_window.as_weak();
    main_window.on_close_window(move || {
        if let Some(w) = weak.upgrade() {
            let _ = w.hide();
        }
    });

    effects::update_frosted_image(&main_window);

    main_window.run()
}
