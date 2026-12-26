#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(feature = "demo")]
mod demo;
mod hands;
mod i18n;
mod logging;
mod outlines;
mod screens;
mod shape;
mod sharing;
mod theme;
mod ui;
mod update;
mod widgets;

use std::{
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

use eframe::egui;
use vozerio_client_core::{Client, Profile};

/// On Windows, asks for drawing through DirectX. The app turns it on by itself if OpenGL does not open.
const DIRECTX: &str = "VOZERIO_DIRECTX";
/// The value that also gives up on transparency, for when not even that opens.
const OPAQUE: &str = "opaque";

#[derive(Clone, Copy, PartialEq)]
enum Drawing {
    OpenGl,
    DirectX,
    /// The corners come out square.
    DirectXOpaque,
}

impl Drawing {
    fn wanted() -> Self {
        match std::env::var_os(DIRECTX) {
            Some(value) if cfg!(windows) && value == OPAQUE => Self::DirectXOpaque,
            Some(_) if cfg!(windows) => Self::DirectX,
            _ => Self::OpenGl,
        }
    }

    /// What to try when this one does not open.
    fn next(self) -> Option<&'static str> {
        match self {
            Self::OpenGl if cfg!(windows) => Some("1"),
            Self::DirectX => Some(OPAQUE),
            _ => None,
        }
    }
}

fn main() -> ExitCode {
    let drawing = Drawing::wanted();
    // Errors that happen before the window opens are shown in the chosen language too.
    i18n::set(Profile::saved_language());
    // Reopened to try DirectX, the log goes on from the first attempt.
    logging::start(drawing != Drawing::OpenGl);
    match open(drawing) {
        Ok(()) => {
            tracing::info!("closed");
            ExitCode::SUCCESS
        }
        Err(e) => {
            // Without OpenGL 2 (virtual machine, remote access, no video driver), try DirectX in a new
            // process: the system event loop was not made to start over in the same one.
            if let Some(next) = drawing.next()
                && !matches!(e, eframe::Error::AppCreation(_))
            {
                tracing::warn!("the window did not open: {e}. Reopening with DirectX ({next}).");
                match reopen(next) {
                    Ok(()) => return ExitCode::SUCCESS,
                    Err(e) => tracing::warn!("reopening: {e}"),
                }
            }
            logging::fatal(&e.to_string());
            ExitCode::FAILURE
        }
    }
}

/// A whole screen was already shown: whatever goes wrong now is not about opening the window.
pub static SHOWN: AtomicBool = AtomicBool::new(false);

/// DirectX can also give up in the middle of opening. If it was over transparency, goes on without it.
pub fn opened_again() -> bool {
    Drawing::wanted() == Drawing::DirectX && !SHOWN.load(Relaxed) && reopen(OPAQUE).is_ok()
}

fn reopen(directx: &str) -> std::io::Result<()> {
    std::process::Command::new(std::env::current_exe()?).env(DIRECTX, directx).spawn().map(drop)
}

/// Draws with DirectX instead of OpenGL.
#[cfg(windows)]
fn use_directx(options: &mut eframe::NativeOptions, transparent: bool) {
    use eframe::{egui_wgpu::WgpuSetup, wgpu};
    options.renderer = eframe::Renderer::Wgpu;
    if transparent && let WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        // Only DirectX 12, and only this way of handing over the picture, keeps the transparency.
        setup.instance_descriptor.backends = wgpu::Backends::DX12;
        setup.instance_descriptor.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
        egui_winit::NO_REDIRECTION_BITMAP.store(true, Relaxed);
    }
}

fn open(drawing: Drawing) -> eframe::Result {
    let transparent = drawing != Drawing::DirectXOpaque;
    #[cfg_attr(not(windows), expect(unused_mut))]
    let mut options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default()
            .with_title("Vozerio")
            .with_app_id("vozerio")
            // The top, the borders and the round corners are part of the design.
            .with_decorations(false)
            .with_transparent(transparent)
            .with_inner_size(theme::DESIGN)
            .with_min_inner_size(theme::SMALLEST),
        ..Default::default()
    };
    #[cfg(windows)]
    if drawing != Drawing::OpenGl {
        use_directx(&mut options, transparent);
    }
    tracing::info!("opening the window with {:?}", options.renderer);
    eframe::run_native(
        "vozerio",
        options,
        Box::new(move |cc| {
            logging::graphics(cc);
            let profile = Profile::load_default()?;
            let ctx = cc.egui_ctx.clone();
            let client = Client::start(profile.key().clone(), profile.dir(), move || ctx.request_repaint())?;
            let mut app = ui::App::new(&cc.egui_ctx, profile, Arc::new(client));
            app.opaque = !transparent;
            Ok(Box::new(app))
        }),
    )
}
