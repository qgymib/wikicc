//! The interactive export editor: a terminal UI over [`state::EditorState`].
//!
//! The editor opens with `--interactive` after the caller merged the command
//! line over the environment over the configuration — the on-screen defaults
//! are exactly the ones a plain build would use. The user edits the twelve
//! settings, picks the documents to export on the second page, and confirms;
//! the editor then yields the edited [`Settings`] for the command-line slot
//! of the follow-up build, so the merge priority never drifts. Leaving with
//! `Esc` builds nothing and writes nothing.
//!
//! Layers: [`state`] is the pure state machine (unit tested), [`ui`] draws
//! the state with ratatui, and this module owns the terminal — the TTY
//! guard, raw mode, the alternate screen and the crossterm event mapping.

pub mod state;
mod ui;

use std::io::{IsTerminal, stdout};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, poll, read};
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::error::{Error, Result};
use crate::options::{Options, Settings};
use state::{EditorState, Key};

pub use state::DocEntry;

/// How the editor session ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The user confirmed the form; carry the edited settings.
    Build(Settings),
    /// The user left the editor; build nothing.
    Cancelled,
}

/// Run the editor on the current terminal and return how it ended.
///
/// The function refuses to start when stdin and stdout are not attached to
/// a terminal: a raw-mode editor over a pipe is unusable, and the plain
/// build path is always there instead. On every exit path the terminal is
/// restored before the result is returned, so a panic or an error never
/// leaves the caller's shell in raw mode.
pub fn run(options: &Options, docs: Vec<DocEntry>) -> Result<Outcome> {
    if !stdout().is_terminal() {
        return Err(Error::InvalidInput(
            "interactive mode needs a terminal: stdin and stdout are not attached to one"
                .to_string(),
        ));
    }

    let mut terminal = enter()?;
    let result = drive(&mut terminal, EditorState::new(options, docs));
    restore();

    result
}

/// Put the terminal into raw mode and the alternate screen.
fn enter() -> Result<Terminal<CrosstermBackend<std::io::Stdout>>> {
    enable_raw_mode().map_err(terminal_error("cannot switch the terminal to raw mode"))?;
    let mut stdout = stdout();
    crossterm::execute!(stdout, EnterAlternateScreen)
        .map_err(terminal_error("cannot enter the alternate screen"))?;
    Terminal::new(CrosstermBackend::new(stdout))
        .map_err(terminal_error("cannot drive the terminal"))
}

/// Restore the terminal the editor changed.
fn restore() {
    let _ = disable_raw_mode();
    let _ = crossterm::execute!(stdout(), LeaveAlternateScreen);
}

fn terminal_error(message: &'static str) -> impl Fn(std::io::Error) -> Error {
    move |error| Error::InvalidInput(format!("{message}: {error}"))
}

/// The event loop: draw, wait for one event, feed the state, stop on the
/// state's request.
fn drive(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    mut state: EditorState,
) -> Result<Outcome> {
    // The dialog draws double-width text (CJK titles, the checklist), which
    // the terminal reports back over more cells than ratatui reserved. The
    // diff renderer cannot repair that when the dialog closes, so every
    // dialog transition forces a full redraw.
    let mut dialog_open = state.dialog().is_some();
    loop {
        if state.dialog().is_some() != dialog_open {
            dialog_open = state.dialog().is_some();
            terminal
                .clear()
                .map_err(terminal_error("cannot redraw the editor"))?;
        }
        ui::draw(terminal, &state).map_err(terminal_error("cannot draw the editor"))?;

        if state.is_build_requested() {
            let settings = state.build_settings().expect("a confirmed form builds");
            return Ok(Outcome::Build(settings));
        }
        if state.is_cancelled() {
            return Ok(Outcome::Cancelled);
        }

        let key = wait_for_key()?;
        if let Some(key) = key {
            state.on_key(key);
        }
    }
}

/// Wait for the next keyboard event and translate it into a [`Key`].
///
/// Resize and mouse events are ignored; a key release is ignored too (some
/// terminals report both a press and a release for one keystroke).
fn wait_for_key() -> Result<Option<Key>> {
    loop {
        if !poll(Duration::from_millis(200))
            .map_err(terminal_error("cannot watch the terminal for input"))?
        {
            continue;
        }
        let event = read().map_err(terminal_error("cannot read the terminal input"))?;
        if let Some(key) = translate(&event) {
            return Ok(Some(key));
        }
    }
}

/// Translate one terminal event into the state's vocabulary.
fn translate(event: &Event) -> Option<Key> {
    let Event::Key(event) = event else {
        return None;
    };
    if event.kind != KeyEventKind::Press {
        return None;
    }
    if event.modifiers.contains(KeyModifiers::CONTROL)
        && matches!(event.code, KeyCode::Char('c') | KeyCode::Char('d'))
    {
        return Some(Key::Esc);
    }
    match event.code {
        KeyCode::Up => Some(Key::Up),
        KeyCode::Down => Some(Key::Down),
        KeyCode::Left => Some(Key::Left),
        KeyCode::Right => Some(Key::Right),
        KeyCode::Enter => Some(Key::Enter),
        KeyCode::Esc => Some(Key::Esc),
        KeyCode::Tab => Some(Key::Tab),
        KeyCode::Backspace => Some(Key::Backspace),
        KeyCode::Char(' ') => Some(Key::Space),
        KeyCode::Char(character) => Some(Key::Char(character)),
        _ => None,
    }
}
