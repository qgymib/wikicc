//! ratatui rendering of the editor state.
//!
//! Pure drawing: every value comes from [`EditorState`]'s accessors and
//! nothing here mutates anything. The layout is one header, one body and
//! one footer; the settings page draws the form rows, the documents page
//! draws the export checklist, and a failed confirm paints its message in
//! the footer. An open edit dialog draws a centered overlay on top of
//! whatever page is behind it.

use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};

use super::state::{Dialog, DialogKind, DocEntry, EditorState, Field, View};

/// Colors the editor speaks in; dark-theme safe and theme-free.
const ACCENT: Color = Color::Cyan;
const DIM: Color = Color::DarkGray;
const HIGHLIGHT: Color = Color::Yellow;
const ERROR: Color = Color::Red;
const SELECTED: Color = Color::Green;
const BUTTON: Color = Color::Blue;

/// One `[Key] info` hint segment: the bracketed key in accent, the action
/// dimmed, so the key names stand out from the passive description.
fn hint(key: &str, info: &str) -> Vec<Span<'static>> {
    vec![
        Span::styled(format!("[{key}]"), Style::default().fg(ACCENT)),
        Span::styled(format!(" {info}"), Style::default().fg(DIM)),
    ]
}

/// Join hint segments with a dimmed separator dot.
fn hint_line(segments: Vec<Vec<Span<'static>>>) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (index, segment) in segments.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" · ", Style::default().fg(DIM)));
        }
        spans.extend(segment);
    }
    Line::from(spans)
}

/// Draw one frame of the editor.
pub(super) fn draw(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    state: &EditorState,
) -> std::io::Result<()> {
    terminal.draw(|frame| draw_frame(frame, state)).map(|_| ())
}

fn draw_frame(frame: &mut Frame<'_>, state: &EditorState) {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    draw_header(frame, header, state);
    match state.view() {
        View::Settings => draw_settings(frame, body, state),
        View::Documents => draw_documents(frame, body, state),
    }
    draw_footer(frame, footer, state);
    if let Some(dialog) = state.dialog() {
        draw_dialog(frame, frame.area(), state, dialog);
    }
}

fn draw_header(frame: &mut Frame<'_>, area: Rect, state: &EditorState) {
    let page = match state.view() {
        View::Settings => "Settings",
        View::Documents => "Export documents",
    };
    let line = Line::from(vec![
        Span::styled("wikicc export ", Style::default().fg(ACCENT)),
        Span::styled(page, Style::default().add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        Span::styled("[Tab]", Style::default().fg(ACCENT)),
        Span::styled(" switch page", Style::default().fg(DIM)),
        Span::styled("  ·  ", Style::default().fg(DIM)),
        Span::styled("[Esc]", Style::default().fg(ACCENT)),
        Span::styled(" quit without building", Style::default().fg(DIM)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_settings(frame: &mut Frame<'_>, area: Rect, state: &EditorState) {
    let items: Vec<ListItem<'_>> = Field::ALL
        .iter()
        .map(|field| {
            let focused = *field == state.cursor();
            let mut spans = vec![Span::styled(
                format!("{:>14}  ", field.name()),
                Style::default().fg(if focused { HIGHLIGHT } else { Color::Gray }),
            )];
            if *field == Field::Build {
                spans.push(Span::styled(
                    "confirm and build",
                    Style::default().fg(SELECTED).add_modifier(Modifier::BOLD),
                ));
            } else {
                spans.push(Span::raw(state.value(*field)));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Build settings "),
        )
        .highlight_style(Style::default().bg(Color::DarkGray));
    let mut list_state = ListState::default();
    list_state.select(Some(state.cursor_index()));
    frame.render_stateful_widget(list, area, &mut list_state);
}

fn draw_documents(frame: &mut Frame<'_>, area: Rect, state: &EditorState) {
    let items: Vec<ListItem<'_>> = state
        .docs()
        .iter()
        .enumerate()
        .map(|(index, doc)| ListItem::new(document_line(doc, state.is_checked(index))))
        .collect();

    let empty = state.docs().is_empty();
    let title = if empty {
        " No documents found "
    } else {
        " Pick the documents to export "
    };
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(title))
        .highlight_style(Style::default().bg(Color::DarkGray));
    let mut list_state = ListState::default();
    list_state.select((!empty).then_some(state.doc_cursor()));
    frame.render_stateful_widget(list, area, &mut list_state);
}

/// One checklist row: the box, the id and the title.
fn document_line<'a>(doc: &'a DocEntry, checked: bool) -> Line<'a> {
    let box_glyph = if checked { "[x]" } else { "[ ]" };
    Line::from(vec![
        Span::styled(
            format!("{box_glyph} "),
            Style::default().fg(if checked { SELECTED } else { Color::Gray }),
        ),
        Span::styled(
            format!("{:>10}  ", doc.id),
            Style::default().fg(Color::Gray),
        ),
        Span::raw(doc.title.clone()),
    ])
}

/// The centered edit dialog overlay: a bordered block with the draft
/// editor inside and the Confirm and Cancel buttons at its bottom.
fn draw_dialog(frame: &mut Frame<'_>, area: Rect, state: &EditorState, dialog: &Dialog) {
    let items = dialog.items();
    let (width, height) = match dialog.kind {
        DialogKind::Text => (50, 7),
        DialogKind::Choice => (50, items as u16 + 7),
        DialogKind::Export => (64, (items as u16 + 7).min(area.height.saturating_sub(2))),
    };
    let frame_area = centered(area, width, height);
    if frame_area.width == 0 || frame_area.height == 0 {
        return;
    }

    frame.render_widget(Clear, frame_area);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(format!(" Edit {} ", dialog.field.name()));
    frame.render_widget(block, frame_area);
    let inner = frame_area.inner(Margin::new(1, 1));

    let [body, buttons, status] = Layout::vertical([
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);

    match dialog.kind {
        DialogKind::Text => draw_text_dialog(frame, body, dialog),
        DialogKind::Choice => draw_choice_dialog(frame, body, dialog),
        DialogKind::Export => draw_export_dialog(frame, body, state, dialog),
    }
    draw_buttons(frame, buttons, dialog);
    draw_dialog_status(frame, status, dialog);
}

fn draw_text_dialog(frame: &mut Frame<'_>, area: Rect, dialog: &Dialog) {
    let line = Line::from(Span::styled(
        format!("> {}▌", dialog.text),
        Style::default().fg(ACCENT),
    ));
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_choice_dialog(frame: &mut Frame<'_>, area: Rect, dialog: &Dialog) {
    let items: Vec<ListItem<'_>> = dialog
        .options
        .iter()
        .enumerate()
        .map(|(index, option)| {
            let picked = index == dialog.choice;
            let marker = if picked { "* " } else { "  " };
            let style = if picked {
                Style::default().fg(SELECTED)
            } else {
                Style::default().fg(Color::Gray)
            };
            ListItem::new(Line::from(vec![
                Span::styled(marker, style),
                Span::styled(option.clone(), style),
            ]))
        })
        .collect();
    let list = List::new(items).highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    );
    let mut list_state = ListState::default();
    list_state.select(Some(dialog.row));
    frame.render_stateful_widget(list, area, &mut list_state);
}

fn draw_export_dialog(frame: &mut Frame<'_>, area: Rect, state: &EditorState, dialog: &Dialog) {
    let items: Vec<ListItem<'_>> = state
        .docs()
        .iter()
        .enumerate()
        .map(|(index, doc)| {
            let checked = dialog.is_checked(index);
            let box_glyph = if checked { "[x]" } else { "[ ]" };
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{box_glyph} "),
                    Style::default().fg(if checked { SELECTED } else { Color::Gray }),
                ),
                Span::styled(
                    format!("{:>10}  ", doc.id),
                    Style::default().fg(Color::Gray),
                ),
                Span::raw(doc.title.clone()),
            ]))
        })
        .collect();
    let list = List::new(items).highlight_style(Style::default().bg(Color::DarkGray));
    let mut list_state = ListState::default();
    list_state.select(Some(dialog.row.min(dialog.checked.len().saturating_sub(1))));
    frame.render_stateful_widget(list, area, &mut list_state);
}

/// The Confirm and Cancel buttons, focused button highlighted.
fn draw_buttons(frame: &mut Frame<'_>, area: Rect, dialog: &Dialog) {
    let confirm_focused = dialog.row == dialog.confirm_row();
    let cancel_focused = dialog.row == dialog.cancel_row();
    let button_style = |focused: bool| {
        if focused {
            Style::default()
                .fg(Color::Black)
                .bg(BUTTON)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        }
    };
    // Right-aligned like a GUI dialog, one space off the border.
    let buttons_width = 9 + 4 + 8; // " Confirm " + gap + " Cancel "
    let padding = " ".repeat((area.width as usize).saturating_sub(buttons_width + 1));
    let line = Line::from(vec![
        Span::raw(padding),
        Span::styled(" Confirm ", button_style(confirm_focused)),
        Span::raw("    "),
        Span::styled(" Cancel ", button_style(cancel_focused)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_dialog_status(frame: &mut Frame<'_>, area: Rect, dialog: &Dialog) {
    let line = match dialog.error.as_deref() {
        Some(message) => Line::from(Span::styled(message, Style::default().fg(ERROR))),
        None => match dialog.kind {
            DialogKind::Text => hint_line(vec![
                vec![Span::styled("type to edit", Style::default().fg(DIM))],
                hint("Enter", "confirm"),
                hint("Esc", "cancel"),
            ]),
            DialogKind::Choice => hint_line(vec![
                hint("Up/Down", "pick"),
                hint("Enter", "apply"),
                hint("Esc", "cancel"),
            ]),
            DialogKind::Export => hint_line(vec![
                hint("Up/Down", "move"),
                hint("Space", "toggle"),
                hint("Esc", "cancel"),
            ]),
        },
    };
    frame.render_widget(Paragraph::new(line), area);
}

fn draw_footer(frame: &mut Frame<'_>, area: Rect, state: &EditorState) {
    let line = match (state.error(), state.view()) {
        (Some(message), _) => Line::from(Span::styled(message, Style::default().fg(ERROR))),
        (None, View::Settings) => hint_line(vec![
            hint("Up/Down", "move"),
            hint("Enter", "edit in a dialog"),
            hint("Tab", "documents"),
            hint("Esc", "quit"),
        ]),
        (None, View::Documents) => hint_line(vec![
            hint("Up/Down", "move"),
            hint("Space", "pick"),
            hint("Tab", "settings"),
            hint("Esc", "quit without building"),
        ]),
    };
    frame.render_widget(Paragraph::new(line), area);
}

/// A rectangle centered in `area`, clipped to fit it.
fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    Rect {
        x,
        y,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::super::state::Key;
    use super::*;
    use crate::options::{Language, Options, OutputFormat, Request, Settings};

    /// Options whose every field carries a known value, mirroring the
    /// state-machine fixture.
    fn options() -> Options {
        Options::resolve(
            &Request {
                input: PathBuf::from("docs"),
                settings: Settings {
                    out: Some(PathBuf::from("build")),
                    format: Some(OutputFormat::Pages),
                    title: Some("Handbook".to_string()),
                    strict: Some(true),
                    home: Some("intro.md".to_string()),
                    exclude: Some(vec!["drafts".to_string()]),
                    favicon: Some("icon.png".to_string()),
                    password: Some("secret".to_string()),
                    jobs: Some(4),
                    language: Some(Language::Zh),
                    export: Some(vec![]),
                    export_depth: Some(2),
                },
                force: false,
                quiet: false,
            },
            &Settings::default(),
            &Settings::default(),
        )
        .expect("the options resolve")
    }

    fn state() -> EditorState {
        EditorState::new(
            &options(),
            vec![DocEntry {
                id: "intro.md".to_string(),
                title: "Intro".to_string(),
            }],
        )
    }

    fn render(state: &EditorState) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(100, 24)).expect("backend builds");
        terminal
            .draw(|frame| draw_frame(frame, state))
            .expect("frame draws");
        terminal
    }

    /// The flattened text of one buffer row.
    fn row_text(terminal: &Terminal<TestBackend>, y: u16) -> String {
        let buffer = terminal.backend().buffer();
        (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol().to_string())
            .collect()
    }

    /// The bracketed key tokens rendered in the accent color on one row.
    fn accent_tokens(terminal: &Terminal<TestBackend>, y: u16) -> Vec<String> {
        let buffer = terminal.backend().buffer();
        let mut tokens = Vec::new();
        let mut current = String::new();
        for x in 0..buffer.area.width {
            let cell = &buffer[(x, y)];
            if cell.style().fg == Some(ACCENT) {
                current.push_str(cell.symbol());
            } else if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        }
        if !current.is_empty() {
            tokens.push(current);
        }
        tokens
    }

    #[test]
    fn the_settings_footer_marks_keys_in_brackets_and_accent() {
        let terminal = render(&state());
        let footer = 23;
        let text = row_text(&terminal, footer);
        for token in [
            "[Up/Down] move",
            "[Enter] edit in a dialog",
            "[Tab] documents",
            "[Esc] quit",
        ] {
            assert!(text.contains(token), "missing `{token}` in `{text}`");
        }
        let keys = accent_tokens(&terminal, footer);
        for key in ["[Up/Down]", "[Enter]", "[Tab]", "[Esc]"] {
            assert!(keys.contains(&key.to_string()), "keys: {keys:?}");
        }
    }

    #[test]
    fn the_documents_footer_marks_keys_in_brackets_and_accent() {
        let mut state = state();
        state.on_key(Key::Tab);
        let terminal = render(&state);
        let footer = 23;
        let text = row_text(&terminal, footer);
        for token in [
            "[Up/Down] move",
            "[Space] pick",
            "[Tab] settings",
            "[Esc] quit without building",
        ] {
            assert!(text.contains(token), "missing `{token}` in `{text}`");
        }
        let keys = accent_tokens(&terminal, footer);
        for key in ["[Up/Down]", "[Space]", "[Tab]", "[Esc]"] {
            assert!(keys.contains(&key.to_string()), "keys: {keys:?}");
        }
    }

    #[test]
    fn the_header_marks_keys_in_brackets_and_accent() {
        let terminal = render(&state());
        let text = row_text(&terminal, 0);
        assert!(text.contains("[Tab] switch page"), "header: `{text}`");
        assert!(
            text.contains("[Esc] quit without building"),
            "header: `{text}`"
        );
        let keys = accent_tokens(&terminal, 0);
        assert!(keys.contains(&"[Tab]".to_string()), "keys: {keys:?}");
        assert!(keys.contains(&"[Esc]".to_string()), "keys: {keys:?}");
    }

    #[test]
    fn the_text_dialog_status_marks_keys_in_brackets_and_accent() {
        let mut state = state();
        state.on_key(Key::Enter);
        assert!(state.dialog().is_some(), "enter opens a dialog");
        let terminal = render(&state);
        // The dialog is centered; its status row sits inside the overlay.
        let status = (0..24)
            .map(|y| row_text(&terminal, y))
            .find(|row| row.contains("[Enter] confirm"))
            .expect("the dialog status carries the bracketed hints");
        assert!(status.contains("[Esc] cancel"), "status: `{status}`");
        let keys_row = (0..24)
            .find(|y| accent_tokens(&terminal, *y).contains(&"[Enter]".to_string()))
            .expect("the dialog status highlights the key tokens");
        let keys = accent_tokens(&terminal, keys_row);
        assert!(keys.contains(&"[Esc]".to_string()), "keys: {keys:?}");
    }
}
