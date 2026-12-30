//! `claude-acc sessions --json` driven through the real built binary, as a
//! separate process, against synthetic stores selected with
//! `CLAUDE_SWITCH_HOME`.
//!
//! These cover what only the whole program can show: exactly one JSON
//! document on stdout, the exit codes, clap's flag rules, and that the
//! machine form never runs `config.init()` — no store, config, links or
//! migration is created.
//!
//! Isolation: `CLAUDE_SWITCH_HOME` redirects the managed store only. It does
//! not redirect the standard `~/.claude` account (`identity::standard_token_dir`
//! uses the OS home directory), so no test here ever passes `--account
//! default` to the binary — that would reach the real profile. The default
//! account is covered in-process, with an injected synthetic directory
//! (`src/commands/sessions.rs`). The one test that does run the human listing
//! is Unix-only and points `HOME` at a scratch directory first.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

const ID_A: &str = "0266a566-0336-4055-8f05-c553d368528e";
const ID_B: &str = "7f3c0b12-9a4e-4d1b-8c2e-5b6a7d8e9f01";

fn claude_acc() -> &'static str {
    env!("CARGO_BIN_EXE_claude-acc")
}

/// A scratch root with the spelling a process cwd would have: canonical
/// (macOS reaches its temp dir through the `/var` symlink), minus Windows's
/// `\\?\` prefix.
fn scratch(tag: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("cc-sjson-bin-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let text = fs::canonicalize(&base)
        .unwrap()
        .to_string_lossy()
        .to_string();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
}

/// The documented mapping, for ASCII test paths: every non-alphanumeric
/// character becomes `-`.
fn key_for(path: &Path) -> String {
    path.to_str()
        .unwrap()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn transcript(dir: &Path, id: &str, secs: u64) {
    fs::create_dir_all(dir).unwrap();
    let p = dir.join(format!("{id}.jsonl"));
    fs::write(&p, b"SECRET-TRANSCRIPT-CONTENT\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(secs))
        .unwrap();
}

/// An initialized store holding accounts `work` and `other`, both with a
/// session under the project's key, plus that project directory.
fn world(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = scratch(tag);
    let home = root.join("switch");
    let project = root.join("proj");
    fs::create_dir_all(&project).unwrap();
    let key = key_for(&project);
    transcript(
        &home.join("accounts/work/projects").join(&key),
        ID_A,
        1_767_000_000,
    );
    transcript(
        &home.join("accounts/other/projects").join(&key),
        ID_B,
        1_768_000_000,
    );
    fs::write(home.join("config"), "default=\n").unwrap();
    fs::write(home.join("links"), "").unwrap();
    // A pre-existing junk entry beside the session.
    fs::write(
        home.join("accounts/work/projects").join(&key).join("x.txt"),
        b"",
    )
    .unwrap();
    (root, home, project)
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run(home: &Path, cwd: &Path, args: &[&str]) -> Run {
    let out = Command::new(claude_acc())
        .env("CLAUDE_SWITCH_HOME", home)
        .env("CLAUDE_ACC_LANG", "en")
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("run claude-acc");
    Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8(out.stdout).unwrap(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// The one JSON document stdout must consist of.
fn doc(r: &Run) -> Value {
    serde_json::from_str(&r.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not exactly one JSON document ({e}):\n{}",
            r.stdout
        )
    })
}

type Snapshot = BTreeMap<PathBuf, (bool, u64, Option<SystemTime>)>;

fn snapshot(root: &Path) -> Snapshot {
    fn walk(dir: &Path, out: &mut Snapshot) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            let m = fs::symlink_metadata(&p).unwrap();
            out.insert(p.clone(), (m.is_dir(), m.len(), m.modified().ok()));
            if m.is_dir() {
                walk(&p, out);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, &mut out);
    out
}

#[test]
fn one_document_for_one_account_and_nothing_written() {
    let (root, home, project) = world("happy");
    let before = snapshot(&root);
    let r = run(
        &home,
        &root,
        &[
            "sessions",
            "--json",
            "--account",
            "work",
            "--path",
            project.to_str().unwrap(),
        ],
    );
    assert_eq!(r.code, 0, "{}{}", r.stdout, r.stderr);
    assert!(r.stderr.is_empty(), "stderr: {}", r.stderr);
    let d = doc(&r);
    assert_eq!(d["schema_version"], 1);
    assert_eq!(d["ok"], true);
    assert_eq!(d["account"], "work");
    assert_eq!(d["association"], "storage_key");
    assert_eq!(d["project_folder"], "found");
    assert_eq!(d["ignored_entries"], 1);
    assert_eq!(d["query_path"], project.to_str().unwrap());
    assert_eq!(d["project_key"], key_for(&project).as_str());
    let rows = d["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["session_id"], ID_A);
    assert_eq!(rows[0]["last_modified"], "2025-12-29T09:20:00Z");
    assert!(!r.stdout.contains(ID_B), "another account leaked");
    assert!(!r.stdout.contains("SECRET"), "transcript content leaked");
    assert_eq!(snapshot(&root), before, "the store was modified");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn an_omitted_path_means_the_working_directory() {
    let (root, home, project) = world("cwd");
    let r = run(
        &home,
        &project,
        &["sessions", "--json", "--account", "work"],
    );
    assert_eq!(r.code, 0, "{}", r.stdout);
    assert_eq!(doc(&r)["query_path"], project.to_str().unwrap());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_missing_store_is_reported_and_stays_absent() {
    let root = scratch("nostore");
    let home = root.join("never-created");
    let r = run(&home, &root, &["sessions", "--json", "--account", "work"]);
    assert_eq!(r.code, 1);
    let d = doc(&r);
    assert_eq!(d["ok"], false);
    assert_eq!(d["error"]["code"], "ACCOUNT_NOT_FOUND");
    assert!(!home.exists(), "the store was created");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_legacy_store_is_not_migrated_or_initialized() {
    // An old store: accounts and a legacy `repos` file, no config, no links.
    let root = scratch("legacy");
    let home = root.join("switch");
    fs::create_dir_all(home.join("accounts/work")).unwrap();
    fs::write(home.join("repos"), "/old/dir=work\n").unwrap();
    let before = snapshot(&root);
    let r = run(&home, &root, &["sessions", "--json", "--account", "work"]);
    assert_eq!(r.code, 0, "{}", r.stdout);
    assert_eq!(doc(&r)["project_folder"], "absent");
    assert!(!home.join("config").exists());
    assert!(!home.join("links").exists());
    assert_eq!(
        fs::read_to_string(home.join("repos")).unwrap(),
        "/old/dir=work\n"
    );
    assert_eq!(snapshot(&root), before);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn errors_are_one_document_exit_one_and_write_nothing() {
    let (root, home, project) = world("errors");
    let before = snapshot(&root);
    for (args, want) in [
        (
            vec!["sessions", "--json", "--account", "../work"],
            "ACCOUNT_INVALID",
        ),
        (
            vec!["sessions", "--json", "--account", "nobody"],
            "ACCOUNT_NOT_FOUND",
        ),
        (
            vec![
                "sessions",
                "--json",
                "--account",
                "work",
                "--path",
                "missing",
            ],
            "PATH_NOT_FOUND",
        ),
        (
            vec![
                "sessions",
                "--json",
                "--account",
                "work",
                "--path",
                "proj/../proj",
            ],
            "PROJECT_KEY_UNSUPPORTED",
        ),
    ] {
        let r = run(&home, &root, &args);
        assert_eq!(r.code, 1, "{args:?}: {}", r.stdout);
        let d = doc(&r);
        assert_eq!(d["schema_version"], 1);
        assert_eq!(d["ok"], false);
        assert_eq!(d["error"]["code"], want, "{args:?}");
        assert!(d.get("sessions").is_none(), "partial result with an error");
        assert!(
            !r.stdout.contains(root.to_str().unwrap()),
            "a path leaked: {}",
            r.stdout
        );
    }
    assert_eq!(snapshot(&root), before);
    let _ = project;
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn invalid_flag_combinations_are_usage_errors_and_create_nothing() {
    let root = scratch("usage");
    let home = root.join("never-created");
    for args in [
        vec!["sessions", "--json"],
        vec!["sessions", "--account", "work"],
        vec!["sessions", "--path", "."],
        vec!["sessions", "--all", "--json", "--account", "work"],
        vec!["sessions", "--all", "--account", "work"],
    ] {
        let r = run(&home, &root, &args);
        // clap's own usage error: exit 2, nothing on stdout.
        assert_eq!(r.code, 2, "{args:?}");
        assert!(r.stdout.is_empty(), "{args:?}: {}", r.stdout);
    }
    assert!(!home.exists());
    let _ = fs::remove_dir_all(&root);
}

/// The human listing is unchanged: same rows, still initializes its store.
/// Unix-only, because only there can `HOME` (and so the standard account)
/// be pointed at a scratch directory.
#[cfg(unix)]
#[test]
fn the_human_listing_is_unchanged() {
    let (root, home, project) = world("human");
    let fake_home = root.join("home");
    fs::create_dir_all(&fake_home).unwrap();
    let out = Command::new(claude_acc())
        .env("CLAUDE_SWITCH_HOME", &home)
        .env("HOME", &fake_home)
        .env("CLAUDE_ACC_LANG", "en")
        .current_dir(&project)
        .args(["sessions"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains(&format!("Sessions for {}", project.display())));
    assert!(stdout.contains(ID_A) && stdout.contains("work"), "{stdout}");
    assert!(
        stdout.contains(ID_B) && stdout.contains("other"),
        "{stdout}"
    );
    let _ = fs::remove_dir_all(&root);
}
