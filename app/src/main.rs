//! Tidality: a lightweight, screen-reader-friendly TIDAL client.

// No console window in release builds: a screen reader would list it as a second window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod keymap;
mod media;
mod strings;
mod ui;

use homeport::Homeport;

fn main() {
    tidality_core::install_tls_provider();
    let home = Homeport::new(strings::APP_NAME).with_config_override("TIDALITY_CONFIG_DIR");
    let config_dir = match home.create_config_dir() {
        Ok(dir) => dir,
        Err(e) => {
            // No window exists yet to show this in; the log can't be written either.
            eprintln!("{}", strings::config_dir_failed(&e.to_string()));
            std::process::exit(1);
        }
    };
    // Started again (say, by a tidal.com link): hand the link to the copy already running,
    // which comes to the front, and leave, before starting a log, which would push the
    // running copy's log aside. Copies with another config folder (portable ones) don't
    // count.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rung = doorbell::ring(&door_name(&config_dir), &args);
    if let Ok(doorbell::Ring::Delivered) = rung {
        return;
    }
    let _log = logkeeper::Logkeeper::new(&config_dir, "tidality")
        .with_crates(["tidality", "tidality_core", "tidality_player"])
        .init(logkeeper::Level::Info);
    tracing::info!("Tidality {} starting, config in {}", env!("CARGO_PKG_VERSION"), config_dir.display());
    let door = match rung {
        Ok(doorbell::Ring::First(door)) => Some(door),
        Ok(doorbell::Ring::Delivered) => None,
        Err(e) => {
            tracing::warn!("can't tell whether Tidality is already running: {e}");
            None
        }
    };
    ui::run(config_dir, door, args);
    tracing::info!("Tidality closed");
}

/// The doorbell's name for copies sharing `config_dir`: an FNV-1a hash of the path,
/// lowercased, as Windows paths ignore case.
fn door_name(config_dir: &std::path::Path) -> String {
    let path = config_dir.to_string_lossy().to_lowercase();
    let hash = path.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("tidality-{hash:016x}")
}
