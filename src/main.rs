//! `wikicc` command line entry point.
//!
//! The binary owns only four things: reading the arguments with `clap`,
//! dispatching the `--init-config` action, handing the request to
//! [`wikicc::pipeline`] exactly once, and turning a failure into the
//! documented exit code. Everything else — the stage order, the `--strict`
//! gate, the warnings and the summary line — lives in the library, where it
//! is unit tested.
//!
//! `--interactive` is a configuration phase in front of that single run:
//! [`wikicc::Options::prepare`] reads the environment and the configuration
//! to pre-fill the editor, and the confirmed form replaces the command-line
//! slot of the request before the pipeline sees it. Because the pipeline
//! re-reads the sources and applies the same merge, the priority never
//! drifts — the editor is just another way to fill the command-line slot.
//! Leaving the editor cancels the build entirely.
//!
//! `--serve` picks the sink the single run hands its artifact to and never
//! touches the disk: the artifact is built into a [`wikicc::serve::MemoryStore`]
//! and the HTTP server answers from it, so `--format` and `--out` are
//! contradictions the binary refuses before anything is built.

use std::io;

use clap::Parser;

use wikicc::cli::Cli;
use wikicc::options::{Options, Request, Settings, validate_serve_conflicts};
use wikicc::serve::{MemoryStore, Server};
use wikicc::tui::{self, DocEntry, Outcome};
use wikicc::watch;
use wikicc::{config, pipeline, scan};

fn main() {
    let mut cli = Cli::parse();

    // `--init-config` replaces the build: it writes a default configuration
    // file and exits before any build option is derived.
    if let Some(dir) = cli.init_config.take() {
        let mut out = io::stdout();
        if let Err(error) = config::init(&dir, &mut out) {
            eprintln!("error: {error}");
            std::process::exit(error.exit_code());
        }
        return;
    }

    let interactive = cli.interactive;

    // The serve address never rides the request: it is a mode of the binary,
    // not a setting of the site. It is consumed after the first build.
    let serve = cli.serve;
    let mut request = cli.into_request();

    // The interactive editor is the configuration phase: when the user
    // confirms, the edited form takes over the command-line slot and the
    // single run below proceeds exactly as a plain build would. When the
    // user leaves, the whole build is cancelled.
    if interactive {
        match run_interactive(&request) {
            Ok(None) => return,
            Ok(Some(settings)) => request.settings = settings,
            Err(error) => {
                eprintln!("error: {error}");
                std::process::exit(error.exit_code());
            }
        }
    }

    let mut out = io::stdout();
    let mut err = io::stderr();

    // Serve mode refuses a contradictory request before anything is built:
    // there is no output format to pick and no output directory to write.
    if serve.is_some()
        && let Err(error) = validate_serve_conflicts(&request)
    {
        eprintln!("error: {error}");
        std::process::exit(error.exit_code());
    }

    // Serve mode arms the watcher before the first build: a change that lands
    // while the build runs sits in the receiver and reaches the loop, so the
    // served site never starts a second behind the folder. A watcher that
    // cannot be created is a hard error naming the folder.
    let mut armed = None;
    if let Some(addr) = serve {
        match Options::prepare(&request) {
            Ok(options) => match watch::arm(&options.normalized_input()) {
                Ok(parts) => armed = Some((addr, options, parts)),
                Err(error) => {
                    eprintln!("error: {error}");
                    std::process::exit(error.exit_code());
                }
            },
            Err(error) => {
                eprintln!("error: {error}");
                std::process::exit(error.exit_code());
            }
        }
    }

    // The first build picks the sink from the mode: the disk sink for a plain
    // build, the memory store for serve mode.
    let store = serve.map(|_| MemoryStore::new());
    let result = match &store {
        Some(store) => pipeline::run_in_memory(&request, store, &mut out, &mut err),
        None => pipeline::run(&request, &mut out, &mut err),
    };
    if let Err(error) = result {
        eprintln!("error: {error}");
        std::process::exit(error.exit_code());
    }

    // Only a site that built once is worth serving: the first build is a
    // complete artifact — in the store, not on disk — and the server starts
    // after it.
    if let Some((addr, _options, parts)) = armed {
        serve_and_wait(
            addr,
            &request,
            store.expect("serve mode has a store"),
            parts,
            &mut out,
            &mut err,
        );
    }
}

/// Start the static server over the in-memory store, then watch the input
/// folder and rebuild into the store on every relevant change until Ctrl-C.
fn serve_and_wait(
    addr: std::net::SocketAddr,
    request: &Request,
    store: MemoryStore,
    armed: (
        notify::RecommendedWatcher,
        std::sync::mpsc::Receiver<notify::Result<notify::Event>>,
    ),
    mut out: &mut dyn io::Write,
    mut err: &mut dyn io::Write,
) {
    let server = match Server::start(store.clone(), addr) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("error: {error}");
            std::process::exit(error.exit_code());
        }
    };

    // The one thing the user must know; not subject to `--quiet`.
    println!("serving {} (Ctrl-C to stop)", server.local_url());
    if !addr.ip().is_loopback() {
        eprintln!("note: serving on {addr}, reachable from the network");
    }

    if let Err(message) = watch::install_interrupt_handler() {
        eprintln!("error: {message}");
        std::process::exit(wikicc::error::EXIT_FAILURE);
    }
    if let Err(error) = watch::run(request, &store, &server, armed, &mut out, &mut err) {
        eprintln!("error: {error}");
        std::process::exit(error.exit_code());
    }
}

/// Open the interactive editor and return the form the user confirmed, or
/// `None` when the user left without building.
///
/// One merge produces the values the editor prefills with, and one scan
/// lists the documents to pick from; the run itself happens once, in the
/// caller, with the edited settings riding the command-line slot of the
/// ordinary request — including a rescan there, because the editor may have
/// changed `exclude`.
fn run_interactive(base: &Request) -> wikicc::Result<Option<Settings>> {
    let options = Options::prepare(base)?;

    let report = scan::scan_with(&options.input, &options.out, &options.exclude)?;
    let docs = report
        .docs
        .iter()
        .map(|doc| DocEntry {
            id: doc.id.clone(),
            title: doc.title.clone(),
        })
        .collect();

    Ok(match tui::run(&options, docs)? {
        Outcome::Cancelled => None,
        Outcome::Build(settings) => Some(settings),
    })
}
