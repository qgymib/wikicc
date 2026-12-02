//! `wikicc` command line entry point.
//!
//! The binary owns only four things: reading the arguments with `clap`,
//! dispatching the `--init-config` action, handing the request to
//! [`wikicc::pipeline::run`] exactly once, and turning a failure into the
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

use std::io;

use clap::Parser;

use wikicc::cli::Cli;
use wikicc::options::{Options, Request, Settings};
use wikicc::tui::{self, DocEntry, Outcome};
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

    if let Err(error) = pipeline::run(&request, &mut out, &mut err) {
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
