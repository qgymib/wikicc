//! The watch loop and its pieces.
//!
//! Under `--serve` the process stays alive after the first build. This module
//! owns the pieces of that long-lived mode that do not serve HTTP: the Ctrl-C
//! counter, the debounce and filter decisions, and the loop that rebuilds the
//! site on every relevant change. The serving itself lives in [`crate::serve`].
//!
//! The loop is thin on purpose: the serve-mode pipeline run
//! (`pipeline::run_in_memory`) already re-reads the environment and the
//! configuration and rebuilds everything on every call, and it guarantees
//! that a failing build never replaces the artifact in the store. Watching is
//! a loop around that one call.

pub mod debounce;
pub mod filter;

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use crate::error::{Error, Result};
use crate::options::Request;
use crate::pipeline;

pub use debounce::{DEBOUNCE, Debouncer, MAX_WAIT};
pub use filter::WatchFilter;

/// Exit code of a second Ctrl-C while a build is in flight.
const SECOND_INTERRUPT_EXIT: i32 = 130;

/// How often the idle wait wakes to re-check the counter.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// How long the loop waits when nothing is pending, so Ctrl-C is noticed
/// while the watcher is quiet.
const IDLE_WAIT: Duration = Duration::from_millis(250);

/// How many Ctrl-C presses have been observed since the handler was installed.
pub static INTERRUPTS: AtomicUsize = AtomicUsize::new(0);

/// Install the Ctrl-C handler that bumps [`INTERRUPTS`].
///
/// The first press lets the loop finish what it is doing; a second press
/// while the process is still busy exits with 130 at once, so an unresponsive
/// run can always be killed without pulling the task manager.
pub fn install_interrupt_handler() -> std::result::Result<(), String> {
    ctrlc::set_handler(|| {
        if INTERRUPTS.fetch_add(1, Ordering::SeqCst) >= 1 {
            std::process::exit(SECOND_INTERRUPT_EXIT);
        }
    })
    .map_err(|error| format!("cannot install the Ctrl-C handler: {error}"))
}

/// Block until at least one Ctrl-C has been observed on `counter`.
pub fn wait_for_interrupt(counter: &AtomicUsize) {
    while counter.load(Ordering::SeqCst) == 0 {
        thread::sleep(POLL_INTERVAL);
    }
}

/// Create the recursive watcher for `input`.
///
/// A watcher that cannot be created — an exhausted inotify limit, a removed
/// folder — is a hard error with an actionable message; there is no polling
/// fallback in this release.
///
/// The watcher is armed before the first build: a change that lands while the
/// build runs must reach the loop, so the served site never starts a second
/// behind the folder. The parts travel into [`run`], which owns the loop.
pub fn arm(
    input: &Path,
) -> Result<(
    RecommendedWatcher,
    std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
)> {
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |result| {
        // A failed send only means the loop is already gone.
        let _ = sender.send(result);
    })
    .map_err(|error| {
        Error::InvalidInput(format!(
            "cannot watch '{}': {error}; free up watch resources or restart",
            input.display()
        ))
    })?;
    watcher
        .watch(input, RecursiveMode::Recursive)
        .map_err(|error| {
            Error::InvalidInput(format!(
                "cannot watch '{}': {error}; make sure the folder exists and is readable",
                input.display()
            ))
        })?;
    Ok((watcher, receiver))
}

/// Run the watch loop: rebuild the site into `store` on every relevant change
/// below the input folder, while the server keeps serving that store.
///
/// Every rebuild is an ordinary serve-mode pipeline run
/// ([`pipeline::run_in_memory`]) — the same summary, the same diagnostics,
/// the same streams (`--quiet` respected). A failing rebuild prints its error
/// and a note, and leaves the previous artifact in the store: failures are
/// reported, not fatal (D5). The loop returns on the first Ctrl-C once
/// nothing is in flight; the second press inside a build exits with 130 from
/// the handler.
pub fn run(
    request: &Request,
    store: &crate::serve::MemoryStore,
    server: &crate::serve::Server,
    armed: (
        RecommendedWatcher,
        std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
    ),
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<()> {
    // The watch roots are pinned from the options resolved before the first
    // build: the pipeline re-resolves on every run, but changing `out` or an
    // `exclude` entry takes effect on the next restart (documented).
    let options = crate::options::Options::prepare(request)?;
    let input = options.normalized_input();
    let out_dir = options.normalized_out();
    let filter = WatchFilter::new(&input, &out_dir, &options.exclude);

    // The watcher was armed before the first build, so changes that landed
    // while it ran sit in the receiver and are filtered like any other event.
    let (_watcher, receiver) = armed;
    let mut debouncer = Debouncer::new();

    loop {
        let timeout = debouncer
            .deadline()
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(IDLE_WAIT);

        match receiver.recv_timeout(timeout) {
            Ok(Ok(event)) => {
                if filter.is_relevant_event(&event) {
                    debouncer.on_event(Instant::now());
                }
            }
            // A notify failure — a buffer overflow, a vanished folder — is
            // treated as "everything changed": one rebuild, the safe answer.
            Ok(Err(_)) => debouncer.on_event(Instant::now()),
            // The watcher lives for the whole loop, so this is unreachable;
            // a channel that dies ends the watch instead of spinning.
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Ok(());
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }

        // After every wake: the graceful exit (D9). The handler turns a
        // second press into an immediate exit(130).
        if INTERRUPTS.load(Ordering::SeqCst) > 0 {
            return Ok(());
        }

        if debouncer.poll(Instant::now()) {
            match pipeline::run_in_memory(request, store, out, err) {
                // A successful rebuild swaps the store and wakes every page:
                // one reload event per connected client.
                Ok(_) => server.notify_reload(),
                Err(error) => {
                    let _ = writeln!(err, "error: {error}");
                    let _ = writeln!(err, "note: the previous artifact is kept, still serving");
                }
            }
            // Between builds: a press during the build ends the loop right
            // here, once the artifact is whole again.
            if INTERRUPTS.load(Ordering::SeqCst) > 0 {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn wait_returns_once_the_counter_is_set() {
        let counter = Arc::new(AtomicUsize::new(0));
        let waiter = {
            let counter = Arc::clone(&counter);
            thread::spawn(move || wait_for_interrupt(&counter))
        };

        thread::sleep(Duration::from_millis(100));
        counter.store(1, Ordering::SeqCst);

        let start = Instant::now();
        waiter.join().expect("waiter thread should not panic");
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the wait should return right after the counter is set"
        );
    }

    #[test]
    fn a_pre_set_counter_is_answered_immediately() {
        let counter = AtomicUsize::new(1);
        let start = Instant::now();
        wait_for_interrupt(&counter);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "a pre-set counter must not wait"
        );
    }

    #[test]
    fn interrupt_counts_accumulate() {
        // Mirrors the handler arithmetic: the first press leaves the
        // counter at one without tripping the immediate exit, the second
        // press reads `>= 1` and would exit(130) in the real handler.
        let counter = AtomicUsize::new(0);
        assert_eq!(counter.fetch_add(1, Ordering::SeqCst), 0);
        assert_eq!(counter.fetch_add(1, Ordering::SeqCst), 1);
        assert_eq!(counter.load(Ordering::SeqCst), 2);
    }
}
