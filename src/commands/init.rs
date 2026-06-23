use clap::{Command, ValueEnum};
use clap_complete::{Shell as CompleteShell, generate};
use std::io;

#[derive(ValueEnum, Clone, Copy)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
}

pub fn generate_shell_integration(shell: Shell) {
    match shell {
        Shell::Bash => print_bash_integration(),
        Shell::Zsh => print_zsh_integration(),
        Shell::Fish => print_fish_integration(),
    }
}

pub fn generate_completions(shell: Shell, cmd: &mut Command) {
    let clap_shell = match shell {
        Shell::Bash => CompleteShell::Bash,
        Shell::Zsh => CompleteShell::Zsh,
        Shell::Fish => CompleteShell::Fish,
    };
    generate(clap_shell, cmd, cmd.get_name().to_string(), &mut io::stdout());
}

fn print_bash_integration() {
    println!(
        r#"# Foxy shell integration for Bash
# `fxy` is a function wrapping `fxy-bin` so that jump/switch/back/bug/patch
# can cd in the caller's shell.

fxy() {{
    case "${{1:-}}" in
        ''|switch|bug|patch)
            local output rc
            if [ $# -eq 0 ]; then
                output=$(fxy-bin)
            else
                output=$(fxy-bin "$@")
            fi
            rc=$?
            [ $rc -ne 0 ] && return $rc
            [ -n "$output" ] && eval "$output"
            ;;
        jump|back)
            local result
            result=$(fxy-bin "$@") || return $?
            if [ -n "$result" ]; then
                cd "$result" || return 1
            fi
            ;;
        create)
            if [ $# -eq 1 ]; then
                fxy-bin create
            else
                fxy-bin "$@"
            fi
            ;;
        *)
            fxy-bin "$@"
            ;;
    esac
}}

mach() {{
    local fx_src wt_root root
    fx_src=${{FIREFOX_SOURCE:-}}
    if [ -z "$fx_src" ]; then
        if [ -d "$HOME/firefox" ]; then fx_src="$HOME/firefox"; else fx_src="/firefox"; fi
    fi
    wt_root=${{WORKTREE_STORAGE_ROOT:-$HOME/.worktrees}}
    case "$PWD/" in
        "$fx_src"/*|"$wt_root"/*)
            root=$(git rev-parse --show-toplevel 2>/dev/null)
            if [ -n "$root" ] && [ -x "$root/mach" ]; then
                (cd "$root" && ./mach "$@")
                return $?
            fi
            ;;
    esac
    command mach "$@"
}}

if command -v fxy-bin >/dev/null 2>&1; then
    eval "$(fxy-bin completions bash 2>/dev/null)"
fi
"#
    );
}

fn print_zsh_integration() {
    println!(
        r#"# Foxy shell integration for Zsh

fxy() {{
    case "${{1:-}}" in
        ''|switch|bug|patch)
            local output rc
            if [ $# -eq 0 ]; then
                output=$(fxy-bin)
            else
                output=$(fxy-bin "$@")
            fi
            rc=$?
            [ $rc -ne 0 ] && return $rc
            [ -n "$output" ] && eval "$output"
            ;;
        jump|back)
            local result
            result=$(fxy-bin "$@") || return $?
            if [ -n "$result" ]; then
                cd "$result" || return 1
            fi
            ;;
        create)
            if [ $# -eq 1 ]; then
                fxy-bin create
            else
                fxy-bin "$@"
            fi
            ;;
        *)
            fxy-bin "$@"
            ;;
    esac
}}

mach() {{
    local fx_src wt_root root
    fx_src=${{FIREFOX_SOURCE:-}}
    if [ -z "$fx_src" ]; then
        if [ -d "$HOME/firefox" ]; then fx_src="$HOME/firefox"; else fx_src="/firefox"; fi
    fi
    wt_root=${{WORKTREE_STORAGE_ROOT:-$HOME/.worktrees}}
    case "$PWD/" in
        "$fx_src"/*|"$wt_root"/*)
            root=$(git rev-parse --show-toplevel 2>/dev/null)
            if [ -n "$root" ] && [ -x "$root/mach" ]; then
                (cd "$root" && ./mach "$@")
                return $?
            fi
            ;;
    esac
    command mach "$@"
}}

if command -v fxy-bin >/dev/null 2>&1; then
    __fxy_load_completions() {{
        local clap_completion
        clap_completion="$(fxy-bin completions zsh 2>/dev/null)"
        [ -n "$clap_completion" ] && eval "$clap_completion"
    }}
    if (( $+functions[compdef] )); then
        __fxy_load_completions
        unfunction __fxy_load_completions
    else
        autoload -Uz add-zsh-hook 2>/dev/null
        if (( $+functions[add-zsh-hook] )); then
            __fxy_late_load() {{
                if (( $+functions[compdef] )); then
                    __fxy_load_completions
                    unfunction __fxy_load_completions
                    add-zsh-hook -d precmd __fxy_late_load
                    unfunction __fxy_late_load
                fi
            }}
            add-zsh-hook precmd __fxy_late_load
        fi
    fi
fi
"#
    );
}

fn print_fish_integration() {
    println!(
        r#"# Foxy shell integration for Fish

function fxy
    if test (count $argv) -eq 0
        set -l output (fxy-bin)
        or return $status
        for line in $output
            eval $line
        end
        return 0
    end
    switch $argv[1]
        case switch bug patch
            set output (fxy-bin $argv); or return $status
            if test -n "$output"
                for line in $output
                    eval $line
                end
            end
        case jump back
            set result (fxy-bin $argv); or return $status
            if test -n "$result"
                cd "$result"
            end
        case create
            if test (count $argv) -eq 1
                fxy-bin create
            else
                fxy-bin $argv
            end
        case '*'
            fxy-bin $argv
    end
end

function mach
    set -l fx_src $FIREFOX_SOURCE
    if test -z "$fx_src"
        if test -d "$HOME/firefox"
            set fx_src "$HOME/firefox"
        else
            set fx_src "/firefox"
        end
    end
    set -l wt_root $WORKTREE_STORAGE_ROOT
    if test -z "$wt_root"
        set wt_root "$HOME/.worktrees"
    end
    if string match -q -- "$fx_src/*" "$PWD/"; or string match -q -- "$wt_root/*" "$PWD/"
        set -l root (git rev-parse --show-toplevel 2>/dev/null)
        if test -n "$root" -a -x "$root/mach"
            set -l prev (pwd)
            cd "$root"
            ./mach $argv
            set -l rc $status
            cd "$prev"
            return $rc
        end
    end
    command mach $argv
end

if command -q fxy-bin
    eval (fxy-bin completions fish 2>/dev/null)
end

complete -c fxy -n '__fish_seen_subcommand_from jump' \
    -a '(fxy-bin jump --list-completions 2>/dev/null)' -d 'Worktrees'
complete -c fxy -n '__fish_seen_subcommand_from switch' \
    -a '(fxy-bin switch --list-completions 2>/dev/null)' -d 'Worktrees'
complete -c fxy -n '__fish_seen_subcommand_from remove' \
    -a '(fxy-bin remove --list-completions 2>/dev/null)' -d 'Worktrees'
"#
    );
}
