# moztree

Git worktree management for Firefox development.

A hard fork of [`worktree`](https://github.com/cafreeman/worktree), extended with Firefox-specific subcommands (`switch`, `clear`, `mach`, `build`, `test`, `patch`) and an in-repo storage layout that keeps each repository's worktrees at `<repo>/.worktrees/<feature>/`.

## Install

```sh
cargo install --path .
```

The binary is named `moztree-bin`. Install the shell wrapper so `moztree` itself can `cd` and update env vars in your shell:

```sh
# Zsh
eval "$(moztree-bin init zsh)"

# Bash
eval "$(moztree-bin init bash)"

# Fish
moztree-bin init fish | source
```

Add this to your shell startup file (`~/.zshrc`, `~/.bashrc`, `~/.config/fish/config.fish`) once it's working.

## Concepts

- **Worktrees** live at `<repo>/.worktrees/<feature>/`. `.worktrees/` is added to `<repo>/.git/info/exclude` on first `create`, so it stays out of `git status` without polluting `.gitignore`.
- **Active worktree** is held in three env vars: `$MOZTREE_ROOT`, `$MOZTREE_ACTIVE`, `$MOZTREE_NAME`. `switch` sets them; `clear` unsets them. The shell wrapper `eval`s the binary's output.
- **`jump` vs `switch`**: `jump` changes your shell's directory (`cd`). `switch` only sets the active env vars — your cwd doesn't change. `mach` / `build` / `test` operate on `$MOZTREE_ACTIVE`.

## Commands

| Command | What it does |
|---|---|
| `moztree create [<feature> [<branch>]]` | Create a new worktree. Interactive when args are omitted. |
| `moztree list` (alias `ls`) | List worktrees for the current repo. |
| `moztree remove [<feature>]` | Remove a worktree. `--delete-branch` also drops its branch. |
| `moztree status` | Compare git's worktree list against the managed `.worktrees/` dir. |
| `moztree sync-config <from> <to>` | Copy config files between two worktrees. |
| `moztree jump [<feature>]` | `cd` into a worktree. Interactive when no name given. |
| `moztree switch [<feature>]` | Set the active worktree (env vars; does NOT `cd`). |
| `moztree clear` | Unset the active worktree. |
| `moztree mach [--in <feature>] -- <args>` | Run `./mach <args>` in the active (or named) worktree. |
| `moztree build [--in <feature>] [<args>]` | Shortcut for `moztree mach build`. |
| `moztree test [--in <feature>] [<args>]` | Shortcut for `moztree mach test`. |
| `moztree patch <D-revision>` | Create a worktree from a Phabricator revision via `moz-phab`. |
| `moztree back` | Print the origin repo path so the shell wrapper `cd`s back. |
| `moztree cleanup` | Prune git worktree references for missing directories. |
| `moztree init <shell>` | Generate the shell wrapper (above). |
| `moztree completions <shell>` | Generate clap completions. |

## Zsh prompt segment

The zsh integration ships a `moztree_prompt_info` function. Insert it into your `PROMPT` to show the active worktree name:

```sh
PROMPT='$(moztree_prompt_info)%# '
```

It prints `[<feature>]` in cyan when `$MOZTREE_NAME` is set, and nothing otherwise.

## Patching a Phabricator revision

```sh
moztree patch D123456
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
