mod handlers {
    pub mod fonts;
    pub mod links;
    pub mod pages {
        pub mod games;
        pub mod home;
    }
    pub mod window;
}
mod library {
    pub mod effects;
}

use handlers::pages::{games, home};
use handlers::{fonts, links, window};
use library::effects;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    println!("Aurora build: {}", env!("AURORA_BUILD_ID"));
    fonts::register_cjk_fallbacks();
    let main_window = MainWindow::new()?;
    let _home = home::register(&main_window);
    games::register(&main_window);
    main_window.global::<Build>().set_id(env!("AURORA_BUILD_ID").into());

    window::register(&main_window);
    links::register(&main_window);
    effects::update_frosted_image(&main_window);

    main_window.run()
}
