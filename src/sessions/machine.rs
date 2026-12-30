//! The strict, account-scoped, metadata-only listing behind the machine
//! contract `claude-acc sessions --json` (docs/machine-api.md).
//!
//! Deliberately separate from the human listing in the parent module. That
//! one is forgiving — it slugifies whatever the cwd looks like, walks every
//! account, and turns an unreadable directory into "nothing here" — which is
//! right for a person glancing at a table and wrong for a program deciding
//! what to offer. Everything here either answers exactly or refuses with a
//! typed reason:
//!
//! - **One account.** Only the requested account's own directory chain is
//!   touched; no other account is listed, stat'ed or opened.
//! - **No redirected storage.** Every ancestor of the store root (or of the
//!   standard directory), from the filesystem root down, and every directory
//!   of the account's chain is stat'ed without following it before anything
//!   inside is listed. A link anywhere in it is refused; there is no trusted
//!   prefix and no platform exemption, and nothing is canonicalized.
//! - **Metadata only.** [`MetaFs`] can list a directory's entry names and
//!   stat a path without following it. It has no way to open a file, so no
//!   transcript, credential or `.claude.json` can be read through it.
//! - **Storage-key association, nothing more.** Claude Code names a project's
//!   folder by replacing every non-alphanumeric character of the working
//!   directory with `-`. Distinct directories can share that name
//!   (`C:\a-b`, `C:\a_b`, `C:\a\b`), and nothing in the storage metadata can
//!   tell them apart. A listed session is one stored under this path's key —
//!   not proof that it was started in this directory, under this account, or
//!   that a later `--resume` will reopen it here.
//! - **The supported subset is explicit.** A path the mapping cannot be
//!   reproduced for exactly (too long for the undocumented hash suffix,
//!   outside the Basic Multilingual Plane, verbatim/device/UNC/drive-relative
//!   spellings, `.`/`..` components, symlinks and reparse points) is refused,
//!   never quietly mapped to an empty list.
//! - **No partial answers.** Any failure to enumerate fails the whole call.
//!
//! The checks are best-effort against concurrent change: a directory can be
//! swapped between one stat and the next. Nothing here claims an atomic
//! snapshot or race-proof containment; it claims that every step it did take
//! refused to follow a link and refused to guess.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Upstream truncates a converted folder name longer than this and appends a
/// hash of the full path. The hash is not documented, so a key past this
/// length is refused rather than guessed at.
pub const MAX_KEY_UNITS: usize = 200;

/// `9999-12-31T23:59:59Z` — the last second a four-digit RFC 3339 year holds.
const MAX_RFC3339_EPOCH: u64 = 253_402_300_799;

/// Which platform's path grammar to apply. A parameter rather than a `cfg`
/// so both grammars are tested on every platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathStyle {
    Windows,
    Posix,
}

impl PathStyle {
    pub fn native() -> Self {
        if cfg!(windows) {
            PathStyle::Windows
        } else {
            PathStyle::Posix
        }
    }

    fn separator(self) -> char {
        match self {
            PathStyle::Windows => '\\',
            PathStyle::Posix => '/',
        }
    }

    /// Byte length of the root of an already-classified absolute spelling:
    /// `X:\` or `/`.
    fn root_len(self) -> usize {
        match self {
            PathStyle::Windows => 3,
            PathStyle::Posix => 1,
        }
    }
}

/// Why a path is outside the supported storage-key subset. Each maps to one
/// stable `details.reason` of `PROJECT_KEY_UNSUPPORTED`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRefusal {
    KeyTooLong,
    NonBmpCharacter,
    InvalidUnicode,
    VerbatimPath,
    UncPath,
    AmbiguousPath,
    RelativeComponent,
    ReparsePointInPath,
}

impl KeyRefusal {
    pub fn reason(self) -> &'static str {
        match self {
            KeyRefusal::KeyTooLong => "key_too_long",
            KeyRefusal::NonBmpCharacter => "non_bmp_character",
            KeyRefusal::InvalidUnicode => "invalid_unicode",
            KeyRefusal::VerbatimPath => "verbatim_path",
            KeyRefusal::UncPath => "unc_path",
            KeyRefusal::AmbiguousPath => "ambiguous_path",
            KeyRefusal::RelativeComponent => "relative_component",
            KeyRefusal::ReparsePointInPath => "reparse_point_in_path",
        }
    }
}

// ---------------------------------------------------------------------------
// Text and key derivation (pure)
// ---------------------------------------------------------------------------

/// Decode an OS string with no lossy step: valid Unicode restricted to the
/// Basic Multilingual Plane, or a typed refusal.
pub fn strict_bmp_text(text: &OsStr) -> Result<String, KeyRefusal> {
    strict_bmp_from_units(&os_units(text)?)
}

#[cfg(windows)]
fn os_units(text: &OsStr) -> Result<Vec<u16>, KeyRefusal> {
    use std::os::windows::ffi::OsStrExt;
    Ok(text.encode_wide().collect())
}

#[cfg(not(windows))]
fn os_units(text: &OsStr) -> Result<Vec<u16>, KeyRefusal> {
    text.to_str()
        .map(|s| s.encode_utf16().collect())
        .ok_or(KeyRefusal::InvalidUnicode)
}

/// The pure half of [`strict_bmp_text`]. A surrogate pair is a valid
/// character outside the BMP — refused because how upstream counts and maps
/// it is not established. A lone surrogate is not text at all.
pub fn strict_bmp_from_units(units: &[u16]) -> Result<String, KeyRefusal> {
    let mut out = String::with_capacity(units.len());
    for (i, &unit) in units.iter().enumerate() {
        match unit {
            0xD800..=0xDBFF => {
                let paired = units
                    .get(i + 1)
                    .is_some_and(|next| (0xDC00..=0xDFFF).contains(next));
                return Err(if paired {
                    KeyRefusal::NonBmpCharacter
                } else {
                    KeyRefusal::InvalidUnicode
                });
            }
            0xDC00..=0xDFFF => return Err(KeyRefusal::InvalidUnicode),
            _ => match char::from_u32(u32::from(unit)) {
                Some(c) => out.push(c),
                None => return Err(KeyRefusal::InvalidUnicode),
            },
        }
    }
    Ok(out)
}

/// A spelling sorted into absolute or relative, before any component check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spelling {
    Absolute(String),
    Relative(String),
}

/// Classify a spelling lexically, refusing the forms whose meaning depends on
/// more than the string itself. Never touches the filesystem — a UNC path in
/// particular is refused before anything could turn it into network I/O.
pub fn classify(raw: &str, style: PathStyle) -> Result<Spelling, KeyRefusal> {
    if raw.is_empty() {
        return Err(KeyRefusal::AmbiguousPath);
    }
    match style {
        PathStyle::Windows => {
            let s = raw.replace('/', "\\");
            if s.starts_with("\\\\?") || s.starts_with("\\\\.") || s.starts_with("\\??\\") {
                return Err(KeyRefusal::VerbatimPath);
            }
            if s.starts_with("\\\\") {
                return Err(KeyRefusal::UncPath);
            }
            // Rooted on whatever the current drive happens to be.
            if s.starts_with('\\') {
                return Err(KeyRefusal::AmbiguousPath);
            }
            let b = s.as_bytes();
            if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
                // `C:foo` / `C:` are relative to that drive's own cwd.
                return if b.len() >= 3 && b[2] == b'\\' {
                    Ok(Spelling::Absolute(s))
                } else {
                    Err(KeyRefusal::AmbiguousPath)
                };
            }
            Ok(Spelling::Relative(s))
        }
        PathStyle::Posix => {
            // POSIX leaves a leading `//` implementation-defined.
            if raw.starts_with("//") {
                return Err(KeyRefusal::AmbiguousPath);
            }
            if raw.starts_with('/') {
                Ok(Spelling::Absolute(raw.to_string()))
            } else {
                Ok(Spelling::Relative(raw.to_string()))
            }
        }
    }
}

/// A validated query: the absolute spelling and the storage key derived
/// from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryKey {
    /// Native separators, trailing separators trimmed (a root is kept).
    /// Never canonicalized: canonicalization would resolve links and, on
    /// Windows, produce a `\\?\` spelling with a different key.
    pub query_path: String,
    pub project_key: String,
}

/// Derive the query path and its storage key. `raw` is `--path` when given;
/// `cwd` is consulted only when `raw` is absent or relative, and is then held
/// to exactly the same rules. Both must already be strict text
/// ([`strict_bmp_text`]).
pub fn derive_query_key(
    raw: Option<&str>,
    cwd: Option<&str>,
    style: PathStyle,
) -> Result<QueryKey, KeyRefusal> {
    let absolute_base = || -> Result<String, KeyRefusal> {
        match classify(cwd.ok_or(KeyRefusal::AmbiguousPath)?, style)? {
            Spelling::Absolute(a) => Ok(a),
            Spelling::Relative(_) => Err(KeyRefusal::AmbiguousPath),
        }
    };
    let absolute = match raw {
        Some(raw) => match classify(raw, style)? {
            Spelling::Absolute(a) => a,
            Spelling::Relative(rel) => {
                let base = absolute_base()?;
                let sep = style.separator();
                let root = &base[..style.root_len()];
                let rest = base[style.root_len()..].trim_end_matches(sep);
                if rest.is_empty() {
                    format!("{root}{rel}")
                } else {
                    format!("{root}{rest}{sep}{rel}")
                }
            }
        },
        None => absolute_base()?,
    };
    let query_path = check_components(&absolute, style)?;
    let project_key = storage_key(&query_path)?;
    Ok(QueryKey {
        query_path,
        project_key,
    })
}

/// Walk the components of an absolute spelling, refusing anything whose
/// meaning a normalizer would change, and return it with trailing separators
/// trimmed. `.`/`..` are checked first and on the raw text, so no
/// normalization can erase them before they are seen.
fn check_components(absolute: &str, style: PathStyle) -> Result<String, KeyRefusal> {
    let sep = style.separator();
    let (root, rest) = absolute.split_at(style.root_len());
    let rest = rest.trim_end_matches(sep);
    if rest.is_empty() {
        return Ok(root.to_string());
    }
    for component in rest.split(sep) {
        if component.is_empty() {
            return Err(KeyRefusal::AmbiguousPath);
        }
        if component == "." || component == ".." {
            return Err(KeyRefusal::RelativeComponent);
        }
        if style == PathStyle::Windows && windows_component_is_ambiguous(component) {
            return Err(KeyRefusal::AmbiguousPath);
        }
    }
    Ok(format!("{root}{rest}"))
}

/// A Windows component the OS would rewrite or reinterpret: trailing dots
/// and spaces (stripped by Win32 normalization), a stream separator or
/// wildcard, a control character, or a DOS device name.
fn windows_component_is_ambiguous(component: &str) -> bool {
    if component.ends_with('.') || component.ends_with(' ') {
        return true;
    }
    if component
        .chars()
        .any(|c| matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*') || u32::from(c) < 0x20)
    {
        return true;
    }
    let stem = component
        .split('.')
        .next()
        .unwrap_or(component)
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    // Microsoft's Win32 naming rules reserve COM1–COM9 and LPT1–LPT9 and,
    // because Windows reads the ISO 8859-1 superscript digits as digits,
    // COM¹ COM² COM³ and LPT¹ LPT² LPT³ — in every directory and with any
    // extension. COM0 and LPT0 are not reserved.
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix).is_some_and(|rest| {
            let mut digits = rest.chars();
            matches!(
                (digits.next(), digits.next()),
                (Some('1'..='9' | '\u{B9}' | '\u{B2}' | '\u{B3}'), None)
            )
        })
    };
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT")
}

/// The documented upstream mapping, within the supported subset: ASCII
/// letters and digits unchanged, every other UTF-16 code unit becomes `-`,
/// and the length is counted in UTF-16 code units. Separate from the human
/// listing's `project_slug`, which stays exactly as it was.
pub fn storage_key(path: &str) -> Result<String, KeyRefusal> {
    let mut key = String::with_capacity(path.len());
    for c in path.chars() {
        if c.len_utf16() != 1 {
            return Err(KeyRefusal::NonBmpCharacter);
        }
        key.push(if c.is_ascii_alphanumeric() { c } else { '-' });
    }
    // Every character above is exactly one code unit and the key is ASCII,
    // so its byte length is its UTF-16 length.
    if key.len() > MAX_KEY_UNITS {
        return Err(KeyRefusal::KeyTooLong);
    }
    Ok(key)
}

/// Whether a `projects/` entry name is the folder for `key`. Windows folders
/// are matched ASCII case-insensitively, the way NTFS itself treats them;
/// everywhere else the match is exact.
pub fn key_matches(name: &str, key: &str, style: PathStyle) -> bool {
    match style {
        PathStyle::Windows => name.eq_ignore_ascii_case(key),
        PathStyle::Posix => name == key,
    }
}

/// The session id in an eligible transcript name: a canonical lower-case
/// UUID followed by exactly `.jsonl`. Anything else is not a session.
pub fn eligible_session_id(name: &str) -> Option<&str> {
    let id = name.strip_suffix(".jsonl")?;
    is_canonical_uuid(id).then_some(id)
}

/// `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`, lower-case hex only.
pub fn is_canonical_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, &c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_digit() || (b'a'..=b'f').contains(&c),
        })
}

/// Whole seconds since the epoch, if the time is representable as an
/// RFC 3339 UTC timestamp with a four-digit year. Earlier than 1970 or past
/// 9999 is refused rather than clamped.
pub fn representable_epoch(t: SystemTime) -> Option<u64> {
    let secs = t.duration_since(UNIX_EPOCH).ok()?.as_secs();
    (secs <= MAX_RFC3339_EPOCH).then_some(secs)
}

// ---------------------------------------------------------------------------
// Metadata access
// ---------------------------------------------------------------------------

/// What a non-following stat says about a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Directory,
    File,
    /// A symlink, or on Windows anything carrying a reparse point (junction,
    /// mount point, cloud placeholder, ...). Never followed.
    Link,
    Other,
}

#[derive(Debug)]
pub struct EntryMeta {
    pub kind: EntryKind,
    pub len: u64,
    pub modified: io::Result<SystemTime>,
}

/// The only filesystem access this listing has: entry names, and a stat that
/// does not follow links. There is deliberately no way to open a file.
pub trait MetaFs {
    fn symlink_metadata(&self, path: &Path) -> io::Result<EntryMeta>;
    /// Every entry name, or the error the iteration hit at that point.
    fn read_dir_names(&self, path: &Path) -> io::Result<Vec<io::Result<OsString>>>;
}

/// [`MetaFs`] over the real filesystem.
pub struct RealFs;

impl MetaFs for RealFs {
    fn symlink_metadata(&self, path: &Path) -> io::Result<EntryMeta> {
        let meta = std::fs::symlink_metadata(path)?;
        Ok(EntryMeta {
            kind: entry_kind(&meta),
            len: meta.len(),
            modified: meta.modified(),
        })
    }

    fn read_dir_names(&self, path: &Path) -> io::Result<Vec<io::Result<OsString>>> {
        Ok(std::fs::read_dir(path)?
            .map(|entry| entry.map(|e| e.file_name()))
            .collect())
    }
}

fn entry_kind(meta: &std::fs::Metadata) -> EntryKind {
    let file_type = meta.file_type();
    if file_type.is_symlink() || has_reparse_point(meta) {
        EntryKind::Link
    } else if file_type.is_dir() {
        EntryKind::Directory
    } else if file_type.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    }
}

/// `FILE_ATTRIBUTE_REPARSE_POINT`. Std cannot read the reparse tag on stable,
/// so every reparse point counts — a junction and a cloud placeholder alike.
#[cfg(windows)]
fn has_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn has_reparse_point(_meta: &std::fs::Metadata) -> bool {
    false
}

// ---------------------------------------------------------------------------
// Query path validation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryPathError {
    NotFound,
    NotDirectory,
    /// The path or an ancestor could not be inspected — kept distinct from
    /// "not found" so an access failure never masquerades as absence.
    Unreadable,
    /// The path or an ancestor is a symlink or reparse point.
    ReparsePoint,
}

/// Stat the query path and each ancestor from the root down, without
/// following anything, before any of them is traversed by a later step.
pub fn check_query_path(
    fs: &dyn MetaFs,
    query_path: &str,
    style: PathStyle,
) -> Result<(), QueryPathError> {
    let prefixes = path_prefixes(query_path, style);
    let last = prefixes.len() - 1;
    for (i, prefix) in prefixes.iter().enumerate() {
        match fs.symlink_metadata(Path::new(prefix)) {
            Err(e) if is_absent(&e) => return Err(QueryPathError::NotFound),
            Err(_) => return Err(QueryPathError::Unreadable),
            Ok(meta) => match meta.kind {
                EntryKind::Link => return Err(QueryPathError::ReparsePoint),
                EntryKind::Directory => {}
                _ if i == last => return Err(QueryPathError::NotDirectory),
                _ => return Err(QueryPathError::NotFound),
            },
        }
    }
    Ok(())
}

/// `C:\`, `C:\a`, `C:\a\b` — the root and then each ancestor down to the path.
fn path_prefixes(path: &str, style: PathStyle) -> Vec<String> {
    let sep = style.separator();
    let (root, rest) = path.split_at(style.root_len());
    let mut out = vec![root.to_string()];
    let mut acc = root.to_string();
    if !rest.is_empty() {
        for (i, component) in rest.split(sep).enumerate() {
            if i > 0 {
                acc.push(sep);
            }
            acc.push_str(component);
            out.push(acc.clone());
        }
    }
    out
}

fn is_absent(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

// ---------------------------------------------------------------------------
// Account-scoped enumeration
// ---------------------------------------------------------------------------

/// Where the one requested account keeps its config directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountLocation {
    /// A managed account: `<store_root>/accounts/<name>`.
    Managed {
        store_root: PathBuf,
        accounts_dir: PathBuf,
        account_dir: PathBuf,
    },
    /// The standard account, `~/.claude`. `None` when no home directory can
    /// be determined. Supplied by the caller — never derived here from an
    /// inherited `CLAUDE_CONFIG_DIR`.
    Standard(Option<PathBuf>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMeta {
    pub session_id: String,
    pub modified_epoch: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub project_folder_found: bool,
    pub ignored_entries: u64,
    pub sessions: Vec<SessionMeta>,
}

impl Listing {
    fn absent() -> Self {
        Listing {
            project_folder_found: false,
            ignored_entries: 0,
            sessions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListError {
    AccountNotFound,
    /// claude-acc's own store root or `accounts/` could not be inspected.
    StoreUnreadable {
        stage: &'static str,
        reason: &'static str,
    },
    KeyAmbiguous {
        matching_folders: usize,
    },
    Incomplete {
        stage: &'static str,
        reason: &'static str,
    },
}

/// What a non-following stat of a directory we need says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirState {
    Dir,
    Missing,
    NotDir,
    Link,
    Unreadable,
}

impl DirState {
    fn reason(self) -> &'static str {
        match self {
            DirState::Link => "reparse_point",
            DirState::NotDir => "not_directory",
            DirState::Missing => "vanished",
            DirState::Unreadable | DirState::Dir => "unreadable",
        }
    }
}

fn dir_state(fs: &dyn MetaFs, path: &Path) -> DirState {
    match fs.symlink_metadata(path) {
        Err(e) if is_absent(&e) => DirState::Missing,
        Err(_) => DirState::Unreadable,
        Ok(meta) => match meta.kind {
            EntryKind::Directory => DirState::Dir,
            EntryKind::Link => DirState::Link,
            EntryKind::File | EntryKind::Other => DirState::NotDir,
        },
    }
}

fn incomplete(stage: &'static str, reason: &'static str) -> ListError {
    ListError::Incomplete { stage, reason }
}

fn io_reason(e: &io::Error) -> &'static str {
    if is_absent(e) {
        "vanished"
    } else {
        "unreadable"
    }
}

/// A storage path the walk can reason about lexically: absolute, with no
/// `..` component (whose meaning would depend on resolving a link). Storage
/// paths come from claude-acc's own configuration, never from the query.
fn storage_path_is_plain(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|c| !matches!(c, Component::CurDir | Component::ParentDir))
}

/// Stat every strict ancestor of `dir`, from the filesystem root down,
/// without following anything, and report the first one that is not a plain
/// directory. Nothing is trusted implicitly: there is no exempt prefix, so a
/// store or standard directory reached through a symlinked or reparse-point
/// ancestor (macOS's `/var` → `/private/var`, a `/home` symlink) is refused
/// rather than followed into wherever it points.
fn ancestors_state(fs: &dyn MetaFs, dir: &Path) -> DirState {
    let ancestors: Vec<&Path> = dir.ancestors().skip(1).collect();
    for ancestor in ancestors.into_iter().rev() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        match dir_state(fs, ancestor) {
            DirState::Dir => {}
            other => return other,
        }
    }
    DirState::Dir
}

/// Validate the account's directory chain — every ancestor from the
/// filesystem root down, then the store and account directories themselves —
/// before anything inside it is listed, and return its config directory.
fn locate_account(fs: &dyn MetaFs, account: &AccountLocation) -> Result<PathBuf, ListError> {
    match account {
        AccountLocation::Managed {
            store_root,
            accounts_dir,
            account_dir,
        } => {
            if !storage_path_is_plain(store_root) {
                return Err(ListError::StoreUnreadable {
                    stage: "store_root",
                    reason: "ambiguous_path",
                });
            }
            match ancestors_state(fs, store_root) {
                DirState::Dir => {}
                DirState::Missing => return Err(ListError::AccountNotFound),
                other => {
                    return Err(ListError::StoreUnreadable {
                        stage: "store_ancestor",
                        reason: other.reason(),
                    });
                }
            }
            for (stage, dir) in [("store_root", store_root), ("accounts_dir", accounts_dir)] {
                match dir_state(fs, dir) {
                    DirState::Dir => {}
                    DirState::Missing => return Err(ListError::AccountNotFound),
                    other => {
                        return Err(ListError::StoreUnreadable {
                            stage,
                            reason: other.reason(),
                        });
                    }
                }
            }
            account_dir_state(fs, account_dir)
        }
        AccountLocation::Standard(Some(dir)) => {
            if !storage_path_is_plain(dir) {
                return Err(incomplete("account_dir", "ambiguous_path"));
            }
            match ancestors_state(fs, dir) {
                DirState::Dir => {}
                DirState::Missing => return Err(ListError::AccountNotFound),
                other => return Err(incomplete("account_ancestor", other.reason())),
            }
            account_dir_state(fs, dir)
        }
        AccountLocation::Standard(None) => Err(ListError::AccountNotFound),
    }
}

fn account_dir_state(fs: &dyn MetaFs, dir: &Path) -> Result<PathBuf, ListError> {
    match dir_state(fs, dir) {
        DirState::Dir => Ok(dir.to_path_buf()),
        // The same "is a directory" test `account_exists` applies.
        DirState::Missing | DirState::NotDir => Err(ListError::AccountNotFound),
        other => Err(incomplete("account_dir", other.reason())),
    }
}

/// List the sessions one account stores under `key`, newest first. Touches
/// only the ancestors of its storage location (stat only), that account's
/// directory chain, its `projects/` directory, the one matching project
/// folder and the eligible entries inside it.
pub fn list_account_sessions(
    fs: &dyn MetaFs,
    account: &AccountLocation,
    key: &str,
    style: PathStyle,
) -> Result<Listing, ListError> {
    let account_dir = locate_account(fs, account)?;

    let projects = account_dir.join("projects");
    match dir_state(fs, &projects) {
        // An account that has never stored a session.
        DirState::Missing => return Ok(Listing::absent()),
        DirState::Dir => {}
        other => return Err(incomplete("projects_dir", other.reason())),
    }

    let mut matches: Vec<OsString> = Vec::new();
    let names = fs
        .read_dir_names(&projects)
        .map_err(|e| incomplete("projects_dir", io_reason(&e)))?;
    for name in names {
        let name = name.map_err(|_| incomplete("projects_dir", "unreadable"))?;
        // A key is ASCII, so a name that is not valid Unicode cannot match.
        if name.to_str().is_some_and(|n| key_matches(n, key, style)) {
            matches.push(name);
        }
    }
    let folder = match matches.as_slice() {
        [] => return Ok(Listing::absent()),
        [only] => projects.join(only),
        several => {
            return Err(ListError::KeyAmbiguous {
                matching_folders: several.len(),
            });
        }
    };

    match dir_state(fs, &folder) {
        DirState::Dir => {}
        // Listed a moment ago: it went away, which is not "absent".
        other => return Err(incomplete("project_dir", other.reason())),
    }

    let mut sessions: Vec<SessionMeta> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut ignored_entries: u64 = 0;
    let entries = fs
        .read_dir_names(&folder)
        .map_err(|e| incomplete("project_dir", io_reason(&e)))?;
    for entry in entries {
        let name = entry.map_err(|_| incomplete("project_dir", "unreadable"))?;
        let Some(id) = name.to_str().and_then(eligible_session_id) else {
            // Sidecar directories, `.part` staging files, non-canonical names.
            // Counted, never stat'ed, never recursed into.
            ignored_entries += 1;
            continue;
        };
        // One directory cannot hold one name twice; a listing that says it
        // does is not trustworthy, and picking one occurrence would be a
        // guess. Refuse before examining either.
        if !seen.insert(id.to_string()) {
            return Err(incomplete("entry", "duplicate_session_id"));
        }
        let meta = fs
            .symlink_metadata(&folder.join(&name))
            .map_err(|e| incomplete("entry", io_reason(&e)))?;
        match meta.kind {
            EntryKind::Link => return Err(incomplete("entry", "reparse_point")),
            EntryKind::Directory | EntryKind::Other => {
                ignored_entries += 1;
                continue;
            }
            EntryKind::File => {}
        }
        let modified_epoch = meta
            .modified
            .ok()
            .and_then(representable_epoch)
            .ok_or_else(|| incomplete("entry", "invalid_timestamp"))?;
        sessions.push(SessionMeta {
            session_id: id.to_string(),
            modified_epoch,
            size_bytes: meta.len,
        });
    }

    sessions.sort_by(|a, b| {
        b.modified_epoch
            .cmp(&a.modified_epoch)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    Ok(Listing {
        project_folder_found: true,
        ignored_entries,
        sessions,
    })
}

// ---------------------------------------------------------------------------
// Deterministic failure injection for tests
// ---------------------------------------------------------------------------

/// A [`MetaFs`] over a real scratch tree, with failures injected at exact
/// paths and every access recorded — for the failures real permissions
/// cannot produce portably, and for proving what was never touched.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::cell::RefCell;

    pub(crate) enum Fault {
        /// `symlink_metadata` fails with this kind.
        Meta(io::ErrorKind),
        /// `symlink_metadata` reports this kind instead of the real one.
        MetaAs(EntryKind),
        /// The real metadata, with this modification time (`None`: unreadable).
        Modified(Option<SystemTime>),
        /// `read_dir_names` fails outright with this kind.
        ReadDir(io::ErrorKind),
        /// `read_dir_names` yields the real entries, then an iteration error.
        EntryError,
        /// `read_dir_names` yields exactly these names.
        List(Vec<OsString>),
    }

    #[derive(Default)]
    pub(crate) struct FaultFs {
        pub faults: Vec<(PathBuf, Fault)>,
        pub touched: RefCell<Vec<PathBuf>>,
    }

    impl FaultFs {
        pub(crate) fn with(faults: Vec<(PathBuf, Fault)>) -> Self {
            FaultFs {
                faults,
                touched: RefCell::new(Vec::new()),
            }
        }

        pub(crate) fn touched_any_under(&self, dir: &Path) -> bool {
            self.touched.borrow().iter().any(|p| p.starts_with(dir))
        }
    }

    impl MetaFs for FaultFs {
        fn symlink_metadata(&self, path: &Path) -> io::Result<EntryMeta> {
            self.touched.borrow_mut().push(path.to_path_buf());
            for (at, fault) in &self.faults {
                if at != path {
                    continue;
                }
                match fault {
                    Fault::Meta(kind) => return Err(io::Error::from(*kind)),
                    Fault::MetaAs(kind) => {
                        return Ok(EntryMeta {
                            kind: *kind,
                            len: 0,
                            modified: Ok(UNIX_EPOCH),
                        });
                    }
                    Fault::Modified(time) => {
                        let mut meta = RealFs.symlink_metadata(path)?;
                        meta.modified = time.ok_or_else(|| io::Error::other("no mtime"));
                        return Ok(meta);
                    }
                    _ => {}
                }
            }
            RealFs.symlink_metadata(path)
        }

        fn read_dir_names(&self, path: &Path) -> io::Result<Vec<io::Result<OsString>>> {
            self.touched.borrow_mut().push(path.to_path_buf());
            for (at, fault) in &self.faults {
                if at != path {
                    continue;
                }
                match fault {
                    Fault::ReadDir(kind) => return Err(io::Error::from(*kind)),
                    Fault::EntryError => {
                        let mut names = RealFs.read_dir_names(path)?;
                        names.push(Err(io::Error::other("iteration failed")));
                        return Ok(names);
                    }
                    Fault::List(names) => return Ok(names.iter().cloned().map(Ok).collect()),
                    _ => {}
                }
            }
            RealFs.read_dir_names(path)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{Fault, FaultFs};
    use super::*;
    use crate::test_scratch::Scratch;
    use std::fs;
    use std::time::Duration;

    const W: PathStyle = PathStyle::Windows;
    const P: PathStyle = PathStyle::Posix;

    fn key(raw: &str, style: PathStyle) -> Result<String, KeyRefusal> {
        derive_query_key(Some(raw), None, style).map(|q| q.project_key)
    }

    // --- text ---------------------------------------------------------------

    #[test]
    fn bmp_text_decodes_including_diacritics() {
        let units: Vec<u16> = "C:\\Účty\\projekt".encode_utf16().collect();
        assert_eq!(strict_bmp_from_units(&units).unwrap(), "C:\\Účty\\projekt");
    }

    #[test]
    fn a_surrogate_pair_is_a_non_bmp_refusal() {
        let units: Vec<u16> = "C:\\a\u{1F600}".encode_utf16().collect();
        assert_eq!(
            strict_bmp_from_units(&units),
            Err(KeyRefusal::NonBmpCharacter)
        );
    }

    #[test]
    fn a_lone_surrogate_is_invalid_unicode() {
        assert_eq!(
            strict_bmp_from_units(&[0x43, 0xD800, 0x41]),
            Err(KeyRefusal::InvalidUnicode)
        );
        assert_eq!(
            strict_bmp_from_units(&[0x43, 0xDC00]),
            Err(KeyRefusal::InvalidUnicode)
        );
        assert_eq!(
            strict_bmp_from_units(&[0xD800]),
            Err(KeyRefusal::InvalidUnicode)
        );
    }

    #[cfg(windows)]
    #[test]
    fn an_unpaired_surrogate_in_a_real_os_string_is_refused() {
        // OS-level: Windows can represent ill-formed UTF-16 in a path.
        use std::os::windows::ffi::OsStringExt;
        let raw = OsString::from_wide(&[u16::from(b'C'), u16::from(b':'), 0xD800]);
        assert_eq!(strict_bmp_text(&raw), Err(KeyRefusal::InvalidUnicode));
    }

    #[cfg(unix)]
    #[test]
    fn invalid_utf8_in_a_real_os_string_is_refused() {
        // OS-level: Unix paths are bytes and need not be UTF-8.
        use std::os::unix::ffi::OsStrExt;
        let raw = OsStr::from_bytes(b"/tmp/\xff");
        assert_eq!(strict_bmp_text(raw), Err(KeyRefusal::InvalidUnicode));
    }

    // --- key mapping --------------------------------------------------------

    #[test]
    fn windows_drive_paths_map_every_separator_and_colon() {
        assert_eq!(key("C:\\work\\project-a", W).unwrap(), "C--work-project-a");
        assert_eq!(key("C:/work/project-a", W).unwrap(), "C--work-project-a");
    }

    #[test]
    fn drive_and_posix_roots_are_kept() {
        let root = derive_query_key(Some("C:\\"), None, W).unwrap();
        assert_eq!(root.query_path, "C:\\");
        assert_eq!(root.project_key, "C--");
        let root = derive_query_key(Some("/"), None, P).unwrap();
        assert_eq!(root.query_path, "/");
        assert_eq!(root.project_key, "-");
    }

    #[test]
    fn trailing_separators_are_trimmed_consistently() {
        for raw in ["C:\\work\\a\\", "C:\\work\\a\\\\", "C:/work/a/"] {
            let q = derive_query_key(Some(raw), None, W).unwrap();
            assert_eq!(q.query_path, "C:\\work\\a", "{raw}");
            assert_eq!(q.project_key, "C--work-a");
        }
        let q = derive_query_key(Some("/home/me/a//"), None, P).unwrap();
        assert_eq!(q.query_path, "/home/me/a");
    }

    #[test]
    fn distinct_paths_can_share_one_storage_key() {
        // Documented, not detected: the mapping is lossy and the storage
        // metadata cannot tell these directories apart.
        let shared = key("C:\\a-b", W).unwrap();
        for other in ["C:\\a_b", "C:\\a b", "C:\\a\\b", "C:\\a+b"] {
            assert_eq!(key(other, W).unwrap(), shared, "{other}");
        }
    }

    #[test]
    fn bmp_non_ascii_maps_one_unit_to_one_dash() {
        // `:`, `\`, `Ú` and `č` are one unit each, so four dashes.
        assert_eq!(key("C:\\Účty", W).unwrap(), "C----ty");
        assert_eq!(key("/home/日本", P).unwrap(), "-home---");
    }

    #[test]
    fn a_non_bmp_character_in_an_already_decoded_path_is_refused() {
        assert_eq!(key("C:\\a\u{1F600}", W), Err(KeyRefusal::NonBmpCharacter));
    }

    #[test]
    fn key_length_boundary_is_200_units() {
        // "C:\" is three units; pad the rest.
        let at = format!("C:\\{}", "a".repeat(MAX_KEY_UNITS - 3));
        assert_eq!(key(&at, W).unwrap().len(), MAX_KEY_UNITS);
        let over = format!("C:\\{}", "a".repeat(MAX_KEY_UNITS - 2));
        assert_eq!(key(&over, W), Err(KeyRefusal::KeyTooLong));
        let at = format!("/{}", "a".repeat(MAX_KEY_UNITS - 1));
        assert_eq!(key(&at, P).unwrap().len(), MAX_KEY_UNITS);
        let over = format!("/{}", "a".repeat(MAX_KEY_UNITS));
        assert_eq!(key(&over, P), Err(KeyRefusal::KeyTooLong));
    }

    #[test]
    fn the_human_slug_is_untouched_by_the_strict_key() {
        // Regression guard: the human listing keeps its own mapping.
        assert_eq!(
            crate::sessions::project_slug(Path::new("/home/me/rpg-game/.worktrees/ai")),
            "-home-me-rpg-game--worktrees-ai"
        );
    }

    // --- refused forms ------------------------------------------------------

    #[test]
    fn verbatim_and_device_paths_are_refused() {
        for raw in [
            "\\\\?\\C:\\work",
            "\\\\?\\UNC\\srv\\share",
            "\\\\.\\C:\\work",
            "\\\\.\\pipe\\x",
            "\\??\\C:\\work",
            "//?/C:/work",
        ] {
            assert_eq!(key(raw, W), Err(KeyRefusal::VerbatimPath), "{raw}");
        }
    }

    #[test]
    fn unc_paths_are_refused_before_any_lookup() {
        for raw in ["\\\\server\\share\\x", "//server/share/x", "\\\\server"] {
            assert_eq!(key(raw, W), Err(KeyRefusal::UncPath), "{raw}");
        }
    }

    #[test]
    fn drive_relative_and_current_drive_rooted_paths_are_ambiguous() {
        for raw in ["C:", "C:work", "\\work", "/work"] {
            assert_eq!(key(raw, W), Err(KeyRefusal::AmbiguousPath), "{raw}");
        }
    }

    #[test]
    fn windows_components_a_normalizer_would_rewrite_are_ambiguous() {
        for raw in [
            "C:\\a\\\\b",
            "C:\\a.\\b",
            "C:\\a \\b",
            "C:\\a\\b:stream",
            "C:\\a\\b*",
            "C:\\a\\NUL",
            "C:\\a\\com1.txt",
            "C:\\a\\LPT9",
            "C:\\a\\tab\there",
        ] {
            assert_eq!(key(raw, W), Err(KeyRefusal::AmbiguousPath), "{raw}");
        }
        // Not device names: a longer stem, or COM0.
        assert!(key("C:\\a\\CONSOLE", W).is_ok());
        assert!(key("C:\\a\\COM0", W).is_ok());
    }

    #[test]
    fn superscript_com_and_lpt_device_names_are_ambiguous() {
        // Microsoft's Win32 naming rules: Windows reads ¹ ² ³ as digits, so
        // COM¹–COM³ and LPT¹–LPT³ are reserved too, in any case and with
        // any extension. Classified lexically: no filesystem access.
        for name in [
            "COM\u{B9}",
            "COM\u{B2}",
            "COM\u{B3}",
            "LPT\u{B9}",
            "LPT\u{B2}",
            "LPT\u{B3}",
            "com\u{B9}",
            "Lpt\u{B3}",
            "COM\u{B2}.txt",
            "lpt\u{B9}.tar.gz",
            "COM\u{B3} .log",
        ] {
            assert!(windows_component_is_ambiguous(name), "{name}");
            let raw = format!("C:\\a\\{name}");
            assert_eq!(key(&raw, W), Err(KeyRefusal::AmbiguousPath), "{raw}");
        }
    }

    #[test]
    fn names_that_only_resemble_superscript_devices_stay_valid() {
        for name in [
            "COM\u{2074}",     // superscript four: not reserved
            "LPT\u{2070}",     // superscript zero
            "COM\u{B9}\u{B9}", // two digits
            "COM1\u{B9}",
            "LPT\u{B9}x",
            "XCOM\u{B9}",
            "COM10",
            "LPT0",
            "COMS",
            "a\u{B9}",
        ] {
            assert!(!windows_component_is_ambiguous(name), "{name}");
            assert!(key(&format!("C:\\a\\{name}"), W).is_ok(), "{name}");
        }
        // The plain numbered forms keep their existing treatment.
        for name in ["COM1", "com9.txt", "LPT5", "lpt1.tar.gz"] {
            assert!(windows_component_is_ambiguous(name), "{name}");
        }
        // POSIX has no device names: the same spelling is ordinary there.
        assert!(key("/a/COM\u{B9}", P).is_ok());
    }

    #[test]
    fn posix_double_slashes_are_ambiguous() {
        for raw in ["//srv/x", "/a//b"] {
            assert_eq!(key(raw, P), Err(KeyRefusal::AmbiguousPath), "{raw}");
        }
    }

    #[test]
    fn dot_components_are_refused_before_anything_can_normalize_them() {
        for raw in ["C:\\a\\.\\b", "C:\\a\\..\\b", "C:\\a\\.", "C:\\a\\..\\"] {
            assert_eq!(key(raw, W), Err(KeyRefusal::RelativeComponent), "{raw}");
        }
        for raw in ["/a/./b", "/a/../b", "/a/.."] {
            assert_eq!(key(raw, P), Err(KeyRefusal::RelativeComponent), "{raw}");
        }
        // Relative input is checked too, after joining with the cwd.
        assert_eq!(
            derive_query_key(Some("../x"), Some("C:\\work"), W),
            Err(KeyRefusal::RelativeComponent)
        );
        assert_eq!(
            derive_query_key(Some("./x"), Some("/w"), P),
            Err(KeyRefusal::RelativeComponent)
        );
    }

    #[test]
    fn an_empty_path_is_ambiguous() {
        assert_eq!(key("", W), Err(KeyRefusal::AmbiguousPath));
        assert_eq!(key("", P), Err(KeyRefusal::AmbiguousPath));
    }

    // --- relative resolution ------------------------------------------------

    #[test]
    fn a_relative_path_resolves_against_the_cwd() {
        let q = derive_query_key(Some("sub\\x"), Some("C:\\work\\"), W).unwrap();
        assert_eq!(q.query_path, "C:\\work\\sub\\x");
        let q = derive_query_key(Some("sub"), Some("C:\\"), W).unwrap();
        assert_eq!(q.query_path, "C:\\sub");
        let q = derive_query_key(Some("sub/x"), Some("/w"), P).unwrap();
        assert_eq!(q.query_path, "/w/sub/x");
        let q = derive_query_key(Some("sub"), Some("/"), P).unwrap();
        assert_eq!(q.query_path, "/sub");
    }

    #[test]
    fn no_path_means_the_cwd_under_the_same_rules() {
        let q = derive_query_key(None, Some("C:\\work\\a"), W).unwrap();
        assert_eq!(q.project_key, "C--work-a");
        assert_eq!(
            derive_query_key(None, Some("\\\\srv\\share"), W),
            Err(KeyRefusal::UncPath)
        );
        assert_eq!(
            derive_query_key(Some("x"), Some("\\\\?\\C:\\w"), W),
            Err(KeyRefusal::VerbatimPath)
        );
    }

    #[test]
    fn an_absolute_path_never_needs_the_cwd() {
        assert!(derive_query_key(Some("C:\\w"), None, W).is_ok());
        assert!(derive_query_key(Some("/w"), None, P).is_ok());
    }

    // --- matching and names -------------------------------------------------

    #[test]
    fn folder_matching_is_case_insensitive_only_on_windows() {
        assert!(key_matches("c--work-a", "C--work-A", W));
        assert!(!key_matches("c--work-a", "C--work-A", P));
        assert!(key_matches("C--work-A", "C--work-A", P));
        assert!(!key_matches("C--work-AB", "C--work-A", W));
    }

    #[test]
    fn only_canonical_lowercase_uuid_jsonl_names_are_sessions() {
        let id = "0266a566-0336-4055-8f05-c553d368528e";
        assert_eq!(eligible_session_id(&format!("{id}.jsonl")), Some(id));
        for name in [
            "0266A566-0336-4055-8F05-C553D368528E.jsonl",
            "0266a566-0336-4055-8f05-c553d368528e.JSONL",
            "0266a566-0336-4055-8f05-c553d368528e.jsonl.part",
            "0266a566-0336-4055-8f05-c553d368528e",
            "agent-0266a566.jsonl",
            "0266a566033640558f05c553d368528e.jsonl",
            "0266a566-0336-4055-8f05-c553d368528.jsonl",
            "g266a566-0336-4055-8f05-c553d368528e.jsonl",
            ".jsonl",
        ] {
            assert_eq!(eligible_session_id(name), None, "{name}");
        }
    }

    #[test]
    fn timestamps_outside_rfc3339_are_unrepresentable() {
        assert_eq!(representable_epoch(UNIX_EPOCH), Some(0));
        assert_eq!(
            representable_epoch(UNIX_EPOCH + Duration::from_secs(MAX_RFC3339_EPOCH)),
            Some(MAX_RFC3339_EPOCH)
        );
        assert_eq!(
            representable_epoch(UNIX_EPOCH + Duration::from_secs(MAX_RFC3339_EPOCH + 1)),
            None
        );
        assert_eq!(
            representable_epoch(UNIX_EPOCH - Duration::from_secs(1)),
            None
        );
        assert_eq!(
            crate::identity::epoch_to_iso8601(MAX_RFC3339_EPOCH),
            "9999-12-31T23:59:59Z"
        );
    }

    // --- filesystem fixtures ------------------------------------------------

    const ID_A: &str = "0266a566-0336-4055-8f05-c553d368528e";
    const ID_B: &str = "7f3c0b12-9a4e-4d1b-8c2e-5b6a7d8e9f01";
    const ID_C: &str = "aaaaaaaa-0000-4000-8000-000000000003";

    /// A create-new scratch root, removed when dropped (crate::test_scratch).
    fn scratch(tag: &str) -> Scratch {
        Scratch::new(&format!("smachine-{tag}"))
    }

    fn write_at(path: &Path, secs: u64) {
        fs::write(path, b"{\"synthetic\":true}\n").unwrap();
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }

    /// A managed account `work` with `projects/<key>/` holding two sessions
    /// and some irrelevant entries.
    struct Store {
        root: Scratch,
        location: AccountLocation,
        project_dir: PathBuf,
    }

    const KEY: &str = "C--work-project-a";

    fn store(tag: &str) -> Store {
        let root = scratch(tag);
        let store_root = root.join("switch");
        let accounts_dir = store_root.join("accounts");
        let account_dir = accounts_dir.join("work");
        let project_dir = account_dir.join("projects").join(KEY);
        fs::create_dir_all(&project_dir).unwrap();
        write_at(&project_dir.join(format!("{ID_A}.jsonl")), 2_000_000_000);
        write_at(&project_dir.join(format!("{ID_B}.jsonl")), 1_900_000_000);
        // Irrelevant entries: a sidecar directory, staging file, junk.
        fs::create_dir_all(project_dir.join(ID_A).join("subagents")).unwrap();
        fs::write(project_dir.join(format!("{ID_B}.jsonl.part")), b"x").unwrap();
        fs::write(project_dir.join("agent-1234.jsonl"), b"x").unwrap();
        Store {
            location: AccountLocation::Managed {
                store_root,
                accounts_dir,
                account_dir,
            },
            root,
            project_dir,
        }
    }

    fn account_dir(s: &Store) -> PathBuf {
        match &s.location {
            AccountLocation::Managed { account_dir, .. } => account_dir.clone(),
            AccountLocation::Standard(d) => d.clone().unwrap(),
        }
    }

    fn list(fs: &dyn MetaFs, s: &Store) -> Result<Listing, ListError> {
        list_account_sessions(fs, &s.location, KEY, PathStyle::Posix)
    }

    // --- enumeration --------------------------------------------------------

    #[test]
    fn lists_eligible_sessions_newest_first_and_counts_the_rest() {
        let s = store("happy");
        let got = list(&RealFs, &s).unwrap();
        assert!(got.project_folder_found);
        assert_eq!(got.ignored_entries, 3);
        let ids: Vec<&str> = got.sessions.iter().map(|x| x.session_id.as_str()).collect();
        assert_eq!(ids, vec![ID_A, ID_B]);
        assert_eq!(got.sessions[0].modified_epoch, 2_000_000_000);
        assert_eq!(got.sessions[0].size_bytes, 19);
    }

    #[test]
    fn equal_timestamps_sort_by_id_ascending() {
        let s = store("ties");
        write_at(&s.project_dir.join(format!("{ID_C}.jsonl")), 2_000_000_000);
        let got = list(&RealFs, &s).unwrap();
        let ids: Vec<&str> = got.sessions.iter().map(|x| x.session_id.as_str()).collect();
        assert_eq!(ids, vec![ID_A, ID_C, ID_B]);
    }

    #[test]
    fn sub_second_differences_sort_by_the_emitted_second() {
        // Two writes in the same second: equal emitted time, id decides.
        let s = store("subsec");
        let late = UNIX_EPOCH + Duration::from_millis(2_100_000_000_900);
        let early = UNIX_EPOCH + Duration::from_millis(2_100_000_000_100);
        let fs = FaultFs::with(vec![
            (
                s.project_dir.join(format!("{ID_B}.jsonl")),
                Fault::Modified(Some(late)),
            ),
            (
                s.project_dir.join(format!("{ID_A}.jsonl")),
                Fault::Modified(Some(early)),
            ),
        ]);
        let got = list(&fs, &s).unwrap();
        assert_eq!(got.sessions[0].session_id, ID_A);
        assert_eq!(got.sessions[0].modified_epoch, 2_100_000_000);
    }

    #[test]
    fn missing_projects_dir_is_an_absent_success() {
        let s = store("noprojects");
        fs::remove_dir_all(account_dir(&s).join("projects")).unwrap();
        assert_eq!(list(&RealFs, &s).unwrap(), Listing::absent());
    }

    #[test]
    fn missing_key_folder_is_an_absent_success() {
        let s = store("nokey");
        let got = list_account_sessions(&RealFs, &s.location, "C--elsewhere", P).unwrap();
        assert_eq!(got, Listing::absent());
    }

    #[test]
    fn an_empty_key_folder_is_found_with_no_sessions() {
        let s = store("emptykey");
        fs::remove_dir_all(&s.project_dir).unwrap();
        fs::create_dir_all(&s.project_dir).unwrap();
        let got = list(&RealFs, &s).unwrap();
        assert!(got.project_folder_found);
        assert!(got.sessions.is_empty());
        assert_eq!(got.ignored_entries, 0);
    }

    #[test]
    fn a_directory_named_like_a_transcript_is_ignored() {
        let s = store("dirjsonl");
        fs::create_dir_all(s.project_dir.join(format!("{ID_C}.jsonl"))).unwrap();
        let got = list(&RealFs, &s).unwrap();
        assert_eq!(got.sessions.len(), 2);
        assert_eq!(got.ignored_entries, 4);
    }

    #[test]
    fn several_matching_folders_are_ambiguous_with_only_a_count() {
        let s = store("ambiguous");
        let projects = account_dir(&s).join("projects");
        let fs = FaultFs::with(vec![(
            projects.clone(),
            Fault::List(vec![
                OsString::from(KEY),
                OsString::from(KEY.to_ascii_lowercase()),
                OsString::from("unrelated"),
            ]),
        )]);
        assert_eq!(
            list_account_sessions(&fs, &s.location, KEY, W),
            Err(ListError::KeyAmbiguous {
                matching_folders: 2
            })
        );
        // Posix matching is exact, so the same names leave exactly one.
        assert!(list_account_sessions(&fs, &s.location, KEY, P).is_ok());
    }

    #[test]
    fn enumeration_failures_never_yield_a_partial_list() {
        let s = store("failures");
        let acc = account_dir(&s);
        let projects = acc.join("projects");
        let entry = s.project_dir.join(format!("{ID_A}.jsonl"));
        let cases: Vec<(Fault, PathBuf, ListError)> = vec![
            (
                Fault::Meta(io::ErrorKind::PermissionDenied),
                projects.clone(),
                incomplete("projects_dir", "unreadable"),
            ),
            (
                Fault::MetaAs(EntryKind::Link),
                projects.clone(),
                incomplete("projects_dir", "reparse_point"),
            ),
            (
                Fault::MetaAs(EntryKind::File),
                projects.clone(),
                incomplete("projects_dir", "not_directory"),
            ),
            (
                Fault::ReadDir(io::ErrorKind::PermissionDenied),
                projects.clone(),
                incomplete("projects_dir", "unreadable"),
            ),
            (
                Fault::EntryError,
                projects.clone(),
                incomplete("projects_dir", "unreadable"),
            ),
            (
                Fault::Meta(io::ErrorKind::NotFound),
                s.project_dir.clone(),
                incomplete("project_dir", "vanished"),
            ),
            (
                Fault::MetaAs(EntryKind::Link),
                s.project_dir.clone(),
                incomplete("project_dir", "reparse_point"),
            ),
            (
                Fault::MetaAs(EntryKind::File),
                s.project_dir.clone(),
                incomplete("project_dir", "not_directory"),
            ),
            (
                Fault::ReadDir(io::ErrorKind::PermissionDenied),
                s.project_dir.clone(),
                incomplete("project_dir", "unreadable"),
            ),
            (
                Fault::ReadDir(io::ErrorKind::NotFound),
                s.project_dir.clone(),
                incomplete("project_dir", "vanished"),
            ),
            (
                Fault::EntryError,
                s.project_dir.clone(),
                incomplete("project_dir", "unreadable"),
            ),
            (
                Fault::Meta(io::ErrorKind::NotFound),
                entry.clone(),
                incomplete("entry", "vanished"),
            ),
            (
                Fault::Meta(io::ErrorKind::PermissionDenied),
                entry.clone(),
                incomplete("entry", "unreadable"),
            ),
            (
                Fault::MetaAs(EntryKind::Link),
                entry.clone(),
                incomplete("entry", "reparse_point"),
            ),
            (
                Fault::Modified(None),
                entry.clone(),
                incomplete("entry", "invalid_timestamp"),
            ),
            (
                Fault::Modified(Some(UNIX_EPOCH - Duration::from_secs(1))),
                entry.clone(),
                incomplete("entry", "invalid_timestamp"),
            ),
            (
                Fault::Modified(Some(
                    UNIX_EPOCH + Duration::from_secs(MAX_RFC3339_EPOCH + 1),
                )),
                entry.clone(),
                incomplete("entry", "invalid_timestamp"),
            ),
        ];
        for (fault, at, want) in cases {
            let label = format!("{at:?} -> {want:?}");
            let fs = FaultFs::with(vec![(at, fault)]);
            assert_eq!(list(&fs, &s), Err(want), "{label}");
        }
    }

    #[test]
    fn an_ignored_entry_is_never_stat_ed() {
        // Only eligible names are looked at; the sidecar is never entered.
        let s = store("nostat");
        let fs = FaultFs::default();
        list(&fs, &s).unwrap();
        assert!(!fs.touched_any_under(&s.project_dir.join(ID_A)));
        assert!(
            !fs.touched
                .borrow()
                .contains(&s.project_dir.join("agent-1234.jsonl"))
        );
    }

    // --- account chain ------------------------------------------------------

    #[test]
    fn a_missing_store_or_account_is_not_found() {
        let s = store("acctmissing");
        let AccountLocation::Managed {
            store_root,
            accounts_dir,
            ..
        } = s.location.clone()
        else {
            unreachable!()
        };
        let missing = AccountLocation::Managed {
            store_root: store_root.clone(),
            accounts_dir: accounts_dir.clone(),
            account_dir: accounts_dir.join("nobody"),
        };
        assert_eq!(
            list_account_sessions(&RealFs, &missing, KEY, P),
            Err(ListError::AccountNotFound)
        );
        let no_store = AccountLocation::Managed {
            store_root: s.root.join("absent"),
            accounts_dir: s.root.join("absent").join("accounts"),
            account_dir: s.root.join("absent").join("accounts").join("work"),
        };
        assert_eq!(
            list_account_sessions(&RealFs, &no_store, KEY, P),
            Err(ListError::AccountNotFound)
        );
        assert!(!s.root.join("absent").exists(), "nothing was created");
        // An account "directory" that is a file is no account.
        fs::write(accounts_dir.join("afile"), b"").unwrap();
        let file_account = AccountLocation::Managed {
            store_root,
            accounts_dir: accounts_dir.clone(),
            account_dir: accounts_dir.join("afile"),
        };
        assert_eq!(
            list_account_sessions(&RealFs, &file_account, KEY, P),
            Err(ListError::AccountNotFound)
        );
        assert_eq!(
            list_account_sessions(&RealFs, &AccountLocation::Standard(None), KEY, P),
            Err(ListError::AccountNotFound)
        );
    }

    #[test]
    fn an_uninspectable_store_or_account_is_typed() {
        let s = store("acctfail");
        let AccountLocation::Managed {
            store_root,
            accounts_dir,
            account_dir,
        } = s.location.clone()
        else {
            unreachable!()
        };
        let cases = vec![
            (
                store_root.clone(),
                Fault::Meta(io::ErrorKind::PermissionDenied),
                ListError::StoreUnreadable {
                    stage: "store_root",
                    reason: "unreadable",
                },
            ),
            (
                store_root.clone(),
                Fault::MetaAs(EntryKind::Link),
                ListError::StoreUnreadable {
                    stage: "store_root",
                    reason: "reparse_point",
                },
            ),
            (
                accounts_dir.clone(),
                Fault::Meta(io::ErrorKind::PermissionDenied),
                ListError::StoreUnreadable {
                    stage: "accounts_dir",
                    reason: "unreadable",
                },
            ),
            (
                account_dir.clone(),
                Fault::Meta(io::ErrorKind::PermissionDenied),
                incomplete("account_dir", "unreadable"),
            ),
            (
                account_dir.clone(),
                Fault::MetaAs(EntryKind::Link),
                incomplete("account_dir", "reparse_point"),
            ),
        ];
        for (at, fault, want) in cases {
            let fs = FaultFs::with(vec![(at, fault)]);
            assert_eq!(list(&fs, &s), Err(want));
        }
    }

    #[test]
    fn the_standard_account_is_the_injected_directory() {
        // Never the real ~/.claude: the standard dir is a scratch directory.
        let s = store("standard");
        let standard = AccountLocation::Standard(Some(account_dir(&s)));
        let got = list_account_sessions(&RealFs, &standard, KEY, P).unwrap();
        assert_eq!(got.sessions.len(), 2);
    }

    // --- storage ancestors ----------------------------------------------

    #[test]
    fn a_redirected_ancestor_above_the_managed_store_is_refused_unentered() {
        let s = store("anc-managed");
        // `s.root` is a strict ancestor of the store root (`s.root/switch`).
        let fs = FaultFs::with(vec![(s.root.to_path_buf(), Fault::MetaAs(EntryKind::Link))]);
        assert_eq!(
            list(&fs, &s),
            Err(ListError::StoreUnreadable {
                stage: "store_ancestor",
                reason: "reparse_point",
            })
        );
        assert!(
            !fs.touched_any_under(&s.root.join("switch")),
            "nothing at or below the store root was inspected"
        );
    }

    #[test]
    fn a_redirected_ancestor_above_the_standard_directory_is_refused_unentered() {
        let s = store("anc-standard");
        let standard_dir = s.root.join("standard").join(".claude");
        fs::create_dir_all(standard_dir.join("projects").join(KEY)).unwrap();
        write_at(
            &standard_dir
                .join("projects")
                .join(KEY)
                .join(format!("{ID_A}.jsonl")),
            2_000_000_000,
        );
        let standard = AccountLocation::Standard(Some(standard_dir.clone()));
        let link_at = s.root.join("standard");
        let fs = FaultFs::with(vec![(link_at, Fault::MetaAs(EntryKind::Link))]);
        assert_eq!(
            list_account_sessions(&fs, &standard, KEY, P),
            Err(ListError::Incomplete {
                stage: "account_ancestor",
                reason: "reparse_point",
            })
        );
        assert!(!fs.touched_any_under(&standard_dir));
        // The same hierarchy, unredirected, lists normally.
        let ok = list_account_sessions(&RealFs, &standard, KEY, P).unwrap();
        assert_eq!(ok.sessions.len(), 1);
    }

    #[test]
    fn an_unreadable_ancestor_is_typed_never_empty() {
        let s = store("anc-unreadable");
        let fs = FaultFs::with(vec![(
            s.root.to_path_buf(),
            Fault::Meta(io::ErrorKind::PermissionDenied),
        )]);
        assert_eq!(
            list(&fs, &s),
            Err(ListError::StoreUnreadable {
                stage: "store_ancestor",
                reason: "unreadable",
            })
        );
        let standard = AccountLocation::Standard(Some(account_dir(&s)));
        assert_eq!(
            list_account_sessions(&fs, &standard, KEY, P),
            Err(ListError::Incomplete {
                stage: "account_ancestor",
                reason: "unreadable",
            })
        );
        // A non-directory ancestor is typed too.
        let fs = FaultFs::with(vec![(s.root.to_path_buf(), Fault::MetaAs(EntryKind::File))]);
        assert_eq!(
            list(&fs, &s),
            Err(ListError::StoreUnreadable {
                stage: "store_ancestor",
                reason: "not_directory",
            })
        );
    }

    #[test]
    fn an_ordinary_hierarchy_has_every_ancestor_checked_from_the_root() {
        let s = store("anc-ordinary");
        let fs = FaultFs::default();
        assert_eq!(list(&fs, &s).unwrap().sessions.len(), 2);
        let touched = fs.touched.borrow();
        let AccountLocation::Managed { store_root, .. } = &s.location else {
            unreachable!()
        };
        for ancestor in store_root.ancestors().skip(1) {
            assert!(touched.contains(&ancestor.to_path_buf()), "{ancestor:?}");
        }
        // Root first: the walk descends, it does not climb.
        let first = store_root.ancestors().last().unwrap();
        assert_eq!(touched.first().map(PathBuf::as_path), Some(first));
    }

    #[test]
    fn a_missing_ancestor_is_not_found_and_creates_nothing() {
        let s = store("anc-missing");
        let absent = s.root.join("absent").join("deeper").join("switch");
        let missing = AccountLocation::Managed {
            store_root: absent.clone(),
            accounts_dir: absent.join("accounts"),
            account_dir: absent.join("accounts").join("work"),
        };
        assert_eq!(
            list_account_sessions(&RealFs, &missing, KEY, P),
            Err(ListError::AccountNotFound)
        );
        let standard = AccountLocation::Standard(Some(absent.join(".claude")));
        assert_eq!(
            list_account_sessions(&RealFs, &standard, KEY, P),
            Err(ListError::AccountNotFound)
        );
        assert!(!s.root.join("absent").exists());
    }

    #[test]
    fn a_relative_or_dotted_storage_path_is_refused_without_access() {
        for root in [
            PathBuf::from("switch"),
            PathBuf::from("a").join("..").join("b"),
        ] {
            let fs = FaultFs::default();
            let managed = AccountLocation::Managed {
                store_root: root.clone(),
                accounts_dir: root.join("accounts"),
                account_dir: root.join("accounts").join("work"),
            };
            assert_eq!(
                list_account_sessions(&fs, &managed, KEY, P),
                Err(ListError::StoreUnreadable {
                    stage: "store_root",
                    reason: "ambiguous_path",
                })
            );
            let standard = AccountLocation::Standard(Some(root.join(".claude")));
            assert_eq!(
                list_account_sessions(&fs, &standard, KEY, P),
                Err(ListError::Incomplete {
                    stage: "account_dir",
                    reason: "ambiguous_path",
                })
            );
            assert!(fs.touched.borrow().is_empty(), "{root:?}");
        }
        // `..` inside an absolute path is refused as well.
        let s = store("anc-dotdot");
        let dotted = s.root.join("switch").join("..").join("switch");
        let managed = AccountLocation::Managed {
            store_root: dotted.clone(),
            accounts_dir: dotted.join("accounts"),
            account_dir: dotted.join("accounts").join("work"),
        };
        assert_eq!(
            list_account_sessions(&RealFs, &managed, KEY, P),
            Err(ListError::StoreUnreadable {
                stage: "store_root",
                reason: "ambiguous_path",
            })
        );
    }

    // --- duplicate entries --------------------------------------------------

    #[test]
    fn a_duplicate_eligible_name_fails_closed_with_no_partial_list() {
        let s = store("dup");
        let name = OsString::from(format!("{ID_A}.jsonl"));
        let other = OsString::from(format!("{ID_B}.jsonl"));
        for listing in [
            vec![name.clone(), name.clone()],
            vec![name.clone(), other.clone(), name.clone()],
            vec![
                other.clone(),
                name.clone(),
                OsString::from("junk"),
                name.clone(),
            ],
        ] {
            let fs = FaultFs::with(vec![(s.project_dir.clone(), Fault::List(listing))]);
            assert_eq!(
                list(&fs, &s),
                Err(ListError::Incomplete {
                    stage: "entry",
                    reason: "duplicate_session_id",
                })
            );
        }
    }

    #[test]
    fn names_that_differ_from_a_session_id_are_not_duplicates() {
        // An upper-case spelling is not canonical, so it is ignored, never
        // treated as a second copy of the same id.
        let s = store("dup-case");
        let fs = FaultFs::with(vec![(
            s.project_dir.clone(),
            Fault::List(vec![
                OsString::from(format!("{ID_A}.jsonl")),
                OsString::from(format!("{}.jsonl", ID_A.to_ascii_uppercase())),
                OsString::from(format!("{ID_B}.jsonl")),
            ]),
        )]);
        let got = list(&fs, &s).unwrap();
        assert_eq!(got.sessions.len(), 2);
        assert_eq!(got.ignored_entries, 1);
    }

    #[test]
    fn another_account_is_never_touched() {
        let s = store("isolation");
        let AccountLocation::Managed { accounts_dir, .. } = s.location.clone() else {
            unreachable!()
        };
        let other = accounts_dir.join("other").join("projects").join(KEY);
        fs::create_dir_all(&other).unwrap();
        write_at(&other.join(format!("{ID_A}.jsonl")), 2_100_000_000);
        // The other account is broken outright: it must not matter.
        let fs = FaultFs::with(vec![(
            accounts_dir.join("other"),
            Fault::Meta(io::ErrorKind::PermissionDenied),
        )]);
        let got = list(&fs, &s).unwrap();
        assert_eq!(got.sessions[0].modified_epoch, 2_000_000_000);
        assert!(!fs.touched_any_under(&accounts_dir.join("other")));
    }

    // --- query path ---------------------------------------------------------

    fn native(p: &Path) -> String {
        p.to_str().unwrap().to_string()
    }

    #[test]
    fn query_path_checks_existence_and_kind_without_collapsing_errors() {
        let root = scratch("qpath");
        let dir = root.join("proj");
        fs::create_dir_all(&dir).unwrap();
        fs::write(root.join("file"), b"").unwrap();
        let style = PathStyle::native();
        assert_eq!(check_query_path(&RealFs, &native(&dir), style), Ok(()));
        assert_eq!(
            check_query_path(&RealFs, &native(&root.join("missing")), style),
            Err(QueryPathError::NotFound)
        );
        assert_eq!(
            check_query_path(&RealFs, &native(&root.join("file")), style),
            Err(QueryPathError::NotDirectory)
        );
        assert_eq!(
            check_query_path(&RealFs, &native(&root.join("file").join("x")), style),
            Err(QueryPathError::NotFound)
        );
        let fs_fault = FaultFs::with(vec![(
            root.to_path_buf(),
            Fault::Meta(io::ErrorKind::PermissionDenied),
        )]);
        assert_eq!(
            check_query_path(&fs_fault, &native(&dir), style),
            Err(QueryPathError::Unreadable)
        );
        let fs_link = FaultFs::with(vec![(root.to_path_buf(), Fault::MetaAs(EntryKind::Link))]);
        assert_eq!(
            check_query_path(&fs_link, &native(&dir), style),
            Err(QueryPathError::ReparsePoint)
        );
    }

    #[test]
    fn prefixes_walk_from_the_root_down() {
        assert_eq!(
            path_prefixes("C:\\a\\b", W),
            vec!["C:\\", "C:\\a", "C:\\a\\b"]
        );
        assert_eq!(path_prefixes("C:\\", W), vec!["C:\\"]);
        assert_eq!(path_prefixes("/a/b", P), vec!["/", "/a", "/a/b"]);
        assert_eq!(path_prefixes("/", P), vec!["/"]);
    }

    // --- OS-level links -----------------------------------------------------

    #[cfg(unix)]
    #[test]
    fn real_symlinks_are_refused_wherever_they_appear() {
        use std::os::unix::fs::symlink;
        let s = store("symlinks");
        let style = PathStyle::Posix;

        // In the query path.
        let real = s.root.join("real");
        fs::create_dir_all(real.join("inner")).unwrap();
        symlink(&real, s.root.join("alias")).unwrap();
        assert_eq!(
            check_query_path(&RealFs, &native(&s.root.join("alias").join("inner")), style),
            Err(QueryPathError::ReparsePoint)
        );

        // As the eligible transcript itself.
        symlink(
            s.project_dir.join(format!("{ID_A}.jsonl")),
            s.project_dir.join(format!("{ID_C}.jsonl")),
        )
        .unwrap();
        assert_eq!(list(&RealFs, &s), Err(incomplete("entry", "reparse_point")));
        fs::remove_file(s.project_dir.join(format!("{ID_C}.jsonl"))).unwrap();

        // As the key folder, pointing into another account.
        let other = s.root.join("switch/accounts/other/projects/elsewhere");
        fs::create_dir_all(&other).unwrap();
        let projects = account_dir(&s).join("projects");
        symlink(&other, projects.join("C--linked")).unwrap();
        assert_eq!(
            list_account_sessions(&RealFs, &s.location, "C--linked", style),
            Err(incomplete("project_dir", "reparse_point"))
        );

        // As the projects directory.
        let acc = account_dir(&s);
        fs::rename(acc.join("projects"), s.root.join("moved")).unwrap();
        symlink(s.root.join("moved"), acc.join("projects")).unwrap();
        assert_eq!(
            list(&RealFs, &s),
            Err(incomplete("projects_dir", "reparse_point"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_storage_is_typed_and_content_is_never_opened() {
        // OS-level permissions. Skipped when running as root, which ignores them.
        use std::os::unix::fs::PermissionsExt;
        let s = store("perms");
        let transcript = s.project_dir.join(format!("{ID_A}.jsonl"));
        fs::set_permissions(&transcript, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&transcript).is_ok() {
            eprintln!("skipped: permissions are not enforced for this user");
            return;
        }
        // A transcript nobody may read is still listed: it is never opened.
        assert_eq!(list(&RealFs, &s).unwrap().sessions.len(), 2);

        let projects = account_dir(&s).join("projects");
        fs::set_permissions(&projects, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(
            list(&RealFs, &s),
            Err(incomplete("projects_dir", "unreadable"))
        );
        fs::set_permissions(&projects, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&transcript, fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_real_symlinked_ancestor_above_the_store_is_refused_and_the_real_path_works() {
        use std::os::unix::fs::symlink;
        let s = store("anc-os-link");
        let alias = s.root.join("alias");
        symlink(s.root.path(), &alias).unwrap();
        let via_alias = alias.join("switch");
        let managed = AccountLocation::Managed {
            store_root: via_alias.clone(),
            accounts_dir: via_alias.join("accounts"),
            account_dir: via_alias.join("accounts").join("work"),
        };
        let fs = FaultFs::default();
        assert_eq!(
            list_account_sessions(&fs, &managed, KEY, P),
            Err(ListError::StoreUnreadable {
                stage: "store_ancestor",
                reason: "reparse_point",
            })
        );
        assert!(
            !fs.touched_any_under(&via_alias),
            "the link was not followed"
        );
        let standard = AccountLocation::Standard(Some(via_alias.join("accounts").join("work")));
        assert_eq!(
            list_account_sessions(&RealFs, &standard, KEY, P),
            Err(ListError::Incomplete {
                stage: "account_ancestor",
                reason: "reparse_point",
            })
        );
        // The same store through its real spelling lists normally.
        assert_eq!(list(&RealFs, &s).unwrap().sessions.len(), 2);
    }

    /// macOS reaches its per-user temp directory through `/var` →
    /// `/private/var`. A store spelled through that alias is refused like any
    /// other link — there is no platform exemption — and the canonical
    /// `/private/var/...` spelling of the same directory is accepted.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_macos_var_alias_is_refused_and_its_canonical_spelling_accepted() {
        let s = store("anc-macos");
        let canonical = s.root.path().to_path_buf();
        if !canonical.starts_with("/private/var") || !Path::new("/var").is_symlink() {
            eprintln!("skipped: the temp directory is not reached through /var here");
            return;
        }
        let aliased = Path::new("/var").join(canonical.strip_prefix("/private/var").unwrap());
        assert!(aliased.is_dir(), "the alias resolves to the same directory");
        let via = |root: &Path| {
            let sw = root.join("switch");
            AccountLocation::Managed {
                store_root: sw.clone(),
                accounts_dir: sw.join("accounts"),
                account_dir: sw.join("accounts").join("work"),
            }
        };
        assert_eq!(
            list_account_sessions(&RealFs, &via(&aliased), KEY, P),
            Err(ListError::StoreUnreadable {
                stage: "store_ancestor",
                reason: "reparse_point",
            })
        );
        assert_eq!(
            list_account_sessions(&RealFs, &via(&canonical), KEY, P)
                .unwrap()
                .sessions
                .len(),
            2
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_real_junction_ancestor_above_the_store_is_refused_unentered() {
        let s = store("anc-os-junction");
        let alias = s.root.join("alias");
        assert!(junction(&alias, s.root.path()), "mklink /J failed");
        let via_alias = alias.join("switch");
        let managed = AccountLocation::Managed {
            store_root: via_alias.clone(),
            accounts_dir: via_alias.join("accounts"),
            account_dir: via_alias.join("accounts").join("work"),
        };
        let fs = FaultFs::default();
        assert_eq!(
            list_account_sessions(&fs, &managed, KEY, W),
            Err(ListError::StoreUnreadable {
                stage: "store_ancestor",
                reason: "reparse_point",
            })
        );
        assert!(
            !fs.touched_any_under(&via_alias),
            "the junction was not followed"
        );
        let standard = AccountLocation::Standard(Some(via_alias.join("accounts").join("work")));
        assert_eq!(
            list_account_sessions(&RealFs, &standard, KEY, W),
            Err(ListError::Incomplete {
                stage: "account_ancestor",
                reason: "reparse_point",
            })
        );
        assert_eq!(list(&RealFs, &s).unwrap().sessions.len(), 2);
        // Remove this test's own junction link before the scratch drop.
        fs::remove_dir(&alias).unwrap();
    }

    #[cfg(windows)]
    fn junction(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    #[cfg(windows)]
    #[test]
    fn real_junctions_are_refused_wherever_they_appear() {
        // OS-level: `mklink /J` needs no privilege.
        let s = store("junctions");
        let real = s.root.join("real");
        fs::create_dir_all(real.join("inner")).unwrap();
        assert!(junction(&s.root.join("alias"), &real), "mklink /J failed");
        assert_eq!(
            check_query_path(
                &RealFs,
                &native(&s.root.join("alias").join("inner")),
                PathStyle::Windows
            ),
            Err(QueryPathError::ReparsePoint)
        );

        let other = s.root.join("switch\\accounts\\other\\projects\\elsewhere");
        fs::create_dir_all(&other).unwrap();
        let projects = account_dir(&s).join("projects");
        assert!(junction(&projects.join("C--linked"), &other));
        assert_eq!(
            list_account_sessions(&RealFs, &s.location, "C--linked", PathStyle::Windows),
            Err(incomplete("project_dir", "reparse_point"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_symlinked_transcript_is_refused_where_symlinks_can_be_made() {
        // OS-level when the account may create symlinks (developer mode or
        // privilege); otherwise reported as skipped, and the injected case in
        // `enumeration_failures_never_yield_a_partial_list` still covers it.
        let s = store("winsymlink");
        let link = s.project_dir.join(format!("{ID_C}.jsonl"));
        match std::os::windows::fs::symlink_file(s.project_dir.join(format!("{ID_A}.jsonl")), &link)
        {
            Ok(()) => assert_eq!(list(&RealFs, &s), Err(incomplete("entry", "reparse_point"))),
            Err(e) => eprintln!("skipped: cannot create a symlink here ({e})"),
        }
    }
}
