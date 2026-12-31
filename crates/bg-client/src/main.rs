//! `bomberguy`: the game client. See docs/ARCHITECTURE.md §8 and docs/ASSETS.md.
#![forbid(unsafe_code)]

mod anim;
mod app;
mod audio;
mod cli;
mod effects;
mod gamepads;
mod geom;
mod gfx;
mod host;
mod hud;
mod input;
mod layout;
mod lobby_ui;
mod manifest;
mod palette;
mod pixmap;
mod placeholder;
mod runtime;
mod scene;
mod settings;
mod sfx;
mod ui;

use clap::Parser;

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let cli = cli::Cli::parse();
    if let Some(dir) = &cli.generate_placeholders {
        let files = placeholder::write_placeholders(dir)?;
        println!("wrote {} files to {}", files.len(), dir.display());
        return Ok(());
    }
    let mut settings = settings::Settings::load(&settings::settings_path());
    if cli.fullscreen {
        settings.fullscreen = true;
    } else if cli.windowed {
        settings.fullscreen = false;
    }
    let assets = cli.assets.clone().unwrap_or_else(manifest::find_assets_dir);
    log::info!("assets: {}", assets.display());
    let conf = macroquad::window::Conf {
        window_title: "Bomberguy".into(),
        window_width: 1280,
        window_height: 720,
        high_dpi: true,
        fullscreen: settings.fullscreen,
        window_resizable: true,
        ..Default::default()
    };
    macroquad::Window::from_config(conf, runtime::run(cli, settings, assets));
    Ok(())
}
