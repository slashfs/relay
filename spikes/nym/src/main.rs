#![allow(deprecated)]

mod bench;
mod blob;
mod capped;
mod client;
mod probe;
mod server;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Serve(server::ServeArgs),
    Bench(bench::BenchArgs),
    Probe(probe::ProbeArgs),
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .init();
    match Cli::parse().command {
        Command::Serve(args) => server::serve(args).await,
        Command::Bench(args) => bench::bench(args).await,
        Command::Probe(args) => probe::probe(args).await,
    }
}
