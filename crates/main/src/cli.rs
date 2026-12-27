use anyhow::{Context, Result, bail, ensure};
use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{Args, Parser, Subcommand};
use engine::monitor::{self, GameStatus};
use engine::{ENGINES, Engine, RepairOptions, launcher};
use log::*;
use shared::config::{self, File, key};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

//TODO(IMPORTANT):
// Missing from CLI:
// - install / i <mod / mod link> (no backend for this yet)
// - launch-arguments / args <args> (no backend for this yet)
// - no-checksum / nc (no backend for this yet)
// - troubleshoot / ts (feature not implemented)
// - proton-version / p <folder> (linux not done yet)
// - proton-launch-args / pargs <args> (linux not done yet)

const VERSION: &str = if matches!(env!("AURORA_NIGHTLY").as_bytes(), b"true") {
    concat!(
        env!("AURORA_VERSION"),
        " nightly (build ",
        env!("AURORA_BUILD_ID"),
        ")"
    )
} else {
    concat!(
        env!("AURORA_VERSION"),
        " stable (build ",
        env!("AURORA_BUILD_ID"),
        ")"
    )
};

#[derive(Parser)]
#[command(name = "aurora", version = VERSION)]
pub struct Cli {
    /// Game to run the command for
    #[arg(short, long, value_parser = games())]
    game: &'static dyn Engine,

    /// Game directory, defaults to the saved one
    #[arg(short, long, global = true)]
    folder: Option<PathBuf>,

    /// Don't print logs to the terminal
    #[arg(short, long, global = true)]
    pub silent: bool,

    /// Folder to write logs to
    #[arg(short, long, global = true, value_name = "FOLDER")]
    pub out: Option<PathBuf>,

    /// Proton installation folder (Linux only)
    #[arg(short, long, global = true, value_name = "FOLDER")]
    proton_version: Option<PathBuf>,

    /// Skip Aurora's game version checks
    #[arg(long, visible_alias = "nc", global = true)]
    no_checksum: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Launch the game with mods
    #[command(visible_alias = "l")]
    Launch(Launch),
    /// Launch the game without mods
    #[command(visible_alias = "lv")]
    LaunchVanilla,
    /// Run the default repair options
    #[command(visible_alias = "r")]
    Repair,
    /// Automatically troubleshoot possible issues
    #[command(visible_alias = "ts")]
    Troubleshoot,
}

#[derive(Args)]
struct Launch {
    /// Loader provider, e.g. everlight or ual
    #[arg(long, visible_alias = "lp", value_name = "PROVIDER")]
    loader_provider: Option<String>,

    /// Loader proxy, e.g. version or winmm.dll
    #[arg(long, visible_alias = "lpx", value_name = "PROXY")]
    loader_proxy: Option<String>,
}

fn games() -> impl TypedValueParser<Value = &'static dyn Engine> {
    PossibleValuesParser::new(ENGINES.iter().map(|engine| engine.id()))
        .try_map(|id| engine::get(&id).ok_or("unknown game"))
}

impl Cli {
    pub fn run(self) -> i32 {
        let result = self.execute();
        config::flush();

        if let Err(e) = &result {
            error!("{e:#}");
        }

        result.is_err().into()
    }

    fn execute(self) -> Result<()> {
        ensure!(
            self.proton_version.is_none(),
            "--proton-version is not implemented yet"
        );
        ensure!(!self.no_checksum, "--no-checksum is not implemented yet");

        let game = self.game;
        if let Some(folder) = &self.folder {
            let folder = std::path::absolute(folder)?;
            check_folder(game, &folder)?;
            config::set_override(&File::game(game.id()), key::GAME_DIRECTORY, folder);
        }

        match self.command {
            Command::Launch(args) => {
                select_loader(game, args.loader_provider, args.loader_proxy)?;
                play(game, false)
            }
            Command::LaunchVanilla => play(game, true),
            Command::Repair => {
                let launcher = game.launcher().context("Game doesn't support repairing")?;
                let report = launcher.repair(
                    RepairOptions {
                        validate_files: true,
                        clean_cache: false,
                        remove_files: true,
                    },
                    || {
                        ensure!(!monitor::is_running(game)?, "{game} is already running");
                        #[cfg(windows)]
                        crate::helper::connect()?;
                        Ok(())
                    },
                )?;
                for entry in report.done {
                    println!("{entry}");
                }
                for warning in report.warnings {
                    eprintln!("Warning: {warning}");
                }
                
                Ok(())
            }
            Command::Troubleshoot => bail!("troubleshoot is not implemented yet"),
        }
    }
}

fn check_folder(game: &dyn Engine, folder: &Path) -> Result<()> {
    #[cfg(windows)]
    let valid = game.verified_bin(folder).is_some();
    #[cfg(not(windows))]
    let valid = folder.is_dir();
    ensure!(valid, "{} is not a {game} folder", folder.display());

    Ok(())
}

fn select_loader(game: &dyn Engine, provider: Option<String>, proxy: Option<String>) -> Result<()> {
    let file = File::game(game.id());

    let provider = provider.map(|p| p.to_lowercase());
    if let Some(provider) = &provider {
        config::set_override(&file, key::LOADER_PROVIDER, provider);
    }

    let proxy = proxy.map(|p| p.to_lowercase().trim_end_matches(".dll").to_string());
    if let Some(proxy) = &proxy {
        config::set_override(&file, key::LOADER_PROXY, proxy);
    }

    let (loader, selected) = game.selected_loader();
    ensure!(
        provider.is_none_or(|p| p == loader.id),
        "Unknown loader provider, options: {}",
        game.loaders()
            .iter()
            .map(|l| l.id)
            .collect::<Vec<_>>()
            .join(", ")
    );
    ensure!(
        proxy.is_none_or(|p| p == selected),
        "Unknown proxy for {}, options: {}",
        loader.id,
        loader
            .proxies
            .iter()
            .map(|p| p.0)
            .collect::<Vec<_>>()
            .join(", ")
    );

    Ok(())
}

fn play(game: &'static dyn Engine, vanilla: bool) -> Result<()> {
    engine::install(game).with_context(|| format!("{game} is not installed"))?;
    ensure!(!monitor::is_running(game)?, "{game} is already running");
    #[cfg(windows)]
    crate::helper::connect()?;

    let (sender, events) = mpsc::channel();
    monitor::start(move |id, status| {
        let _ = sender.send((id, status));
    });
    if let Some(file) = launcher::launch(game, vanilla, false)? {
        bail!(
            "{} doesn't match our package, remove it or launch from the app",
            file.display()
        );
    }

    info!("Waiting for {game} to close");
    let ran = events
        .iter()
        .filter(|(id, _)| *id == game.id())
        .map(|(_, status)| status)
        .take_while(|status| *status != GameStatus::Idle)
        .fold(false, |ran, status| ran || status == GameStatus::Running);
    ensure!(ran, "{game} did not start");

    Ok(())
}
