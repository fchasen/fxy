use anyhow::Context;
use clap::{CommandFactory, Parser, Subcommand, ValueHint};
use fxy::Result;
use fxy::bugzilla::BugzillaClient;
use fxy::commands::browser::{self, TabKind, UnifiedAction};
use fxy::commands::bug_list::{self, BugListAction};
use fxy::commands::init::Shell;
use fxy::commands::patch::PatchOptions;
use fxy::commands::{bug, claude, create, init, mach, open, patch, resolve, submit, switch};
use fxy::git::GitRepo;
use fxy::phabricator::ConduitClient;
use fxy::storage_ctx::{self, StorageCtx};
use fxy::ui;
use std::path::PathBuf;
use std::process::ExitCode;
use worktree::commands as wt;

#[derive(Parser)]
#[command(name = "fxy")]
#[command(bin_name = "fxy")]
#[command(about = "Git worktree management for Firefox development")]
#[command(version)]
pub struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Create a new worktree
    Create {
        #[arg(value_hint = ValueHint::Other)]
        feature_name: Option<String>,
        #[arg(value_hint = ValueHint::Other)]
        branch: Option<String>,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        interactive_from: bool,
        #[arg(long, hide = true)]
        list_from_completions: bool,
        /// Sparse-checkout preset for the new worktree (e.g. `frontend`,
        /// `desktop`, `base`, `auto`; `full` for no sparse). Defaults to
        /// `$FOXY_SPARSE_PRESET`.
        #[arg(long, env = "FOXY_SPARSE_PRESET")]
        preset: Option<String>,
    },
    /// List worktrees for the current repository
    #[command(visible_alias = "ls")]
    List,
    /// Remove a worktree
    Remove {
        #[arg(value_hint = ValueHint::Other)]
        target: Option<String>,
        #[arg(long)]
        delete_branch: bool,
        #[arg(long)]
        interactive: bool,
        #[arg(long, hide = true)]
        list_completions: bool,
    },
    /// Show worktree status
    Status,
    /// Sync config files between worktrees
    SyncConfig {
        #[arg(value_hint = ValueHint::Other)]
        from: String,
        #[arg(value_hint = ValueHint::Other)]
        to: String,
    },
    /// Generate shell integration for directory navigation
    Init {
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Generate shell completions
    Completions {
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Jump to a worktree directory (cd to it)
    Jump {
        #[arg(value_hint = ValueHint::Other)]
        target: Option<String>,
        #[arg(long)]
        interactive: bool,
        #[arg(long, hide = true)]
        list_completions: bool,
    },
    /// Switch to a worktree (cd to it). Supports `12345` / `D12345` / `bug-X` shortcuts.
    Switch {
        #[arg(value_hint = ValueHint::Other)]
        target: Option<String>,
        #[arg(long)]
        interactive: bool,
        #[arg(long, hide = true)]
        list_completions: bool,
    },
    /// Shortcut for `mach build`. Optional first arg may be a bug/patch id selecting the worktree.
    Build {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Shortcut for `mach test`. Optional first arg may be a bug/patch id selecting the worktree.
    Test {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Shortcut for `mach run`. Optional first arg may be a bug/patch id selecting the worktree.
    Run {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Shortcut for `moz-phab submit`. Optional first arg may be a bug/patch id selecting the worktree.
    Submit {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Apply a Phabricator revision to a new worktree
    Patch {
        #[arg(value_hint = ValueHint::Other)]
        revision: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        diff_id: Option<String>,
        #[arg(long)]
        skip_dependencies: bool,
        #[arg(long)]
        include_abandoned: bool,
        #[arg(long)]
        no_commit: bool,
        #[arg(long)]
        safe_mode: bool,
        #[arg(long)]
        force_vcs: bool,
        /// After applying, run a full `mach build` in the new worktree,
        /// streaming its output. Off by default — apply only.
        #[arg(long)]
        build: bool,
        /// Seed per-worktree `browser/branding/local/` and append
        /// `ac_add_options --with-branding=browser/branding/local` to the
        /// worktree's mozconfig so the build produces a distinctly-named
        /// binary. Off by default.
        #[arg(long)]
        local_branding: bool,
        /// Sparse-checkout preset for the new worktree (e.g. `frontend`,
        /// `desktop`, `base`, `auto`; `full` for no sparse). Defaults to
        /// `$FOXY_SPARSE_PRESET`, or `auto` when that's unset.
        #[arg(long, env = "FOXY_SPARSE_PRESET")]
        preset: Option<String>,
        #[arg(long, value_hint = ValueHint::FilePath)]
        moz_phab: Option<PathBuf>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        extra_args: Vec<String>,
    },
    /// Bugzilla bug operations.
    ///
    /// `fxy bug <id>` opens (or creates) a worktree for the bug.
    /// `fxy bug list` (or bare `fxy bug`) opens the tabbed bug
    /// browser — see [`BugCmd::List`].
    Bug {
        #[command(subcommand)]
        cmd: Option<BugCmd>,
    },
    /// Open a worktree in an editor CLI (default: `code`). First arg may be a
    /// bug/patch id selecting the worktree; remaining args are forwarded to
    /// the editor before the path.
    Open {
        #[arg(long, env = "FOXY_EDITOR")]
        editor: Option<String>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Open Claude in a worktree. Optional first arg may be a bug/patch id
    /// selecting the worktree; remaining args are forwarded to `claude`.
    Claude {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Clean up orphaned worktree references
    Cleanup,
    /// Navigate back to the origin repository
    Back,
}

#[derive(Subcommand)]
enum BugCmd {
    /// List your open Bugzilla bugs in a tabbed browser.
    ///
    /// Tabs: **Assigned** (open bugs assigned to you) and **Needinfo**
    /// (bugs flagged `needinfo?` against you).
    List,
    /// Open or create a worktree for a bug id (e.g. `fxy bug 12345`).
    ///
    /// Captures anything that isn't a known subcommand. The first token is
    /// the bug id; extra tokens are rejected to avoid silently dropping
    /// mistyped flags.
    #[command(external_subcommand)]
    Id(Vec<String>),
}

/// What the unified browser picked, decoded into the next step. `Direct` short-
/// circuits straight to the action; `Cancel` means the user quit.
enum BrowserOutcome {
    Cancel,
    Cd(PathBuf),
    RemoveWorktree(String),
    ApplyPatch(String),
    RunMach {
        worktree: PathBuf,
        subcommand: &'static str,
        args: Vec<String>,
    },
    RunSubmit {
        worktree: PathBuf,
    },
    OpenInEditor {
        worktree: PathBuf,
    },
    RunClaude {
        worktree: PathBuf,
    },
    OpenBug(String),
}

fn open_unified(default_tab: TabKind) -> Result<BrowserOutcome> {
    let ctx = StorageCtx::discover()?;
    let phabricator = ConduitClient::from_env().ok();
    let bugzilla = BugzillaClient::from_env().ok();
    let action = browser::browse(&ctx, default_tab, phabricator.as_ref(), bugzilla.as_ref())?;
    Ok(match action {
        UnifiedAction::Quit => BrowserOutcome::Cancel,
        UnifiedAction::CdTo(path) => BrowserOutcome::Cd(path),
        UnifiedAction::RemoveWorktree(row) => BrowserOutcome::RemoveWorktree(row.feature_name),
        UnifiedAction::ApplyPatch(rev) => BrowserOutcome::ApplyPatch(rev),
        UnifiedAction::RunMach {
            worktree,
            subcommand,
            args,
        } => BrowserOutcome::RunMach {
            worktree,
            subcommand,
            args,
        },
        UnifiedAction::RunSubmit { worktree } => BrowserOutcome::RunSubmit { worktree },
        UnifiedAction::OpenInEditor { worktree } => BrowserOutcome::OpenInEditor { worktree },
        UnifiedAction::RunClaude { worktree } => BrowserOutcome::RunClaude { worktree },
        UnifiedAction::OpenBug(raw) => BrowserOutcome::OpenBug(raw),
    })
}

/// Open the `fxy bug list` browser and act on the result. Returns the
/// exit code the CLI should propagate. `Quit` exits with 0 and no output.
fn run_bug_list() -> Result<u8> {
    let ctx = StorageCtx::discover()?;
    let bugzilla = BugzillaClient::from_env().ok();
    let action = bug_list::browse(&ctx, bugzilla.as_ref())?;
    match action {
        BugListAction::Quit => Ok(0),
        BugListAction::CdTo(path) => {
            println!("cd {}", ui::shell_quote(&path.display().to_string()));
            Ok(0)
        }
        BugListAction::OpenBug(raw) => {
            let preset = default_preset();
            let result = bug::open_or_create_bug_worktree(&raw, false, Some(preset.as_str()))?;
            println!("cd {}", ui::shell_quote(&result.path.display().to_string()));
            Ok(0)
        }
    }
}

/// When fxy is invoked through the shell wrapper's command substitution
/// (e.g., `set output (fxy-bin bug)`), our fd 1 is a pipe back to the
/// wrapper, which will `eval` each captured line. Any subprocess we spawn
/// with `Stdio::inherit()` writes through that pipe too — fish then tries
/// to interpret moz-phab/mach status lines as shell commands. Redirect
/// fd 1 to /dev/tty so the inherited child stdout bypasses the capture.
fn redirect_stdout_to_tty_if_captured() {
    use std::io::IsTerminal;
    use std::os::unix::io::AsRawFd;

    if std::io::stdout().is_terminal() {
        return;
    }
    let Ok(tty) = std::fs::OpenOptions::new().write(true).open("/dev/tty") else {
        return;
    };
    unsafe {
        libc::dup2(tty.as_raw_fd(), libc::STDOUT_FILENO);
    }
}

fn dispatch_simple(outcome: BrowserOutcome) -> Result<u8> {
    match outcome {
        BrowserOutcome::Cancel => Ok(0),
        BrowserOutcome::Cd(path) => {
            println!("cd {}", ui::shell_quote(&path.display().to_string()));
            Ok(0)
        }
        BrowserOutcome::RemoveWorktree(feature) => {
            if let Err(e) = remove_worktree_quiet(&feature) {
                eprintln!("Error removing '{}': {:#}", feature, e);
                return Ok(1);
            }
            Ok(0)
        }
        BrowserOutcome::ApplyPatch(rev) => {
            patch::apply_patch(PatchOptions {
                revision: rev,
                name: None,
                diff_id: None,
                skip_dependencies: false,
                include_abandoned: false,
                no_commit: false,
                safe_mode: false,
                force_vcs: false,
                build: false,
                local_branding: false,
                preset: Some(default_preset()),
                moz_phab: None,
                extra_args: Vec::new(),
            })?;
            Ok(0)
        }
        BrowserOutcome::RunMach {
            worktree,
            subcommand,
            args,
        } => {
            redirect_stdout_to_tty_if_captured();
            let mut full = Vec::with_capacity(args.len() + 1);
            full.push(subcommand.to_string());
            full.extend(args);
            let code = mach::run_mach(Some(&worktree), &full)?;
            Ok(u8::try_from(code).unwrap_or(1))
        }
        BrowserOutcome::RunSubmit { worktree } => {
            redirect_stdout_to_tty_if_captured();
            let code = submit::run_submit(Some(&worktree), &[])?;
            Ok(u8::try_from(code).unwrap_or(1))
        }
        BrowserOutcome::OpenInEditor { worktree } => {
            redirect_stdout_to_tty_if_captured();
            let code = open::open_in_editor(Some(&worktree), None, &[])?;
            Ok(u8::try_from(code).unwrap_or(1))
        }
        BrowserOutcome::RunClaude { worktree } => {
            let quoted_path = ui::shell_quote(&worktree.display().to_string());
            match claude::derive_initial_prompt(&worktree) {
                Some(prompt) => {
                    let quoted_prompt = ui::shell_quote(&prompt);
                    println!("cd {quoted_path} && claude {quoted_prompt}");
                }
                None => println!("cd {quoted_path} && claude"),
            }
            Ok(0)
        }
        BrowserOutcome::OpenBug(raw) => {
            let preset = default_preset();
            let result = bug::open_or_create_bug_worktree(&raw, false, Some(preset.as_str()))?;
            println!("cd {}", ui::shell_quote(&result.path.display().to_string()));
            Ok(0)
        }
    }
}

fn run_mach_shortcut(subcommand: &str, args: Vec<String>) -> Result<i32> {
    let (worktree, mach_args) = split_target_worktree(args);
    let mut full_args = Vec::with_capacity(mach_args.len() + 1);
    full_args.push(subcommand.to_string());
    full_args.extend(mach_args);
    mach::run_mach(worktree.as_deref(), &full_args)
}

/// `mach test` shortcut. When no test args are passed, defaults to the paths
/// changed by `HEAD` so you re-test what the last commit touched.
fn run_mach_test(args: Vec<String>) -> Result<i32> {
    let (worktree, mut mach_args) = split_target_worktree(args);
    let worktree_path = mach::resolve_worktree_root(worktree.as_deref())?;

    if mach_args.is_empty() {
        match mach::changed_paths_in_head(&worktree_path) {
            Ok(paths) if !paths.is_empty() => {
                eprintln!("Running tests for {} path(s) changed in HEAD", paths.len());
                mach_args = paths;
            }
            Ok(_) => {}
            Err(e) => eprintln!("Warning: could not detect changed paths ({:#})", e),
        }
    }

    let mut full_args = Vec::with_capacity(mach_args.len() + 1);
    full_args.push("test".to_string());
    full_args.extend(mach_args);
    mach::run_mach(Some(&worktree_path), &full_args)
}

/// `mach build` shortcut. With no args, tries `mach build faster` when the
/// worktree appears to have a completed prior build; falls back to a full
/// `mach build` if `faster` exits non-zero (stale makefiles, changed
/// `moz.build`, etc.).
fn run_mach_build(args: Vec<String>) -> Result<i32> {
    let (worktree, mach_args) = split_target_worktree(args);

    if !mach_args.is_empty() {
        let mut full_args = Vec::with_capacity(mach_args.len() + 1);
        full_args.push("build".to_string());
        full_args.extend(mach_args);
        return mach::run_mach(worktree.as_deref(), &full_args);
    }

    let worktree_path = mach::resolve_worktree_root(worktree.as_deref())?;

    if mach::has_completed_build(&worktree_path) {
        let code = mach::run_mach(
            Some(&worktree_path),
            &["build".to_string(), "faster".to_string()],
        )?;
        if code == 0 {
            return Ok(0);
        }
        eprintln!("'mach build faster' exited {code} — falling back to full 'mach build'");
    }

    mach::run_mach(Some(&worktree_path), &["build".to_string()])
}

fn split_target_worktree(mut args: Vec<String>) -> (Option<PathBuf>, Vec<String>) {
    let Some(first) = args.first() else {
        return (None, args);
    };
    if first.starts_with('-') {
        return (None, args);
    }
    if let Ok(Some(path)) = resolve::try_resolve_worktree(first) {
        args.remove(0);
        return (Some(path), args);
    }
    (None, args)
}

/// The default sparse-checkout preset for bug/patch worktree-creating paths
/// that have no explicit `--preset`: `$FOXY_SPARSE_PRESET` when set, otherwise
/// `auto` (autodetect a preset from the Firefox source's mozconfig — see
/// [`fxy::presets::autodetect`]). Pass `--preset full` (or `none`) to opt out
/// of sparse. The env var is trimmed; empty is treated as unset.
fn default_preset() -> String {
    let configured = std::env::var("FOXY_SPARSE_PRESET")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    configured.unwrap_or_else(|| "auto".to_string())
}

/// `Commands::Bug` uses `external_subcommand`, so flags after the bug id arrive
/// as raw strings. We support `--local-branding` (off by default) and
/// `--preset <name>` (defaulting to `$FOXY_SPARSE_PRESET`, or `auto`), and
/// reject anything else to avoid silently dropping typos.
fn parse_bug_id_args(args: &[String]) -> Result<(String, bool, Option<String>)> {
    let mut id: Option<String> = None;
    let mut local_branding = false;
    let mut preset: Option<String> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--local-branding" => local_branding = true,
            "--preset" => {
                let value = iter.next().ok_or_else(|| {
                    anyhow::anyhow!("--preset requires a value. Run `fxy bug --help`.")
                })?;
                preset = Some(value.clone());
            }
            s if s.starts_with("--preset=") => {
                preset = Some(s.trim_start_matches("--preset=").to_string());
            }
            s if s.starts_with('-') => {
                anyhow::bail!("Unknown flag '{}'. Run `fxy bug --help`.", s);
            }
            s if id.is_none() => id = Some(s.to_string()),
            extra => {
                anyhow::bail!(
                    "Unexpected extra argument '{}' after bug id. Run `fxy bug --help`.",
                    extra
                );
            }
        }
    }
    let id = id.ok_or_else(|| {
        anyhow::anyhow!("Expected a bug id or `list`. Run `fxy bug --help`.")
    })?;
    Ok((id, local_branding, Some(preset.unwrap_or_else(default_preset))))
}

fn remove_worktree_quiet(feature: &str) -> Result<()> {
    let ctx = StorageCtx::discover()?;
    let worktree_path = ctx.get_worktree_path(feature);
    if !worktree_path.exists() {
        anyhow::bail!("Worktree path does not exist: {}", worktree_path.display());
    }

    let git_repo = GitRepo::open(&ctx.repo_path)?;
    let worktree_name = worktree_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(feature);

    std::fs::remove_dir_all(&worktree_path).context("Failed to remove worktree directory")?;
    git_repo
        .remove_worktree(worktree_name)
        .context("Failed to remove worktree from git")?;
    let _ = ctx.storage.remove_worktree_origin(&ctx.repo_name, feature);

    eprintln!("✓ Removed worktree '{}'", feature);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("Error: {:#}", e);
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<u8> {
    let cli = Cli::parse();

    storage_ctx::capture_original_cwd();
    let firefox_source = storage_ctx::firefox_source()?;
    std::env::set_current_dir(&firefox_source).with_context(|| {
        format!("Failed to enter Firefox source at {}", firefox_source.display())
    })?;

    let Some(command) = cli.command else {
        return dispatch_simple(open_unified(TabKind::Worktrees)?);
    };

    match command {
        Commands::Create {
            feature_name,
            branch,
            from,
            interactive_from,
            list_from_completions,
            preset,
        } => {
            if list_from_completions {
                wt::create::list_git_ref_completions()?;
                return Ok(0);
            }

            // A preset routes through fxy's sparse-aware create (the upstream
            // crate has no sparse support); plain create keeps upstream behavior.
            if let Some(patterns) = fxy::presets::patterns_for(preset.as_deref())? {
                return create::create_sparse(
                    feature_name.as_deref(),
                    branch.as_deref(),
                    from.as_deref(),
                    &patterns,
                )
                .map(|()| 0);
            }

            match (feature_name, branch, from, interactive_from) {
                (None, None, None, false) => {
                    wt::create::interactive_create_workflow()?;
                }
                (Some(feat), branch_arg, None, true) => {
                    wt::create::interactive_from_selection(&feat, branch_arg.as_deref())?;
                }
                (Some(feat), None, _from_ref, false) => {
                    wt::create::interactive_create_with_feature(&feat)?;
                }
                (Some(feat), Some(branch_arg), from_ref, false) => {
                    wt::create::create_worktree(&feat, Some(&branch_arg), from_ref.as_deref())?;
                }
                (None, _, Some(_), _) => {
                    anyhow::bail!(
                        "Cannot specify --from without a feature name. Use interactive mode instead."
                    );
                }
                (None, _, _, true) => {
                    anyhow::bail!(
                        "--interactive-from requires a feature name. Use interactive mode instead."
                    );
                }
                (Some(feat), Some(branch_arg), Some(from_ref), true) => {
                    wt::create::create_worktree(&feat, Some(&branch_arg), Some(&from_ref))?;
                }
                _ => {
                    anyhow::bail!(
                        "Invalid argument combination. Run 'fxy create --help' for usage."
                    );
                }
            }
        }
        Commands::List => wt::list::list_worktrees(true)?,
        Commands::Remove {
            target,
            delete_branch,
            interactive,
            list_completions,
        } => {
            wt::remove::remove_worktree(
                target.as_deref(),
                delete_branch,
                interactive,
                list_completions,
                true,
            )?;
        }
        Commands::Status => wt::status::show_status()?,
        Commands::SyncConfig { from, to } => wt::sync_config::sync_config(&from, &to)?,
        Commands::Init { shell } => init::generate_shell_integration(shell),
        Commands::Completions { shell } => {
            let mut cmd = Cli::command();
            init::generate_completions(shell, &mut cmd);
        }
        Commands::Jump {
            target,
            interactive,
            list_completions,
        } => wt::jump::jump_worktree(target.as_deref(), interactive, list_completions, true)?,
        Commands::Switch {
            target,
            interactive,
            list_completions,
        } => {
            if target.is_none() && !interactive && !list_completions {
                return dispatch_simple(open_unified(TabKind::Worktrees)?);
            }
            switch::switch_worktree(target.as_deref(), interactive, list_completions)?
        }
        Commands::Build { args } => {
            let code = run_mach_build(args)?;
            return Ok(u8::try_from(code).unwrap_or(1));
        }
        Commands::Test { args } => {
            let code = run_mach_test(args)?;
            return Ok(u8::try_from(code).unwrap_or(1));
        }
        Commands::Run { args } => {
            let code = run_mach_shortcut("run", args)?;
            return Ok(u8::try_from(code).unwrap_or(1));
        }
        Commands::Submit { args } => {
            let (worktree, submit_args) = split_target_worktree(args);
            let code = submit::run_submit(worktree.as_deref(), &submit_args)?;
            return Ok(u8::try_from(code).unwrap_or(1));
        }
        Commands::Patch {
            revision,
            name,
            diff_id,
            skip_dependencies,
            include_abandoned,
            no_commit,
            safe_mode,
            force_vcs,
            build,
            local_branding,
            preset,
            moz_phab,
            extra_args,
        } => {
            let rev = match revision {
                Some(r) => r,
                None => match open_unified(TabKind::Patches)? {
                    BrowserOutcome::Cancel => return Ok(0),
                    BrowserOutcome::Cd(path) => {
                        println!("cd {}", ui::shell_quote(&path.display().to_string()));
                        return Ok(0);
                    }
                    other @ (BrowserOutcome::RemoveWorktree(_)
                    | BrowserOutcome::RunMach { .. }
                    | BrowserOutcome::RunSubmit { .. }
                    | BrowserOutcome::OpenInEditor { .. }
                    | BrowserOutcome::RunClaude { .. }
                    | BrowserOutcome::OpenBug(_)) => {
                        return dispatch_simple(other);
                    }
                    BrowserOutcome::ApplyPatch(r) => r,
                },
            };
            patch::apply_patch(PatchOptions {
                revision: rev,
                name,
                diff_id,
                skip_dependencies,
                include_abandoned,
                no_commit,
                safe_mode,
                force_vcs,
                build,
                local_branding,
                preset: Some(preset.unwrap_or_else(default_preset)),
                moz_phab,
                extra_args,
            })?;
        }
        Commands::Bug { cmd } => match cmd {
            None | Some(BugCmd::List) => return run_bug_list(),
            Some(BugCmd::Id(args)) => {
                let (raw, local_branding, preset) = parse_bug_id_args(&args)?;
                let result =
                    bug::open_or_create_bug_worktree(&raw, local_branding, preset.as_deref())?;
                println!("cd {}", ui::shell_quote(&result.path.display().to_string()));
            }
        },
        Commands::Open { editor, args } => {
            let (worktree, editor_args) = split_target_worktree(args);
            let code = open::open_in_editor(worktree.as_deref(), editor.as_deref(), &editor_args)?;
            return Ok(u8::try_from(code).unwrap_or(1));
        }
        Commands::Claude { args } => {
            let (worktree, claude_args) = split_target_worktree(args);
            let code = claude::run_claude(worktree.as_deref(), &claude_args)?;
            return Ok(u8::try_from(code).unwrap_or(1));
        }
        Commands::Cleanup => wt::cleanup::cleanup_worktrees()?,
        Commands::Back => wt::back::back_to_origin()?,
    }

    Ok(0)
}
