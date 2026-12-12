//! Integration tests for the CLI surface: help and version text, exit codes and
//! the resolved output directory reported on stdout.

use std::io::BufRead;
use std::path::Path;

use assert_cmd::Command;
use assert_cmd::cargo::cargo_bin;
use predicates::prelude::*;
use tempfile::TempDir;
use wikicc::serve::reload::inject_reload;

/// The compiled `wikicc` binary.
fn wikicc() -> Command {
    Command::cargo_bin("wikicc").expect("wikicc binary is built for integration tests")
}

/// A directory that exists and contains one Markdown document.
fn fixture() -> TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("intro.md"), "# Intro\n\nHello.\n").expect("write fixture");
    dir
}

fn path_string(path: &Path) -> String {
    path.display().to_string()
}

#[test]
fn help_lists_documented_options() {
    let output = wikicc().arg("--help").output().expect("run wikicc");
    assert!(output.status.success(), "--help should succeed");
    let stdout = String::from_utf8(output.stdout).expect("help output is utf-8");

    for expected in [
        "INPUT_DIR",
        "--out",
        "--format",
        "--title",
        "--strict",
        "--home",
        "--exclude",
        "--favicon",
        "--password",
        "--export",
        "--export-depth",
        "--jobs",
        "--language",
        "--force",
        "--quiet",
        "--serve",
    ] {
        assert!(
            stdout.contains(expected),
            "help output is missing `{expected}`:\n{stdout}"
        );
    }
    assert!(
        stdout.contains("single-html"),
        "help output should mention the default format:\n{stdout}"
    );
}

#[test]
fn help_output_is_pinned_byte_for_byte() {
    let output = wikicc().arg("--help").output().expect("run wikicc");
    assert!(output.status.success(), "--help should succeed");
    let stdout = String::from_utf8(output.stdout).expect("help output is utf-8");

    // The exact `--help` text, pinned line by line: the lines are
    // joined with an explicit `\n` so the assertion never depends on
    // the checkout's line endings. Captured from the pre-split
    // binary; the options module reorganization must not change it.
    let expected = [
        "Compile a folder of Markdown documents into a self-contained offline HTML reader",
        "",
        "Usage: wikicc [OPTIONS] [INPUT_DIR]",
        "",
        "Arguments:",
        "  [INPUT_DIR]  Folder that contains the Markdown documents to compile [default: the current directory]",
        "",
        "Options:",
        "  -o, --out <DIR>            Output directory [default: <INPUT_DIR>/dist]",
        "      --format <FMT>         Output format: single-html (one self-contained file), html-dir (page plus an assets folder) or pages (static site for GitHub Pages) [default: single-html]",
        "      --title <TITLE>        Site title [default: input folder name]",
        "      --strict[=<BOOL>]      Treat warnings (broken links, missing assets) as errors; `--strict=false` overrides the configuration [possible values: true, false]",
        "      --home <DOC>           Document the reader opens at an empty or unknown address; overrides `.wikicc.json`",
        "      --exclude <DIR>        Directory whose entire subtree stays out of the site; repeatable, overrides `.wikicc.json`",
        "      --favicon <FILE>       Favicon file relative to the input folder; overrides `.wikicc.json` [default: the wikicc logo]",
        "      --password <PASSWORD>  Global password for documents whose front matter declares encryption; overrides `.wikicc.json`. Prefer the `WIKICC_PASSWORD` environment variable: a command line value stays in the shell history and the process list",
        "  -j, --jobs <N>             Worker threads the parallel build stages may use; overrides `.wikicc.json` [default: all cores]",
        "      --language <LANG>      Language the reader's interface copy is rendered in: `en` or `zh`; overrides `.wikicc.json` [default: en]",
        "      --export <DOC>         Documents to export instead of the whole site; repeatable, overrides `.wikicc.json`",
        "      --export-depth <N>     Link levels `--export` follows beyond the named documents [default: 1]",
        "      --force                Overwrite the output directory without confirmation",
        "  -q, --quiet                Suppress the summary line",
        "      --init-config [<DIR>]  Write a default `.wikicc.json` into DIR [default: the current directory] and exit",
        "      --interactive          Open the interactive editor: review the settings and pick the documents to export before the build runs",
        "      --serve[=<ADDR>]       Build in memory, then serve on ADDR (a port or IP:PORT) and rebuild on every change",
        "  -h, --help                 Print help",
        "  -V, --version              Print version",
    ]
    .join("\n")
        + "\n";

    assert_eq!(
        stdout, expected,
        "--help output drifted from the pinned text"
    );
}

#[test]
fn version_prints_binary_name_and_version() {
    wikicc()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::starts_with(format!(
            "wikicc {}",
            env!("CARGO_PKG_VERSION")
        )));
}

#[test]
fn missing_input_directory_exits_with_1() {
    wikicc()
        .arg("/no/such/dir")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("input directory not found"));
}

#[test]
fn input_that_is_a_file_exits_with_1() {
    let dir = fixture();
    let file = dir.path().join("intro.md");

    wikicc()
        .arg(&file)
        .assert()
        .code(1)
        .stderr(predicate::str::contains("input path is not a directory"));
}

#[test]
fn unknown_format_exits_with_2() {
    let dir = fixture();

    wikicc()
        .arg(dir.path())
        .args(["--format", "pdf"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains(
            "invalid format 'pdf', expected one of: single-html, html-dir, pages",
        ));
}

#[test]
fn unknown_language_exits_with_2() {
    let dir = fixture();

    wikicc()
        .arg(dir.path())
        .args(["--language", "fr"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains(
            "invalid language 'fr', expected one of: en, zh",
        ));
}

#[test]
fn an_invalid_language_environment_value_exits_with_1() {
    let dir = fixture();

    wikicc()
        .arg(dir.path())
        .env("WIKICC_LANGUAGE", "fr")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "environment variable 'WIKICC_LANGUAGE': invalid language 'fr', expected one of: en, zh",
        ));
}

#[test]
fn missing_input_argument_builds_the_current_directory() {
    let dir = fixture();
    let expected_out = Path::new(".").join("dist");

    wikicc()
        .current_dir(dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains(path_string(&expected_out)));
}

#[test]
fn default_output_directory_is_dist_next_to_input() {
    let dir = fixture();
    let expected_out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains(path_string(&expected_out)));
}

#[test]
fn explicit_output_directory_is_reported() {
    let dir = fixture();
    let out = dir.path().join("build");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out), "--title", "Handbook"])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "-> {} (single-html) in ",
            path_string(&out)
        )));

    assert!(
        out.join("index.html").is_file(),
        "the summary names the directory that received the artifact"
    );
}

#[test]
fn the_default_format_writes_one_self_contained_file() {
    let dir = fixture();
    let out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("compiled 1 document, 1 asset"));

    let entries: Vec<_> = std::fs::read_dir(&out)
        .expect("the output directory exists")
        .collect();
    assert_eq!(entries.len(), 1, "single-html writes exactly one file");

    let html = std::fs::read_to_string(out.join("index.html")).expect("index.html is readable");
    assert!(html.starts_with("<!DOCTYPE html>"));
    assert!(
        html.contains(r#"<link rel="icon" href="data:image/svg+xml;base64,"#),
        "the head links the embedded logo as a data URI"
    );
    assert!(
        !html.contains("wikicc-asset:"),
        "every asset placeholder must be replaced"
    );
}

#[test]
fn rebuilding_over_a_previous_build_succeeds() {
    let dir = fixture();

    wikicc().arg(dir.path()).assert().success();
    wikicc()
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("compiled 1 document,"));
}

#[test]
fn a_foreign_output_directory_needs_force() {
    let dir = fixture();
    let out = dir.path().join("out");
    std::fs::create_dir_all(&out).expect("create output directory");
    std::fs::write(out.join("keep.txt"), "keep me").expect("write foreign file");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out)])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("--force"));
    assert!(
        out.join("keep.txt").is_file(),
        "a refused build must not touch the directory"
    );

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out), "--force"])
        .assert()
        .success();
    assert!(
        !out.join("keep.txt").exists(),
        "`--force` empties the directory"
    );
    assert!(out.join("index.html").is_file());
}

#[test]
fn the_removed_mhtml_format_is_a_usage_error() {
    wikicc()
        .arg(fixture().path())
        .args(["--format", "mhtml"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains(
            "invalid format 'mhtml', expected one of: single-html, html-dir, pages",
        ));
}

#[test]
fn html_dir_format_writes_a_page_and_an_asset_folder() {
    let dir = fixture();
    std::fs::create_dir(dir.path().join("assets")).expect("create the asset directory");
    std::fs::write(dir.path().join("assets").join("logo.svg"), "<svg/>").expect("write asset");
    std::fs::write(
        dir.path().join("intro.md"),
        "# Intro\n\n![Logo](assets/logo.svg)\n",
    )
    .expect("write fixture");

    wikicc()
        .arg(dir.path())
        .args(["--format", "html-dir"])
        .assert()
        .success()
        .stdout(predicate::str::contains("(html-dir) in "))
        .stdout(predicate::str::contains("compiled 1 document, 2 assets"));

    let out = dir.path().join("dist");
    let assets: Vec<_> = std::fs::read_dir(out.join("assets"))
        .expect("the asset directory exists")
        .collect();
    assert_eq!(
        assets.len(),
        2,
        "one file per unique asset, the favicon included"
    );

    let html = std::fs::read_to_string(out.join("index.html")).expect("index.html is readable");
    assert!(
        html.contains(r#"<link rel="icon" href="assets/"#),
        "the favicon is a sibling file of the page"
    );
    assert!(
        html.contains("assets/"),
        "the page addresses its asset as a sibling file"
    );
    assert!(
        !html.contains("wikicc-asset:"),
        "every asset placeholder must be replaced"
    );
}

#[test]
fn pages_format_writes_shell_chunks_corpus_and_assets() {
    let dir = fixture();
    std::fs::create_dir(dir.path().join("assets")).expect("create the asset directory");
    std::fs::write(dir.path().join("assets").join("logo.svg"), "<svg/>").expect("write asset");
    std::fs::write(
        dir.path().join("intro.md"),
        "# Intro\n\n![Logo](assets/logo.svg)\n",
    )
    .expect("write fixture");

    wikicc()
        .arg(dir.path())
        .args(["--format", "pages"])
        .assert()
        .success()
        .stdout(predicate::str::contains("(pages) in "))
        .stdout(predicate::str::contains("compiled 1 document, 2 assets"));

    let out = dir.path().join("dist");
    assert!(out.join("index.html").is_file(), "the shell exists");
    assert!(out.join("search.json").is_file(), "the corpus exists");
    assert!(
        out.join("pages").join("intro.md.json").is_file(),
        "one chunk per document exists"
    );
    assert!(out.join("assets").is_dir(), "the assets directory exists");

    let shell = std::fs::read_to_string(out.join("index.html")).expect("index.html is readable");
    assert!(
        shell.contains(r#""mode":"pages""#),
        "the shell payload names the pages mode"
    );
    assert!(
        !shell.contains("wikicc-asset:"),
        "the manifest carries no placeholder"
    );
}

#[test]
fn quiet_suppresses_the_summary_line() {
    let dir = fixture();

    wikicc()
        .arg(dir.path())
        .arg("--quiet")
        .assert()
        .success()
        .stdout(predicate::str::is_empty());
}

#[test]
fn output_equal_to_input_exits_with_1() {
    let dir = fixture();

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(dir.path())])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "output directory must differ from the input directory",
        ));
}

#[test]
fn summary_reports_compiled_documents_and_assets() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("a.md"), "# A\n\n![logo](logo.svg)\n").expect("write fixture");
    std::fs::write(dir.path().join("b.md"), "# B\n\n[to a](a.md)\n").expect("write fixture");
    std::fs::write(dir.path().join("logo.svg"), "<svg/>").expect("write fixture");

    wikicc()
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("compiled 2 documents, 2 assets"));
}

#[test]
fn broken_links_warn_without_strict_and_fail_with_it() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("a.md"), "# A\n\n[gone](missing.md)\n").expect("write fixture");

    wikicc()
        .arg(dir.path())
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "a.md:3: link target not found: 'missing.md'",
        ))
        .stderr(predicate::str::contains("1 warning (use --strict to fail)"));

    wikicc()
        .arg(dir.path())
        .arg("--strict")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "1 warning treated as an error (--strict)",
        ));
}

#[test]
fn quiet_keeps_warnings_on_stderr() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("a.md"), "# A\n\n[gone](missing.md)\n").expect("write fixture");

    wikicc()
        .arg(dir.path())
        .arg("--quiet")
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("link target not found"));
}

#[test]
fn output_that_contains_the_input_exits_with_1() {
    let dir = fixture();
    let input = dir.path().join("site");
    std::fs::create_dir(&input).expect("create input");

    wikicc()
        .arg(&input)
        .args(["--out", &path_string(dir.path())])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "output directory must not be an ancestor of the input directory",
        ));
}

#[test]
fn the_command_line_home_overrides_the_configuration_file() {
    let dir = fixture();
    std::fs::write(dir.path().join("second.md"), "# Second\n").expect("write second doc");
    std::fs::write(dir.path().join(".wikicc.json"), r#"{"home": "intro.md"}"#)
        .expect("write config");
    let out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out), "--home", "second"])
        .assert()
        .success();

    let shell = std::fs::read_to_string(out.join("index.html")).expect("read shell");
    assert!(
        shell.contains(r#""home":"second.md""#),
        "the command line home wins over the configured one"
    );
}

#[test]
fn exclude_replaces_the_configured_list() {
    let dir = fixture();
    for (name, body) in [("drafts/wip.md", "# Wip\n"), ("archive/old.md", "# Old\n")] {
        let path = dir.path().join(name);
        std::fs::create_dir(path.parent().expect("parent")).expect("create directory");
        std::fs::write(path, body).expect("write fixture");
    }
    std::fs::write(
        dir.path().join(".wikicc.json"),
        r#"{"exclude": ["drafts"]}"#,
    )
    .expect("write config");
    let out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out), "--exclude", "archive"])
        .assert()
        .success()
        .stdout(predicate::str::contains("compiled 2 documents, 1 asset"));

    let shell = std::fs::read_to_string(out.join("index.html")).expect("read shell");
    assert!(
        shell.contains(r#""id":"drafts/wip.md""#),
        "the configured draft is back when the command line replaces the list"
    );
    assert!(
        !shell.contains(r#""id":"archive/old.md""#),
        "the command line exclusion applies"
    );
}

#[test]
fn strict_false_overrides_the_configured_gate() {
    let dir = fixture();
    std::fs::write(
        dir.path().join("intro.md"),
        "# Intro\n\n[gone](missing.md)\n",
    )
    .expect("write fixture");
    std::fs::write(dir.path().join(".wikicc.json"), r#"{"strict": true}"#).expect("write config");
    let out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out)])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "1 warning treated as an error (--strict)",
        ));
    assert!(!out.exists(), "the configured gate refused the build");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out), "--strict=false"])
        .assert()
        .success()
        .stderr(predicate::str::contains("1 warning (use --strict to fail)"));
    assert!(out.join("index.html").is_file());
}

#[test]
fn an_escaping_exclude_entry_is_a_runtime_error() {
    let dir = fixture();

    wikicc()
        .arg(dir.path())
        .args(["--exclude", "../outside"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "'exclude' entry '../outside' is not a directory path inside the input folder",
        ));
}

#[test]
fn the_configured_out_directory_receives_the_artifact() {
    let dir = fixture();
    std::fs::write(dir.path().join(".wikicc.json"), r#"{"out": "site"}"#).expect("write config");
    let out = dir.path().join("site");

    wikicc()
        .arg(dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains(path_string(&out)));

    assert!(out.join("index.html").is_file());
}

#[test]
fn a_configured_favicon_reaches_the_artifact() {
    let dir = fixture();
    std::fs::write(dir.path().join("icon.png"), b"png").expect("write favicon");
    std::fs::write(
        dir.path().join(".wikicc.json"),
        r#"{"favicon": "icon.png"}"#,
    )
    .expect("write config");
    let out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out)])
        .assert()
        .success();

    let html = std::fs::read_to_string(out.join("index.html")).expect("read shell");
    assert!(
        html.contains(r#"<link rel="icon" href="data:image/png;base64,cG5n">"#),
        "the head links the configured file"
    );
    assert!(
        !html.contains("data:image/svg+xml"),
        "the default logo is replaced"
    );
}

#[test]
fn the_favicon_flag_overrides_the_configuration() {
    let dir = fixture();
    std::fs::write(dir.path().join("configured.png"), b"png").expect("write favicon");
    std::fs::write(dir.path().join("cli.ico"), b"ico").expect("write favicon");
    std::fs::write(
        dir.path().join(".wikicc.json"),
        r#"{"favicon": "configured.png"}"#,
    )
    .expect("write config");
    let out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out), "--favicon", "cli.ico"])
        .assert()
        .success();

    let html = std::fs::read_to_string(out.join("index.html")).expect("read shell");
    assert!(
        html.contains(r#"<link rel="icon" href="data:image/x-icon;base64,aWNv">"#),
        "the command line favicon wins"
    );
}

#[test]
fn a_missing_configured_favicon_fails_the_build() {
    let dir = fixture();
    std::fs::write(
        dir.path().join(".wikicc.json"),
        r#"{"favicon": "gone.png"}"#,
    )
    .expect("write config");
    let out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out)])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("cannot read the favicon"));
    assert!(!out.exists(), "a refused build writes nothing");
}

#[test]
fn an_escaping_favicon_flag_is_a_runtime_error() {
    let dir = fixture();

    wikicc()
        .arg(dir.path())
        .args(["--favicon", "../outside.png"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "'favicon' value '../outside.png' is not a file path inside the input folder",
        ));
}

#[test]
fn init_config_writes_the_favicon_key() {
    let dir = fixture();

    wikicc()
        .args(["--init-config", &path_string(dir.path())])
        .assert()
        .success();

    let content =
        std::fs::read_to_string(dir.path().join(".wikicc.json")).expect("the starter file");
    assert!(
        content.contains("\"favicon\": null"),
        "the starter names every key this version knows: {content}"
    );
}

#[test]
fn interactive_and_init_config_are_mutually_exclusive() {
    wikicc()
        .arg("--interactive")
        .arg("--init-config")
        .assert()
        .code(2);
}

#[test]
fn interactive_mode_requires_a_terminal_and_exits_with_1() {
    let dir = fixture();

    // The test harness runs with piped stdin/stdout, which is no terminal:
    // the interactive mode refuses to start rather than misbehaving.
    wikicc()
        .arg(dir.path())
        .arg("--interactive")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "interactive mode needs a terminal",
        ));
}

/// An environment fixture: a configuration file the variables must override.
fn fixture_with_config() -> TempDir {
    let dir = fixture();
    std::fs::write(
        dir.path().join(".wikicc.json"),
        r#"{"out": "from-file", "format": "single-html"}"#,
    )
    .expect("write config");
    dir
}

#[test]
fn an_environment_variable_overrides_the_configuration_file() {
    let dir = fixture_with_config();
    let out = dir.path().join("from-env");

    wikicc()
        .arg(dir.path())
        .env("WIKICC_OUT", path_string(&out))
        .env("WIKICC_FORMAT", "pages")
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "-> {} (pages) in ",
            path_string(&out)
        )));
}

#[test]
fn the_command_line_overrides_the_environment_variable() {
    let dir = fixture_with_config();
    let env_out = dir.path().join("from-env");
    let cli_out = dir.path().join("from-cli");

    wikicc()
        .arg(dir.path())
        .env("WIKICC_OUT", path_string(&env_out))
        .env("WIKICC_FORMAT", "pages")
        .args(["--out", &path_string(&cli_out), "--format", "single-html"])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "-> {} (single-html) in ",
            path_string(&cli_out)
        )));

    assert!(
        !env_out.exists(),
        "the overridden environment output directory is never created"
    );
}

#[test]
fn an_invalid_environment_value_exits_with_1() {
    let dir = fixture();

    wikicc()
        .arg(dir.path())
        .env("WIKICC_FORMAT", "pdf")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "environment variable 'WIKICC_FORMAT': invalid format 'pdf', expected one of: single-html, html-dir, pages",
        ));
}

#[test]
fn the_strict_environment_variable_turns_the_gate_on_and_off() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        dir.path().join("intro.md"),
        "# Intro\n\n[gone](missing.md)\n",
    )
    .expect("write fixture");
    let out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out)])
        .env("WIKICC_STRICT", "true")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "1 warning treated as an error (--strict)",
        ));
    assert!(!out.exists(), "the environment gate refused the build");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out)])
        .env("WIKICC_STRICT", "0")
        .assert()
        .success()
        .stderr(predicate::str::contains("1 warning (use --strict to fail)"));
    assert!(out.join("index.html").is_file());
}

#[test]
fn the_environment_home_overrides_the_configuration_file() {
    let dir = fixture();
    std::fs::write(dir.path().join("second.md"), "# Second\n").expect("write second doc");
    std::fs::write(dir.path().join(".wikicc.json"), r#"{"home": "intro.md"}"#)
        .expect("write config");
    let out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out)])
        .env("WIKICC_HOME", "second")
        .assert()
        .success();

    let shell = std::fs::read_to_string(out.join("index.html")).expect("read shell");
    assert!(
        shell.contains(r#""home":"second.md""#),
        "the environment home wins over the configured one"
    );
}

#[test]
fn the_exclude_environment_variable_replaces_the_configured_list() {
    let dir = fixture();
    for (name, body) in [("drafts/wip.md", "# Wip\n"), ("archive/old.md", "# Old\n")] {
        let path = dir.path().join(name);
        std::fs::create_dir(path.parent().expect("parent")).expect("create directory");
        std::fs::write(path, body).expect("write fixture");
    }
    std::fs::write(
        dir.path().join(".wikicc.json"),
        r#"{"exclude": ["drafts"]}"#,
    )
    .expect("write config");
    let out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out)])
        .env("WIKICC_EXCLUDE", "archive")
        .assert()
        .success()
        .stdout(predicate::str::contains("compiled 2 documents, 1 asset"));

    let shell = std::fs::read_to_string(out.join("index.html")).expect("read shell");
    assert!(
        shell.contains(r#""id":"drafts/wip.md""#),
        "the configured draft is back when the environment replaces the list"
    );
    assert!(
        !shell.contains(r#""id":"archive/old.md""#),
        "the environment exclusion applies"
    );
}

#[test]
fn the_favicon_environment_variable_reaches_the_artifact() {
    let dir = fixture();
    std::fs::write(dir.path().join("icon.png"), b"png").expect("write favicon");
    let out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out)])
        .env("WIKICC_FAVICON", "icon.png")
        .assert()
        .success();

    let html = std::fs::read_to_string(out.join("index.html")).expect("read shell");
    assert!(
        html.contains(r#"<link rel="icon" href="data:image/png;base64,cG5n">"#),
        "the head links the environment favicon"
    );
}

#[test]
fn a_blank_environment_value_does_not_override_the_configuration() {
    let dir = fixture();
    std::fs::write(dir.path().join(".wikicc.json"), r#"{"out": "site"}"#).expect("write config");
    let out = dir.path().join("site");

    wikicc()
        .arg(dir.path())
        .env("WIKICC_OUT", "   ")
        .assert()
        .success()
        .stdout(predicate::str::contains(path_string(&out)));

    assert!(out.join("index.html").is_file());
}

#[test]
fn an_unknown_wikicc_variable_is_ignored() {
    let dir = fixture();
    let out = dir.path().join("dist");

    wikicc()
        .arg(dir.path())
        .args(["--out", &path_string(&out)])
        .env("WIKICC_TITEL", "a typo")
        .assert()
        .success()
        .stderr(predicate::str::is_empty());
}

#[test]
fn serve_and_init_config_are_mutually_exclusive() {
    wikicc()
        .arg("--serve")
        .arg("--init-config")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("cannot be used with"));
}

/// `--serve` serves the pages layout from memory, so a plain `pages` build is
/// the disk reference every served byte must match — and nothing may be
/// written while serving.
#[test]
fn a_serve_build_serves_the_same_bytes_as_a_plain_pages_build() {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    let dir = fixture();
    let plain = dir.path().join("plain");

    wikicc()
        .arg(dir.path())
        .args(["--format", "pages", "--out", &path_string(&plain)])
        .assert()
        .success();

    // `--serve` keeps the process alive after the build; the artifact is
    // complete once the serving line is out, so wait (bounded) for it and
    // then stop the process.
    let mut command = std::process::Command::new(cargo_bin("wikicc"));
    command
        .arg(dir.path())
        .arg("--serve=127.0.0.1:0")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn().expect("wikicc should start");
    let stdout = child.stdout.take().expect("stdout is piped");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let lines = std::io::BufReader::new(stdout);
        for line in lines.lines().map_while(Result::ok) {
            if let Some(rest) = line.strip_prefix("serving ") {
                let url = rest.split_whitespace().next().expect("a URL");
                let _ = sender.send(url.to_string());
                break;
            }
        }
    });
    let url = receiver
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the serving line should arrive before the deadline");
    let authority = url
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string();

    /// One raw HTTP GET of `path`; returns the body bytes.
    fn fetch(authority: &str, path: &str) -> Vec<u8> {
        let mut stream = TcpStream::connect(authority).expect("the server should accept");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .expect("read timeout");
        stream
            .write_all(
                format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .expect("the request should be sent");

        let mut raw = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            let mut chunk = [0u8; 8192];
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => raw.extend_from_slice(&chunk[..read]),
                Err(_) => break,
            }
        }
        let separator = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("a HTTP head separator");
        raw[separator + 4..].to_vec()
    }

    // Every file the disk artifact carries must be byte-identical over HTTP.
    let mut count = 0;
    for entry in walkdir::WalkDir::new(&plain) {
        let entry = entry.expect("walk the plain artifact");
        if !entry.file_type().is_file() {
            continue;
        }
        let relative = entry
            .path()
            .strip_prefix(&plain)
            .expect("inside the plain artifact")
            .to_string_lossy()
            .replace('\\', "/");
        let path = format!("/{relative}");
        let disk = std::fs::read(entry.path()).expect("the plain artifact file");
        let served = fetch(&authority, &path);
        if relative == "index.html" {
            // The shell alone is served with the live-reload script injected;
            // the artifact bytes themselves never carry it (R9, Phase 5).
            let disk_text = String::from_utf8(disk).expect("the shell is utf-8");
            assert_eq!(
                served,
                inject_reload(&disk_text).into_bytes(),
                "`--serve` must serve the shell plus the injected script only: {path}"
            );
        } else {
            assert_eq!(
                served, disk,
                "`--serve` must serve the exact bytes of a plain pages build: {path}"
            );
        }
        count += 1;
    }
    assert!(
        count >= 3,
        "the artifact should carry several files: {count}"
    );

    let _ = child.kill();
    let _ = child.wait();

    assert!(
        !dir.path().join("dist").exists(),
        "serve mode must not create the default output directory"
    );
}

/// `--serve` and `--format` are contradictions: serving has no output format.
#[test]
fn serve_and_format_are_mutually_exclusive() {
    let dir = fixture();

    wikicc()
        .arg(dir.path())
        .args(["--serve", "--format", "pages"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "'format' cannot be combined with --serve",
        ));
}

/// A `format` persisted in the configuration file does not contradict
/// `--serve`: the persisted fields are ignored while serving, so the server
/// comes up normally.
#[test]
fn a_configured_format_is_ignored_while_serving() {
    use std::io::BufRead;

    let dir = fixture();
    std::fs::write(dir.path().join(".wikicc.json"), r#"{"format": "pages"}"#)
        .expect("write config");

    let mut command = std::process::Command::new(cargo_bin("wikicc"));
    command
        .arg(dir.path())
        .arg("--serve=127.0.0.1:0")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn().expect("wikicc should start");
    let stdout = child.stdout.take().expect("stdout is piped");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let lines = std::io::BufReader::new(stdout);
        for line in lines.lines().map_while(Result::ok) {
            if line.starts_with("serving ") {
                let _ = sender.send(());
                break;
            }
        }
    });

    receiver
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the serving line should arrive before the deadline");
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        !dir.path().join("dist").exists(),
        "serve mode must not create the default output directory"
    );
}

/// `--serve` and `--out` are contradictions: serving writes nothing to disk.
#[test]
fn serve_and_out_are_mutually_exclusive() {
    let dir = fixture();

    wikicc()
        .arg(dir.path())
        .args(["--serve", "--out", "dist"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "'out' cannot be combined with --serve",
        ));
}

/// An `out` persisted in the environment does not contradict `--serve`: the
/// persisted fields are ignored while serving, so the server comes up
/// normally.
#[test]
fn an_environment_out_is_ignored_while_serving() {
    use std::io::BufRead;

    let dir = fixture();

    let mut command = std::process::Command::new(cargo_bin("wikicc"));
    command
        .arg(dir.path())
        .arg("--serve=127.0.0.1:0")
        .env("WIKICC_OUT", "elsewhere")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = command.spawn().expect("wikicc should start");
    let stdout = child.stdout.take().expect("stdout is piped");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let lines = std::io::BufReader::new(stdout);
        for line in lines.lines().map_while(Result::ok) {
            if line.starts_with("serving ") {
                let _ = sender.send(());
                break;
            }
        }
    });

    receiver
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the serving line should arrive before the deadline");
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        !dir.path().join("elsewhere").exists(),
        "serve mode must not write the configured output directory"
    );
}
