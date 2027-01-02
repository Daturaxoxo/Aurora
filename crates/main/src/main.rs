#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cli;
mod handlers;
#[cfg(windows)]
mod helper;
mod library;

use clap::Parser;
use handlers::pages::{
    addons, browser, console, downloads, games, home, lua, mods, modules, settings,
};
use handlers::{
    colors, config, files, fonts, language, links, shortcuts, sounds, themes, toasts, window,
};
use library::effects;
use log::*;
use shared::config::{File, key};
use shared::logging::Logger;
pub use ui::*;

fn main() -> Result<(), slint::PlatformError> {
    let has_args = std::env::args_os().len() > 1;
    #[cfg(all(windows, not(debug_assertions)))]
    if has_args {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
    let cli = has_args.then(cli::Cli::parse);

    let (silent, out) = cli
        .as_ref()
        .map(|cli| (cli.silent, cli.out.clone()))
        .unwrap_or_default();
    Logger::init(out, silent).unwrap_or_else(|e| {
        panic!("Logger failed to initialize: {e}");
    });

    std::panic::set_hook(Box::new(|info| {
        error!("PANIC: {info}");
    }));

    info!("Aurora build: {}", env!("AURORA_BUILD_ID"));
    shared::migrate::from_v2();

    if let Some(cli) = cli {
        std::process::exit(cli.run());
    }

    if shared::config::get_or(&File::Settings, key::SOFTWARE_RENDERING, false) {
        use_software_renderer();
    }
    fonts::register_bundled();
    fonts::register_cjk_fallbacks();
    let main_window = MainWindow::new()?;
    config::register(&main_window);
    themes::register(&main_window);
    if let Some(engine) = engine::active() {
        std::thread::spawn(move || engine::refresh(engine));
    }
    let _home = home::register(&main_window);
    games::register(&main_window);
    settings::register(&main_window);
    let _language = language::register(&main_window);
    #[cfg(windows)]
    helper::register(&main_window);
    main_window
        .global::<Build>()
        .set_id(env!("AURORA_BUILD_ID").into());
    main_window
        .global::<Build>()
        .set_nightly(env!("AURORA_NIGHTLY") == "true");
    main_window
        .global::<Build>()
        .set_version(env!("AURORA_VERSION").into());

    let _window = window::register(&main_window);
    shortcuts::register(&main_window);
    let _console = console::register(&main_window);
    links::register(&main_window);
    files::register(&main_window);
    fonts::register(&main_window);
    colors::register(&main_window);
    sounds::register(&main_window);
    toasts::register(&main_window);
    lua::register(&main_window);
    modules::register(&main_window);
    addons::register(&main_window);
    mods::register(&main_window);
    browser::register(&main_window);
    downloads::register(&main_window);
    effects::register(&main_window);

    let result = main_window.run();
    config::close(&main_window);
    result
}

fn use_software_renderer() {
    let selected = slint::BackendSelector::new()
        .renderer_name("software".into())
        .select();
    match selected {
        Ok(()) => info!("using the software renderer"),
        Err(e) => warn!("could not select the software renderer: {e}"),
    }
}
