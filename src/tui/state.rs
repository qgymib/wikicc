//! Pure state machine of the interactive export editor.
//!
//! The editor is split along the repository's pure/view line: this module
//! owns every rule the interaction follows — the field order, the key
//! reactions, the dialog editing, the document selection and the shape
//! checks the confirm action applies — without touching a terminal, so all
//! of it is unit tested. The terminal layer ([`super`]) translates
//! crossterm events into [`Key`] values and the ratatui layer
//! ([`super::ui`]) draws whatever this state describes.
//!
//! Editing never happens in place: activating a form row opens a dialog
//! that carries a draft of the value, a Confirm and a Cancel button, and
//! only the confirm writes the draft back. The editor starts from fully
//! resolved [`Options`]: the caller merged the command line over the
//! environment over the configuration before opening the editor, so the
//! defaults on screen are exactly the ones a plain build would use.
//! Confirming produces a [`Settings`] value for the command-line slot of a
//! fresh [`crate::options::Request`], which keeps the merge priority with
//! zero semantic drift.

use std::path::PathBuf;

use crate::options::{Language, Options, OutputFormat, Settings};

/// A document the editor offers for selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocEntry {
    /// The scanned document id (`guide/intro.md`).
    pub id: String,
    /// The document title as the payload would carry it.
    pub title: String,
}

/// The keys the state reacts to; the terminal layer maps real events here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Space,
    Backspace,
    Char(char),
    Tab,
    Esc,
}

/// Which page the editor shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    /// The twelve settings.
    Settings,
    /// The scanned documents to pick for the export list.
    Documents,
}

/// One row of the settings form, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Out,
    Format,
    Title,
    Strict,
    Home,
    Exclude,
    Favicon,
    Password,
    Jobs,
    Language,
    Export,
    ExportDepth,
    /// The confirm action: the last row of the form.
    Build,
}

impl Field {
    /// Every row, first to last.
    pub const ALL: [Field; 13] = [
        Field::Out,
        Field::Format,
        Field::Title,
        Field::Strict,
        Field::Home,
        Field::Exclude,
        Field::Favicon,
        Field::Password,
        Field::Jobs,
        Field::Language,
        Field::Export,
        Field::ExportDepth,
        Field::Build,
    ];

    /// The row's name as the form shows it.
    pub fn name(self) -> &'static str {
        match self {
            Field::Out => "out",
            Field::Format => "format",
            Field::Title => "title",
            Field::Strict => "strict",
            Field::Home => "home",
            Field::Exclude => "exclude",
            Field::Favicon => "favicon",
            Field::Password => "password",
            Field::Jobs => "jobs",
            Field::Language => "language",
            Field::Export => "export",
            Field::ExportDepth => "export-depth",
            Field::Build => "Build & export",
        }
    }
}

/// What shape of dialog a field opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    /// A free-text input (`out`, `title`, `home`, `exclude`, `favicon`,
    /// `password`, `jobs`, `export-depth`).
    Text,
    /// One option picked from a list (`format`, `language`, `strict`).
    Choice,
    /// A checklist over every scanned document (`export`).
    Export,
}

/// The open edit dialog: a draft of one field plus its Confirm and Cancel
/// buttons. Pure data; the terminal layer never reads it directly.
///
/// The cursor walks `items` rows first (a list selection or a checklist
/// entry; zero rows for a text input) and then the two buttons —
/// [`Dialog::CONFIRM_ROW`] and [`Dialog::CANCEL_ROW`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    /// The field the dialog edits.
    pub field: Field,
    /// The shape of the editor inside the dialog.
    pub kind: DialogKind,
    /// The text draft (a [`DialogKind::Text`] dialog).
    pub text: String,
    /// The options a [`DialogKind::Choice`] dialog offers.
    pub options: Vec<String>,
    /// The option a [`DialogKind::Choice`] dialog has picked.
    pub choice: usize,
    /// The checklist draft of an [`DialogKind::Export`] dialog, aligned
    /// with the scanned documents.
    pub checked: Vec<bool>,
    /// The focused row: an item index, then the two buttons.
    pub row: usize,
    /// The message a failed confirm produced, shown inside the dialog.
    pub error: Option<String>,
}

impl Dialog {
    /// The row of the Confirm button: right below the items.
    pub fn confirm_row(&self) -> usize {
        self.items()
    }

    /// The row of the Cancel button: right below Confirm.
    pub fn cancel_row(&self) -> usize {
        self.items() + 1
    }

    /// How many item rows the dialog carries before its buttons.
    pub fn items(&self) -> usize {
        match self.kind {
            DialogKind::Text => 0,
            DialogKind::Choice => self.options.len(),
            DialogKind::Export => self.checked.len(),
        }
    }

    /// Whether the cursor sits on one of the two buttons.
    pub fn on_button(&self) -> bool {
        self.row >= self.items()
    }

    /// The checklist draft state of one document row.
    pub fn is_checked(&self, index: usize) -> bool {
        self.checked.get(index).copied().unwrap_or(false)
    }
}

/// The whole editor state: the form values, the selection, the cursor and
/// the open dialog, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorState {
    view: View,
    cursor: usize,
    out: String,
    format: usize,
    title: String,
    strict: bool,
    home: String,
    exclude: String,
    favicon: String,
    password: String,
    jobs: String,
    language: usize,
    export: String,
    export_depth: String,
    docs: Vec<DocEntry>,
    checked: Vec<bool>,
    doc_cursor: usize,
    dialog: Option<Dialog>,
    error: Option<String>,
    build_requested: bool,
    cancelled: bool,
}

impl EditorState {
    /// Open the editor on the resolved options, with the scanned documents
    /// offered for selection. An `export` entry that names a scanned
    /// document pre-checks it; entries that name nothing stay in the list
    /// until the selection is rebuilt. A silent `export` — the default —
    /// means a full export, so every document starts checked.
    pub fn new(options: &Options, docs: Vec<DocEntry>) -> Self {
        let full_export = options.export.is_empty();
        let checked = docs
            .iter()
            .map(|doc| full_export || options.export.iter().any(|entry| names(entry, &doc.id)))
            .collect();
        Self {
            view: View::Settings,
            cursor: 0,
            out: options.out.to_string_lossy().into_owned(),
            format: OutputFormat::ALL
                .iter()
                .position(|format| *format == options.format)
                .unwrap_or(0),
            title: options.title.clone(),
            strict: options.strict,
            home: options.home.clone().unwrap_or_default(),
            exclude: options.exclude.join(", "),
            favicon: options.favicon.clone().unwrap_or_default(),
            password: options.password.clone().unwrap_or_default(),
            jobs: options
                .jobs
                .map(|jobs| jobs.to_string())
                .unwrap_or_default(),
            language: options
                .language
                .map(|language| {
                    Language::ALL
                        .iter()
                        .position(|item| *item == language)
                        .unwrap_or(0)
                })
                .unwrap_or(0),
            export: options.export.join(", "),
            export_depth: options.export_depth.to_string(),
            docs,
            checked,
            doc_cursor: 0,
            dialog: None,
            error: None,
            build_requested: false,
            cancelled: false,
        }
    }

    /// React to one key; the editor never panics on any input. While a
    /// dialog is open every key is routed to it and the pages behind it
    /// stay frozen.
    pub fn on_key(&mut self, key: Key) {
        self.error = None;
        if self.dialog.is_some() {
            self.on_dialog_key(key);
            return;
        }
        match self.view {
            View::Settings => self.on_settings_key(key),
            View::Documents => self.on_documents_key(key),
        }
    }

    fn on_settings_key(&mut self, key: Key) {
        match key {
            Key::Esc => self.cancel(),
            Key::Up => {
                self.cursor = self.cursor.saturating_sub(1);
            }
            Key::Down => {
                if self.cursor + 1 < Field::ALL.len() {
                    self.cursor += 1;
                }
            }
            Key::Tab => self.view = View::Documents,
            Key::Enter | Key::Space => self.activate_field(),
            _ => {}
        }
    }

    fn on_documents_key(&mut self, key: Key) {
        match key {
            Key::Esc => self.cancel(),
            Key::Up => {
                self.doc_cursor = self.doc_cursor.saturating_sub(1);
            }
            Key::Down => {
                if self.doc_cursor + 1 < self.docs.len() {
                    self.doc_cursor += 1;
                }
            }
            Key::Tab => self.view = View::Settings,
            Key::Enter | Key::Space => self.toggle_document(),
            _ => {}
        }
    }

    /// The action the focused row carries: the Build row attempts the
    /// build, every other row opens its edit dialog.
    fn activate_field(&mut self) {
        match Field::ALL[self.cursor] {
            Field::Build => self.confirm(),
            field => self.open_dialog(field),
        }
    }

    /// Open the edit dialog of `field` with a fresh draft of its value.
    fn open_dialog(&mut self, field: Field) {
        let dialog = match field {
            Field::Out => Dialog {
                field,
                kind: DialogKind::Text,
                text: self.out.clone(),
                options: Vec::new(),
                choice: 0,
                checked: Vec::new(),
                row: 0,
                error: None,
            },
            Field::Title => Dialog {
                field,
                kind: DialogKind::Text,
                text: self.title.clone(),
                options: Vec::new(),
                choice: 0,
                checked: Vec::new(),
                row: 0,
                error: None,
            },
            Field::Home => Dialog {
                field,
                kind: DialogKind::Text,
                text: self.home.clone(),
                options: Vec::new(),
                choice: 0,
                checked: Vec::new(),
                row: 0,
                error: None,
            },
            Field::Exclude => Dialog {
                field,
                kind: DialogKind::Text,
                text: self.exclude.clone(),
                options: Vec::new(),
                choice: 0,
                checked: Vec::new(),
                row: 0,
                error: None,
            },
            Field::Favicon => Dialog {
                field,
                kind: DialogKind::Text,
                text: self.favicon.clone(),
                options: Vec::new(),
                choice: 0,
                checked: Vec::new(),
                row: 0,
                error: None,
            },
            Field::Password => Dialog {
                field,
                kind: DialogKind::Text,
                text: self.password.clone(),
                options: Vec::new(),
                choice: 0,
                checked: Vec::new(),
                row: 0,
                error: None,
            },
            Field::Jobs => Dialog {
                field,
                kind: DialogKind::Text,
                text: self.jobs.clone(),
                options: Vec::new(),
                choice: 0,
                checked: Vec::new(),
                row: 0,
                error: None,
            },
            Field::ExportDepth => Dialog {
                field,
                kind: DialogKind::Text,
                text: self.export_depth.clone(),
                options: Vec::new(),
                choice: 0,
                checked: Vec::new(),
                row: 0,
                error: None,
            },
            Field::Format => Dialog {
                field,
                kind: DialogKind::Choice,
                text: String::new(),
                options: OutputFormat::ALL
                    .iter()
                    .map(|format| format.as_str().to_string())
                    .collect(),
                choice: self.format,
                checked: Vec::new(),
                row: 0,
                error: None,
            },
            Field::Language => Dialog {
                field,
                kind: DialogKind::Choice,
                text: String::new(),
                options: Language::ALL
                    .iter()
                    .map(|language| language.as_str().to_string())
                    .collect(),
                choice: self.language,
                checked: Vec::new(),
                row: 0,
                error: None,
            },
            Field::Strict => Dialog {
                field,
                kind: DialogKind::Choice,
                text: String::new(),
                options: vec!["true".to_string(), "false".to_string()],
                choice: usize::from(!self.strict),
                checked: Vec::new(),
                row: 0,
                error: None,
            },
            Field::Export => Dialog {
                field,
                kind: DialogKind::Export,
                text: String::new(),
                options: Vec::new(),
                choice: 0,
                checked: self.checked.clone(),
                row: 0,
                error: None,
            },
            Field::Build => return,
        };
        self.dialog = Some(dialog);
    }

    /// Route one key into the open dialog.
    fn on_dialog_key(&mut self, key: Key) {
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        let last_row = dialog.cancel_row();
        match key {
            Key::Esc => self.dialog = None,
            Key::Up => dialog.row = dialog.row.saturating_sub(1),
            Key::Down => {
                if dialog.row < last_row {
                    dialog.row += 1;
                }
            }
            Key::Left | Key::Right => {
                if dialog.on_button() {
                    dialog.row = dialog.confirm_row() + dialog.cancel_row() - dialog.row;
                }
            }
            Key::Enter => self.activate_dialog(),
            Key::Space => self.activate_space(),
            Key::Backspace => {
                if dialog.kind == DialogKind::Text {
                    dialog.text.pop();
                }
            }
            Key::Char(character) => {
                if dialog.kind == DialogKind::Text {
                    dialog.text.push(character);
                }
            }
            Key::Tab => {}
        }
    }

    /// Space inside a dialog: picks the focused list option without
    /// applying it, or toggles the focused checklist row. It never closes
    /// the dialog — only Confirm, Cancel and Esc do.
    fn activate_space(&mut self) {
        let Some(dialog) = self.dialog.as_ref() else {
            return;
        };
        if dialog.row >= dialog.items() {
            return;
        }
        match dialog.kind {
            DialogKind::Choice => {
                let pick = dialog.row;
                if let Some(dialog) = self.dialog.as_mut() {
                    dialog.choice = pick;
                }
            }
            DialogKind::Export => {
                if let Some(dialog) = self.dialog.as_mut()
                    && let Some(flag) = dialog.checked.get_mut(dialog.row)
                {
                    *flag = !*flag;
                }
            }
            DialogKind::Text => {}
        }
    }

    /// The action the focused dialog row carries: items are picked or
    /// toggled, the buttons confirm or cancel.
    fn activate_dialog(&mut self) {
        let Some(dialog) = self.dialog.as_ref() else {
            return;
        };
        if dialog.row < dialog.items() {
            match dialog.kind {
                DialogKind::Text => {}
                DialogKind::Choice => {
                    let field = dialog.field;
                    let pick = dialog.row;
                    self.apply_choice(field, pick);
                    self.dialog = None;
                }
                DialogKind::Export => {
                    if let Some(dialog) = self.dialog.as_mut() {
                        let flag = dialog.checked.get_mut(dialog.row);
                        if let Some(flag) = flag {
                            *flag = !*flag;
                        }
                    }
                }
            }
            return;
        }
        if dialog.row == dialog.confirm_row() {
            self.confirm_dialog();
        } else {
            self.dialog = None;
        }
    }

    /// Write a picked list option back to its field and close the dialog.
    fn apply_choice(&mut self, field: Field, pick: usize) {
        match field {
            Field::Format => self.format = pick,
            Field::Language => self.language = pick,
            Field::Strict => self.strict = pick == 0,
            _ => {}
        }
        if let Some(dialog) = self.dialog.as_mut() {
            dialog.choice = pick;
        }
    }

    /// Apply the dialog draft: text goes through its shape checks, the
    /// export checklist rebuilds the list in scan order. A failure is
    /// shown inside the dialog and the dialog stays open.
    fn confirm_dialog(&mut self) {
        let Some(dialog) = self.dialog.as_ref() else {
            return;
        };
        match dialog.kind {
            DialogKind::Text => {
                let field = dialog.field;
                let text = dialog.text.clone();
                if let Err(message) = validate_text(field, &text) {
                    if let Some(dialog) = self.dialog.as_mut() {
                        dialog.error = Some(message);
                    }
                    return;
                }
                self.set_text_field(field, &text);
                self.dialog = None;
            }
            DialogKind::Choice => {
                let field = dialog.field;
                let pick = dialog.choice;
                self.apply_choice(field, pick);
                self.dialog = None;
            }
            DialogKind::Export => {
                let draft = dialog.checked.clone();
                self.checked = draft;
                self.export = rebuild_export(&self.docs, &self.checked);
                self.dialog = None;
            }
        }
    }

    /// Write a confirmed text draft back to its field.
    fn set_text_field(&mut self, field: Field, text: &str) {
        let value = text.to_string();
        match field {
            Field::Out => self.out = value,
            Field::Title => self.title = value,
            Field::Home => self.home = value,
            Field::Exclude => self.exclude = value,
            Field::Favicon => self.favicon = value,
            Field::Password => self.password = value,
            Field::Jobs => self.jobs = value,
            Field::ExportDepth => self.export_depth = value,
            _ => {}
        }
    }

    /// Flip the cursor document and rebuild the export list from the
    /// selection, in scan order. The rebuild replaces entries that named no
    /// scanned document: the list on screen is now the source of truth.
    fn toggle_document(&mut self) {
        if self.doc_cursor >= self.docs.len() {
            return;
        }
        let flag = &mut self.checked[self.doc_cursor];
        *flag = !*flag;
        self.export = rebuild_export(&self.docs, &self.checked);
    }

    /// Attempt the build: every field must carry a value its surface can
    /// spell. A failure is shown on the form and the editor stays open.
    fn confirm(&mut self) {
        if let Err(message) = self.build_settings() {
            self.error = Some(message);
        } else {
            self.build_requested = true;
        }
    }

    /// The [`Settings`] the form currently describes, for the command-line
    /// slot of the follow-up build.
    ///
    /// An empty text field means the source is silent and the merge falls
    /// back to the environment and the configuration behind it. The counts
    /// must spell a positive integer, exactly like their other surfaces.
    pub fn build_settings(&self) -> Result<Settings, String> {
        let jobs = count_field("jobs", &self.jobs)?;
        let export_depth = count_field("export-depth", &self.export_depth)?;

        Ok(Settings {
            out: optional_path(&self.out),
            format: Some(OutputFormat::ALL[self.format]),
            title: optional_text(&self.title),
            strict: Some(self.strict),
            home: optional_text(&self.home),
            exclude: Some(split_list(&self.exclude)).filter(|list| !list.is_empty()),
            favicon: optional_text(&self.favicon),
            password: optional_text(&self.password),
            jobs,
            language: Some(Language::ALL[self.language]),
            export: Some(split_list(&self.export)).filter(|list| !list.is_empty()),
            export_depth,
        })
    }

    /// Whether the form currently passes the confirm checks.
    pub fn can_build(&self) -> bool {
        self.build_settings().is_ok()
    }

    /// The message the last failed confirm produced, if any.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether the user confirmed the build (the caller reads this after the
    /// loop ends and only then runs the pipeline).
    pub fn is_build_requested(&self) -> bool {
        self.build_requested
    }

    /// Leave the editor without building.
    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    /// Whether the user left the editor without building.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    /// The page currently shown.
    pub fn view(&self) -> View {
        self.view
    }

    /// The focused form row.
    pub fn cursor(&self) -> Field {
        Field::ALL[self.cursor]
    }

    /// The focused form row's index, for the list widget.
    pub fn cursor_index(&self) -> usize {
        self.cursor
    }

    /// The value one form row currently shows, with the password masked.
    pub fn value(&self, field: Field) -> String {
        match field {
            Field::Out => self.out.clone(),
            Field::Format => OutputFormat::ALL[self.format].as_str().to_string(),
            Field::Title => self.title.clone(),
            Field::Strict => self.strict.to_string(),
            Field::Home => self.home.clone(),
            Field::Exclude => self.exclude.clone(),
            Field::Favicon => self.favicon.clone(),
            Field::Password => "*".repeat(self.password.chars().count()),
            Field::Jobs => self.jobs.clone(),
            Field::Language => Language::ALL[self.language].as_str().to_string(),
            Field::Export => self.export.clone(),
            Field::ExportDepth => self.export_depth.clone(),
            Field::Build => String::new(),
        }
    }

    /// The scanned documents, in scan order.
    pub fn docs(&self) -> &[DocEntry] {
        &self.docs
    }

    /// Whether the document at `index` is selected for export.
    pub fn is_checked(&self, index: usize) -> bool {
        self.checked.get(index).copied().unwrap_or(false)
    }

    /// The document list cursor.
    pub fn doc_cursor(&self) -> usize {
        self.doc_cursor
    }

    /// The open edit dialog, if any.
    pub fn dialog(&self) -> Option<&Dialog> {
        self.dialog.as_ref()
    }
}

/// Whether an `export` entry names `id`, allowing the bare stem spellings
/// the pipeline itself completes.
fn names(entry: &str, id: &str) -> bool {
    entry == id
        || Some(entry) == id.strip_suffix(".md")
        || Some(entry) == id.strip_suffix(".markdown")
}

/// Join the checked documents into the `export` list, in scan order. A
/// fully checked list is the full export, so it stays silent instead of
/// spelling every id out.
fn rebuild_export(docs: &[DocEntry], checked: &[bool]) -> String {
    let all = docs.len() == checked.len() && checked.iter().all(|checked| *checked);
    if all {
        return String::new();
    }
    docs.iter()
        .zip(checked)
        .filter(|(_, checked)| **checked)
        .map(|(doc, _)| doc.id.clone())
        .collect::<Vec<_>>()
        .join(", ")
}

/// The shape checks one text field must pass before its dialog confirms.
/// Only the counts spell a positive integer; every other field accepts any
/// text, with blank meaning the source is silent.
fn validate_text(field: Field, value: &str) -> Result<(), String> {
    match field {
        Field::Jobs => count_field("jobs", value).map(|_| ()),
        Field::ExportDepth => count_field("export-depth", value).map(|_| ()),
        _ => Ok(()),
    }
}

/// A text field that spoke: `Some` when it carries anything but blank.
fn optional_text(value: &str) -> Option<String> {
    Some(value.to_string()).filter(|value| !value.trim().is_empty())
}

/// A path field that spoke.
fn optional_path(value: &str) -> Option<PathBuf> {
    optional_text(value).map(PathBuf::from)
}

/// Split a comma-separated list into its trimmed, non-empty entries.
fn split_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|entry| entry.trim().to_string())
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// Parse a count field: blank means the source is silent, anything else
/// must spell a positive integer, like its other surfaces do.
fn count_field(name: &str, value: &str) -> Result<Option<u32>, String> {
    if value.trim().is_empty() {
        return Ok(None);
    }
    let parsed = value
        .trim()
        .parse::<u32>()
        .map_err(|_| format!("'{name}' must be a positive integer"))?;
    if parsed == 0 {
        return Err(format!("'{name}' must be at least 1"));
    }
    Ok(Some(parsed))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Options whose every field carries a known value, for prefill tests.
    fn options() -> Options {
        Options::resolve(
            &crate::options::Request {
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
                    export: Some(vec!["intro".to_string()]),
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

    /// An editor over two documents, `a.md` linked from `b.md`'s perspective
    /// irrelevant here — just two selectable entries.
    fn editor() -> EditorState {
        EditorState::new(
            &options(),
            vec![
                DocEntry {
                    id: "a.md".to_string(),
                    title: "A".to_string(),
                },
                DocEntry {
                    id: "guide/b.md".to_string(),
                    title: "B".to_string(),
                },
            ],
        )
    }

    /// An editor whose `export` is silent: the full-export default.
    fn editor_full() -> EditorState {
        EditorState::new(
            &Options::resolve(
                &crate::options::Request {
                    input: PathBuf::from("docs"),
                    settings: Settings {
                        export: None,
                        ..Settings::default()
                    },
                    force: false,
                    quiet: false,
                },
                &Settings::default(),
                &Settings::default(),
            )
            .expect("the options resolve"),
            vec![
                DocEntry {
                    id: "a.md".to_string(),
                    title: "A".to_string(),
                },
                DocEntry {
                    id: "guide/b.md".to_string(),
                    title: "B".to_string(),
                },
            ],
        )
    }

    /// Walk the cursor down to `field` and open its dialog with Enter. The
    /// walk is guarded: a dialog that eats the keys would otherwise freeze
    /// the form cursor and hang the test suite.
    fn open(state: &mut EditorState, field: Field) {
        assert!(state.dialog.is_none(), "close the dialog before opening");
        let mut walked = 0;
        while state.cursor() != field {
            assert!(
                walked < Field::ALL.len(),
                "the cursor cannot reach {}",
                field.name()
            );
            state.on_key(Key::Down);
            walked += 1;
        }
        state.on_key(Key::Enter);
        assert!(state.dialog.is_some(), "the {} dialog opens", field.name());
    }

    /// Confirm the open dialog from its Confirm button.
    fn confirm(state: &mut EditorState) {
        let row = state
            .dialog
            .as_ref()
            .expect("a dialog is open")
            .confirm_row();
        state.dialog.as_mut().unwrap().row = row;
        state.on_key(Key::Enter);
    }

    #[test]
    fn the_form_prefills_from_the_resolved_options() {
        let state = editor();

        assert_eq!(state.value(Field::Out), "build");
        assert_eq!(state.value(Field::Format), "pages");
        assert_eq!(state.value(Field::Title), "Handbook");
        assert_eq!(state.value(Field::Strict), "true");
        assert_eq!(state.value(Field::Home), "intro.md");
        assert_eq!(state.value(Field::Exclude), "drafts");
        assert_eq!(state.value(Field::Favicon), "icon.png");
        assert_eq!(state.value(Field::Password), "******", "masked");
        assert_eq!(state.value(Field::Jobs), "4");
        assert_eq!(state.value(Field::Language), "zh");
        assert_eq!(state.value(Field::Export), "intro");
        assert_eq!(state.value(Field::ExportDepth), "2");
        assert_eq!(state.cursor(), Field::Out);
        assert_eq!(state.view(), View::Settings);
        assert!(state.dialog().is_none());
    }

    #[test]
    fn a_silent_export_starts_fully_checked_and_stays_silent() {
        // The plain build exports everything, so the editor starts with
        // every document checked and the `export` row silent.
        let mut state = editor_full();
        assert!(state.is_checked(0));
        assert!(state.is_checked(1));
        assert_eq!(state.value(Field::Export), "");

        // Unchecking one spells the rest out; re-checking all goes silent.
        open(&mut state, Field::Export);
        state.on_key(Key::Space);
        confirm(&mut state);
        assert_eq!(state.value(Field::Export), "guide/b.md");
        assert_eq!(
            state.build_settings().unwrap().export,
            Some(vec!["guide/b.md".to_string()])
        );

        open(&mut state, Field::Export);
        state.on_key(Key::Space);
        confirm(&mut state);
        assert_eq!(state.value(Field::Export), "", "all checked stays silent");
        assert_eq!(state.build_settings().unwrap().export, None);
    }

    #[test]
    fn an_export_entry_prechecks_the_document_it_names() {
        // The prefill entry is the bare stem `intro`; `a.md` matches by the
        // completed suffix, `guide/b.md` does not.
        let state = EditorState::new(
            &options(),
            vec![
                DocEntry {
                    id: "intro.md".to_string(),
                    title: "Intro".to_string(),
                },
                DocEntry {
                    id: "guide/b.md".to_string(),
                    title: "B".to_string(),
                },
            ],
        );

        assert!(state.is_checked(0));
        assert!(!state.is_checked(1));
    }

    #[test]
    fn build_settings_carries_the_prefilled_values() {
        let settings = editor().build_settings().expect("the form is valid");

        assert_eq!(settings.out, Some(PathBuf::from("build")));
        assert_eq!(settings.format, Some(OutputFormat::Pages));
        assert_eq!(settings.title.as_deref(), Some("Handbook"));
        assert_eq!(settings.strict, Some(true));
        assert_eq!(settings.home.as_deref(), Some("intro.md"));
        assert_eq!(settings.exclude, Some(vec!["drafts".to_string()]));
        assert_eq!(settings.favicon.as_deref(), Some("icon.png"));
        assert_eq!(settings.password.as_deref(), Some("secret"));
        assert_eq!(settings.jobs, Some(4));
        assert_eq!(settings.language, Some(Language::Zh));
        assert_eq!(settings.export, Some(vec!["intro".to_string()]));
        assert_eq!(settings.export_depth, Some(2));
    }

    #[test]
    fn a_text_dialog_edits_through_confirm_and_cancel() {
        let mut state = editor();
        open(&mut state, Field::Title);
        assert_eq!(state.dialog().unwrap().kind, DialogKind::Text);
        assert_eq!(state.dialog().unwrap().text, "Handbook");

        state.dialog.as_mut().unwrap().text.push('!');
        // Cancel throws the draft away.
        let cancel = state.dialog.as_ref().unwrap().cancel_row();
        state.dialog.as_mut().unwrap().row = cancel;
        state.on_key(Key::Enter);
        assert!(state.dialog().is_none());
        assert_eq!(state.value(Field::Title), "Handbook");

        // Reopen, edit, confirm: the value is written back.
        open(&mut state, Field::Title);
        state.dialog.as_mut().unwrap().text.push('!');
        confirm(&mut state);
        assert!(state.dialog().is_none());
        assert_eq!(state.value(Field::Title), "Handbook!");
    }

    #[test]
    fn a_choice_dialog_picks_one_option() {
        let mut state = editor();
        open(&mut state, Field::Format);
        assert_eq!(state.dialog().unwrap().kind, DialogKind::Choice);
        assert_eq!(
            state.dialog().unwrap().options,
            vec!["single-html", "html-dir", "pages"]
        );
        assert_eq!(
            state.dialog().unwrap().choice,
            2,
            "the draft starts on the current value"
        );

        // Space picks without closing; Enter on the item applies at once.
        state.dialog.as_mut().unwrap().row = 0;
        state.on_key(Key::Space);
        assert_eq!(state.value(Field::Format), "pages", "not yet applied");
        assert_eq!(state.dialog().unwrap().choice, 0, "the pick is remembered");
        state.dialog.as_mut().unwrap().row = 0;
        state.on_key(Key::Enter);
        assert!(state.dialog().is_none());
        assert_eq!(state.value(Field::Format), "single-html");

        // The Confirm button applies the picked option too.
        open(&mut state, Field::Format);
        state.dialog.as_mut().unwrap().choice = 2;
        confirm(&mut state);
        assert_eq!(state.value(Field::Format), "pages");
    }

    #[test]
    fn the_strict_dialog_lists_true_and_false() {
        let mut state = editor();
        open(&mut state, Field::Strict);
        assert_eq!(state.dialog().unwrap().options, vec!["true", "false"]);
        assert_eq!(state.dialog().unwrap().choice, 0);

        state.dialog.as_mut().unwrap().row = 1;
        state.on_key(Key::Enter);
        assert_eq!(state.value(Field::Strict), "false");
    }

    #[test]
    fn typing_edits_the_focused_text_field_through_its_dialog() {
        let mut state = editor();
        open(&mut state, Field::Title);
        state.dialog.as_mut().unwrap().text.clear();
        state.on_key(Key::Char('H'));
        state.on_key(Key::Char('i'));
        state.on_key(Key::Backspace);
        state.on_key(Key::Char('i'));
        confirm(&mut state);
        assert_eq!(state.value(Field::Title), "Hi");
    }

    #[test]
    fn blank_text_fields_stay_silent_and_lists_split_on_commas() {
        let mut state = editor();
        // Blank the title through its dialog.
        open(&mut state, Field::Title);
        state.dialog.as_mut().unwrap().text.clear();
        confirm(&mut state);
        assert_eq!(state.value(Field::Title), "");

        // Exclude sits below the title; retype it as a comma list.
        open(&mut state, Field::Exclude);
        state.dialog.as_mut().unwrap().text.clear();
        state.on_key(Key::Char('a'));
        state.on_key(Key::Char(','));
        state.on_key(Key::Char('b'));
        assert_eq!(
            state.dialog().unwrap().text,
            "a,b",
            "the dialog shows the raw draft"
        );
        confirm(&mut state);

        let settings = state.build_settings().expect("the form is valid");
        assert_eq!(settings.title, None, "a blank field stays silent");
        assert_eq!(
            settings.exclude,
            Some(vec!["a".to_string(), "b".to_string()])
        );
    }

    #[test]
    fn a_count_dialog_validates_before_it_writes_back() {
        let mut state = editor();
        open(&mut state, Field::Jobs);
        state.dialog.as_mut().unwrap().text.clear();
        state.on_key(Key::Char('x'));
        confirm(&mut state);
        assert!(state.dialog().is_some(), "an invalid draft stays open");
        assert_eq!(
            state.dialog().unwrap().error.as_deref(),
            Some("'jobs' must be a positive integer")
        );
        assert_eq!(state.value(Field::Jobs), "4", "nothing was written back");

        state.dialog.as_mut().unwrap().text.clear();
        state.on_key(Key::Char('0'));
        confirm(&mut state);
        assert_eq!(
            state.dialog().unwrap().error.as_deref(),
            Some("'jobs' must be at least 1")
        );

        state.dialog.as_mut().unwrap().text.clear();
        confirm(&mut state);
        assert!(
            state.dialog().is_none(),
            "a blank count is silent and valid"
        );
        assert_eq!(state.value(Field::Jobs), "");
        assert!(state.can_build());
    }

    #[test]
    fn the_export_dialog_checks_documents_and_rebuilds_in_scan_order() {
        let mut state = editor();
        open(&mut state, Field::Export);
        assert_eq!(state.dialog().unwrap().kind, DialogKind::Export);
        assert_eq!(state.dialog().unwrap().checked, vec![false, false]);
        assert_eq!(state.dialog().unwrap().items(), 2);

        // Toggle both documents, then confirm: the full list stays silent.
        state.on_key(Key::Space);
        state.on_key(Key::Down);
        state.on_key(Key::Space);
        assert_eq!(state.dialog().unwrap().checked, vec![true, true]);
        confirm(&mut state);

        assert!(state.dialog().is_none());
        assert_eq!(state.value(Field::Export), "", "all checked is silent");
        assert!(state.is_checked(0), "the checklist page sees the draft");
        assert!(state.is_checked(1));
        assert_eq!(state.build_settings().unwrap().export, None);

        // Untoggling one and confirming spells the rest out.
        open(&mut state, Field::Export);
        state.dialog.as_mut().unwrap().row = 1;
        state.on_key(Key::Space);
        confirm(&mut state);
        assert_eq!(state.value(Field::Export), "a.md");
    }

    #[test]
    fn toggling_documents_rebuilds_the_export_list_in_scan_order() {
        let mut state = editor();
        state.on_key(Key::Tab);
        assert_eq!(state.view(), View::Documents);

        state.on_key(Key::Space); // first document
        assert!(state.is_checked(0));
        assert_eq!(state.value(Field::Export), "a.md");

        state.on_key(Key::Down);
        state.on_key(Key::Space); // second document: the full list is silent
        assert!(state.is_checked(1));
        assert_eq!(state.value(Field::Export), "");

        state.on_key(Key::Space); // untoggle
        assert!(!state.is_checked(1));
        assert_eq!(state.value(Field::Export), "a.md");

        // The settings page sees the rebuilt list.
        state.on_key(Key::Tab);
        assert_eq!(state.value(Field::Export), "a.md");
    }

    #[test]
    fn a_failed_confirm_shows_the_error_and_stays_open() {
        let mut state = editor();
        open(&mut state, Field::Jobs);
        state.dialog.as_mut().unwrap().text.clear();
        state.on_key(Key::Char('x'));
        confirm(&mut state);
        assert!(state.dialog().is_some(), "an invalid draft stays open");
        assert_eq!(
            state.dialog().unwrap().error.as_deref(),
            Some("'jobs' must be a positive integer")
        );
        assert_eq!(state.value(Field::Jobs), "4", "nothing was written back");

        // Close the failed dialog before the next check; opening a dialog
        // while one is up would freeze the form cursor.
        state.on_key(Key::Esc);

        // The same guard holds for the other count field.
        open(&mut state, Field::ExportDepth);
        state.dialog.as_mut().unwrap().text.clear();
        state.on_key(Key::Char('0'));
        confirm(&mut state);
        assert_eq!(
            state.dialog().unwrap().error.as_deref(),
            Some("'export-depth' must be at least 1")
        );
    }

    #[test]
    fn a_confirmed_form_requests_the_build() {
        let mut state = editor();
        while state.cursor() != Field::Build {
            state.on_key(Key::Down);
        }
        state.on_key(Key::Enter);

        assert!(state.is_build_requested());
        assert!(state.error.is_none());
    }

    #[test]
    fn escape_leaves_the_editor_without_building() {
        let mut state = editor();
        state.on_key(Key::Esc);
        assert!(state.is_cancelled());
        assert!(!state.is_build_requested());

        // Esc works from the documents page too.
        let mut state = editor();
        state.on_key(Key::Tab);
        state.on_key(Key::Esc);
        assert!(state.is_cancelled());
    }

    #[test]
    fn escape_closes_a_dialog_before_it_quits_the_editor() {
        let mut state = editor();
        open(&mut state, Field::Title);
        state.on_key(Key::Esc);
        assert!(state.dialog().is_none(), "the dialog closes first");
        assert!(!state.is_cancelled(), "the editor stays open");

        state.on_key(Key::Esc);
        assert!(state.is_cancelled());
    }

    #[test]
    fn a_dialog_freezes_the_page_behind_it() {
        let mut state = editor();
        open(&mut state, Field::Title);

        state.on_key(Key::Tab);
        assert_eq!(state.view(), View::Settings, "Tab does not switch pages");
        state.on_key(Key::Down);
        assert_eq!(
            state.cursor(),
            Field::Title,
            "the form cursor does not move"
        );
        state.on_key(Key::Char('z'));
        assert_eq!(
            state.dialog().unwrap().text,
            "Handbookz",
            "typing reaches the draft"
        );
    }

    #[test]
    fn the_dialog_cursor_walks_items_then_buttons() {
        let mut state = editor();
        open(&mut state, Field::Format);
        assert_eq!(state.dialog().unwrap().items(), 3);
        assert_eq!(state.dialog().unwrap().row, 0);
        assert!(!state.dialog().unwrap().on_button());

        state.on_key(Key::Down);
        state.on_key(Key::Down);
        state.on_key(Key::Down);
        let confirm_row = state.dialog().unwrap().confirm_row();
        let cancel_row = state.dialog().unwrap().cancel_row();
        assert_eq!(state.dialog().unwrap().row, confirm_row);
        assert!(state.dialog().unwrap().on_button());

        state.on_key(Key::Down);
        assert_eq!(state.dialog().unwrap().row, cancel_row);

        state.on_key(Key::Down);
        assert_eq!(
            state.dialog().unwrap().row,
            cancel_row,
            "the cursor stops on Cancel"
        );

        // Left and Right swap the two buttons.
        state.on_key(Key::Left);
        assert_eq!(state.dialog().unwrap().row, confirm_row);

        state.on_key(Key::Up);
        assert_eq!(state.dialog().unwrap().row, 2, "Up walks back into items");
    }

    #[test]
    fn a_reopened_dialog_starts_without_a_stale_error() {
        let mut state = editor();
        // Force an error through a broken count.
        open(&mut state, Field::Jobs);
        state.dialog.as_mut().unwrap().text.clear();
        state.on_key(Key::Char('x'));
        confirm(&mut state);
        assert!(state.dialog().unwrap().error.is_some());

        // Closing and reopening hands out a clean dialog.
        state.on_key(Key::Esc);
        open(&mut state, Field::Jobs);
        assert_eq!(state.dialog().unwrap().error, None);
        assert_eq!(state.dialog().unwrap().text, "4", "the draft is fresh");
    }
}
