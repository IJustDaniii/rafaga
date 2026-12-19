//! Compara 1, 4, 8 y 16 conexiones contra un servidor local.
//!
//! `cargo run --release -p rafaga-core --example banco`

#[path = "../tests/common/mod.rs"]
mod common;

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::Instant;

use common::{sample, sha256, Server};
use rafaga_core::raw::{run, EngineContext};
use rafaga_core::{
    build_client, Destination, EngineConfig, Job, Progress, RateLimiter, RequestHeaders,
};
use tokio_util::sync::CancellationToken;

const MIB: usize = 1024 * 1024;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    scenario("128 MB, servidor limitado a 8 MB/s por conexión", 128, 8).await?;
    scenario(
        "1024 MB, sin límite (techo del motor en esta máquina)",
        1024,
        0,
    )
    .await
}

async fn scenario(
    title: &str,
    size_mib: usize,
    rate_mib: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let data = sample(size_mib * MIB, 1);
    let expected = sha256(&data);
    let server = Server::start(data).await;
    server.rate.store(rate_mib * MIB as u64, Relaxed);
    println!(
        "\n{title}\n{:>10} {:>9} {:>10} {:>8}",
        "conexiones", "tiempo", "MB/s", "mejora"
    );
    let mut base = None;
    for connections in [1, 4, 8, 16] {
        let dir = tempfile::tempdir()?;
        let config = EngineConfig {
            connections,
            auto_connections: false,
            ..Default::default()
        };
        let ctx = EngineContext {
            client: build_client(&config)?,
            config,
            limiter: Arc::new(RateLimiter::new(0)),
        };
        let job = Job {
            url: server.url("banco.bin").parse()?,
            headers: RequestHeaders::default(),
            destination: Destination {
                default: dir.path().into(),
                ..Default::default()
            },
            target: None,
        };
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let begin = Instant::now();
        let done = run(
            ctx,
            job,
            Arc::new(Progress::default()),
            tx,
            CancellationToken::new(),
        )
        .await?;
        let seconds = begin.elapsed().as_secs_f64();
        if done.sha256 != expected {
            return Err("el SHA-256 no coincide".into());
        }
        let first = *base.get_or_insert(seconds);
        println!(
            "{connections:>10} {seconds:>7.2} s {:>10.1} {:>7.1}x",
            size_mib as f64 / seconds,
            first / seconds
        );
    }
    Ok(())
}
