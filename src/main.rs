#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod displays;
#[cfg(windows)]
mod editor;
#[cfg(windows)]
mod popover;
#[cfg(windows)]
mod profile_dialog;
#[cfg(windows)]
mod profiles;
#[cfg(windows)]
mod shortcuts;
#[cfg(windows)]
mod startup;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod updates;

#[cfg(windows)]
fn data_dir() -> anyhow::Result<std::path::PathBuf> {
    use anyhow::{Context, ensure};

    let local = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is unavailable")?;
    let local = std::path::PathBuf::from(local);
    ensure!(local.is_absolute(), "LOCALAPPDATA is not an absolute path.");
    Ok(local.join("DisplayRig"))
}

#[cfg(windows)]
fn main() {
    let instance = tray::acquire_instance();
    velopack::VelopackApp::build()
        .set_auto_apply_on_startup(matches!(&instance, Ok(Some(_))))
        .on_before_uninstall_fast_callback(|_| {
            let _ = startup::set_enabled(false);
        })
        .run();

    match instance {
        Ok(Some(_instance)) => tray::run(),
        Ok(None) => {}
        Err(error) => tray::show_error(&format!("Could not run DisplayRig.\n\n{error:#}")),
    }
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("DisplayRig requires Windows.");
    std::process::ExitCode::FAILURE
}
