use crate::config::{AppConfig, validate_name};
use crate::i18n::{I18n, Msg};
use crate::machine;
use crate::sessions::machine as machine_key;
use crate::sessions::machine::{
    AccountLocation, KeyRefusal, ListError, MetaFs, PathStyle, QueryPathError, RealFs,
};
use crate::sessions::{self, SessionRef};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::io;
use std::path::PathBuf;

pub fn run(config: &AppConfig, i18n: &I18n, all: bool) -> i32 {
    let cwd = std::env::current_dir().ok();
    let slug = if all {
        None
    } else {
        cwd.as_deref().map(sessions::project_slug)
    };

    let found = sessions::list_all(config, slug.as_deref());
    if found.is_empty() {
        match (all, &cwd) {
            (false, Some(dir)) => {
                i18n.print(Msg::SessionsEmptyHere(dir.display().to_string()));
            }
            _ => i18n.print(Msg::SessionsEmpty),
        }
        return 0;
    }

    match (all, &cwd) {
        (false, Some(dir)) => i18n.print(Msg::SessionsHeader(dir.display().to_string())),
        _ => i18n.print(Msg::SessionsHeaderAll),
    }
    println!();

    let dups = sessions::duplicated_ids(&found);
    let rows = layout(&found, &dups, i18n);
    for row in &rows {
        println!("{}", row);
    }

    if !dups.is_empty() {
        println!();
        i18n.print(Msg::SessionsDuplicateNote);
    }
    println!();
    i18n.print(Msg::SessionsHintResume);
    0
}

/// Render one aligned row per session. Sessions whose id lives in more than
/// one account are marked, and the freshest copy of such an id is flagged —
/// that is the whole point of the listing: seeing at a glance which account
/// holds the version you actually want.
fn layout(found: &[SessionRef], dups: &[String], i18n: &I18n) -> Vec<String> {
    let acc_width = found.iter().map(|s| s.account.len()).max().unwrap_or(0);
    let age_cells: Vec<String> = found.iter().map(|s| age_cell(s, i18n)).collect();
    let age_width = age_cells
        .iter()
        .map(|c| c.chars().count())
        .max()
        .unwrap_or(0);
    let newest = newest_per_duplicated_id(found, dups);

    found
        .iter()
        .zip(&age_cells)
        .map(|(s, age)| {
            let pad = " ".repeat(age_width - age.chars().count());
            let marker = if newest.contains(&(s.id.as_str(), s.account.as_str())) {
                format!("  {}", i18n.msg(Msg::SessionsNewestCopy))
            } else {
                String::new()
            };
            format!(
                "  {}  {:<acc$}  {}{}  {:>9}{}",
                s.id,
                s.account,
                age,
                pad,
                sessions::human_size(s.size),
                marker,
                acc = acc_width,
            )
        })
        .collect()
}

/// `(id, account)` of the freshest copy of every id that exists in more than
/// one account. Ids present only once are never marked — there is nothing to
/// choose between.
fn newest_per_duplicated_id<'a>(
    found: &'a [SessionRef],
    dups: &[String],
) -> Vec<(&'a str, &'a str)> {
    dups.iter()
        .filter_map(|id| {
            found
                .iter()
                .filter(|s| &s.id == id)
                .max_by_key(|s| s.modified)
                .map(|s| (s.id.as_str(), s.account.as_str()))
        })
        .collect()
}

fn age_cell(s: &SessionRef, i18n: &I18n) -> String {
    match s.modified {
        Some(epoch) => i18n.msg(Msg::RelativeTime(sessions::age_secs(epoch))),
        None => "?".to_string(),
    }
}

/// `claude-acc sessions --json --account <name> [--path <dir>]` — the strict,
/// account-scoped machine listing (docs/machine-api.md). Shares nothing with
/// the human `run` above: one account, metadata only, typed refusals, and no
/// write of any kind (main.rs skips `config.init()` for it).
pub fn run_json(config: &AppConfig, path: Option<&OsStr>, account: &str) -> i32 {
    match evaluate(
        &RealFs,
        config,
        crate::identity::standard_token_dir(),
        path,
        account,
        &std::env::current_dir,
        PathStyle::native(),
    ) {
        Ok(fields) => machine::success(fields),
        Err(f) => machine::error(f.code, f.message, f.details),
    }
}

/// An operational failure, already shaped for the error envelope. Messages
/// are fixed text: no path, account directory or OS error string ever
/// reaches them.
#[derive(Debug)]
struct Failure {
    code: &'static str,
    message: &'static str,
    details: Value,
}

fn failure(code: &'static str, message: &'static str, details: Value) -> Failure {
    Failure {
        code,
        message,
        details,
    }
}

fn unsupported(refusal: KeyRefusal) -> Failure {
    failure(
        "PROJECT_KEY_UNSUPPORTED",
        "this path is outside the supported storage-key subset",
        json!({ "reason": refusal.reason() }),
    )
}

/// The whole decision, with every outside input injected: the filesystem,
/// the standard account's directory and the working directory — so tests
/// never reach the real `~/.claude` or depend on the process cwd.
///
/// Order: account name (pure) → query path (lexical, then a non-following
/// stat of each ancestor) → the one account's storage chain → enumeration.
fn evaluate(
    fs: &dyn MetaFs,
    config: &AppConfig,
    standard_dir: Option<PathBuf>,
    path: Option<&OsStr>,
    account: &str,
    cwd: &dyn Fn() -> io::Result<PathBuf>,
    style: PathStyle,
) -> Result<Value, Failure> {
    let location = if account == sessions::DEFAULT_LABEL {
        AccountLocation::Standard(standard_dir)
    } else if validate_name(account) {
        AccountLocation::Managed {
            store_root: config.base_dir.clone(),
            accounts_dir: config.accounts_dir(),
            account_dir: config.account_path(account),
        }
    } else {
        return Err(failure(
            "ACCOUNT_INVALID",
            "account name is not valid",
            json!({}),
        ));
    };

    let raw = path
        .map(machine_key::strict_bmp_text)
        .transpose()
        .map_err(unsupported)?;
    let needs_cwd = match raw.as_deref() {
        None => true,
        Some(r) => matches!(
            machine_key::classify(r, style),
            Ok(machine_key::Spelling::Relative(_))
        ),
    };
    let cwd_text = if needs_cwd {
        let dir = cwd().map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                failure("PATH_NOT_FOUND", "path does not exist", json!({}))
            } else {
                failure("PATH_UNREADABLE", "path could not be inspected", json!({}))
            }
        })?;
        Some(machine_key::strict_bmp_text(dir.as_os_str()).map_err(unsupported)?)
    } else {
        None
    };
    let query = machine_key::derive_query_key(raw.as_deref(), cwd_text.as_deref(), style)
        .map_err(unsupported)?;

    machine_key::check_query_path(fs, &query.query_path, style).map_err(|e| match e {
        QueryPathError::NotFound => failure("PATH_NOT_FOUND", "path does not exist", json!({})),
        QueryPathError::NotDirectory => {
            failure("PATH_NOT_DIRECTORY", "path is not a directory", json!({}))
        }
        QueryPathError::Unreadable => {
            failure("PATH_UNREADABLE", "path could not be inspected", json!({}))
        }
        QueryPathError::ReparsePoint => unsupported(KeyRefusal::ReparsePointInPath),
    })?;

    let listing = machine_key::list_account_sessions(fs, &location, &query.project_key, style)
        .map_err(|e| match e {
            ListError::AccountNotFound => {
                failure("ACCOUNT_NOT_FOUND", "no such account", json!({}))
            }
            ListError::StoreUnreadable { stage, reason } => failure(
                "CONFIG_STORE_UNREADABLE",
                "claude-acc's account store could not be inspected",
                json!({ "stage": stage, "reason": reason }),
            ),
            ListError::KeyAmbiguous { matching_folders } => failure(
                "PROJECT_KEY_AMBIGUOUS",
                "more than one project folder matches this storage key",
                json!({ "matching_folders": matching_folders }),
            ),
            ListError::Incomplete { stage, reason } => failure(
                "ENUMERATION_INCOMPLETE",
                "session storage could not be enumerated completely",
                json!({ "stage": stage, "reason": reason }),
            ),
        })?;

    let rows: Vec<Value> = listing
        .sessions
        .iter()
        .map(|s| {
            json!({
                "session_id": s.session_id,
                "last_modified": crate::identity::epoch_to_iso8601(s.modified_epoch),
                "size_bytes": s.size_bytes,
            })
        })
        .collect();
    Ok(json!({
        "query_path": query.query_path,
        "account": account,
        "project_key": query.project_key,
        "association": "storage_key",
        "project_folder": if listing.project_folder_found { "found" } else { "absent" },
        "ignored_entries": listing.ignored_entries,
        "sessions": rows,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Lang;
    use crate::test_scratch::Scratch;
    use std::path::PathBuf;

    fn i18n() -> I18n {
        I18n { lang: Lang::En }
    }

    fn session(id: &str, account: &str, modified: u64, size: u64) -> SessionRef {
        SessionRef {
            id: id.to_string(),
            account: account.to_string(),
            project: "proj".to_string(),
            path: PathBuf::from(format!("/tmp/{}.jsonl", id)),
            modified: Some(modified),
            size,
        }
    }

    #[test]
    fn newest_copy_is_the_one_with_the_latest_mtime() {
        let found = vec![
            session("dup", "work", 100, 10),
            session("dup", "default", 900, 10),
        ];
        let newest = newest_per_duplicated_id(&found, &["dup".to_string()]);
        assert_eq!(newest, vec![("dup", "default")]);
    }

    #[test]
    fn unique_ids_are_never_marked_newest() {
        let found = vec![session("only", "work", 100, 10)];
        assert!(newest_per_duplicated_id(&found, &[]).is_empty());
    }

    #[test]
    fn rows_mark_only_the_freshest_duplicate() {
        let found = vec![
            session("dup", "default", 900, 10),
            session("dup", "work", 100, 10),
        ];
        let rows = layout(&found, &["dup".to_string()], &i18n());
        assert!(rows[0].contains("newest"), "{}", rows[0]);
        assert!(!rows[1].contains("newest"), "{}", rows[1]);
    }

    #[test]
    fn rows_align_account_column_across_differing_name_lengths() {
        let found = vec![
            session("a", "work", 900, 10),
            session("b", "a-very-long-account", 800, 10),
        ];
        let rows = layout(&found, &[], &i18n());
        // Both rows put the age cell at the same column.
        let at = |r: &String| r.find("ago").expect("age cell present");
        assert_eq!(at(&rows[0]), at(&rows[1]));
    }

    // --- sessions --json ---------------------------------------------------

    use crate::sessions::machine::EntryKind;
    use crate::sessions::machine::testing::{Fault, FaultFs};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use std::time::{Duration, UNIX_EPOCH};

    const ID_A: &str = "0266a566-0336-4055-8f05-c553d368528e";
    const ID_B: &str = "7f3c0b12-9a4e-4d1b-8c2e-5b6a7d8e9f01";

    /// A synthetic world: a store with accounts `work` and `other`, a
    /// synthetic standard-account directory, and a project directory whose
    /// sessions both accounts hold. Nothing here is the real home.
    struct World {
        root: Scratch,
        config: AppConfig,
        standard: PathBuf,
        project: PathBuf,
        key: String,
    }

    /// A create-new scratch root, removed when dropped (crate::test_scratch).
    fn scratch(tag: &str) -> Scratch {
        Scratch::new(&format!("sjson-{tag}"))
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

    fn world(tag: &str) -> World {
        let root = scratch(tag);
        let project = root.join("proj");
        fs::create_dir_all(&project).unwrap();
        let key = machine_key::storage_key(project.to_str().unwrap()).unwrap();
        let config = AppConfig {
            base_dir: root.join("switch"),
        };
        let standard = root.join("standard-claude");
        transcript(
            &config.account_path("work").join("projects").join(&key),
            ID_A,
            1_767_000_000,
        );
        transcript(
            &config.account_path("other").join("projects").join(&key),
            ID_B,
            1_768_000_000,
        );
        transcript(&standard.join("projects").join(&key), ID_B, 1_766_000_000);
        World {
            root,
            config,
            standard,
            project,
            key,
        }
    }

    fn eval(
        w: &World,
        fs: &dyn MetaFs,
        path: Option<&Path>,
        account: &str,
    ) -> Result<Value, Failure> {
        let cwd = w.project.clone();
        evaluate(
            fs,
            &w.config,
            Some(w.standard.clone()),
            path.map(Path::as_os_str),
            account,
            &move || Ok(cwd.clone()),
            PathStyle::native(),
        )
    }

    fn code(r: Result<Value, Failure>) -> &'static str {
        r.expect_err("an error").code
    }

    /// Every path under `root` with its size and mtime — what "nothing
    /// changed" is measured against.
    fn snapshot(root: &Path) -> BTreeMap<PathBuf, (bool, u64, Option<std::time::SystemTime>)> {
        let mut out = BTreeMap::new();
        fn walk(
            dir: &Path,
            out: &mut BTreeMap<PathBuf, (bool, u64, Option<std::time::SystemTime>)>,
        ) {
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
        walk(root, &mut out);
        out
    }

    #[test]
    fn json_lists_only_the_requested_account() {
        let w = world("happy");
        let doc = eval(&w, &RealFs, Some(&w.project), "work").unwrap();
        assert_eq!(doc["account"], "work");
        assert_eq!(doc["association"], "storage_key");
        assert_eq!(doc["project_folder"], "found");
        assert_eq!(doc["project_key"], w.key.as_str());
        assert_eq!(doc["query_path"], w.project.to_str().unwrap());
        assert_eq!(doc["ignored_entries"], 0);
        let rows = doc["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["session_id"], ID_A);
        assert_eq!(rows[0]["last_modified"], "2025-12-29T09:20:00Z");
        assert_eq!(rows[0]["size_bytes"], 26);

        // Exactly the contract's fields — no other-account, liveness,
        // ownership or path-to-config field.
        let keys: Vec<&String> = doc.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            vec![
                "account",
                "association",
                "ignored_entries",
                "project_folder",
                "project_key",
                "query_path",
                "sessions"
            ]
        );
        let row_keys: Vec<&String> = rows[0].as_object().unwrap().keys().collect();
        assert_eq!(row_keys, vec!["last_modified", "session_id", "size_bytes"]);
        let text = doc.to_string();
        assert!(!text.contains(ID_B), "another account's session leaked");
        assert!(!text.contains("other"));
        assert!(!text.contains("switch"), "a config path leaked");
        assert!(!text.contains("SECRET"), "transcript content leaked");
    }

    #[test]
    fn json_default_account_is_the_injected_standard_directory() {
        let w = world("default");
        let doc = eval(&w, &RealFs, Some(&w.project), "default").unwrap();
        assert_eq!(doc["account"], "default");
        assert_eq!(doc["sessions"][0]["session_id"], ID_B);
        // Never falls back: without a standard directory there is no account.
        let none = evaluate(
            &RealFs,
            &w.config,
            None,
            Some(w.project.as_os_str()),
            "default",
            &|| Ok(PathBuf::new()),
            PathStyle::native(),
        );
        assert_eq!(code(none), "ACCOUNT_NOT_FOUND");
    }

    #[test]
    fn json_omitted_and_relative_paths_resolve_against_the_cwd() {
        let w = world("cwd");
        let omitted = eval(&w, &RealFs, None, "work").unwrap();
        assert_eq!(omitted["query_path"], w.project.to_str().unwrap());
        let cwd = w.root.to_path_buf();
        let relative = evaluate(
            &RealFs,
            &w.config,
            None,
            Some(OsStr::new("proj")),
            "work",
            &move || Ok(cwd.clone()),
            PathStyle::native(),
        )
        .unwrap();
        assert_eq!(relative["project_key"], w.key.as_str());
    }

    #[test]
    fn json_cwd_failures_are_not_collapsed() {
        let w = world("cwdfail");
        for (kind, want) in [
            (io::ErrorKind::NotFound, "PATH_NOT_FOUND"),
            (io::ErrorKind::PermissionDenied, "PATH_UNREADABLE"),
        ] {
            let r = evaluate(
                &RealFs,
                &w.config,
                None,
                None,
                "work",
                &move || Err(io::Error::from(kind)),
                PathStyle::native(),
            );
            assert_eq!(code(r), want);
        }
    }

    #[test]
    fn json_invalid_and_missing_accounts() {
        let w = world("accounts");
        for bad in ["", "../work", "a b", "work/x", "work\\x", "wörk"] {
            assert_eq!(
                code(eval(&w, &RealFs, Some(&w.project), bad)),
                "ACCOUNT_INVALID",
                "{bad}"
            );
        }
        assert_eq!(
            code(eval(&w, &RealFs, Some(&w.project), "nobody")),
            "ACCOUNT_NOT_FOUND"
        );
    }

    #[test]
    fn json_path_errors() {
        let w = world("paths");
        fs::write(w.root.join("afile"), b"").unwrap();
        assert_eq!(
            code(eval(&w, &RealFs, Some(&w.root.join("missing")), "work")),
            "PATH_NOT_FOUND"
        );
        assert_eq!(
            code(eval(&w, &RealFs, Some(&w.root.join("afile")), "work")),
            "PATH_NOT_DIRECTORY"
        );
        let denied = FaultFs::with(vec![(
            w.project.clone(),
            Fault::Meta(io::ErrorKind::PermissionDenied),
        )]);
        assert_eq!(
            code(eval(&w, &denied, Some(&w.project), "work")),
            "PATH_UNREADABLE"
        );
        let linked = FaultFs::with(vec![(
            w.project.clone(),
            Fault::MetaAs(crate::sessions::machine::EntryKind::Link),
        )]);
        let r = eval(&w, &linked, Some(&w.project), "work");
        let f = r.err().unwrap();
        assert_eq!(f.code, "PROJECT_KEY_UNSUPPORTED");
        assert_eq!(f.details["reason"], "reparse_point_in_path");
    }

    #[test]
    fn json_unc_and_verbatim_paths_are_refused_before_any_filesystem_access() {
        let w = world("unc");
        for (raw, reason) in [
            ("\\\\server\\share\\proj", "unc_path"),
            ("\\\\?\\C:\\proj", "verbatim_path"),
            ("\\\\.\\C:\\proj", "verbatim_path"),
        ] {
            let fs = FaultFs::default();
            let r = evaluate(
                &fs,
                &w.config,
                None,
                Some(OsStr::new(raw)),
                "work",
                &|| panic!("the cwd is not needed"),
                PathStyle::Windows,
            );
            let f = r.err().unwrap();
            assert_eq!(f.code, "PROJECT_KEY_UNSUPPORTED");
            assert_eq!(f.details["reason"], reason);
            assert!(
                fs.touched.borrow().is_empty(),
                "{raw} reached the filesystem"
            );
        }
    }

    #[test]
    fn json_storage_failures_map_to_typed_codes() {
        let w = world("storage");
        let projects = w.config.account_path("work").join("projects");
        let cases = vec![
            (
                w.config.base_dir.clone(),
                Fault::Meta(io::ErrorKind::PermissionDenied),
                "CONFIG_STORE_UNREADABLE",
            ),
            (
                projects.clone(),
                Fault::Meta(io::ErrorKind::PermissionDenied),
                "ENUMERATION_INCOMPLETE",
            ),
            (
                projects.join(&w.key).join(format!("{ID_A}.jsonl")),
                Fault::Meta(io::ErrorKind::NotFound),
                "ENUMERATION_INCOMPLETE",
            ),
        ];
        for (at, fault, want) in cases {
            let fs = FaultFs::with(vec![(at, fault)]);
            let r = eval(&w, &fs, Some(&w.project), "work");
            let f = r.err().unwrap();
            assert_eq!(f.code, want, "{f:?}");
            // Only typed details — never a path or an OS message.
            let text = machine::build_error(f.code, f.message, f.details).to_string();
            assert!(!text.contains(w.root.to_str().unwrap()), "{text}");
        }
    }

    #[test]
    fn json_redirected_storage_and_duplicates_are_typed_failures() {
        let w = world("hardening");
        // A query directory outside `w.root`, so a fault on `w.root` hits only
        // the storage chain, not the queried path's own ancestors.
        let elsewhere = scratch("hardening-query");
        let key_dir = w.config.account_path("work").join("projects").join(&w.key);
        let id = format!("{ID_A}.jsonl");
        let cases = vec![
            // A link above the managed store root (`w.root` holds `switch/`).
            (
                "work",
                w.root.to_path_buf(),
                Fault::MetaAs(EntryKind::Link),
                "CONFIG_STORE_UNREADABLE",
                json!({ "stage": "store_ancestor", "reason": "reparse_point" }),
            ),
            // The same link above the injected standard directory.
            (
                "default",
                w.root.to_path_buf(),
                Fault::MetaAs(EntryKind::Link),
                "ENUMERATION_INCOMPLETE",
                json!({ "stage": "account_ancestor", "reason": "reparse_point" }),
            ),
            (
                "work",
                w.root.to_path_buf(),
                Fault::Meta(io::ErrorKind::PermissionDenied),
                "CONFIG_STORE_UNREADABLE",
                json!({ "stage": "store_ancestor", "reason": "unreadable" }),
            ),
            (
                "work",
                key_dir.clone(),
                Fault::List(vec![id.clone().into(), id.clone().into()]),
                "ENUMERATION_INCOMPLETE",
                json!({ "stage": "entry", "reason": "duplicate_session_id" }),
            ),
        ];
        for (account, at, fault, code, details) in cases {
            let query = if code == "ENUMERATION_INCOMPLETE" && account == "work" {
                w.project.clone()
            } else {
                elsewhere.to_path_buf()
            };
            let fs = FaultFs::with(vec![(at, fault)]);
            let f = eval(&w, &fs, Some(&query), account).err().unwrap();
            assert_eq!((f.code, &f.details), (code, &details), "{account}");
            let doc = machine::build_error(f.code, f.message, f.details);
            assert!(doc.get("sessions").is_none(), "no partial result");
            assert!(!doc.to_string().contains(w.root.to_str().unwrap()));
        }
    }

    #[test]
    fn json_ambiguity_reports_only_a_count() {
        let w = world("ambig");
        let projects = w.config.account_path("work").join("projects");
        let fs = FaultFs::with(vec![(
            projects,
            Fault::List(vec![w.key.clone().into(), w.key.clone().into()]),
        )]);
        let f = eval(&w, &fs, Some(&w.project), "work").err().unwrap();
        assert_eq!(f.code, "PROJECT_KEY_AMBIGUOUS");
        assert_eq!(f.details, json!({ "matching_folders": 2 }));
    }

    #[test]
    fn json_never_writes_on_success_or_failure() {
        let w = world("nowrite");
        let before = snapshot(&w.root);
        let _ = eval(&w, &RealFs, Some(&w.project), "work").unwrap();
        let _ = eval(&w, &RealFs, Some(&w.project), "default").unwrap();
        let _ = eval(&w, &RealFs, Some(&w.root.join("missing")), "work");
        let _ = eval(&w, &RealFs, Some(&w.project), "nobody");
        let _ = eval(&w, &RealFs, Some(&w.project), "../bad");
        assert_eq!(snapshot(&w.root), before);

        // An absent store stays absent.
        let config = AppConfig {
            base_dir: w.root.join("never-created"),
        };
        let r = evaluate(
            &RealFs,
            &config,
            None,
            Some(w.project.as_os_str()),
            "work",
            &|| Ok(PathBuf::new()),
            PathStyle::native(),
        );
        assert_eq!(code(r), "ACCOUNT_NOT_FOUND");
        assert!(!config.base_dir.exists());
    }

    #[test]
    fn json_an_unrelated_broken_account_changes_nothing() {
        let w = world("unrelated");
        let fs = FaultFs::with(vec![(
            w.config.account_path("other"),
            Fault::Meta(io::ErrorKind::PermissionDenied),
        )]);
        let doc = eval(&w, &fs, Some(&w.project), "work").unwrap();
        assert_eq!(doc["sessions"][0]["session_id"], ID_A);
        assert!(!fs.touched_any_under(&w.config.account_path("other")));
        assert!(!fs.touched_any_under(&w.standard));
    }

    #[test]
    fn json_absent_folder_is_success_with_zero_ignored() {
        let w = world("absent");
        fs::remove_dir_all(w.config.account_path("work").join("projects")).unwrap();
        let doc = eval(&w, &RealFs, Some(&w.project), "work").unwrap();
        assert_eq!(doc["project_folder"], "absent");
        assert_eq!(doc["ignored_entries"], 0);
        assert_eq!(doc["sessions"], json!([]));
    }

    #[test]
    fn rows_show_size_and_account() {
        let found = vec![session("abc", "work", 900, 2048)];
        let rows = layout(&found, &[], &i18n());
        assert!(rows[0].contains("abc"));
        assert!(rows[0].contains("work"));
        assert!(rows[0].contains("2 KB"));
    }
}
