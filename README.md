# fxy (Foxy)

Git worktree management for Firefox development.

A hard fork of [`worktree`](https://github.com/cafreeman/worktree), extended with
Firefox-specific subcommands (`switch`, `patch`, `bug`, `mach`, `build`, `test`,
`run`, `submit`, `open`, `claude`) and an interactive tabbed browser for your
worktrees, Phabricator review queue, and assigned Bugzilla bugs.

## Install

```sh
cargo install --path .
```

The binary is named `fxy-bin`. Install the shell wrapper so `fxy` itself can `cd`
in your shell (and so a bare `mach` inside a Firefox checkout runs that
checkout's `./mach`):

```sh
# Zsh
eval "$(fxy-bin init zsh)"

# Bash
eval "$(fxy-bin init bash)"

# Fish
fxy-bin init fish | source
```

Add the matching line to your shell startup file (`~/.zshrc`, `~/.bashrc`,
`~/.config/fish/config.fish`) once it's working. The wrapper also wires up tab
completions.

> **Platform support:** macOS and Linux. The shell integration ships for
> bash/zsh/fish only, so Windows isn't currently wired up.

## Concepts

- **Firefox source checkout** is resolved once per invocation, *not* from your
  cwd. Order: `$FIREFOX_SOURCE`, then the platform default:
    - macOS: `~/firefox`
    - Linux: `/firefox`
    - Windows: `C:\mozilla-source`

  Set `$FIREFOX_SOURCE` if your checkout lives elsewhere. fxy refuses to run if
  the resolved path doesn't exist.
- **Worktrees** are stored centrally at `$WORKTREE_STORAGE_ROOT/<repo>/<feature>/`
  (default `~/.worktrees/<repo>/<feature>/`), inherited from the upstream
  `worktree` crate — *not* inside the source checkout. Set
  `$WORKTREE_STORAGE_ROOT` to relocate them.
- **Navigation.** `switch` and `jump` both `cd` your shell into a worktree (the
  wrapper `eval`s the binary's output). `switch` adds Foxy's id shortcuts
  (`12345`, `D12345`, `bug-12345`) and, with no argument, opens the interactive
  browser. `build` / `test` / `run` / `submit` / `open` / `claude` resolve their
  target worktree from an optional leading id, else the worktree containing your
  cwd, else the source checkout.
- **The `mach` wrapper.** `fxy init` also defines a `mach` shell function that
  runs the enclosing checkout's `./mach` — but only when your cwd is inside the
  Firefox source tree or `$WORKTREE_STORAGE_ROOT`. Anywhere else it falls through
  to the `mach` on your `$PATH`, so it never shadows `mach` in unrelated repos.

## The interactive browser

Run `fxy` with no arguments to open a tabbed terminal UI:

| Tab | Contents |
|---|---|
| **Worktrees** | Every worktree for the source checkout, plus a `root` entry for the checkout itself. |
| **Patches** | Open Phabricator revisions awaiting your review (shown when a token is configured). |
| **Bugs** | Open Bugzilla bugs assigned to you (shown when an API key is configured). |

Keys:

- `Tab` / `Shift-Tab` — switch tabs
- `↑` / `↓`, `PgUp` / `PgDn`, `Home` / `End` — move the list cursor
- type any text — filter the current list; `Backspace` deletes
- `Enter` — run the highlighted action (see below)
- `←` / `→` — on the Worktrees tab, pick an inline action; otherwise move focus
  between the list and the (scrollable) detail pane
- `^R` — refresh the Patches / Bugs list
- `Esc` / `^C` — quit

On the **Worktrees** tab each row exposes inline actions: `switch` (cd), `build`,
`test`, `run`, `submit` (only when HEAD's author matches your git `user.email`),
`open`, `prompt` (Claude), and `delete`. On the **Patches** / **Bugs** tabs,
`Enter` cds into the matching local worktree if one exists, otherwise applies the
patch / creates the bug worktree.

`fxy switch` (no argument) opens this browser on the Worktrees tab; `fxy patch`
(no argument) opens it on the Patches tab.

## Commands

| Command | What it does |
|---|---|
| `fxy` | Open the interactive browser (Worktrees / Patches / Bugs). |
| `fxy create [<feature> [<branch>]]` | Create a worktree. Interactive when args are omitted. `--from <ref>`, `--preset <name>`. |
| `fxy list` (alias `ls`) | List worktrees for the current repo. |
| `fxy remove [<feature>]` | Remove a worktree. `--delete-branch` also drops its branch. |
| `fxy status` | Compare git's worktree list against the managed storage dir. |
| `fxy sync-config <from> <to>` | Copy config files between two worktrees. |
| `fxy switch [<feature>]` | `cd` into a worktree by name, id shortcut, or interactively. No arg opens the browser. |
| `fxy jump [<feature>]` | `cd` into a worktree (upstream interactive selection). |
| `fxy back` | `cd` back to the origin source checkout. |
| `fxy patch [<D-revision>]` | Apply a Phabricator revision to a new worktree. No arg opens the Patches browser. |
| `fxy bug <id>` | Open (or create) a worktree for a Bugzilla bug. |
| `fxy bug list` (or bare `fxy bug`) | Open the Assigned / Needinfo bug browser. |
| `fxy build [<id>] [<args>]` | `mach build` in the active/named worktree. No args tries `build faster`, falling back to a full build. |
| `fxy test [<id>] [<args>]` | `mach test`. No args runs tests for the paths changed in HEAD. |
| `fxy run [<id>] [<args>]` | `mach run` in the active/named worktree. |
| `fxy submit [<id>] [<args>]` | `moz-phab submit` in the active/named worktree. |
| `fxy open [<id>] [<args>]` | Open a worktree in an editor CLI (default `code`, or `$FOXY_EDITOR`). |
| `fxy claude [<id>] [<args>]` | Launch `claude` in a worktree, seeded with a bug/patch prompt. |
| `fxy cleanup` | Prune git worktree references for missing directories. |
| `fxy init <shell>` | Generate the shell wrapper (above). |
| `fxy completions <shell>` | Generate clap completions. |

The leading `<id>` accepted by `build` / `test` / `run` / `submit` / `open` /
`claude` may be a worktree name, a bug id (`12345` → `bug-12345`), or a
Phabricator monogram (`D12345` → `patch-D12345`). If it doesn't match a worktree
it's left in place and forwarded to the underlying command.

## Bugzilla & Phabricator setup

The Patches/Bugs tabs, `fxy patch`, and `fxy bug` need credentials. Each falls
back gracefully (the tab shows a "not configured" line) when they're absent.

**Phabricator** (`fxy patch`, Patches tab):

1. `PHABRICATOR_URL` (default `https://phabricator.services.mozilla.com/`)
2. `PHABRICATOR_API_TOKEN`, else the token for that host in `~/.arcrc` — run
   `moz-phab install-certificate` to create it.

**Bugzilla** (`fxy bug`, Bugs tab, and the `claude` bug-title prompt):

1. `BUGZILLA_URL` (default `https://bugzilla.mozilla.org`)
2. `BUGZILLA_API_KEY`, else the `api_key` under the matching `[host]` section of
   `~/.bugzillarc`.

## Patching a Phabricator revision

```sh
fxy patch D123456
```

This:

1. Runs `git fetch origin` first (non-fatal) — Phabricator-recorded base commits
   often land minutes before the diff, and stale local refs make `moz-phab` fail
   with a misleading error.
2. Picks the feature name `patch-D123456` (override with `--name`) and branch
   `phab/D123456`.
3. Creates the worktree at `$WORKTREE_STORAGE_ROOT/<repo>/patch-D123456/`, as a
   sparse checkout per `--preset` (defaults to `auto`; see below).
4. Copies `mozconfig` from the origin checkout. With `--local-branding`, instead
   seeds `browser/branding/local/`, sets `MOZ_APP_DISPLAYNAME="Firefox D123456"`,
   and appends `ac_add_options --with-branding=browser/branding/local` so the
   build produces a distinctly-named binary.
5. Runs `moz-phab patch --yes --name phab/D123456 123456` inside the worktree.
6. On success, prints `cd <worktree>` so the shell wrapper drops you into it.
   Pass `--build` to also run a full `mach build` in the worktree first,
   streaming its output to the terminal.

If `moz-phab` fails, a freshly-created worktree is rolled back. Re-running
`fxy patch` on an existing worktree detaches its HEAD and recreates the branch
before re-patching (so `moz-phab` doesn't suffix `_2`).

`moz-phab` is resolved in this order: `--moz-phab <path>`, `$MOZ_PHAB`, `$PATH`,
then the macOS Python user-base fallbacks
(`~/Library/Python/{3.13,3.12,3.11,3.10}/bin/moz-phab`).

Useful flags: `--diff-id`, `--skip-dependencies`, `--include-abandoned`,
`--no-commit`, `--safe-mode`, `--force-vcs`, and `-- <extra moz-phab args>`.

## Bug worktrees

```sh
fxy bug 1900001
```

Creates (or reuses) a worktree at `<repo>/bug-1900001/` on branch `bug/1900001`.
Like `patch`, it defaults to the `auto` sparse preset and copies the origin
`mozconfig`. Pass `--local-branding` for a distinctly-named build, or
`--preset <name>` to choose the sparse cut. `fxy bug` with no id (or
`fxy bug list`) opens the bug browser instead.

## Sparse-checkout presets

`fxy create`, `fxy bug`, and `fxy patch` accept `--preset <name>` to create the
worktree as a sparse checkout — only a buildable subset of the ~467k-file
Firefox tree is written to disk. Sparse config is **per-worktree**
(`extensions.worktreeConfig`), so the source checkout and other worktrees are
untouched.

```sh
fxy bug 1900001 --preset frontend       # leanest; for artifact builds
fxy patch D123456 --preset desktop       # full compiling desktop build
fxy create feature-x main --preset auto  # pick a preset from the mozconfig
```

### How a preset is picked

In precedence order:

1. `--preset <name>` on the command line.
2. `$FOXY_SPARSE_PRESET` (a default applied to every create/bug/patch).
3. Otherwise:
   - `fxy bug` and `fxy patch` (CLI and browser) default to **`auto`**.
   - `fxy create` falls back to no preset → the full tree.

Pass `--preset full` (or `none`) to opt out of sparse on any command.

The special name **`auto`** lets fxy choose for you by reading the origin
`mozconfig`: `frontend` when it enables artifact builds (`ac_add_options
--enable-artifact-builds`), otherwise the always-build-safe `base`. Set
`FOXY_SPARSE_PRESET=auto` to make `fxy create` self-select too (bug/patch
already do).

| Preset | What it keeps | Build type | Footprint |
|---|---|---|---|
| `auto` | Picks `frontend` or `base` from the mozconfig | (resolved) | (resolved) |
| `frontend` (alias `artifact`) | Whole tree minus all C/C++/Rust source and WPT/docs | **Artifact only** (`--enable-artifact-builds`) | ~252k files (≈46% smaller) |
| `desktop` | Compiling desktop tree minus `mobile/` and WPT/docs | Full compiling build | modest |
| `base` | Whole tree minus WPT (`testing/web-platform/tests/`) and docs | Any | ~308k files |
| `full` / `none` | Everything (no sparse) | Any | full |

`frontend` works **only** with `ac_add_options --enable-artifact-builds` in the
worktree mozconfig — artifact builds download the compiled core and skip the
compile and header-export tiers, so the absent C++ sources are never read. A
non-artifact `mach build` in a `frontend` worktree will fail.

Presets are plain text files of non-cone `git sparse-checkout` patterns
(gitignore-style; `%include <name>` composes them). The built-ins live in
`presets/`; drop a file at `<config-dir>/fxy/sparse-presets/<name>` to add or
override one.

## `.worktree-config.toml`

Recommended for Firefox checkouts so each worktree gets its own `mozconfig` and
branding directory. Lives in the origin source checkout; read on every `create`.

```toml
[copy-patterns]
include = [
    "mozconfig",
    "browser/branding/unofficial",
]
exclude = [
    "node_modules/",
    "target/",
    ".git/",
]
```

Use `copy-patterns` (not `symlink-patterns`) for `mozconfig`: with
`--local-branding`, `patch` appends a per-worktree `--with-branding` line, which
would clobber the origin if the file were symlinked.

`on-create` hooks run shell commands after a worktree is created:

```toml
[on-create]
commands = [
    "./mach configure",
]
```

## Environment variables

| Variable | Purpose |
|---|---|
| `FIREFOX_SOURCE` | Path to the Firefox source checkout. |
| `WORKTREE_STORAGE_ROOT` | Where worktrees are stored (default `~/.worktrees`). |
| `FOXY_SPARSE_PRESET` | Default sparse preset for create/bug/patch. |
| `FOXY_EDITOR` | Editor CLI used by `fxy open` (default `code`). |
| `MOZ_PHAB` | Path to `moz-phab` (overridden by `--moz-phab`). |
| `MOZCONFIG` | Consulted by the `auto` preset when detecting artifact builds. |
| `PHABRICATOR_URL`, `PHABRICATOR_API_TOKEN` | Phabricator endpoint / token. |
| `BUGZILLA_URL`, `BUGZILLA_API_KEY` | Bugzilla endpoint / API key. |
| `FXY_NERD_FONT` | Force Nerd Font glyphs on (`1`) or off (`0`); auto-detected otherwise. |
| `NO_COLOR` | Disable colored progress output. |

## Storage layout

```
$WORKTREE_STORAGE_ROOT/          ← default ~/.worktrees
└── <repo>/                      ← e.g. firefox, mozilla-central
    ├── bug-1900001/             ← worktree (branch: bug/1900001)
    │   └── mozconfig            ← copied from origin
    ├── patch-D123456/           ← worktree (branch: phab/D123456)
    │   ├── mozconfig
    │   └── browser/branding/local/   ← only with --local-branding
    └── feature-x/               ← worktree (branch: feature-x)

$FIREFOX_SOURCE/                 ← the source checkout (e.g. ~/firefox)
├── mozconfig
└── .worktree-config.toml        ← optional; copy-patterns / on-create hooks
```

## License

MIT — see `LICENSE`. Carries forward from the upstream `worktree` project.
