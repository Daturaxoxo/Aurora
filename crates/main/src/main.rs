mod handlers {
    pub mod fonts;
    pub mod links;
    pub mod pages {
        pub mod home;
    }
}
mod library {
    pub mod effects;
}

use handlers::pages::home;
use handlers::{fonts, links};
use library::effects;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    println!("Aurora build: {}", env!("AURORA_BUILD_ID"));
    fonts::register_cjk_fallbacks();
    let main_window = MainWindow::new()?;
    main_window.global::<Build>().set_id(env!("AURORA_BUILD_ID").into());

    let weak = main_window.as_weak();
    main_window.on_close_window(move || {
        if let Some(w) = weak.upgrade() {
            let _ = w.hide();
        }
    });

    links::register(&main_window);
    let _home = home::register(&main_window);
    effects::update_frosted_image(&main_window);

    main_window.run()
}
