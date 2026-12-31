#![cfg_attr(windows, windows_subsystem = "windows")]

mod config;
mod devices;
mod gui;
mod platform;
mod setup;
#[cfg(windows)]
mod startup;
#[cfg(target_os = "macos")]
#[path = "startup/macos.rs"]
mod startup;
mod watch;

use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use config::Config;
pub use devices::{Display, Profile, UsbDevice};
use std::path::PathBuf;

/// Switch monitor inputs when your KVM connects a USB device.
/// Run without arguments to open the desktop app.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Use a different settings file (login startup always uses the default).
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    /// Pick USB triggers, displays and ports. Optionally enable login startup.
    Setup(setup::Preset),
    /// List connected USB devices and external displays.
    List {
        /// Also request the standard current input from each display.
        #[arg(long)]
        probe: bool,
    },
    /// Show login status, file locations, triggers and monitor availability.
    Status,
    /// Send the configured input commands once, independent of USB state.
    Switch {
        /// Simulate the disconnect actions instead.
        #[arg(long)]
        disconnect: bool,
        /// Check saved display IDs and show the commands without sending them.
        #[arg(long)]
        dry_run: bool,
    },
    /// Watch USB changes until interrupted (Ctrl+C).
    Watch {
        /// Show what would happen without changing inputs.
        #[arg(long)]
        dry_run: bool,
        #[arg(long, hide = true, conflicts_with = "dry_run")]
        background: bool,
    },
    /// Start the watcher now and at each login, or update an existing copy.
    Install,
    /// Stop the installed watcher and remove login startup. Keep settings.
    Uninstall,
}

fn main() -> Result<()> {
    #[cfg(windows)]
    if std::env::args_os().len() > 1 {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    let args = Cli::parse();
    #[cfg(windows)]
    if matches!(
        args.action,
        Some(Action::Watch {
            background: true,
            ..
        })
    ) {
        unsafe {
            windows_sys::Win32::System::Console::FreeConsole();
        }
    }
    let path = args.config.unwrap_or(config::default_path()?);
    let Some(action) = args.action else {
        return gui::run(path);
    };
    match action {
        Action::List { probe } => setup::list(probe),
        Action::Setup(preset) => setup::run(&path, preset),
        Action::Watch {
            background,
            dry_run,
        } => watch::run(&path, background, dry_run),
        Action::Switch {
            disconnect,
            dry_run,
        } => watch::switch(&Config::load(&path)?, !disconnect, dry_run),
        Action::Status => {
            println!("Login     {}", startup::status()?);
            println!("Settings  {}", path.display());
            println!("Log       {}", watch::log_path()?.display());
            if !path.try_exists()? {
                println!("No settings yet. Run 'display-switch setup'.");
                return Ok(());
            }
            let c = Config::load(&path)?;
            setup::summary(&c)?;
            let devices = platform::usb_devices()?;
            println!(
                "\nUSB group is {}.",
                if c.present(&devices) {
                    "connected"
                } else {
                    "disconnected"
                }
            );
            watch::switch(&c, true, true)
        }
        Action::Install => {
            ensure!(
                path == config::default_path()?,
                "Login startup uses the default configuration. Run setup without --config."
            );
            let c = Config::load(&path)?;
            startup::install()?;
            println!("Started and installed for this user's login.");
            if !c.switch_on_start {
                println!("Waiting for the next USB connection.");
            }
            Ok(())
        }
        Action::Uninstall => {
            startup::uninstall()?;
            println!("Removed login startup. Your settings and log are preserved.");
            Ok(())
        }
    }
}
