//! A log callback that re-enters the environment lifecycle (`destroy`, `get_instance`,
//! `get_existing_instance`) on the thread that is running it gets `CloseInCall`, never a hang
//! (native refuses the re-entry; the SDK must not block on its own singleton lock first).
//!
//! Its own test binary: a regression would leave the singleton lock held forever, which would hang
//! every later test in the same process.

use serial_test::serial;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use sz_rust_sdk::helpers::ExampleEnvironment;
use sz_rust_sdk::prelude::*;

/// Long enough for an environment destroy; a hang never finishes.
const HANG_GUARD: Duration = Duration::from_secs(30);

fn logging() -> Box<dyn SzLogging> {
    SzEnvironmentCore::new("sz-reentry-test", "{}")
        .and_then(|env| env.get_logging())
        .expect("get_logging")
}

/// Runs `work` on its own thread and fails the test if it has not finished within [`HANG_GUARD`].
fn without_hang<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.recv_timeout(HANG_GUARD)
        .expect("hung: the re-entrant call blocked instead of returning CloseInCall")
}

/// The first result a callback recorded on the lifecycle thread.
type Seen = Arc<Mutex<Option<SzResult<()>>>>;

/// `destroy()` from a log callback while this thread runs `SzEnvironment_init` (the window where
/// native delivers records on the lifecycle thread: an init logs there at TRACE; a destroy delivers
/// no records to callbacks, measured with a TRACE registration and an open session).
#[test]
#[serial]
fn destroy_from_log_callback_during_init_is_close_in_call() {
    let seen = without_hang(|| {
        let seen: Seen = Arc::default();
        let initializer: Arc<Mutex<Option<thread::ThreadId>>> = Arc::default();
        let (sink, armed) = (Arc::clone(&seen), Arc::clone(&initializer));
        // Not destroyed, so `destroy()` goes past its already-destroyed shortcut.
        let other = SzEnvironmentCore::new("sz-reentry-other", "{}").expect("new");
        let registration = logging()
            .register(SzLogLevel::Trace, move |_record| {
                if *armed.lock().unwrap() != Some(thread::current().id()) {
                    return;
                }
                let mut slot = sink.lock().unwrap();
                if slot.is_none() {
                    *slot = Some(other.destroy());
                }
            })
            .expect("register");
        // Configuring the default level first makes native keep it (init would otherwise set ERROR),
        // so the init below logs at TRACE.
        logging()
            .set_default_log_level(SzLogLevel::Trace)
            .expect("level");
        *initializer.lock().unwrap() = Some(thread::current().id());
        let env = ExampleEnvironment::initialize("sz-reentry-destroy").expect("initialize");
        *initializer.lock().unwrap() = None;
        drop(registration);
        ExampleEnvironment::cleanup(env).expect("cleanup");
        seen.lock().unwrap().take()
    });
    let inner = seen.expect("init logged on its own thread (TRACE), so the callback ran");
    assert!(
        matches!(inner, Err(SzError::CloseInCall(_))),
        "a destroy from a callback during init: {inner:?}"
    );
}

#[test]
#[serial]
fn get_instance_from_log_callback_during_init_is_close_in_call() {
    let seen = without_hang(|| {
        let seen: Seen = Arc::default();
        let initializer: Arc<Mutex<Option<thread::ThreadId>>> = Arc::default();
        let (sink, armed) = (Arc::clone(&seen), Arc::clone(&initializer));
        let registration = logging()
            .register(SzLogLevel::Trace, move |_record| {
                if *armed.lock().unwrap() != Some(thread::current().id()) {
                    return;
                }
                let mut slot = sink.lock().unwrap();
                if slot.is_none() {
                    *slot = Some(SzEnvironmentCore::get_existing_instance().map(drop));
                }
            })
            .expect("register");
        // Configuring the default level first makes native keep it (init would otherwise set ERROR),
        // so the init below logs at TRACE.
        logging()
            .set_default_log_level(SzLogLevel::Trace)
            .expect("level");
        *initializer.lock().unwrap() = Some(thread::current().id());
        let env = ExampleEnvironment::initialize("sz-reentry-init").expect("initialize");
        *initializer.lock().unwrap() = None;
        drop(registration);
        ExampleEnvironment::cleanup(env).expect("cleanup");
        seen.lock().unwrap().take()
    });
    let inner = seen.expect("init logged on its own thread (TRACE), so the callback ran");
    assert!(
        matches!(inner, Err(SzError::CloseInCall(_))),
        "a lifecycle call from a callback during init: {inner:?}"
    );
}
