#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(feature = "demo")]
mod demo;
mod logging;
mod outlines;
mod screens;
mod shape;
mod theme;
mod ui;
mod widgets;

use std::process::ExitCode;

use eframe::egui;
use vozerio_client_core::{Client, Profile};

/// No Windows, pede o desenho por DirectX. O app liga sozinho se o OpenGL não abrir.
const DIRECTX: &str = "VOZERIO_DIRECTX";

fn main() -> ExitCode {
    let directx = cfg!(windows) && std::env::var_os(DIRECTX).is_some();
    // Reaberto para tentar o DirectX, o registro continua o da primeira tentativa.
    logging::start(directx);
    match open(directx) {
        Ok(()) => {
            tracing::info!("encerrado");
            ExitCode::SUCCESS
        }
        Err(e) => {
            // Sem OpenGL 2 (máquina virtual, acesso remoto, sem driver de vídeo), tenta DirectX num
            // processo novo: o laço de eventos do sistema não foi feito para recomeçar no mesmo.
            if cfg!(windows) && !directx && !matches!(e, eframe::Error::AppCreation(_)) {
                tracing::warn!("OpenGL não abriu: {e}. Reabrindo com DirectX.");
                match reopen() {
                    Ok(()) => return ExitCode::SUCCESS,
                    Err(e) => tracing::warn!("reabrindo: {e}"),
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
            // O topo, as bordas e os cantos redondos fazem parte do desenho.
            .with_decorations(false)
            // Com DirectX a janela não fica transparente: os cantos saem retos.
            .with_transparent(!directx)
            .with_inner_size(theme::DESIGN)
            .with_min_inner_size(theme::SMALLEST),
        ..Default::default()
    };
    tracing::info!("abrindo a janela com {:?}", options.renderer);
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
