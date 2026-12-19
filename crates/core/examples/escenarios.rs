//! Situaciones reales simuladas, con la configuración de fábrica.
//!
//! `cargo run --release -p rafaga-core --example escenarios`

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

const MIB: u64 = 1024 * 1024;

struct Scenario {
    name: &'static str,
    size: u64,
    /// MB/s de cada conexión y de la línea entera.
    rate: u64,
    line: u64,
    latency: u64,
    stall: usize,
}

const SCENARIOS: [Scenario; 6] = [
    Scenario {
        name: "Servidor a 2 MB/s por conexión, 256 MB",
        size: 256 * MIB,
        rate: 2,
        line: 100,
        latency: 40,
        stall: 0,
    },
    Scenario {
        name: "Fibra 1 Gb, servidor lejano (120 ms), 512 MB",
        size: 512 * MIB,
        rate: 0,
        line: 115,
        latency: 120,
        stall: 0,
    },
    Scenario {
        name: "Fibra 1 Gb, servidor cercano (30 ms), 512 MB",
        size: 512 * MIB,
        rate: 0,
        line: 115,
        latency: 30,
        stall: 0,
    },
    Scenario {
        name: "Fibra 300 Mb (30 ms), 256 MB",
        size: 256 * MIB,
        rate: 0,
        line: 36,
        latency: 30,
        stall: 0,
    },
    Scenario {
        name: "Una conexión se atasca, 64 MB",
        size: 64 * MIB,
        rate: 0,
        line: 36,
        latency: 30,
        stall: 1,
    },
    Scenario {
        name: "Archivo pequeño lejano (120 ms), 2 MB",
        size: 2 * MIB,
        rate: 0,
        line: 36,
        latency: 120,
        stall: 0,
    },
];

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    for s in SCENARIOS {
        let data = sample(s.size as usize, 1);
        let expected = sha256(&data);
        let server = Server::start(data).await;
        server.rate.store(s.rate * MIB, Relaxed);
        server.line.store(s.line * MIB, Relaxed);
        server.latency.store(s.latency, Relaxed);
        server.stall.store(s.stall, Relaxed);
        let dir = tempfile::tempdir()?;
        let config = EngineConfig::default();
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
        let progress = Arc::new(Progress::default());
        let begin = Instant::now();
        let done = run(ctx, job, progress, tx, CancellationToken::new()).await?;
        let seconds = begin.elapsed().as_secs_f64();
        if done.sha256 != expected {
            return Err("el SHA-256 no coincide".into());
        }
        println!(
            "{:<48} {seconds:>6.2} s {:>7.1} MB/s   máx. {} conexiones",
            s.name,
            s.size as f64 / MIB as f64 / seconds,
            server.peak.load(Relaxed),
        );
    }
    Ok(())
}
