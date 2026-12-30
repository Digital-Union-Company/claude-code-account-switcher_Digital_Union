# Machine API: `--json` for scripts and GUIs

[← README](../README.md) · [Русский](ru/machine-api.md)

Eight commands have a `--json` mode meant for a script or another program to
parse, not a human to read:

- six are read-only queries — `list`, `doctor`, `status`, `links`, `usage`,
  `sessions`;
- `link --json` is the single routing mutation: it conditionally writes one
  directory→account routing link;
- `account-action --json` is the separately specified authentication
  lifecycle contract — create or reauthenticate a managed account. It hosts
  an interactive login in the caller's terminal and returns its outcome
  through a result file, so it has its own channel rules, described in its
  section below.

This is the contract a tool like a GUI front-end builds against.

## The rules every `--json` command follows

These rules bind the six read-only commands and `link --json` as written.
`account-action --json` follows the envelope, `schema_version`, `error.code`
and no-secret rules, but not the stdout rule: an action run leaves the
terminal to the hosted login and writes its one document to `--result-file`;
only `--probe` and the invocation-shape and result-channel errors are
written to stdout. Its section is authoritative for those details.

- **Exactly one JSON document on stdout, nothing else.** No update-available
  hint, no progress line, no decorative text. A consumer that sees anything
  else on stdout should treat the whole invocation as failed rather than try
  to find the JSON inside the noise.
- **`schema_version`** is an integer, independent per command, starting at
  `1`. A future release may add fields without bumping it; it only bumps
  when an existing field's *meaning* changes or a field is removed.
- **`ok: true`** means a result document was produced — not that everything
  it describes is healthy. `doctor --json` is the clearest example: `ok:
  true` can appear right next to an `offline` account and a non-zero exit
  code (see below).
- **Operational failures** — claude-acc's own config store unreadable, or
  equivalent — are the only case that produces the error envelope:
  ```json
  {
    "schema_version": 1,
    "ok": false,
    "error": { "code": "SOME_STABLE_CODE", "message": "for a human, not for parsing", "details": {} }
  }
  ```
  Branch on `error.code`, never on `message` — `message` may read
  differently between CLAUDE_ACC_LANG settings or versions; `code` will not.
- **No field anywhere carries a secret** — not a token, not a hash, not a
  credential-file path's contents.
- Paths are absolute. Supported platforms use their native separator
  (`\` on Windows, `/` elsewhere); nothing is rewritten for display, and a
  reported path is never canonicalized — no link is resolved and the
  filesystem's own spelling of the directory is not looked up. A path
  derived from a `--path` argument follows the lexical rules its command
  documents: `sessions --json` reports `query_path` with a relative
  `--path` resolved against the current directory, `/` converted to `\` on
  Windows and trailing separators trimmed (a root is kept) — adjustments of
  the string, not filesystem lookups.
- **Path equivalence is platform-dependent, and only Windows's is
  case/slash-insensitive.** On Windows, claude-acc treats case and `/`
  vs `\` as equivalent when comparing stored links (`src/path_identity.rs`).
  On every other supported platform, path equivalence is exact-string —
  `/Users/alice/work` and `/Users/alice/Work` are two unrelated,
  non-conflicting paths there, not an ambiguity. The examples below use
  repeated, identically-spelled stored paths precisely so they hold
  regardless of platform.

## `claude-acc list --json`

Fast, local, no network — safe to call on every GUI startup. Every field
comes from data already on disk.

```bash
$ claude-acc list --json
{
  "schema_version": 1,
  "ok": true,
  "accounts": [
    {
      "name": "work",
      "managed": true,
      "default": true,
      "auth_present": true,
      "cached_email": "alice@anthropic.com",
      "cached_uuid": "aa6c22d5-...",
      "cached_plan": "Max 20x",
      "token_changed_since_audit": false,
      "chrome_enabled": true,
      "config_dir": "/Users/alice/.claude-switch/accounts/work"
    },
    {
      "name": "default",
      "managed": false,
      "default": false,
      "auth_present": false,
      "cached_email": null,
      "cached_uuid": null,
      "cached_plan": null,
      "token_changed_since_audit": false,
      "chrome_enabled": null,
      "config_dir": "/Users/alice/.claude"
    }
  ]
}
```

- The standard, unmanaged `~/.claude/` account — when it appears — always
  uses the stable name `"default"` with `"managed": false`. It shows up only
  once it has actually been used (a real login, or an existing `doctor`
  cache), the same visibility rule the human `list` uses.
- `auth_present` is a local token-presence check only — no network request.
  It is *not* the same question as "is the cached identity fresh": an
  account can have `auth_present: true` with no `cached_email` yet, if
  `doctor` has never audited it.
- `token_changed_since_audit` means the OAuth token on disk no longer
  matches the one `doctor` last cached — usually a routine refresh, not
  itself an identity judgement (that's `doctor`'s job).
- `chrome_enabled` is `true`/`false`/`null` — `null` means this config dir
  has never been offered Claude in Chrome, not "off."
- Error: `CONFIG_STORE_UNREADABLE` if the account inventory itself
  couldn't be enumerated.

## `claude-acc doctor --json`

The identity/lock audit authority — slower than `list`, since it hits the
OAuth profile API live. Additive on top of the existing shape (`doctor
--json` predates this contract): `schema_version`, `ok`, and per-row
`chrome_enabled`/`config_dir` are new; `accounts`/`standard` and their
`status`/`email`/`uuid`/`plan`/`lock`/`pinned_uuid` fields are unchanged.

```bash
$ claude-acc doctor --json
{
  "schema_version": 1,
  "ok": true,
  "accounts": [
    {
      "name": "work",
      "status": "ok",
      "email": "alice@anthropic.com",
      "uuid": "aa6c22d5-...",
      "plan": "Max 20x",
      "default": true,
      "lock": "ok",
      "pinned_uuid": "aa6c22d5-...",
      "chrome_enabled": true,
      "config_dir": "/Users/alice/.claude-switch/accounts/work"
    }
  ],
  "standard": null
}
```

**The exit code keeps its pre-existing, separate meaning** — this is not an
operational-failure signal. `claude-acc doctor --json` exits non-zero when
any account is `"status": "offline"` or `"lock": "drift"`; a `"no_token"`
account alone never does. A fully valid document is always printed first,
so a `--json` caller must parse stdout regardless of the exit code — a
non-zero exit here means "an audited account needs attention," never
"claude-acc couldn't produce a result."

## `claude-acc status --json [--path <dir>]`

The single authoritative answer to "which account would `claude` actually
resolve for this directory right now." Never reimplement this lookup —
call it with the directory you care about, as cwd or via `--path`
(`--path` requires `--json`).

```bash
$ claude-acc status --json
{
  "schema_version": 1,
  "ok": true,
  "query_path": "/Users/alice/work/project-a",
  "resolved_account": "work",
  "source": "linked",
  "owning_link_path": "/Users/alice/work"
}
```

- `source` is one of `"linked"` (an ancestor directory link matched — see
  `owning_link_path` for which one), `"default"` (no link, a configured
  managed default applies), or `"standard"` (no link, no managed default).
- The standard account is `resolved_account: "default"` — never `null` —
  the same stable identifier `list --json` uses, so a project registry
  entry can be compared directly against this field with no special-casing.
- There is no `ambiguous` field. Ambiguity (two+ equivalent links naming
  different accounts) has exactly one representation — the error envelope:
  ```json
  {
    "schema_version": 1,
    "ok": false,
    "error": {
      "code": "AMBIGUOUS_LINK",
      "message": "...",
      "details": {
        "query_path": "/Users/alice/Work",
        "mappings": [
          { "stored_path": "/Users/alice/Work", "account": "personal1" },
          { "stored_path": "/Users/alice/Work", "account": "personal2" }
        ]
      }
    }
  }
  ```
  (Two *identically-spelled* stored links naming different accounts — the
  simplest ambiguity that holds on every platform. On Windows, two
  case/slash-variant spellings of the same directory would conflict the
  same way; on other platforms they would not, since path equivalence
  there is exact-string — see the note above.)
- `--path` errors: `PATH_NOT_FOUND` if it doesn't exist, `PATH_NOT_DIRECTORY`
  if it exists but isn't a directory.

## `claude-acc links --json`

The stored directory→account map, plus a genuine whole-store conflict
analysis — never a mutation path.

```bash
$ claude-acc links --json
{
  "schema_version": 1,
  "ok": true,
  "links": [
    { "stored_path": "/Users/alice/work", "account": "personal1" },
    { "stored_path": "/Users/alice/work", "account": "personal2" }
  ],
  "conflicts": [
    {
      "code": "AMBIGUOUS_EQUIVALENT_PATHS",
      "mappings": [
        { "stored_path": "/Users/alice/work", "account": "personal1" },
        { "stored_path": "/Users/alice/work", "account": "personal2" }
      ]
    }
  ]
}
```

- `links` is the complete, unconditional dump, in the order stored —
  original spelling (case, separators, every character of the path and
  account name itself), never normalized for display. The one exception
  is not a normalization at all but the stored format's own syntax:
  whitespace immediately touching the `=` delimiter is trimmed when the
  line is parsed, the same way it would be for any `key=value` file — a
  line written as `  /Users/alice/work  =personal1` stores
  `/Users/alice/work`, not a copy padded with those spaces. This is not
  byte-for-byte line preservation; it is spelling preservation of the
  path and account values the delimiter actually separates.
- A `conflicts` group appears only when two or more *distinct* accounts
  share an equivalence class; the same account linked under two equivalent
  spellings is unremarkable and stays as ordinary `links` entries. No
  member is ever dropped or picked as canonical.
- Unlike the human `links` command (which silently skips a line it can't
  parse), `--json` reports it: `LINKS_STORE_INVALID`, with
  `details.lines: [{line_number, raw}, ...]` for every offending line,
  rather than quietly returning an incomplete map as if it were whole.
  `LINKS_STORE_UNREADABLE` covers the filesystem-level failure instead.

## `claude-acc usage --json`

Informational only — utilization and reset timestamps, never plan (that's
owned by `list --json`'s `cached_plan` / `doctor --json`'s `plan`). Never
gates anything; a slow or failed fetch degrades to `"unavailable"`.

```bash
$ claude-acc usage --json
{
  "schema_version": 1,
  "ok": true,
  "accounts": [
    {
      "name": "work",
      "source": "live",
      "fetched_at": "2026-10-05T12:00:00Z",
      "five_hour": { "utilization": 42, "resets_at": "2026-10-05T14:14:00Z" },
      "seven_day": { "utilization": 11, "resets_at": "2026-10-10T00:00:00Z" }
    },
    {
      "name": "personal",
      "source": "unavailable",
      "fetched_at": null,
      "five_hour": null,
      "seven_day": null
    }
  ]
}
```

- `source: "live"` — fetched this call. `"cache"` — the live request
  failed, so Claude Code's own last reading was used instead (refused if
  it doesn't belong to the identity currently signed in). `"unavailable"` —
  neither worked.
- A cached window whose `resets_at` has already passed is `null` rather
  than shown as current — the same suppression the human `usage` command
  applies to a stale reading. A *live* reading is never suppressed this
  way.
- Same account visibility as `list --json`: the standard account appears
  only once it has actually been used.

## `claude-acc sessions --json --account <ACCOUNT> [--path <dir>]`

The sessions **one account** stores under **one directory's storage key** —
metadata only. This is the machine form of `claude-acc sessions`; the human
listing (`sessions`, `sessions --all`) is unchanged.

```bash
$ claude-acc sessions --json --account work --path 'C:\work\project-a'
{
  "schema_version": 1,
  "ok": true,
  "query_path": "C:\\work\\project-a",
  "account": "work",
  "project_key": "C--work-project-a",
  "association": "storage_key",
  "project_folder": "found",
  "ignored_entries": 0,
  "sessions": [
    {
      "session_id": "0266a566-0336-4055-8f05-c553d368528e",
      "last_modified": "2026-12-26T09:14:03Z",
      "size_bytes": 61440
    }
  ]
}
```

- `--account` is **required** with `--json`: a managed account, or `default`
  for the standard `~/.claude`. Exactly that account is read — there is no
  all-account machine listing and never a fallback to another account. An
  inherited `CLAUDE_CONFIG_DIR` is not consulted.
- `--account` and `--path` require `--json`; `--all` cannot be combined with
  any of them. Without `--path` the current directory is listed. A relative
  `--path` is resolved against the current directory, but a `.` or `..`
  component is never normalized away: `--path .`, `--path ..` and an
  embedded one such as `a/./b` or `a/../b` are refused with
  `PROJECT_KEY_UNSUPPORTED`, `details.reason: "relative_component"`. To
  mean the current directory, omit `--path`:
  ```bash
  claude-acc sessions --json --account work                    # the current directory
  claude-acc sessions --json --account work --path project-a   # <current directory>/project-a
  ```
- A wrong flag combination is a clap usage error like any other: exit code
  `2`, a message on stderr, and **no** JSON document. A consumer builds the
  argv itself and never produces one.

### What a listed session means — and what it does not

Claude Code stores a project's transcripts in a folder named after its
working directory with every non-alphanumeric character replaced by `-`.
That mapping is lossy: `C:\a-b`, `C:\a_b`, `C:\a b` and `C:\a\b` all map to
`C--a-b`, and nothing in the storage metadata can tell which directory a
transcript came from. `"association": "storage_key"` says exactly that: these
are the sessions stored under this path's key.

A listed session is therefore **not** evidence of project ownership, of the
account or the user/organization it was started under, of whether it is
running, of whether it can be resumed, or of its permission mode. A consumer
must not treat a listed id as proof that a later `--resume` will reopen it in
a particular project or under a particular identity. (Independently of this
command, `resume-hook` may still offer to copy a session in from another
account even when the id exists locally; this command does not change it.)

**A consumer never computes a storage key itself.** `project_key` is
reported for diagnostics; the mapping is claude-acc's to apply.

### Fields

| Field | Meaning |
|---|---|
| `query_path` | The absolute directory the key was derived from: native separators, trailing separators trimmed (a root is kept). Never canonicalized |
| `account` | The account requested, verbatim |
| `project_key` | The storage key derived from `query_path` |
| `association` | Always `"storage_key"` — see above |
| `project_folder` | `"found"`: the key's folder exists. `"absent"`: the account has no `projects/` directory or no folder for this key — an ordinary empty result, `sessions: []`, `ignored_entries: 0` |
| `ignored_entries` | Entries in the key's folder that are not sessions: subagent sidecar directories, `.part` staging files, anything not named as a session. Counted, never read or entered |
| `sessions[].session_id` | A canonical lower-case UUID, taken from the file name `<uuid>.jsonl` |
| `sessions[].last_modified` | The transcript's modification time, RFC 3339 UTC to the second. Never `null` |
| `sessions[].size_bytes` | The transcript's size |

Sessions are ordered by `last_modified` (as emitted, to the second) newest
first, then by `session_id`. Only regular files with an exact
`<lower-case-uuid>.jsonl` name are sessions; there are no duplicate rows —
a directory listing that names the same id twice is refused
(`ENUMERATION_INCOMPLETE`, `duplicate_session_id`), never reconciled by
picking one.
Nothing describes a title, prompt, summary or content, another account, a
config-directory path, liveness or ownership.

### One account, metadata only, nothing written

- **What is touched:** the requested account's directory chain, its
  `projects/` directory, the one folder matching the key, and the eligible
  entries in it — each through a stat that does not follow links, plus the
  directory listings of `projects/` and that folder. (On Windows such a stat
  opens a handle with no read access; no content is read through it.) No
  other account's directory is listed or examined.
- **No network request of its own.** The enumeration makes no HTTP or API
  call and runs no update check: it is filesystem metadata only. Where the
  directories themselves live on network-backed storage — a mapped drive,
  a network-mounted home, a `CLAUDE_SWITCH_HOME` on a share — the
  operating system's filesystem calls reach that storage as they would for
  any program; only a lexical UNC *query path* is refused before anything
  touches it.
- **What is never read:** transcript contents, `.claude.json`, credentials,
  tokens, and the live-session registry `sessions/<pid>.json`.
- **Nothing is written.** This command does not initialize claude-acc: an
  absent store is reported (`ACCOUNT_NOT_FOUND`) and stays absent; no config,
  links file, lock or cache is created, and a legacy `repos` file is not
  migrated.

### Supported paths

Supported: an absolute drive path (`C:\work\x`) on Windows, an absolute path
elsewhere, or a relative one with no `.` or `..` component, resolved
against the current directory;
characters in Unicode's Basic Multilingual Plane, diacritics included.
Matching the key's folder is ASCII case-insensitive on Windows (as NTFS
treats it) and exact elsewhere.

**The key comes from the spelling, not from the directory.** It is derived
from the lexical spelling of `query_path`; nothing asks the filesystem how
it spells the directory. On a filesystem that resolves paths
case-insensitively or normalization-insensitively — common macOS
configurations among them — two spellings of one directory can derive
different keys: `/Users/alice/Work` and `/Users/alice/work`, or a name
written in composed and in decomposed Unicode. Not every difference does
(every character other than an ASCII letter or digit becomes `-`, so two
case variants of a non-ASCII letter derive the same key). A spelling other
than the one the sessions were started from can therefore give
`project_folder: "absent"`, or match a different existing key; and,
separately, different directories can collide onto one key (see above).

Pass the project path in its original spelling, the one the sessions were
started from, with no case folding, Unicode normalization,
canonicalization or link resolution applied, and never compute or adjust
the key yourself. A match stays a storage-key association only — not
project ownership, account identity, liveness or resume eligibility.

Everything else is refused with `PROJECT_KEY_UNSUPPORTED` — never mapped to
an empty list — and `details.reason` says why:

| `reason` | Refused because |
|---|---|
| `key_too_long` | The key would exceed 200 UTF-16 code units. Upstream then truncates and appends a hash of the full path, and that hash is not documented |
| `non_bmp_character` | A character outside the Basic Multilingual Plane, whose mapping upstream is not established |
| `invalid_unicode` | The path is not valid Unicode |
| `verbatim_path` | A `\\?\`, `\\.\` or `\??\` verbatim or device path |
| `unc_path` | A UNC path (`\\server\share\...`) — refused lexically, before any filesystem access to the query path |
| `ambiguous_path` | A spelling that depends on more than the string or that Windows would rewrite: drive-relative (`C:x`), rooted on the current drive (`\x`), a doubled separator, a component ending in `.` or space, a stream (`a:b`), wildcard or control character, a DOS device name (`NUL`, `COM1`, ..., and the superscript `COM¹`–`COM³`, `LPT¹`–`LPT³` that Windows also reserves, with or without an extension), or a leading `//` on POSIX |
| `relative_component` | A `.` or `..` component — checked before anything could normalize it away |
| `reparse_point_in_path` | The directory or one of its ancestors is a symlink, or on Windows any reparse point (junction, mount point, cloud-file placeholder) |

### Errors

Every error is the standard envelope, exit code `1`, and never comes with a
partial `sessions` array. `message` is fixed text: no path and no
operating-system error text appear in it or in `details`.

| `error.code` | `details` | When |
|---|---|---|
| `ACCOUNT_INVALID` | `{}` | The account name is not a valid account name |
| `ACCOUNT_NOT_FOUND` | `{}` | No such account, an absent store, or (for `default`) no standard `~/.claude` directory |
| `PATH_NOT_FOUND` | `{}` | The directory, or the current directory, does not exist |
| `PATH_NOT_DIRECTORY` | `{}` | It exists but is not a directory |
| `PATH_UNREADABLE` | `{}` | It, or an ancestor, could not be inspected — kept apart from `PATH_NOT_FOUND` so an access failure never reads as absence |
| `PROJECT_KEY_UNSUPPORTED` | `{ "reason": ... }` | Outside the supported subset (table above) |
| `PROJECT_KEY_AMBIGUOUS` | `{ "matching_folders": n }` | More than one folder in `projects/` matches the key (on Windows, case variants in a case-sensitive directory). Only the count is reported |
| `CONFIG_STORE_UNREADABLE` | `{ "stage", "reason" }` | claude-acc's own store root, one of its ancestors, or `accounts/` could not be inspected or is not a plain directory (`stage`: `store_ancestor`, `store_root`, `accounts_dir`) |
| `ENUMERATION_INCOMPLETE` | `{ "stage", "reason" }` | The account's session storage could not be enumerated completely |

`ENUMERATION_INCOMPLETE` stages: `account_ancestor` (for `default`, an
ancestor of the standard directory), `account_dir`, `projects_dir`,
`project_dir`, `entry`. Reasons (shared with `CONFIG_STORE_UNREADABLE`):

- `unreadable` — it could not be inspected;
- `reparse_point` — a symlink or reparse point where a plain directory or
  transcript was expected; never followed, so it cannot lead into another
  account or anywhere else;
- `not_directory`;
- `vanished` — an entry seen in a listing was gone when examined;
- `ambiguous_path` — the configured storage location itself (the store root
  from `CLAUDE_SWITCH_HOME`, or the standard directory) is not absolute or
  contains a `.` or `..` component (stages `store_root`, `account_dir`);
- `invalid_timestamp` — a transcript's modification time is unreadable or
  outside what RFC 3339 can express;
- `duplicate_session_id` — the listing named one eligible id more than once
  (stage `entry`).

A key folder that does not exist when first looked up is
`project_folder: "absent"`, not an error. A storage location that does not
exist — the store, any of its ancestors, or the account — is
`ACCOUNT_NOT_FOUND`; one that exists but cannot be inspected, or is reached
through a link, is an error, never an empty result.

### The storage chain is checked from the filesystem root

Before anything inside the account is listed, every ancestor of the store
root (managed accounts) or of the standard directory (`default`), from the
filesystem root down, then the store root, `accounts/` and the account
directory, are each examined without following links. A symlink, or on
Windows any reparse point, anywhere in that chain is refused. Nothing is
canonicalized and there is **no trusted prefix and no platform exemption**:

- On macOS `/var` is a symlink to `/private/var`, so a store configured as
  `/var/...` is refused; configure the canonical `/private/var/...`
  spelling instead. The default locations under the home directory
  (`/Users/<name>/...`) involve no link.
- A home directory, store or profile reached through a junction, symlink,
  mapped folder or cloud placeholder is refused the same way.

### Limits worth knowing

- **Collisions are undetectable**, as described above.
- **Spelling, not the directory itself:** case or Unicode-normalization variants of one
  path can derive different keys on macOS and other filesystems that treat
  them as one directory — see "Supported paths".
- **Incomplete by design in some setups:** a custom
  `CLAUDE_CODE_PROJECT_DIR_NAME` stores sessions under a name this command
  cannot know; `cleanupPeriodDays` retention removes old transcripts; and
  `CLAUDE_CODE_SKIP_PROMPT_HISTORY` suppresses them.
- **Moved directories:** sessions stay under the old path's key.
- **Worktrees:** each worktree is its own directory with its own key; they
  are not merged.
- **Short-name aliases:** a Windows 8.3 spelling (`C:\PROGRA~1\...`) gives a
  different key from the long name. Pass the spelling the sessions were
  started from. A mapped drive letter is taken as written.
- **Reparse points include cloud placeholders,** so a directory synchronized
  as an on-demand placeholder is refused rather than followed — in the
  queried path and in the storage chain alike.
- **Linked storage is refused, not followed:** a store or standard directory
  whose path passes through any link (see above) cannot be listed until it is
  configured by its real spelling.
- **Upstream drift:** the mapping follows Claude Code's documented storage
  convention, which is not a versioned interface. A future Claude Code
  change could make this listing diverge without notice.
- **Not a snapshot:** each step refuses to follow a link and refuses to
  guess, but the filesystem can change between one step and the next. The
  result is a best-effort reading, not an atomic snapshot or a race-proof
  containment guarantee.

### Detecting a provider that supports it

`sessions --json` is newer than v0.24.0: releases up to and including
v0.24.0 do not have it (their `sessions` accepts only `--all`). The first
release that does is the one cut from the change that added it, and its
changelog names it; this document does not predict its number. A
consumer:

- checks the provider version (`claude-acc --version`) against that
  release floor once it is established, **and** validates `schema_version`
  (`1`) on every document, refusing a lower or a higher one (see
  "Versioning");
- does not take a version string alone as proof: a development build can
  report the same version as an earlier release that lacks the command;
- reads exit code `2` with no JSON document as a usage error — a provider
  without this command, or an argument it built wrong — never as an empty
  session list;
- fails closed on anything it cannot read as one valid document: no
  output, malformed JSON, an unsupported `schema_version` or a missing
  field;
- never falls back to parsing the human `sessions` output, and never reads
  the provider's storage or transcript files itself.

There is no separate capability probe for this command. These are
requirements on the claude-acc provider only — separate from any Claude
Code version requirement and from any particular consumer's integration.

## `claude-acc link --json --path <DIR> --account <ACCOUNT>`

The **one mutation** in the machine API: it makes `<DIR>`'s own exact link name
`<ACCOUNT>`, so `status --json` for `<DIR>` then resolves `<ACCOUNT>` by an
exact link of its own. Built for a GUI that wants to apply its registry's
account onto claude-acc's routing, as a single conditional write — never a
`unlink`-then-`link` sequence a consumer drives itself.

It requires **exactly one** of two modes, and both `--path` and `--account`:

- `--dry-run` — resolve, plan, and return an `expected_state` token. Writes
  nothing.
- `--expect-state <token>` — commit, but only if the routing state still matches
  that token from a prior `--dry-run`.

A machine mutation is therefore never unconditional: the consumer previews,
shows the user, and commits against the state the user actually saw.

### Scope — exactly one link, nothing else

It only ever adds, replaces, or leaves `<DIR>`'s own *exact-equivalent* link; a
change collapses case/slash aliases of `<DIR>` to the single chosen entry (on
Windows), while an already-correct exact link is left byte-for-byte untouched.
Ancestor, descendant and unrelated links are never touched. Because routing is
inherited — the nearest linked ancestor wins — writing an exact link for `<DIR>`
**pins** it: a directory that previously inherited its account now has its own
link, and a later change to the ancestor no longer moves it. The `before`/`after`
routes make that visible. Writing an exact link for `<DIR>` changes `<DIR>`'s
effective account and that of any descendant inheriting from it — it is one
*stored* link, not necessarily one *effective* directory.

claude-acc owns every routing and path-equivalence decision here (`src/resolve.rs`,
`src/path_identity.rs`); a consumer passes the directory and account as strings
and never compares paths or reads the links file itself.

### Preview — `--dry-run`

```bash
$ claude-acc link --json --path /Users/alice/work/project-a --account work --dry-run
{
  "schema_version": 1,
  "ok": true,
  "dry_run": true,
  "would_change": true,
  "query_path": "/Users/alice/work/project-a",
  "account": "work",
  "before": { "resolved_account": "default", "source": "standard", "owning_link_path": null },
  "after": { "resolved_account": "work", "source": "linked", "owning_link_path": "/Users/alice/work/project-a" },
  "stored_link_path": "/Users/alice/work/project-a",
  "expected_state": "42cfd5972ba543f2f876687273ffc9b737971b0b4589fc342d71cd4b95991f77"
}
```

- `after` is the **projected** route (`dry_run: true` / `would_change`), not a
  claim that anything was written.
- `expected_state` is a 64-hex-character fingerprint of every routing-relevant
  input — the directory, the account, the whole links store, the configured
  default, the account inventory, **and the resolved routing interpretation
  itself**: the before-route claude-acc resolves for `<DIR>`, the complete
  ordered set of `<DIR>`'s own exact-equivalent stored entries (every entry a
  commit would drop and replace, not merely the first), and `<DIR>`'s own
  resolved filesystem identity. It is a conservative **state fingerprint, not
  authentication and not a transaction id**: an identical restored state
  produces an identical token, so it cannot tell "never changed" from "changed
  and changed back" (an ABA change). It refuses on **any** routing-store change,
  including ones unrelated to this directory. It carries no secret — only
  directory strings, account names and the stored map.
- Because the resolved route, the exact-equivalence set and the directory
  identity all come from claude-acc's resolver and `path_identity` — which
  consult live filesystem identity (`canonicalize`) on platforms that have it —
  a symlink or junction retarget that changes how `<DIR>` is interpreted, or
  which stored entries fall in its equivalence class, flips the token and is
  refused at the expected-state comparison, even when no stored string moved.
  What the token still cannot cover is the narrow window **after** that
  comparison and **before** the atomic write (see "Atomicity, locking, and who
  is bound"); there the post-write re-verification — not the token — is the
  final guard that `<DIR>` ends up resolving to `<ACCOUNT>` by its own exact
  link.
- `would_change` is `false` when `<DIR>` already has an exact link to
  `<ACCOUNT>`. An *inherited* route that already resolves to `<ACCOUNT>` is
  **not** a no-op: there is no exact link yet, so committing would still write
  the pinning link, and `would_change` is `true`.

### Commit — `--expect-state <token>`

```bash
$ claude-acc link --json --path /Users/alice/work/project-a --account work \
    --expect-state 42cfd5972ba543f2f876687273ffc9b737971b0b4589fc342d71cd4b95991f77
{
  "schema_version": 1,
  "ok": true,
  "dry_run": false,
  "changed": true,
  "query_path": "/Users/alice/work/project-a",
  "account": "work",
  "before": { "resolved_account": "default", "source": "standard", "owning_link_path": null },
  "after": { "resolved_account": "work", "source": "linked", "owning_link_path": "/Users/alice/work/project-a" },
  "stored_link_path": "/Users/alice/work/project-a"
}
```

- `after` here is the **verified** route, re-read from the store after the write.
- A commit that finds the exact link already present is a **no-op success**:
  `changed: false`, the store is not rewritten, and `before`/`after` are equal.

### Outcomes, and what each means for the store

A `link --json` commit ends in exactly one of four states, and the distinction
matters because they do not all leave the store in the same place:

- **A definite pre-commit refusal** — every `error.code` listed below *except*
  `POSTCONDITION_FAILED`. The refusal is decided before any write, so the store
  is byte-for-byte unchanged. These are the cases that write nothing.
- **A successful no-op** (`ok: true`, `changed: false`) — the exact link was
  already present; the store is not rewritten and `before`/`after` are equal.
- **A successful committed mutation** (`ok: true`, `changed: true`) — the exact
  link was written and re-verified; `after` is the route re-read from the store.
- **An uncertain post-commit outcome** (`POSTCONDITION_FAILED`) — the write was
  attempted and the store **may have changed**, but routing did not re-verify as
  expected. This is a refusal envelope too, but unlike the others it is **not** a
  guarantee that nothing was written; it is never reported as "unchanged" and is
  never auto-rolled-back.

Every refusal is an operational-failure envelope (`ok: false`, exit 1). Branch
on `error.code`, never on `message`:

- `STATE_CHANGED` — the `--expect-state` token no longer matches; the state the
  user confirmed has moved. `details` carries the current `before` route.
  Re-preview and decide again.
- `AMBIGUOUS_LINK` — routing is already ambiguous for this directory (two
  equivalent stored links naming different accounts). It is refused, never
  silently healed; the store is left exactly as it was.
- `ACCOUNT_NOT_FOUND` / `ACCOUNT_NAME_INVALID` — the account is not a managed
  account (or the standard `default`), or is not a valid account name.
- `PATH_NOT_FOUND` / `PATH_NOT_DIRECTORY` — as for `status --json`.
- `PATH_NOT_REPRESENTABLE` — the directory cannot be stored losslessly in the
  `dir=account` line format (e.g. it embeds a newline, or whitespace the parser
  would trim). The store is never corrupted by a path it cannot represent.
- `LINKS_STORE_INVALID` / `LINKS_STORE_UNREADABLE` — the store is malformed or
  unreadable; a malformed store is refused, never rewritten by this path.
- `CONFIG_STORE_UNREADABLE` — the config file (which holds `default=`) or the
  account inventory exists but could not be read or decoded. Unlike the human
  path, which treats an unreadable config as "no default", the machine path
  fingerprints and reports the default as part of the route, so it refuses
  loudly rather than committing against a skewed before/after route and token.
- `NOT_INITIALIZED` — claude-acc has no routing store yet. This verb never
  creates one (so a dry-run has no side effect); initialize it by running any
  other claude-acc command first.
- `LINKS_STORE_LOCKED` — another cooperating writer holds the routing lock; retry.
- `LINKS_STORE_WRITE_FAILED` — the write itself failed; the store is unchanged.
- `POSTCONDITION_FAILED` — the link was written but routing does not re-verify as
  expected. The outcome is **uncertain**: the store may have changed, so this is
  never reported as "unchanged", and it is **not** auto-rolled-back. Re-read
  routing (`status --json`, `links --json`) and reconcile before any retry.
- `INVALID_ARGUMENTS` — not exactly one of `--dry-run`/`--expect-state`, or
  `--path`/`--account` missing.

### Atomicity, locking, and who is bound

- **Atomic store writes.** The links store (and the config file's `default=`)
  are replaced via a same-directory temp file, fsync, then rename, so a reader
  only ever sees the complete old or complete new store — never a torn one — and
  a crash between steps leaves the previous store intact. This is
  process-interruption safety, **not** a power-loss durability guarantee of the
  rename metadata itself (the directory is not fsynced).
- **One routing lock.** A single OS advisory lock serializes every writer of
  routing-relevant state in *this binary* — the machine mutation, the human
  `link`/`unlink`, and `default`/account-removal changes — so their
  read-modify-writes can never interleave. It is released automatically when the
  process exits, so a crashed holder leaves nothing stale, and nothing is ever
  deleted by age.
- **It binds only cooperating writers in this binary, and the limits are
  exact.** An *older* claude-acc without the lock, a direct hand-edit of the
  links file, or the shell integration (`claude-switch.sh`, a different
  mechanism) are **not** serialized by it. The defences against a
  non-cooperating write are layered, and so are their gaps:
  - A change visible **before** the commit's expected-state comparison, or one
    that lands **between** that comparison and the final write, is caught — by
    the token check and by a second conservative re-read taken immediately
    before the replacement — and refused with `STATE_CHANGED`. The other write
    survives.
  - A non-cooperating write in the remaining window — **after** that last
    re-read and **before** the atomic rename — is not detected in advance, and
    that write is silently overwritten. The post-write re-verification still
    catches a wrong *final* route (`POSTCONDITION_FAILED`), but it cannot
    resurrect a concurrent write it clobbered. This window is narrowed, not
    closed.
  - A directory's filesystem identity changing outside the lock (a
    reparse/junction retarget) is likewise not serialized; the token binds the
    resolved route, the complete exact-equivalence set and the directory's own
    resolved identity to catch it at comparison time — including a retarget that
    grows or shrinks which stored entries fall in `<DIR>`'s equivalence class
    without changing any stored string — but not within that final window.
  - Because the token is a state *fingerprint*, an ABA change — a value changed
    and then restored identically — is indistinguishable from no change.
  - **Operational prerequisite:** a consumer must not drive this verb against a
    store another non-cooperating writer (an older binary, the shell
    integration, a hand-edit, an external tool) is concurrently mutating. Within
    this binary's own commands the lock makes that safe; across those other
    writers it is the caller's responsibility, and the guarantee degrades to the
    layered best-effort above.

## `claude-acc account-action --json`

The machine contract for a GUI to **create** a new managed account or
**reauthenticate** an existing one, so a user never has to hand-type
`claude-acc add` / `claude-acc login` in a terminal. It is machine-only: humans
use `add`/`login`. `claude-acc` stays the sole owner of identity, credentials
and the authentication interaction throughout.

### Why this verb is shaped differently from the read-only `--json` commands

The supported Claude Code login (`claude auth login`) is **strictly
interactive**: its only options are `--claudeai/--console/--email/--sso`; there
is no `--json`, no headless/device-code mode, and no secret-safe redirected code
entry. A GUI therefore cannot observe or feed the OAuth code, and per-keystroke
progress is simply not available upstream. The honest design that follows:

- **The caller hosts the terminal.** The consumer launches
  `claude-acc account-action` in a terminal it owns; the interactive
  `claude auth login` inherits that terminal, exactly as human `add`/`login` do.
  The OAuth code is entered there, in claude-acc's own authentication surface —
  the GUI never sees it.
- **The machine channel is a file, not stdout.** Because the terminal is busy
  hosting the login, the single structured outcome document is written to the
  caller-supplied `--result-file`, never mixed into the login's stdout. It
  carries only non-secret fields (account name, the coarse outcome, the
  reconciled **public** identity email/uuid) — never a code, token, credential,
  cookie or authorization header.
- **Discovery without authenticating.** `--probe` reports the contract version
  and exactly which capabilities exist (and which do not), performing no
  authentication and touching nothing.

The outcome is **coarse by necessity**, and deliberately **truthful about what
was actually verified**. A clean login *exit* together with a local
`.claude.json` identity is **not** proof the account is authenticated now — that
file is Claude Code's own cache and can be stale from an earlier login. So
`authenticated` is reported **only** when an authoritative live audit (a token
read + profile fetch — the same substrate `add`/`login`/`doctor` use) confirms a
current credential. The full vocabulary:

- `authenticated` — a live audit confirmed a current credential.
- `login_completed` — the login exited `0` and a local identity is present, but
  it was **not** authoritatively verified (offline / no token). The consumer
  **must reconcile** (run `doctor`/`list`) before treating the account as signed
  in.
- `login_completed_no_identity` — exited `0` yet no local identity landed.
- `login_failed` — the login exited non-zero. Upstream cannot tell a user
  *cancellation* from a *failure*, and for a **reauth** this does **not** mean
  the account lost whatever authentication it already had — reconcile.
- `spawn_failed` — the login child could not be started at all.

Exactly one authoritative audit is performed per action, reused for both the
`authenticated` determination and the duplicate-account disclosure (never two
network round-trips). This limitation is reported in the probe output rather
than papered over. The `contract_version` is independent of the envelope
`schema_version`: it is the number a consumer pins to decide whether this
create/reauth contract is present, and it is `1`.

### Capability discovery — `--probe`

`claude-acc account-action --json --probe` performs no authentication and emits
the capability document on **stdout** (the one case where stdout is used, since
no login is hosted):

```json
{
  "schema_version": 1,
  "ok": true,
  "contract": "account-action",
  "contract_version": 1,
  "provider_version": "0.23.0",
  "actions": ["create", "reauth"],
  "interactive_hosting": "caller_terminal",
  "result_channel": "result_file",
  "result_file_requirements": "absolute path in a caller-owned directory outside the provider and standard Claude stores; must not already exist",
  "oauth_code_entry_feedback": "unavailable",
  "progress_granularity": "final_outcome_only",
  "distinguishes_cancellation_from_failure": false,
  "outcomes": ["authenticated", "login_completed", "login_completed_no_identity", "login_failed", "spawn_failed"],
  "authenticated_requires_live_audit": true,
  "reconciliation": "run doctor/list after any outcome other than 'authenticated' before trusting account state",
  "seed_supported_actions": ["create"],
  "secret_safe": true
}
```

### Running an action — `--action create|reauth --account <name> --result-file <path> [--seed]`

`--json` is required (it selects this machine contract). `--action`, `--account`
and `--result-file` are required unless `--probe` is given. `create` reserves a
new managed account directory, then hosts the login; `reauth` requires the
managed account to already exist. `--seed` applies **only to `create`** (it
seeds the new directory from `~/.claude/`, exactly like `add --seed`); passing it
with `reauth` is refused (`SEED_NOT_SUPPORTED`), never silently ignored.

A create/reauth requires an **already-initialized** store and never manufactures
one: on an uninitialized store it refuses with `NOT_INITIALIZED` rather than
creating routing state as a side effect of a GUI-triggered action.

**The `--result-file` is validated before any profile creation or login (F1).**
It must be an **absolute** path, naming a file in an **existing, real directory**
that is **outside** the claude-acc store and the standard Claude configuration,
and it **must not already exist**. The provider proves the directory is writable
up front, writes the complete document to an exclusively created, fsynced temp,
then publishes by **hard-linking** that temp onto the destination.
`link(2)`/`CreateHardLinkW` is a genuine **atomic no-replace** primitive on both
platforms: it fails (`AlreadyExists`) if anything is already at the destination
and never overwrites it, so a pre-existing or stale file is never clobbered or
mistaken for this action's outcome. The provider **fails closed** on any publish
error — including a filesystem that does not support hard links — and never falls
back to an overwriting rename. The residual limitation, disclosed honestly: this
does not defend against a hostile change of the destination's *ancestry* (a
parent directory swapped between validation and publish), so callers must use a
**fresh, private, caller-owned result directory per invocation** on a filesystem
that supports hard links (any ordinary local user directory).

The single outcome document is written to `--result-file` as the same envelope
shape every `--json` command uses. A **success** (`ok:true`) means the action
ran to a defined conclusion — *not* that authentication necessarily succeeded;
read the `outcome` field for that:

```json
{
  "schema_version": 1,
  "ok": true,
  "contract": "account-action",
  "contract_version": 1,
  "action": "create",
  "account": "personal3",
  "account_existed_before": false,
  "account_created": true,
  "outcome": "login_completed",
  "authenticated": false,
  "requires_reconciliation": true,
  "identity_source": "local_cache",
  "child_exit_code": 0,
  "identity": { "uuid": "529d66f3-…", "email": "me@example.com" },
  "duplicate_of": null,
  "pinned": true
}
```

- `outcome` ∈ `authenticated` | `login_completed` | `login_completed_no_identity`
  | `login_failed` | `spawn_failed` (see the vocabulary above).
- `authenticated` is a convenience boolean, `true` **only** for
  `outcome == "authenticated"` — i.e. only when a live audit confirmed it.
- `requires_reconciliation` is `true` for every outcome except an
  authoritatively confirmed `authenticated` and a `spawn_failed` where nothing
  ran. When it is `true`, run `doctor`/`list` before trusting the account state.
- `identity_source` ∈ `live_audit` | `local_cache` | `none` — where the
  `identity` field came from. `local_cache` means it is **unverified**.
- `child_exit_code` is the raw login exit code (or `null` when the child could
  not be started) — the only cancellation-vs-failure signal upstream provides.
- `identity` is the reconciled **public** identity (from the live audit when
  `identity_source == "live_audit"`, otherwise the local cache), or `null`.
  Never a secret.
- `duplicate_of` names an existing account that shares this identity, as a
  non-blocking advisory — only ever populated from the single live audit (so it
  is `null` whenever authentication was not authoritatively confirmed). Distinct
  managed accounts are never collapsed.
- `pinned` reports whether the account now carries an identity pin. A pin is
  only ever *added* when absent; a reauth never moves an existing pin (that swap
  is the drift the pin exists to report).

An operational refusal is the standard `ok:false` error envelope, written to the
validated `--result-file`: `RESERVED_NAME`, `NAME_INVALID`, `NAME_UNSAFE` (a
reserved device name), `ACCOUNT_EXISTS` (create never replaces an existing
account), `ACCOUNT_NOT_FOUND` (reauth target absent), `PROFILE_NOT_CONTAINED`
(the target is not a real account directory inside the managed-account root — a
symlink/junction/reparse redirect), `SEED_NOT_SUPPORTED`, `NOT_INITIALIZED`,
`ACTION_IN_PROGRESS` (another lifecycle operation for this account is already
running), `AUTH_GUARD_UNAVAILABLE` (a required guard around the login could not
be acquired, so the login was **not attempted** — fail-closed; its `details`
carry `account_created` so a partial create reservation is reported honestly),
`ACTION_INVALID`, `IO_ERROR`.

Errors about the **invocation shape** (`JSON_REQUIRED`, `INVALID_ARGUMENTS`) and
about the **result channel itself** (`RESULT_FILE_NOT_ABSOLUTE`,
`RESULT_FILE_EXISTS`, `RESULT_DIR_NOT_FOUND`, `RESULT_DIR_NOT_A_DIRECTORY`,
`RESULT_FILE_FORBIDDEN_LOCATION`, `RESULT_FILE_NOT_WRITABLE`) are emitted on
**stdout**, because at that point there is no trustworthy result file to write
to. `RESULT_FILE_PUBLISH_FAILED` is also emitted on stdout and is special: the
action **already ran** and may have changed account state, so it is an
**uncertain** outcome — reconcile and do **not** automatically retry.

### What the action never does

- It **never replaces** an existing account on `create`, and **never rolls back**
  a created directory when authentication fails or is cancelled — the half-born
  account is reported (`account_created:true`, `authenticated:false`), not
  deleted.
- It **never** changes the configured default, **never** mutates a directory
  routing link, and **never** silently re-pins an identity.
- It **never follows a redirected profile**: the target account must be a real
  directory contained directly within the managed-account root (not a symlink,
  junction or reparse point), so a login is never redirected into another
  account or the standard Claude configuration.

### Concurrency and locking

- A **per-account lifecycle lock** is held across the whole action, including the
  login. It is the **same** lock the human `add`/`login`/`remove` take for that
  account, so a GUI-triggered action and a human lifecycle operation on the
  **same** account cannot overlap (the second is refused as
  `ACTION_IN_PROGRESS`, or waits, rather than corrupting state). Operations on
  **different** accounts never block each other. The lock key lives on the same
  volume as the account directories, so two case-variant spellings of one
  account on a case-insensitive filesystem share one lock.
- On **macOS**, a `claude auth login` snapshots/restores the standard account's
  Keychain entries as a side effect. A **global auth-side-effect lock**
  serializes that snapshot/restore bracket across **all** cooperating logins
  (including `login default`, which deliberately rewrites those entries), so two
  logins cannot interleave and leave the standard account holding the wrong
  token. Because that Keychain is **per-user** and shared across every provider
  store, this lock is **store-independent** (anchored per-user, not under
  `CLAUDE_SWITCH_HOME`), so two cooperating processes with **different store
  overrides** still serialize on it. It is a no-op off macOS and is held only
  briefly around the login bracket. Lock ordering is always per-account →
  auth-side-effect, and the routing lock is disjoint — no deadlock. A guard that
  cannot be acquired **fails closed** (`AUTH_GUARD_UNAVAILABLE` for a machine
  action; a non-zero refusal for a human command) — the login is never run
  unguarded.
- The **global routing lock** is held **only** for the brief name reservation on
  `create`, **never** across the interactive login.
- These locks bind only **cooperating current binaries**. An older claude-acc, a
  direct hand-edit, the zsh port (which implements no file locking, exactly as it
  does not for the routing lock), or any non-cooperating process is **not**
  excluded — the same scope the routing lock documents.
- It transports **no secret**: no OAuth code, token, credential, cookie or
  authorization header ever appears in the result document, the capability
  document, or any claude-acc log.

## PROPOSED — `claude-acc account-lifecycle --json` (BLOCKED, not implemented)

> **Nothing in this section exists yet, and removal is BLOCKED — not merely
> unimplemented.** It is a documentation-only design, written from read-only
> source inspection and isolated measurement. No command named
> `account-lifecycle` ships in any release, `--probe` will not answer it, and a
> consumer must not build against it. The intro's command count does not
> include it, deliberately.
>
> **Why blocked:** the prerequisite this contract depends on — establishing that
> a specific managed account has no live Claude Code session — **cannot be
> established with the capabilities available to this tool**. See *Session
> safety* below for the measurement. An earlier revision of this section treated
> an empty upstream session registry as sufficient admission evidence while
> simultaneously admitting a live session may leave no record, and argued that
> recoverability made the residual acceptable. **Both were wrong**, and both are
> corrected here: absence of evidence is not evidence of absence, and
> recoverability does not make interrupting a running session acceptable. A
> restored directory does not restore an interrupted session.
>
> The rest of the design — the separate contract, the recovery store, the
> conditional commit, the refusal set — is retained because it is sound and
> reviewable. It is simply **not reachable** until the safety prerequisite is.

### Why a separate contract rather than `account-action` v2

Measured, not assumed: the released ClaudeManagerPS consumer gates the
`account-action` probe to `contract_version` **exactly** `[1, 1]` and refuses
anything higher (`AccountActionJsonParser`'s `MinSupportedContractVersion` /
`MaxSupportedContractVersion`, both `1`, with `contractVersion > Max` rejected).
So bumping `account-action` to `contract_version: 2` would make the **shipped
consumer lose `create` and `reauth` outright** — its whole account-management
surface would go dark on upgrade. That is a release-breaking change disguised as
an additive one.

Equally measured: that consumer checks `actions` and `outcomes` as **supersets**
(`Actions.Contains(token)`, `RequiredOutcomes.All(o => Outcomes.Contains(o))`),
so *adding* members to those arrays would not break it. Additive growth inside
v1 is therefore technically safe but semantically wrong — it would leave one
contract version describing two different capability sets, and leave a lifecycle
outcome sharing a document shape whose `authenticated` boolean other clients
already branch on.

The proposal is therefore a **separate contract name with its own version axis**:

| | |
|---|---|
| Contract | `account-lifecycle` |
| `contract_version` | `1` (independent of `account-action`'s, which stays `1` and unchanged) |
| Envelope `schema_version` | `1`, the shared envelope (`src/machine.rs`) |
| Reused conventions | `--probe` discovery, `--result-file` channel, `--dry-run` → `--expect-state` conditional commit, lifecycle→routing lock ordering, exit codes |

`authenticated` **never appears** in any `account-lifecycle` document, and no
`account-action` consumer ever receives one. No existing client can read a
lifecycle outcome as authenticated success.

### Capability discovery — `--probe`

Side-effect-free, on stdout, no authentication, no write:

```json
{
  "schema_version": 1,
  "ok": true,
  "contract": "account-lifecycle",
  "contract_version": 1,
  "provider_version": "0.25.0",
  "actions": [],
  "remove_supported": false,
  "remove_unavailable_reason": "session_safety_not_establishable",
  "signout_supported": false,
  "signout_unavailable_reason": "upstream_logout_not_profile_scoped",
  "removal_mode": "recoverable_only",
  "permanent_deletion_supported": false,
  "recovery_store": "provider_owned",
  "result_channel": "result_file",
  "requires_preview_token": true,
  "session_safety_source": "upstream_session_registry",
  "session_safety_guarantee": "not_establishable",
  "outcomes": ["removed", "remove_refused", "remove_uncertain"],
  "reconcile_expectation": "account_absent",
  "secret_safe": true
}
```

`actions` is **empty** and `remove_supported` is **false**: a probe is the
honest place to disclose a capability that does not exist, and a consumer must
branch on it rather than assume `remove` because this section describes it. The
`outcomes` vocabulary is published anyway so a future consumer can be written
against a stable shape, not so that anything may be dispatched today.

**Implementation prerequisite, concrete:** a new `AccountLifecycle` command must
be added to `main()`'s `skip_init` list beside `Link { json: true }` and
`AccountAction { .. }`. Otherwise `config.init()` runs before the handler and the
probe writes routing state as a side effect — exactly what `account-action` was
careful to avoid (F4).

### Preview — `--action remove --account <name> --result-file <path> --dry-run`

Mutates nothing and reports everything the commit will re-check:

```json
{
  "schema_version": 1, "ok": true,
  "contract": "account-lifecycle", "contract_version": 1,
  "action": "remove", "account": "personal3",
  "would_remove": true,
  "is_configured_default": false,
  "directory_links": [],
  "identity": { "uuid": "529d66f3-…", "email": "me@example.com" },
  "identity_source": "local_cache",
  "identity_pin_present": true,
  "session_safety": { "verdict": "no_live_sessions", "live_records": 0, "records_examined": 0, "registry_readable": true },
  "recovery_preview": { "store": "provider_owned", "path": "C:\\Users\\me\\.claude-switch\\recovered\\personal3-20261129T150000Z", "same_volume": true },
  "expect_state": "sha256:…"
}
```

`identity_source: "local_cache"` is **unverified** by construction — a preview
performs no network audit. `identity_pin_present` is reported because the pin
lives *inside* the account directory (`src/commands/lock.rs` `paths()` →
`acc.join(identity::LOCK_FILE)`), so it travels with the move and a recovery
restores it intact.

### Commit — `--expect-state <token>`

The commit requires the token the preview issued. Any disagreement is
`STATE_CHANGED` and nothing is touched. The token covers exactly what was
previewed: default status, the link set, the session-safety verdict, the recovery
destination, and — critically — the **identity of the account directory itself**,
not its name and not a cached email. A name is reusable: an account deleted and
recreated between preview and commit is a *different* directory that a
name-keyed token would happily authorize removing. Binding must therefore be to
something the filesystem can distinguish (creation metadata plus a provider-owned
marker written at preview time), and validation must be **deterministic** — the
same inputs always yield the same verdict, with no tolerance window and no
"close enough" comparison.

Re-validation happens again under the locks in the established order, per-account
**lifecycle → routing**: the token prevents acting on a stale *view*, and never
substitutes for re-checking.

> **Unresolved, and recorded here rather than resolved.** The preview above is
> specified as **non-mutating**, yet the directory-identity binding just
> described requires a provider-owned marker **written during the preview**.
> Those two cannot both hold: a read-only preview cannot also write an identity
> marker without an **explicitly specified exception**. The same question covers
> the preview's lifecycle-lock file and its result file — both are writes
> performed by an operation documented as read-only.
>
> Three ways out, none chosen here. Derive the binding purely from **existing**
> filesystem metadata and write nothing — which is the model
> `link --json --dry-run` already follows, where `expected_state` is a
> fingerprint of existing inputs and the preview writes nothing at all. Or
> declare a **narrow, explicitly enumerated** exception to the read-only
> contract, stating exactly what a preview may create, where, and how it is
> cleaned up on every exit path. Or bind only at **commit** time and accept the
> weaker guarantee that follows.
>
> Deciding this is future work. It is not required while removal is blocked, and
> no design round is being run for it now.

Lock order is the established one, per-account **lifecycle → routing**, matching
`add`/`login`/`remove`/`account-action`, so no new cycle is introduced. The
routing lock is held only for the bounded transaction, never across a prompt.

### Recovery — provider-owned, and never the OS trash

This is the second measured finding that shapes the design. `src/trash.rs`
supports macOS (`~/.Trash`) and Linux (freedesktop) and returns
`ErrorKind::Unsupported` on **Windows** — "the Recycle Bin needs a Win32 shell
call this tool has no binding for". Human `remove` treats that as its cue to
fall back to `fs::remove_dir_all`. So on Windows — the consumer's only platform
— **today's `remove` always deletes permanently**, trash-first wording
notwithstanding.

A contract that must *never* permanently delete therefore cannot be built on
`trash_dir`. The proposal:

- Move the directory into a **provider-owned recovery store**,
  `<base_dir>/recovered/<account>-<UTC timestamp>/`, which lives on the **same
  volume** as `accounts/` — so the move is a rename: atomic, no copy, no
  cross-volume duplication of gigabytes.
- **No fallback to deletion, ever.** If the rename cannot be performed, the
  outcome is `RECOVERY_UNAVAILABLE` and the account **stays exactly where it
  is**. There is no `--purge`, no force flag, and no permanent-deletion mode in
  this contract at any version.
- Settings, transcripts, plugins, `.credentials.json` and the identity pin are
  preserved because the whole tree moves intact. Nothing inside is read,
  filtered or rewritten.
- The result reports `recovery_id` and the absolute `recovery_path` — a location,
  never a credential.
- Reclaiming space from the recovery store is deliberately **out of contract**:
  a separate, separately-authorized decision, not a flag on a removal. There is
  no automatic restore, purge or reclamation, in any version.
- **The recovery store inherits the protection the account directory had.** It
  holds `.credentials.json`, so it is created with the same restrictive
  permissions as the managed-account root and never in a world-readable or
  temporary location. A recovery store that cannot be created with those
  permissions is `RECOVERY_UNAVAILABLE`, not a looser fallback.
- **Collision-safe identity, and never a replacement.** The destination is
  `<account>-<UTC timestamp>` plus a disambiguating suffix if that already
  exists. An existing recovery entry is **never** replaced, merged into or
  written through — removing the same account name twice yields two
  independently restorable entries.
- **Restoring is a documented manual procedure, not a command**: move the
  recovery entry back to `accounts/<name>`, where `<name>` **must not already
  exist**. It refuses rather than overwriting another account, the original
  profile is preserved untouched throughout, and the identity pin returns with
  it because the pin lives inside the directory. Routing links and the
  configured default are *not* recreated — removal refused rather than changing
  them, so there is nothing to undo.

### Session safety — the principal feasibility question

**What the locks prove, and what they do not.** The per-account lifecycle lock is
an OS advisory lock on a file (`src/config.rs`), documented as binding "only
cooperating writers in this binary". Holding it proves no *cooperating provider
lifecycle operation* is in flight. It says **nothing** about whether a Claude
session is running against that profile. Absence of a lock is not absence of
sessions, and this proposal never treats it as such.

**The one real signal, and it is upstream's.** Claude Code writes
`<config-dir>/sessions/<pid>.json` while a session runs and removes it on exit.
The provider only ever **reads** it (`src/sessions.rs`); it is undocumented and
unversioned upstream state. Because each managed account has its own
`CLAUDE_CONFIG_DIR`, a record's **location attributes the session to an account**
— no reading of another process's memory or environment is required.

**Measured on one Windows 11 workstation, 2026-11-29, Claude Code 2.1.220** (read-only
inspection of the standard profile's registry; counts only, no private content):

| Observation | Value |
|---|---|
| Registry records | 6 — every one with a live pid, 0 stale |
| `claude.exe` processes | **12** |
| Processes *with* a record | 6 |
| Processes *without* a record | 6 — each an **outer launcher**, parent `pwsh` or `ClaudeManagerPS.LaunchHost` |
| Recorded processes | the **inner** child of each launcher, `kind: interactive`, `entrypoint: cli` |
| Record fields present | `pid`, `procStart`, `sessionId`, `name`, `nameSource`, `kind`, `entrypoint`, `status`, `statusUpdatedAt`, `startedAt`, `updatedAt`, `cwd`, `version`, `peerProtocol` |
| Managed-account registries | empty (0 records) at the time of measurement |

So the structure is two processes per session, one record each, and the registry
accounted for every live interactive session on that machine at that moment.
`procStart` alongside `pid` is what makes a liveness check robust against pid
reuse.

**A registry check is necessary but provably not sufficient.** Reading the
target's `sessions/` directory under the lifecycle lock and refusing unless zero
records are live by `(pid, procStart)` is the right *first* gate, and it must
count **records**, never parsed names — the provider's `parse_live_name` requires
a non-empty `name` and would silently under-report a nameless session, which is
the fail-**open** direction. Any of these is `SESSION_SAFETY_UNKNOWN`, a refusal:
the directory exists but cannot be read or enumerated; a record cannot be parsed,
or lacks `pid`/`procStart`; or a record carries a shape this build does not
recognize — an upstream change must never be read as "no sessions".

But passing that gate does not establish safety, and the gap is not a corner
case. **Five obstacles, each measured, and all five would have to fall:**

1. **A Claude Code session cannot be attributed to an account by any channel
   this tool can read.** The binding is an **environment variable** —
   `claude_process.rs` sets `CLAUDE_CONFIG_DIR` through `command.env(...)` — and
   never an argv element. That matters because argv is precisely how this tool
   already attributes Claude *Desktop*: `desktop::parse_ps` reads
   `--user-data-dir=` out of `ps` output. **Claude Code has no such flag**, so
   the one attribution technique the codebase has working has no analogue here.
   Reading another process's environment needs OS-level access this tool has no
   binding for.
2. **There is no process-inspection capability on this tool's primary platform
   at all.** `Cargo.toml` carries no `sysinfo`, `windows-sys` or `winapi`, and
   `src/` contains no `unsafe` FFI. The single existing inspector,
   `desktop::running_instances`, opens with
   `if !cfg!(target_os = "macos") { return Vec::new(); }` — on Windows it
   returns **an empty list**, which is indistinguishable from "nothing is
   running". Building an admission gate on that would be fail-open by
   construction. This is the same absence that already makes `trash.rs`
   unsupported on Windows.
3. **A session need not be a process named `claude`.** `ResolvedClaude::Npm`
   launches `node <cli.js>`, so a live session can be a `node` process. Even a
   complete name enumeration would miss it, and excluding it would require
   reading command lines — unavailable for any process the user cannot inspect.
4. **The one account-attributable signal is upstream-owned and not
   guaranteed.** Claude Code is under no contract to write
   `sessions/<pid>.json`; the schema is undocumented and unversioned; and there
   is a window between process start and record publication during which a live
   session has no record. The measurement above is one version, one machine, one
   moment.
5. **The check-to-relocation race cannot be closed for external launches.** A
   narrow provider-side lease would close it for launches the provider itself
   performs, which is worth having — but it is **not** a substitute for
   detecting pre-existing or external sessions, and a direct
   `CLAUDE_CONFIG_DIR=… claude` started between the final check and the rename
   is not covered by anything.

**Maintenance-only removal does not rescue it either.** Requiring demonstrable
global quiescence instead of per-account attribution sidesteps obstacle 1, but it
depends entirely on obstacles 2 and 3 — complete enumeration plus command-line
inspection — neither of which exists here; supplying them means a new
third-party dependency or hand-written `unsafe` FFI in a tool that handles other
people's credentials. And quiescence is a statement about an instant, so it still
meets obstacle 5. Owner confirmation is explicitly **not** accepted as proof of
quiescence.

**A filesystem interlock was considered and rejected as unverifiable.** A
no-overwrite rename of the account directory failing on open handles would be an
interlock rather than a check — the test *being* the mutation, with no
check-then-act window. But libuv opens files with `FILE_SHARE_DELETE`, under
which renaming a parent directory can succeed even with descendants open, so the
interlock may simply not engage. Confirming Claude Code's actual share mode would
require launching a real session, which is out of bounds. An unverifiable
mechanism cannot be a safety basis, and claiming it would be worse than having
none.

**Conclusion: the safety prerequisite is not establishable, so no executable
removal action is exposed.** `--probe` reports `remove_supported: false` with
`session_safety_not_establishable`. The gate is not weakened to produce a
shippable feature, and the residual is not laundered through recoverability.

**No process is ever killed, signalled or asked to exit by this contract**, and
no session manager is introduced.

### Consumer-side project references are not provider data

A GUI's registered-project list is the **consumer's** own state. `claude-acc`
neither reads nor should read it, and this contract makes no attempt to. The
consumer must check it **itself, before dispatching**: enumerate its own
registry, and refuse if any registered project names the target account —
refuse, never silently reassign those projects to another account. The provider's
`HAS_DIRECTORY_LINKS` refusal covers only *claude-acc's* own directory→account
links, which is a different set.

### Sign-out — NOT offered, for a measured reason

`--probe` reports `signout_supported: false`. This is a feasibility finding, not
an omission.

Read from the installed Claude Code CLI (2.1.220, read-only binary inspection),
`claude auth` exposes `login`, `status` (with `--json`) and
`logout` — described as "Log out from your Anthropic account" and taking **no
options at all**: no profile selector, no `--all`, nothing to scope it with. Its
implementation, `performLogout({clearOnboarding, preserveInProcessTokens,
preserveNonAnthropicAuth})`, on its default path:

1. **revokes the refresh token server-side** for `claudeAiOauth` *and*
   `designOauth`, and
2. **deletes the entire credentials store** (`o.delete()`) — not merely the
   Claude OAuth entry — then clears `oauthAccount` and a long list of caches.

Two consequences make a safe per-profile sign-out unprovable today:

- **Revocation is identity-scoped, not profile-scoped.** Two managed profiles
  signed into the same Anthropic identity — which this tool already treats as a
  disclosure rather than an error — share that refresh token. Signing out one
  can invalidate the other. That directly violates "never revoke unrelated
  accounts or shared identities".
- **On macOS the credentials store is the shared per-user Keychain.** This repo
  already had to defend against `claude auth login` clobbering the standard
  account's Keychain entries (a snapshot/restore bracket plus the global
  auth-side-effect lock). A full store `delete()` is the same collateral-damage
  class, and **no equivalent bracket exists for logout**.

The only candidate that would be profile-scoped and non-revoking is a
provider-performed **local credential clear** — removing
`<account>/.credentials.json` and nothing else. It is deliberately *not*
recommended here: it leaves a valid server-side token until expiry, which is a
security trade-off for an owner to decide explicitly, not a default to slip into
a removal contract. If it is ever authorized, `claude auth status --json` is the
upstream verb that could **verify** a signed-out state afterwards — and
completion would still be reported separately from verified sign-out, exactly as
`login_completed` is reported separately from `authenticated`.

### Outcomes, refusals and exit codes

Exit codes follow the existing convention exactly: `ok: true` → **0**, an
operational refusal → **1**.

| `outcome` | Meaning | `requires_reconciliation` |
|---|---|---|
| `removed` | Confirmed: absent from the accounts root **and** present at the recovery path | `false` |
| `remove_refused` | A **proven pre-mutation** refusal; the relocation was never attempted and nothing changed | `false` |
| `remove_uncertain` | Dispatched; the outcome is unconfirmed and state may have changed | `true` |

The distinction between the last two is load-bearing. `remove_refused` may be
reported **only** when the refusal is proven to precede any mutation. In
particular, a **successful relocation whose result document then fails to
publish is `remove_uncertain`, never a refusal** — the account has moved, and
reporting that as "refused" would tell a consumer the opposite of the truth. It
is the same hazard `account-action` names as `RESULT_FILE_PUBLISH_FAILED`, and it
gets the same answer: reconcile, and **never retry automatically**. There is no
destructive rollback — nothing attempts to move a relocated directory back to
tidy up a reporting failure.

Refusal codes, all fail-closed: `RESERVED_NAME` (`default` is never a target),
`NAME_INVALID`, `NAME_UNSAFE`, `ACCOUNT_NOT_FOUND`, `PROFILE_NOT_CONTAINED`
(symlink/junction/reparse redirect — reused unchanged), `IS_CONFIGURED_DEFAULT`,
`HAS_DIRECTORY_LINKS`, `SESSION_ACTIVE`, `SESSION_SAFETY_UNKNOWN`,
`RECOVERY_UNAVAILABLE`, `STATE_CHANGED`, `ACTION_IN_PROGRESS`, `NOT_INITIALIZED`,
`PREVIEW_REQUIRED` (a commit without `--expect-state`), `IO_ERROR`.

Note the deliberate difference from human `remove`: this contract **refuses**
when the account is the configured default or carries directory links, where
`remove` instead clears the default and drops the links as part of its
transaction. Removing a GUI-visible account should not silently change routing.

**Reconciliation differs from reauth's, and the field says so.**
`reconcile_expectation: "account_absent"` — after `removed`, `list --json` must
no longer contain the account and `doctor --json` must not audit it. A
*reauthenticated* account reconciles to "present and authenticated"; a *removed*
one reconciles to "expected absence". A consumer that reuses the reauth
reconciliation path would read a correct removal as a failure. Nothing ever
retries automatically.

### Test matrix for the eventual implementation

Synthetic and failure-path, against isolated scratch stores — no real account,
credential or session:

- preview mutates nothing (byte-identical store before/after, including mtimes);
- commit without `--expect-state` → `PREVIEW_REQUIRED`; with a stale token →
  `STATE_CHANGED`, nothing moved;
- `default` → `RESERVED_NAME`; absent → `ACCOUNT_NOT_FOUND`; junction/symlink →
  `PROFILE_NOT_CONTAINED`;
- configured-default and linked accounts → refusal, and the default/links are
  **still intact** afterwards;
- session registry — and note the distinction an earlier revision of this
  section got wrong. A record is **inactive** only when the process is
  *independently established* dead: the platform's process inspection is
  verified present **and** reports either no such pid or a pid whose start time
  differs from `procStart`. A record whose liveness **cannot be verified** —
  which is every record on a platform with no inspection capability — is
  **unverifiable, not dead**, and must refuse. So: one live record →
  `SESSION_ACTIVE`; a record established dead by verified inspection → not live;
  a record whose liveness cannot be established, an unreadable directory, an
  unparsable record, and a record missing `pid`/`procStart` → each
  `SESSION_SAFETY_UNKNOWN`; a **nameless** record must still count (the
  `parse_live_name` under-reporting trap); and a stub inspector that returns
  "nothing running" because it cannot look must be rejected by the test rather
  than satisfy it;
- recovery: a store whose rename fails → `RECOVERY_UNAVAILABLE` with the account
  untouched; a name collision in the recovery store gets a distinct destination;
  the identity pin is present after a restore;
- no code path reaches `fs::remove_dir_all` — asserted structurally, not by
  inspection;
- the probe writes nothing (store absent before → still absent after);
- `account-action --probe` output is **unchanged**, byte for byte, so the
  released consumer's strict v1 gate still passes.

### What would have to change before any mutation is authorized

Not a scope proposal — a list of blockers. **No mutation should be implemented
while any of these stands**, and clearing them is a separate decision with its
own authorization:

1. **An attribution channel for Claude Code sessions.** Either upstream exposes
   the resolved config directory in a way an unprivileged observer can read
   (an argv flag, as Claude Desktop already has, or a documented per-session
   record that includes it), or this tool gains a sanctioned way to learn which
   profile a running process is bound to. Without one, obstacle 1 is permanent.
2. **A real process-inspection capability, with an honest failure mode.** It
   must distinguish "nothing is running" from "cannot look", on every platform
   where removal is offered — the opposite of today's `running_instances`
   returning an empty list off macOS. Whether that arrives as a vetted
   dependency or as reviewed FFI is its own decision, in a tool that handles
   other people's credentials.
3. **A documented, versioned upstream session contract**, so an empty registry
   means something a consumer may rely on rather than something observed once.
4. **A race-free commit**, which for cooperating launches means a narrow
   provider-side launch/removal lease, and for external launches means either an
   interlock that is *verified* to engage or an accepted, explicitly authorized
   residual.

If removal is ever authorized after that, the first scope should still be the
smallest: the `account-lifecycle` probe, `--dry-run` → `--expect-state` removal,
the provider-owned recovery store, the session-safety gate, and the refusal set
above — with sign-out in any form, local credential clearing, permanent deletion,
recovery-store reclamation, any process-termination mechanism, any change to
`account-action`, and any consumer change all still excluded.

## Versioning

`schema_version` is per-command and starts at `1`. A consumer should refuse
to operate against a `schema_version` lower than it requires ("claude-acc
needs updating") and refuse one higher than it understands ("claude-acc is
newer than this build expects") — never silently best-effort parse either
direction.

The `account-action` contract additionally carries its own `contract_version`
(also starting at `1`), bumped only when an existing field's meaning changes or
a field is removed — never for an additive field, the same policy the
`schema_version` numbers follow.
