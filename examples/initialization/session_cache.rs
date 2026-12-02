//! Session cache for a farm process (v5 F3)
//!
//! A REST farm or Lambda process can be asked for any repository. `SzSessionCache` opens a
//! repository's session on its first request, hands every later request the same session, and
//! sheds idle ones: at `PIPELINE.MAX_CONCURRENT_SESSIONS` it closes the least recently used idle
//! session, and `trim_idle()` closes those unused longer than the idle limit.
//!
//! Run with: cargo run --example session_cache
//!
//! Four request threads each serve requests round-robin across three repositories, then the
//! service's timer trims the idle sessions.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use sz_rust_sdk::helpers::{ExampleEnvironment, test_repo_settings};
use sz_rust_sdk::prelude::*;

const REPOSITORIES: [&str; 3] = ["cache-customers", "cache-watchlist", "cache-vendors"];
const THREADS: usize = 4;
const REQUESTS_PER_THREAD: usize = 30;
const IDLE: Duration = Duration::from_millis(200);
const DATA_SOURCE: &str = "TEST";

fn main() -> SzResult<()> {
    println!("=== SzSessionCache: sessions on demand ===\n");
    let env = ExampleEnvironment::initialize("session-cache")?;

    // The settings provider reads a repository's settings (credentials included) from the
    // service's own registry; here, an in-memory repository per name. The cache stores none.
    let cache = SzSessionCache::new(
        Arc::clone(&env),
        |repository: &str| Ok(test_repo_settings(repository)),
        IDLE,
    );

    // Admin step: give each new repository a config with the example's data source.
    for repository in REPOSITORIES {
        register_config(&env, &*cache.get(repository)?)?;
    }

    thread::scope(|scope| -> SzResult<()> {
        let workers: Vec<_> = (0..THREADS)
            .map(|worker| {
                let cache = &cache;
                scope.spawn(move || serve_requests(cache, worker))
            })
            .collect();
        for worker in workers {
            let (worker, elapsed) = worker.join().expect("request thread panicked")?;
            println!(
                "  thread {worker}: {REQUESTS_PER_THREAD} requests in {elapsed:?} ({:.0} req/s)",
                REQUESTS_PER_THREAD as f64 / elapsed.as_secs_f64()
            );
        }
        Ok(())
    })?;
    println!("\nOpen sessions after the requests: {}", cache.len());

    // The service's timer: nothing is used past the idle limit, so every session closes.
    thread::sleep(IDLE * 2);
    let closed = cache.trim_idle()?;
    println!(
        "trim_idle closed {closed} idle sessions; open now: {}",
        cache.len()
    );

    drop(cache);
    ExampleEnvironment::cleanup(env)?;
    println!("\n=== Done ===");
    Ok(())
}

/// One request thread: each request gets its repository's session from the cache, holds it while
/// it uses the engine, and adds one record.
fn serve_requests(cache: &SzSessionCache, worker: usize) -> SzResult<(usize, Duration)> {
    let start = Instant::now();
    for request in 0..REQUESTS_PER_THREAD {
        let repository = REPOSITORIES[(worker + request) % REPOSITORIES.len()];
        let session = cache.get(repository)?; // held while the engine is in use
        let engine = session.get_engine()?;
        let record = format!(r#"{{"NAME_FULL": "Customer {worker}-{request}"}}"#);
        engine.add_record(DATA_SOURCE, &format!("{worker}-{request}"), &record, None)?;
    }
    Ok((worker, start.elapsed()))
}

/// Registers a config with the example's data source as the repository's default when it has
/// none, and activates it in the session.
fn register_config(env: &SzEnvironmentCore, session: &SzSessionCore) -> SzResult<()> {
    let config_mgr = session.get_config_manager()?;
    if config_mgr.get_default_config_id()? != 0 {
        return Ok(());
    }
    let config = env.create_config()?;
    config.register_data_source(DATA_SOURCE)?;
    let config_id = config_mgr.register_config(&config.export()?, Some("session cache example"))?;
    config_mgr.set_default_config_id(config_id)?;
    session.reinitialize(config_id)
}
