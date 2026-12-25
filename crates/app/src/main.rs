#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(feature = "demo")]
mod demo;
mod i18n;
mod logging;
mod outlines;
mod screens;
mod shape;
mod theme;
mod ui;
mod update;
mod widgets;

use std::process::ExitCode;

use eframe::egui;
use vozerio_client_core::{Client, Profile};

/// On Windows, asks for drawing through DirectX. The app turns it on by itself if OpenGL does not open.
const DIRECTX: &str = "VOZERIO_DIRECTX";

fn main() -> ExitCode {
    let directx = cfg!(windows) && std::env::var_os(DIRECTX).is_some();
    // Errors that happen before the window opens are shown in the chosen language too.
    i18n::set(Profile::saved_language());
    // Reopened to try DirectX, the log goes on from the first attempt.
    logging::start(directx);
    match open(directx) {
        Ok(()) => {
            tracing::info!("closed");
            ExitCode::SUCCESS
        }
        Err(e) => {
            // Without OpenGL 2 (virtual machine, remote access, no video driver), try DirectX in a new
            // process: the system event loop was not made to start over in the same one.
            if cfg!(windows) && !directx && !matches!(e, eframe::Error::AppCreation(_)) {
                tracing::warn!("OpenGL did not open: {e}. Reopening with DirectX.");
                match reopen() {
                    Ok(()) => return ExitCode::SUCCESS,
                    Err(e) => tracing::warn!("reopening: {e}"),
                }
            }
            logging::fatal(&e.to_string());
            ExitCode::FAILURE
        }
    }
}

fn reopen() -> std::io::Result<()> {
    std::process::Command::new(std::env::current_exe()?).env(DIRECTX, "1").spawn().map(drop)
}

fn renderer(directx: bool) -> eframe::Renderer {
    #[cfg(windows)]
    if directx {
        return eframe::Renderer::Wgpu;
    }
    let _ = directx;
    eframe::Renderer::Glow
}

fn open(directx: bool) -> eframe::Result {
    let options = eframe::NativeOptions {
        renderer: renderer(directx),
        viewport: egui::ViewportBuilder::default()
            .with_title("Vozerio")
            .with_app_id("vozerio")
            // The top, the borders and the round corners are part of the design.
            .with_decorations(false)
            // With DirectX the window is not transparent: the corners come out square.
            .with_transparent(!directx)
            .with_inner_size(theme::DESIGN)
            .with_min_inner_size(theme::SMALLEST),
        ..Default::default()
    };
    tracing::info!("opening the window with {:?}", options.renderer);
    eframe::run_native(
        "vozerio",
        options,
        Box::new(move |cc| {
            logging::graphics(cc);
            let profile = Profile::load_default()?;
            let ctx = cc.egui_ctx.clone();
            let client = Client::start(profile.key().clone(), profile.dir(), move || ctx.request_repaint())?;
            let mut app = ui::App::new(&cc.egui_ctx, profile, client);
            app.opaque = directx;
            Ok(Box::new(app))
        }),
    )
}
