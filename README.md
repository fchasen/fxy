# fxy (Foxy)

Git worktree management for Firefox development.

A hard fork of [`worktree`](https://github.com/cafreeman/worktree), extended with Firefox-specific subcommands (`switch`, `clear`, `mach`, `build`, `test`, `patch`) and an in-repo storage layout that keeps each repository's worktrees at `<repo>/.worktrees/<feature>/`.

## Install

```sh
cargo install --path .
```

The binary is named `fxy-bin`. Install the shell wrapper so `fxy` itself can `cd` and update env vars in your shell:

```sh
# Zsh
eval "$(fxy-bin init zsh)"

# Bash
eval "$(fxy-bin init bash)"

# Fish
fxy-bin init fish | source
```

Add this to your shell startup file (`~/.zshrc`, `~/.bashrc`, `~/.config/fish/config.fish`) once it's working.

## Concepts

- **Firefox source checkout** is resolved once per invocation, *not* from your cwd. Order: `$FIREFOX_SOURCE`, then the platform default:
    - macOS: `~/firefox`
    - Linux: `/firefox`
    - Windows: `C:\mozilla-source`

  Set `$FIREFOX_SOURCE` if your checkout lives elsewhere. fxy refuses to run if the resolved path doesn't exist.
- **Worktrees** live at `<repo>/.worktrees/<feature>/`. `.worktrees/` is added to `<repo>/.git/info/exclude` on first `create`, so it stays out of `git status` without polluting `.gitignore`.
- **Active worktree** is held in three env vars: `$FOXY_ROOT`, `$FOXY_ACTIVE`, `$FOXY_NAME`. `switch` sets them; `clear` unsets them. The shell wrapper `eval`s the binary's output.
- **`jump` vs `switch`**: `jump` changes your shell's directory (`cd`). `switch` only sets the active env vars — your cwd doesn't change. `mach` / `build` / `test` operate on `$FOXY_ACTIVE`.

## Commands

| Command | What it does |
|---|---|
| `fxy create [<feature> [<branch>]]` | Create a new worktree. Interactive when args are omitted. |
| `fxy list` (alias `ls`) | List worktrees for the current repo. |
| `fxy remove [<feature>]` | Remove a worktree. `--delete-branch` also drops its branch. |
| `fxy status` | Compare git's worktree list against the managed `.worktrees/` dir. |
| `fxy sync-config <from> <to>` | Copy config files between two worktrees. |
| `fxy jump [<feature>]` | `cd` into a worktree. Interactive when no name given. |
| `fxy switch [<feature>]` | Set the active worktree (env vars; does NOT `cd`). |
| `fxy clear` | Unset the active worktree. |
| `fxy mach [--in <feature>] -- <args>` | Run `./mach <args>` in the active (or named) worktree. |
| `fxy build [--in <feature>] [<args>]` | Shortcut for `fxy mach build`. |
| `fxy test [--in <feature>] [<args>]` | Shortcut for `fxy mach test`. |
| `fxy patch <D-revision>` | Create a worktree from a Phabricator revision via `moz-phab`. |
| `fxy back` | Print the origin repo path so the shell wrapper `cd`s back. |
| `fxy cleanup` | Prune git worktree references for missing directories. |
| `fxy init <shell>` | Generate the shell wrapper (above). |
| `fxy completions <shell>` | Generate clap completions. |

## Zsh prompt segment

The zsh integration ships a `fxy_prompt_info` function. Insert it into your `PROMPT` to show the active worktree name:

```sh
PROMPT='$(fxy_prompt_info)%# '
```

It prints `[<feature>]` in cyan when `$FOXY_NAME` is set, and nothing otherwise.

## Patching a Phabricator revision

```sh
fxy patch D123456
```

This:
1. Picks `phab/D123456` (or `phab/D123456-2`, `-3`, …) avoiding collisions.
2. Creates the worktree at `<repo>/.worktrees/D123456/`.
3. Copies config files per your `.worktree-config.toml` (see below).
4. Seeds `<worktree>/browser/branding/local/` from `browser/branding/unofficial/` if missing.
5. Sets `MOZ_APP_DISPLAYNAME="Firefox D123456"` in the local branding's `configure.sh`.
6. Appends `ac_add_options --with-branding=browser/branding/local` to the worktree's `mozconfig`.
7. Runs `moz-phab patch --yes --name phab/D123456 123456` inside the worktree.

If `moz-phab` fails, the worktree is removed. Pass `--switch` to also set the active worktree on success.

`moz-phab` is resolved in this order: `--moz-phab <path>`, `$MOZ_PHAB`, `$PATH`, then the macOS Python user-base fallbacks (`~/Library/Python/{3.13,3.12,3.11,3.10}/bin/moz-phab`).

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
| `frontend` (alias `artifact`) | Whole tree minus all C/C++/Rust source and WPT/docs | **Artifact only** (`--enable-artifact-builds`) | ~247k files (≈47% smaller) |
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

Recommended for Firefox checkouts so each worktree gets its own `mozconfig` and branding directory:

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

`copy-patterns` (not `symlink-patterns`) for `mozconfig` is important — `patch` needs to append the per-worktree `--with-branding` line, which would clobber the origin if symlinked.

`on-create` hooks run shell commands after a worktree is created:

```toml
[on-create]
commands = [
    "./mach configure",
]
```

## Storage layout

```
<repo>/
├── .git/
│   └── info/exclude         ← `.worktrees/` appended here on first create
├── mozconfig
├── browser/branding/unofficial/
└── .worktrees/
    ├── D123456/             ← worktree (branch: phab/D123456)
    │   ├── mozconfig        ← copied from origin
    │   ├── browser/branding/local/  ← seeded, MOZ_APP_DISPLAYNAME set
    │   └── ...
    └── feature-x/           ← worktree (branch: feature-x)
```

## License

MIT — see `LICENSE`. Carries forward from the upstream `worktree` project.
