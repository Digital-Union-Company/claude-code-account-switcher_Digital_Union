mod chrome;
mod claude_process;
mod commands;
mod config;
mod desktop;
mod desktop_auth;
// APFS clonefile and /bin/cp -c; the whole mechanism is macOS's.
#[cfg(target_os = "macos")]
mod desktop_runtime;
mod environment;
mod i18n;
mod ide;
mod identity;
mod machine;
mod path_identity;
mod powershell;
mod resolve;
mod seed;
mod sessions;
#[cfg(test)]
mod test_scratch;
mod trash;
mod vscode;
mod windows_invocation;
mod windows_shim;

use clap::{Parser, Subcommand};
use commands::activate::ShellSyntax;
use config::AppConfig;
use i18n::I18n;

#[derive(Parser)]
#[command(name = "claude-acc", version, about = "Claude Code Account Switcher")]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// List all accounts
    List {
        /// Output as JSON (suitable for scripting)
        #[arg(long)]
        json: bool,
    },
    /// Add account (runs claude login)
    Add {
        name: String,
        /// Seed the new account dir with settings.json / CLAUDE.md / agents
        /// / commands / output-styles / skills from your standard ~/.claude/
        #[arg(short, long)]
        seed: bool,
    },
    /// Seed an existing account dir from ~/.claude/
    ///
    /// Copies settings.json, CLAUDE.md, agents/, commands/, output-styles/,
    /// and skills/. Skips files that already exist; never overwrites.
    CloneSettings { name: String },
    /// Import an existing Claude config dir as an account (no re-login)
    ///
    /// Copies (or moves, with --move) the directory into the managed
    /// location and, on macOS, re-keys its Keychain token so auth is kept.
    Import {
        name: String,
        /// Path to the existing config dir (e.g. ~/.claude-work)
        source: String,
        /// Move the directory instead of copying it
        #[arg(long = "move")]
        move_into: bool,
    },
    /// Re-login to an account
    Login { name: String },
    /// Machine-only account create / reauthenticate action contract (CM9)
    ///
    /// Drives a managed-account create or reauth for a GUI without the
    /// operator hand-typing `add`/`login`, while claude-acc keeps sole
    /// ownership of identity, credentials and the OAuth interaction. The
    /// caller hosts the terminal (the interactive `claude auth login` runs in
    /// it); the single non-secret outcome document is written to
    /// `--result-file` — never a token or code. Use `--probe` for
    /// capability/version discovery without authenticating. Humans use
    /// `add`/`login` instead.
    AccountAction {
        /// Required: selects the machine contract (human use is add/login).
        #[arg(long)]
        json: bool,
        /// Report contract version and capabilities; performs no authentication.
        #[arg(long, conflicts_with_all = ["action", "account", "result_file", "seed"])]
        probe: bool,
        /// "create" a new managed account, or "reauth" an existing one.
        #[arg(long, required_unless_present = "probe")]
        action: Option<String>,
        /// Target managed account name.
        #[arg(long, required_unless_present = "probe")]
        account: Option<String>,
        /// Path to write the single non-secret outcome document to.
        #[arg(long = "result-file", required_unless_present = "probe")]
        result_file: Option<String>,
        /// For create: seed the new account dir from ~/.claude/.
        #[arg(long)]
        seed: bool,
    },
    /// Remove account
    ///
    /// The directory goes to the Trash, so a mistyped name costs a drag back
    /// out rather than a restore from backup. `--purge` deletes it outright
    /// instead, for when it must actually be gone.
    Remove {
        /// Skip confirmation
        #[arg(short, long)]
        force: bool,
        /// Delete outright instead of moving to the Trash
        #[arg(long)]
        purge: bool,
        name: String,
    },
    /// Pin an account to the identity it is signed in as
    ///
    /// A re-login can quietly swap which Anthropic account a config dir
    /// belongs to — the OAuth flow does not ask which one you meant. Pinning
    /// records the answer, and `doctor` reports it when the two stop
    /// matching. `add` and `login` pin automatically the first time; this is
    /// for accounts that predate that, or for accepting a new identity on
    /// purpose with `--force`.
    Lock {
        /// Account name, or "default" for ~/.claude
        name: String,
        /// Re-pin to the identity signed in now, replacing the old pin
        #[arg(short, long)]
        force: bool,
    },
    /// Show/set default account
    Default { name: Option<String> },
    /// Reset default to ~/.claude/
    Reset,
    /// Link account to current directory (human), or conditionally apply a
    /// directory→account routing link for a machine consumer with `--json`.
    Link {
        /// Account to link the current directory to (human mode).
        #[arg(required_unless_present = "json")]
        name: Option<String>,
        /// Machine mode: emit one JSON document and perform the conditional
        /// routing mutation contract (docs/machine-api.md).
        #[arg(long)]
        json: bool,
        /// Directory to link instead of the current one (requires --json).
        #[arg(long, requires = "json")]
        path: Option<String>,
        /// Account to link the directory to (requires --json).
        #[arg(long, requires = "json")]
        account: Option<String>,
        /// Preview only: resolve, plan and return an expected-state token
        /// without writing (requires --json; mutually exclusive with
        /// --expect-state).
        #[arg(long, requires = "json")]
        dry_run: bool,
        /// Commit, conditional on the routing state still matching this token
        /// from a prior --dry-run (requires --json; mutually exclusive with
        /// --dry-run).
        #[arg(long, requires = "json")]
        expect_state: Option<String>,
    },
    /// Unlink current directory
    Unlink,
    /// Show all directory links
    Links {
        /// Output as JSON (suitable for scripting)
        #[arg(long)]
        json: bool,
    },
    /// Show active account
    Status {
        /// Output as JSON (suitable for scripting)
        #[arg(long)]
        json: bool,
        /// Directory to resolve instead of the current one (requires --json)
        #[arg(long, requires = "json")]
        path: Option<String>,
    },
    /// Show usage (5h / 7d rate-limit windows) for every account
    Usage {
        /// Output as JSON (suitable for scripting)
        #[arg(long)]
        json: bool,
    },
    /// Render the Claude Code status line (reads session JSON on stdin)
    ///
    /// Wire it into Claude Code's `statusLine` setting. Run with `--install`
    /// to write that config into the active account's settings.json for you.
    Statusline {
        /// Install the statusLine config into the active account's settings.json
        #[arg(long)]
        install: bool,
    },
    /// Run claude under a specific account
    Run {
        name: String,
        /// Extra arguments passed to claude
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Start a new Claude Code cloud session in Auto mode
    Cloud {
        /// Account name, or "default" for ~/.claude
        name: String,
        /// Task for the new cloud session
        description: String,
    },
    /// Pull a Claude Code cloud session into this terminal
    Teleport {
        /// Account name, or "default" for ~/.claude
        name: String,
        /// Cloud session identifier, forwarded unchanged
        session_id: String,
    },
    /// List Claude Code sessions across accounts
    ///
    /// Shows the current directory's sessions by default. A session lives in
    /// the account it was created under, so the same id can exist as separate
    /// copies in several accounts — the newest copy of each is flagged.
    ///
    /// `--json --account <name>` is the machine form instead: one account,
    /// one directory's storage key, metadata only (see docs/machine-api.md).
    Sessions {
        /// List sessions from every project, not just the current directory
        // Conflicting with all three, not just --json: clap forgives a
        // missing `requires` target that conflicts with a present argument,
        // so `--all --account x` would otherwise parse.
        #[arg(long, conflicts_with_all = ["json", "account", "path"])]
        all: bool,
        /// Machine-readable listing for exactly one account (requires --account)
        #[arg(long, requires = "account")]
        json: bool,
        /// The one account to list, or "default" for ~/.claude (requires --json)
        #[arg(long, requires = "json")]
        account: Option<String>,
        /// Directory to list instead of the current one (requires --json)
        #[arg(long, requires = "json")]
        path: Option<std::ffi::OsString>,
    },
    /// Work with a single session transcript
    Session {
        #[command(subcommand)]
        action: SessionCommands,
    },
    /// Manage Claude Desktop profiles
    ///
    /// Each profile is a separate app data directory, so profiles are signed
    /// in to different accounts and — unlike CLI accounts — can run side by
    /// side. Nothing here touches the app's own profile.
    Desktop {
        #[command(subcommand)]
        action: DesktopCommands,
    },
    /// Show or set whether the claude wrapper checks `--resume` ids
    ///
    /// With the hook on, a plain `claude --resume <id>` for a session that
    /// belongs to another account offers to bring it over first. Off, it goes
    /// straight through. `claude-acc run --resume` checks either way.
    ResumeHook {
        /// on | off — omit to show the current state
        state: Option<String>,
    },
    /// Audit each account's actual OAuth identity (email, UUID)
    Doctor {
        /// Output as JSON (suitable for scripting)
        #[arg(long)]
        json: bool,
    },
    /// Print the email or account name of the active account
    Whoami,
    /// Install binary and shell integration
    Install,
    /// Wire the VS Code extension's native UI up to directory-bound accounts
    ///
    /// The extension's native UI launches the `claude` binary it ships
    /// instead of resolving one from PATH, so the wrapper `install` puts on
    /// PATH never runs for it and every workspace gets the same account.
    /// Pointing its `claudeCode.claudeProcessWrapper` setting at a launcher
    /// of ours fixes that. Terminal mode has never needed this.
    Vscode {
        #[command(subcommand)]
        action: VscodeCommands,
    },
    /// Update the installed binary to the latest GitHub release
    Update {
        /// Only check whether an update is available; don't download
        #[arg(long)]
        check: bool,
        /// Install a specific version instead of the latest (e.g. 0.10.5) —
        /// for rolling back after a bad release
        #[arg(long)]
        version: Option<String>,
    },
    /// Output shell activation code (used by shell hook)
    #[command(hide = true)]
    Activate {
        #[arg(long, default_value = "posix")]
        shell: String,
    },
    /// Output shell integration code (used internally by eval)
    #[command(hide = true)]
    Init { shell: String },
    /// Output completion data (used by shell completions)
    #[command(hide = true)]
    Completions { what: String },
}

#[derive(Subcommand)]
enum DesktopCommands {
    /// Create a profile and open Claude Desktop on it to sign in
    Add {
        name: String,
        /// Seed the new profile's MCP servers and preferences from the app's
        /// own profile
        #[arg(short, long)]
        seed: bool,
        /// Create it even with Claude already running — the sign-in may not
        /// arrive
        #[arg(long)]
        force: bool,
    },
    /// Copy claude_desktop_config.json (MCP servers, preferences) into a profile
    ///
    /// The source is the app's own profile unless `--from` names another one.
    /// An existing config is kept, not replaced, without `--force`.
    CloneConfig {
        name: String,
        /// Copy from this profile instead of the app's own
        #[arg(long)]
        from: Option<String>,
        /// Replace the profile's existing config
        #[arg(short, long)]
        force: bool,
    },
    /// Clone another profile's downloaded runtime into this one (macOS)
    ///
    /// The Cowork sandbox images, the embedded Claude Code and its VM come to
    /// ~10.5 GB and are identical between profiles. On APFS they are cloned
    /// copy-on-write, so the copy costs nothing until it diverges and saves
    /// the new profile re-downloading all of it. Per-VM identity and live
    /// caches are not copied — the app makes its own.
    #[cfg(target_os = "macos")]
    CloneRuntime {
        name: String,
        /// Clone from this profile instead of the app's own
        #[arg(long)]
        from: Option<String>,
        /// Replace runtime the profile already has
        #[arg(short, long)]
        force: bool,
    },
    /// List desktop profiles
    List,
    /// Show the account and rate-limit usage behind every profile (macOS)
    ///
    /// Needs each profile's token, so macOS asks for the login keychain
    /// password once — `list` never does.
    Usage,
    /// Open Claude Desktop on a profile
    Run {
        name: String,
        /// Open a profile that isn't signed in yet even with Claude already
        /// running — the sign-in may not arrive
        #[arg(long)]
        force: bool,
    },
    /// Delete a profile and everything in it
    Remove {
        /// Skip confirmation
        #[arg(short, long)]
        force: bool,
        name: String,
    },
}

#[derive(Subcommand)]
enum VscodeCommands {
    /// Point every installed editor at the wrapper
    Install {
        /// Replace a `claudeCode.claudeProcessWrapper` set to something else
        #[arg(short, long)]
        force: bool,
    },
    /// Remove the setting again
    Uninstall,
    /// Show what each installed editor currently points at
    Status,
}

#[derive(Subcommand)]
enum SessionCommands {
    /// Copy a session into another account so `claude --resume` can see it
    ///
    /// A session belongs to the account it was created under. Copying it
    /// makes a second, independent copy — the two then drift apart as each
    /// is used, which is why `claude-acc sessions` reports which copy was
    /// touched last.
    Copy {
        /// Session id (see `claude-acc sessions`)
        id: String,
        /// Destination account, or "default" for ~/.claude
        #[arg(long)]
        to: String,
        /// Source account; only needed when several accounts hold this id
        #[arg(long)]
        from: Option<String>,
        /// Skip the confirmation prompts
        #[arg(short, long)]
        force: bool,
    },
    /// Preflight a `--resume` for the generated claude wrapper (internal)
    #[command(hide = true)]
    Preflight {
        /// The arguments on their way to the real claude binary
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

/// Whether `command` is a `--json` machine-mode invocation of a machine-API
/// command (docs/machine-api.md) — the six read-only ones (`sessions --json`
/// included), the one mutation verb (`link --json`) and `account-action`.
/// Centralized here so the stdout-is-exactly-one-JSON-document invariant has
/// exactly one place that decides it, rather than a per-command "remember not
/// to print the hint" rule that could quietly stop covering a new command.
fn is_machine_mode(command: &Option<Commands>) -> bool {
    matches!(
        command,
        Some(Commands::List { json: true })
            | Some(Commands::Status { json: true, .. })
            | Some(Commands::Links { json: true })
            | Some(Commands::Usage { json: true })
            | Some(Commands::Doctor { json: true })
            | Some(Commands::Link { json: true, .. })
            | Some(Commands::AccountAction { json: true, .. })
            | Some(Commands::Sessions { json: true, .. })
    )
}

/// Whether `command` must run without `config.init()`. Initializing creates
/// the store, the config and links baseline, and can run the legacy
/// `repos`→`links` migration — every one a persistent write.
///
/// - `link --json` must not manufacture routing state as a side effect of a
///   dry-run; it refuses a missing store with `NOT_INITIALIZED` itself.
/// - `account-action` (F4): `--probe` must touch nothing, and a refused
///   create/reauth must not create routing state either.
/// - `sessions --json` is strictly read-only: it reports an absent store as
///   `ACCOUNT_NOT_FOUND` and creates nothing.
fn skips_init(command: &Option<Commands>) -> bool {
    matches!(
        command,
        Some(Commands::Link { json: true, .. })
            | Some(Commands::AccountAction { .. })
            | Some(Commands::Sessions { json: true, .. })
    )
}

/// Whether `command` is safe to follow with the passive "update available"
/// hint. Excluded: `Activate`/`Init`/`Completions` (their stdout is `eval`'d
/// or otherwise machine-parsed by the shell integration — extra text would
/// break it, not just look untidy), `Statusline` (rendered inside Claude
/// Code's own UI), `Doctor` (unconditionally — both its human and `--json`
/// forms, since a script gating on either must never see trailing text),
/// `Update` (already about updating), `Run` (hands the terminal to an
/// interactive `claude` session that can run for hours — a hint printed
/// before it starts would be stale by the time anyone sees it), and every
/// *other* machine-mode (`--json`) invocation (`is_machine_mode`) — a
/// command's stdout contract allows nothing but its one JSON document.
fn should_show_update_hint(command: &Option<Commands>) -> bool {
    if is_machine_mode(command) {
        return false;
    }
    !matches!(
        command,
        Some(Commands::Activate { .. })
            | Some(Commands::Init { .. })
            | Some(Commands::Completions { .. })
            | Some(Commands::Statusline { .. })
            | Some(Commands::Doctor { .. })
            | Some(Commands::Update { .. })
            | Some(Commands::Run { .. })
            // Hosts an interactive `claude auth login` in the caller's terminal
            // and/or emits its own machine document — a passive hint would
            // either be stale by the time the login ends or pollute the output.
            | Some(Commands::AccountAction { .. })
            | Some(Commands::Cloud { .. })
            | Some(Commands::Teleport { .. })
            | Some(Commands::Session { .. })
    )
}

fn main() {
    #[cfg(windows)]
    if std::env::current_exe()
        .ok()
        .as_deref()
        .map(windows_shim::invocation_mode)
        == Some(windows_shim::InvocationMode::Shim)
    {
        std::process::exit(windows_shim::run());
    }

    let cli = Cli::parse();
    let config = AppConfig::new();
    let machine_mode = is_machine_mode(&cli.command);
    // See `skips_init`: `link --json`, `account-action` and `sessions --json`
    // never initialize. Every other command, including the other read-only
    // `--json` ones, still initializes as before.
    if !skips_init(&cli.command) {
        match config.init() {
            Ok(()) => {}
            // A `--json` invocation must still produce its one structured JSON
            // document on stdout rather than panicking before it gets the
            // chance (docs/machine-api.md's stdout invariant applies even when
            // claude-acc's own config store cannot be set up).
            Err(e) if machine_mode => {
                std::process::exit(machine::error(
                    "CONFIG_STORE_UNREADABLE",
                    &e.to_string(),
                    serde_json::json!({}),
                ));
            }
            Err(e) => panic!("Failed to initialize config directory: {e}"),
        }
    }
    let i18n = I18n::new();
    let show_hint = should_show_update_hint(&cli.command);

    match cli.command {
        None => {
            commands::list::run(&config, &i18n);
        }
        Some(Commands::List { json: true }) => {
            std::process::exit(commands::list::run_json(&config))
        }
        Some(Commands::List { json: false }) => commands::list::run(&config, &i18n),
        Some(Commands::Add { name, seed }) => commands::add::run(&config, &i18n, &name, seed),
        Some(Commands::CloneSettings { name }) => {
            commands::clone_settings::run(&config, &i18n, &name)
        }
        Some(Commands::Import {
            name,
            source,
            move_into,
        }) => std::process::exit(commands::import::run(
            &config, &i18n, &name, &source, move_into,
        )),
        Some(Commands::Login { name }) => commands::login::run(&config, &i18n, &name),
        Some(Commands::AccountAction {
            json,
            probe,
            action,
            account,
            result_file,
            seed,
        }) => std::process::exit(commands::account_action::run_json(
            &config,
            json,
            probe,
            action.as_deref(),
            account.as_deref(),
            result_file.as_deref(),
            seed,
        )),
        Some(Commands::Remove { force, purge, name }) => {
            commands::remove::run(&config, &i18n, &name, force, purge)
        }
        Some(Commands::Lock { name, force }) => {
            std::process::exit(commands::lock::run(&config, &i18n, &name, force))
        }
        Some(Commands::Default { name }) => commands::default::run(&config, &i18n, name.as_deref()),
        Some(Commands::Reset) => commands::reset::run(&config, &i18n),
        Some(Commands::Link {
            json: true,
            path,
            account,
            dry_run,
            expect_state,
            ..
        }) => std::process::exit(commands::link::run_json(
            &config,
            path.as_deref(),
            account.as_deref(),
            dry_run,
            expect_state.as_deref(),
        )),
        // `name` is required_unless_present = "json", so human mode always has it.
        Some(Commands::Link {
            name: Some(name), ..
        }) => commands::link::run(&config, &i18n, &name),
        Some(Commands::Link { name: None, .. }) => {
            unreachable!("clap requires a name without --json")
        }
        Some(Commands::Unlink) => commands::unlink::run(&config, &i18n),
        Some(Commands::Links { json: true }) => {
            std::process::exit(commands::links::run_json(&config))
        }
        Some(Commands::Links { json: false }) => {
            let code = commands::links::run(&config, &i18n);
            if code != 0 {
                std::process::exit(code);
            }
        }
        Some(Commands::Status { json: true, path }) => {
            std::process::exit(commands::status::run_json(&config, path.as_deref()))
        }
        Some(Commands::Status {
            json: false,
            path: _,
        }) => {
            let code = commands::status::run(&config, &i18n);
            if code != 0 {
                std::process::exit(code);
            }
        }
        Some(Commands::Usage { json: true }) => {
            std::process::exit(commands::usage::run_json(&config))
        }
        Some(Commands::Usage { json: false }) => commands::usage::run(&config, &i18n),
        Some(Commands::Statusline { install }) => {
            std::process::exit(commands::statusline::run(&config, &i18n, install))
        }
        Some(Commands::Run { name, args }) => commands::run::run(&config, &i18n, &name, &args),
        Some(Commands::Cloud { name, description }) => {
            std::process::exit(commands::cloud::run(&config, &i18n, &name, &description))
        }
        Some(Commands::Teleport { name, session_id }) => {
            std::process::exit(commands::teleport::run(&config, &i18n, &name, &session_id))
        }
        Some(Commands::Sessions {
            json: true,
            account: Some(account),
            path,
            ..
        }) => std::process::exit(commands::sessions::run_json(
            &config,
            path.as_deref(),
            &account,
        )),
        Some(Commands::Sessions {
            json: true,
            account: None,
            ..
        }) => unreachable!("clap requires --account with --json"),
        Some(Commands::Sessions { all, .. }) => {
            std::process::exit(commands::sessions::run(&config, &i18n, all))
        }
        Some(Commands::Session { action }) => match action {
            SessionCommands::Copy {
                id,
                to,
                from,
                force,
            } => std::process::exit(commands::session::copy(
                &config,
                &i18n,
                &id,
                &to,
                from.as_deref(),
                force,
            )),
            SessionCommands::Preflight { args } => {
                std::process::exit(commands::session::preflight_hook(&config, &i18n, &args))
            }
        },
        Some(Commands::Desktop { action }) => std::process::exit(match action {
            DesktopCommands::Add { name, seed, force } => {
                commands::desktop::add(&config, &i18n, &name, seed, force)
            }
            DesktopCommands::CloneConfig { name, from, force } => {
                commands::desktop::clone_config(&config, &i18n, &name, from.as_deref(), force)
            }
            #[cfg(target_os = "macos")]
            DesktopCommands::CloneRuntime { name, from, force } => {
                commands::desktop::clone_runtime(&config, &i18n, &name, from.as_deref(), force)
            }
            DesktopCommands::List => commands::desktop::list(&config, &i18n),
            DesktopCommands::Usage => commands::desktop::usage(&config, &i18n),
            DesktopCommands::Run { name, force } => {
                commands::desktop::run(&config, &i18n, &name, force)
            }
            DesktopCommands::Remove { force, name } => {
                commands::desktop::remove(&config, &i18n, &name, force)
            }
        }),
        Some(Commands::ResumeHook { state }) => {
            std::process::exit(commands::resume_hook::run(&config, &i18n, state.as_deref()))
        }
        Some(Commands::Doctor { json }) => {
            std::process::exit(commands::doctor::run(&config, &i18n, json))
        }
        Some(Commands::Whoami) => std::process::exit(commands::whoami::run(&config, &i18n)),
        Some(Commands::Install) => commands::install::run(&config, &i18n),
        Some(Commands::Vscode { action }) => std::process::exit(match action {
            VscodeCommands::Install { force } => commands::vscode::install(&config, &i18n, force),
            VscodeCommands::Uninstall => commands::vscode::uninstall(&config, &i18n),
            VscodeCommands::Status => commands::vscode::status(&config, &i18n),
        }),
        Some(Commands::Update { check, version }) => std::process::exit(commands::update::run(
            &config,
            &i18n,
            check,
            version.as_deref(),
        )),
        Some(Commands::Activate { shell }) => {
            let syntax = match shell.as_str() {
                "powershell" | "pwsh" => ShellSyntax::PowerShell,
                _ => ShellSyntax::Posix,
            };
            std::process::exit(commands::activate::run(&config, &i18n, syntax));
        }
        Some(Commands::Init { shell }) => commands::init::run(&shell),
        Some(Commands::Completions { what }) => commands::completions::run(&config, &what),
    }

    // Only reached by commands that don't std::process::exit internally —
    // which happens to already exclude Run/Import/error paths too, on top of
    // the explicit exclusions in should_show_update_hint.
    if show_hint {
        commands::update::maybe_print_hint(&config, &i18n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_hint_excludes_eval_consumed_commands() {
        assert!(!should_show_update_hint(&Some(Commands::Activate {
            shell: "posix".to_string()
        })));
        assert!(!should_show_update_hint(&Some(Commands::Init {
            shell: "zsh".to_string()
        })));
        assert!(!should_show_update_hint(&Some(Commands::Completions {
            what: "accounts".to_string()
        })));
    }

    #[test]
    fn update_hint_excludes_statusline_doctor_update_run() {
        assert!(!should_show_update_hint(&Some(Commands::Statusline {
            install: false
        })));
        assert!(!should_show_update_hint(&Some(Commands::Doctor {
            json: false
        })));
        assert!(!should_show_update_hint(&Some(Commands::Update {
            check: false,
            version: None
        })));
        assert!(!should_show_update_hint(&Some(Commands::Run {
            name: "work".to_string(),
            args: vec![]
        })));
        assert!(!should_show_update_hint(&Some(Commands::Cloud {
            name: "work".to_string(),
            description: "task".to_string()
        })));
        assert!(!should_show_update_hint(&Some(Commands::Teleport {
            name: "work".to_string(),
            session_id: "session_123".to_string()
        })));
    }

    #[test]
    fn dedicated_cloud_rejects_passthrough_permission_flags() {
        for flag in [
            "--dangerously-skip-permissions",
            "--allow-dangerously-skip-permissions",
        ] {
            let parsed = Cli::try_parse_from(["claude-acc", "cloud", "work", "task", flag]);
            assert!(parsed.is_err(), "{flag}");
        }
        assert!(
            Cli::try_parse_from([
                "claude-acc",
                "cloud",
                "work",
                "task",
                "--permission-mode",
                "bypassPermissions",
            ])
            .is_err()
        );
    }

    #[test]
    fn dedicated_commands_require_account_and_value() {
        for argv in [
            vec!["claude-acc", "cloud"],
            vec!["claude-acc", "cloud", "work"],
            vec!["claude-acc", "teleport"],
            vec!["claude-acc", "teleport", "work"],
        ] {
            assert!(Cli::try_parse_from(argv).is_err());
        }
    }

    #[test]
    fn update_hint_shown_for_ordinary_commands() {
        assert!(should_show_update_hint(&None));
        assert!(should_show_update_hint(&Some(Commands::List {
            json: false
        })));
        assert!(should_show_update_hint(&Some(Commands::Whoami)));
        assert!(should_show_update_hint(&Some(Commands::Status {
            json: false,
            path: None
        })));
    }

    #[test]
    fn machine_mode_covers_exactly_the_json_commands() {
        assert!(is_machine_mode(&Some(Commands::List { json: true })));
        assert!(is_machine_mode(&Some(Commands::Links { json: true })));
        assert!(is_machine_mode(&Some(Commands::Status {
            json: true,
            path: None
        })));
        assert!(is_machine_mode(&Some(Commands::Usage { json: true })));
        assert!(is_machine_mode(&Some(Commands::Doctor { json: true })));
        assert!(is_machine_mode(&Some(Commands::AccountAction {
            json: true,
            probe: true,
            action: None,
            account: None,
            result_file: None,
            seed: false,
        })));

        assert!(!is_machine_mode(&Some(Commands::List { json: false })));
        assert!(!is_machine_mode(&Some(Commands::Links { json: false })));
        assert!(!is_machine_mode(&Some(Commands::Status {
            json: false,
            path: None
        })));
        assert!(!is_machine_mode(&Some(Commands::Usage { json: false })));
        assert!(!is_machine_mode(&Some(Commands::Doctor { json: false })));
        assert!(!is_machine_mode(&None));
    }

    #[test]
    fn update_hint_suppressed_only_for_the_json_form_of_list_links_status_usage() {
        // The human forms are ordinary commands and keep their hint; only
        // the --json invocation must have a stdout stream with nothing but
        // its one JSON document.
        assert!(should_show_update_hint(&Some(Commands::List {
            json: false
        })));
        assert!(!should_show_update_hint(&Some(Commands::List {
            json: true
        })));
        assert!(should_show_update_hint(&Some(Commands::Links {
            json: false
        })));
        assert!(!should_show_update_hint(&Some(Commands::Links {
            json: true
        })));
        assert!(should_show_update_hint(&Some(Commands::Status {
            json: false,
            path: None
        })));
        assert!(!should_show_update_hint(&Some(Commands::Status {
            json: true,
            path: None
        })));
        assert!(should_show_update_hint(&Some(Commands::Usage {
            json: false
        })));
        assert!(!should_show_update_hint(&Some(Commands::Usage {
            json: true
        })));
    }

    fn sessions(all: bool, json: bool, account: Option<&str>) -> Option<Commands> {
        Some(Commands::Sessions {
            all,
            json,
            account: account.map(String::from),
            path: None,
        })
    }

    #[test]
    fn sessions_json_is_machine_mode_and_skips_init() {
        assert!(is_machine_mode(&sessions(false, true, Some("work"))));
        assert!(!should_show_update_hint(&sessions(
            false,
            true,
            Some("work")
        )));
        assert!(skips_init(&sessions(false, true, Some("work"))));
    }

    #[test]
    fn human_sessions_is_unchanged_ordinary_mode() {
        // Regression: the human listing still initializes and keeps its hint.
        for cmd in [sessions(false, false, None), sessions(true, false, None)] {
            assert!(!is_machine_mode(&cmd));
            assert!(should_show_update_hint(&cmd));
            assert!(!skips_init(&cmd));
        }
    }

    #[test]
    fn skips_init_still_covers_exactly_the_earlier_commands_plus_sessions_json() {
        assert!(skips_init(&Some(Commands::Link {
            json: true,
            name: None,
            path: None,
            account: None,
            dry_run: true,
            expect_state: None,
        })));
        assert!(!skips_init(&Some(Commands::Status {
            json: true,
            path: None
        })));
        assert!(!skips_init(&Some(Commands::List { json: true })));
        assert!(!skips_init(&None));
    }

    #[test]
    fn sessions_flag_combinations() {
        let ok = |argv: &[&str]| Cli::try_parse_from(argv).is_ok();
        assert!(ok(&["claude-acc", "sessions"]));
        assert!(ok(&["claude-acc", "sessions", "--all"]));
        assert!(ok(&[
            "claude-acc",
            "sessions",
            "--json",
            "--account",
            "work"
        ]));
        assert!(ok(&[
            "claude-acc",
            "sessions",
            "--json",
            "--account",
            "default"
        ]));
        assert!(ok(&[
            "claude-acc",
            "sessions",
            "--json",
            "--account",
            "work",
            "--path",
            "C:\\work"
        ]));
        // --json needs --account; --account and --path need --json; --all
        // cannot be combined with --json.
        assert!(!ok(&["claude-acc", "sessions", "--json"]));
        assert!(!ok(&["claude-acc", "sessions", "--json", "--path", "x"]));
        assert!(!ok(&["claude-acc", "sessions", "--account", "work"]));
        assert!(!ok(&["claude-acc", "sessions", "--path", "x"]));
        assert!(!ok(&[
            "claude-acc",
            "sessions",
            "--all",
            "--account",
            "work"
        ]));
        assert!(!ok(&[
            "claude-acc",
            "sessions",
            "--all",
            "--json",
            "--account",
            "work"
        ]));
    }

    #[test]
    fn sessions_json_parses_into_the_machine_variant() {
        let cli = Cli::try_parse_from([
            "claude-acc",
            "sessions",
            "--json",
            "--account",
            "work",
            "--path",
            "proj",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Sessions {
                all: false,
                json: true,
                account: Some(account),
                path: Some(path),
            }) => {
                assert_eq!(account, "work");
                assert_eq!(path, std::ffi::OsString::from("proj"));
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn status_path_requires_json() {
        assert!(
            Cli::try_parse_from(["claude-acc", "status", "--path", "C:\\work"]).is_err(),
            "--path without --json must be rejected"
        );
        assert!(
            Cli::try_parse_from(["claude-acc", "status", "--json", "--path", "C:\\work"]).is_ok()
        );
    }
}
