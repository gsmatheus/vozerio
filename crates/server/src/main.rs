use anyhow::{Context, Result, bail};
use std::{net::SocketAddr, path::PathBuf};
use vozerio_protocol::DEFAULT_PORT;
use vozerio_server::{Config, Limits, Server};

const HELP: &str = "Uso: vozerio-server [--bind ENDEREÇO:PORTA] [--data PASTA]

  --bind   Endereço UDP (padrão: 0.0.0.0:4720)
  --data   Pasta do banco de dados e do certificado (padrão: ./data)";

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let mut config = Config {
        bind: SocketAddr::from(([0, 0, 0, 0], DEFAULT_PORT)),
        data_dir: PathBuf::from("data"),
        limits: Limits::default(),
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bind" => {
                config.bind = args.next().context("--bind precisa de um valor")?.parse().context("--bind inválido")?
            }
            "--data" => config.data_dir = args.next().context("--data precisa de um valor")?.into(),
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            other => bail!("opção desconhecida: {other}\n\n{HELP}"),
        }
    }

    let server = Server::bind(config)?;
    tracing::info!("Vozerio ouvindo em {} (UDP)", server.local_addr()?);
    server.run(stop_signal()).await;
    Ok(())
}

/// Ctrl+C ou o SIGTERM enviado por systemd e Docker.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
