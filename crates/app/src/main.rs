#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(feature = "demo")]
mod demo;
mod outlines;
mod screens;
mod shape;
mod theme;
mod ui;
mod widgets;

use eframe::egui;
use vozerio_client_core::{Client, Profile};

fn main() -> eframe::Result {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .init();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Vozerio")
            .with_app_id("vozerio")
            // O topo, as bordas e os cantos redondos fazem parte do desenho.
            .with_decorations(false)
            .with_transparent(true)
            .with_inner_size(theme::DESIGN)
            .with_min_inner_size(theme::SMALLEST),
        ..Default::default()
    };
    eframe::run_native(
        "vozerio",
        options,
        Box::new(|cc| {
            let profile = Profile::load_default()?;
            let ctx = cc.egui_ctx.clone();
            let client = Client::start(profile.key().clone(), move || ctx.request_repaint())?;
            Ok(Box::new(ui::App::new(&cc.egui_ctx, profile, client)))
        }),
    )
}
