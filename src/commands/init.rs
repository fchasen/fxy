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
        r#"# moztree shell integration for Bash
# `moztree` is a function wrapping `moztree-bin` so that jump/switch/back/bug/patch
# can cd in the caller's shell.

moztree() {{
    case "${{1:-}}" in
        ''|switch|bug|patch)
            local output rc
            if [ $# -eq 0 ]; then
                output=$(moztree-bin)
            else
                output=$(moztree-bin "$@")
            fi
            rc=$?
            [ $rc -ne 0 ] && return $rc
            [ -n "$output" ] && eval "$output"
            ;;
        jump|back)
            local result
            result=$(moztree-bin "$@") || return $?
            if [ -n "$result" ]; then
                cd "$result" || return 1
            fi
            ;;
        create)
            if [ $# -eq 1 ]; then
                moztree-bin create
            else
                moztree-bin "$@"
            fi
            ;;
        *)
            moztree-bin "$@"
            ;;
    esac
}}

mach() {{
    local root
    root=$(git rev-parse --show-toplevel 2>/dev/null)
    if [ -n "$root" ] && [ -x "$root/mach" ]; then
        (cd "$root" && ./mach "$@")
    else
        command mach "$@"
    fi
}}

if command -v moztree-bin >/dev/null 2>&1; then
    eval "$(moztree-bin completions bash 2>/dev/null)"
fi
"#
    );
}

fn print_zsh_integration() {
    println!(
        r#"# moztree shell integration for Zsh

moztree() {{
    case "${{1:-}}" in
        ''|switch|bug|patch)
            local output rc
            if [ $# -eq 0 ]; then
                output=$(moztree-bin)
            else
                output=$(moztree-bin "$@")
            fi
            rc=$?
            [ $rc -ne 0 ] && return $rc
            [ -n "$output" ] && eval "$output"
            ;;
        jump|back)
            local result
            result=$(moztree-bin "$@") || return $?
            if [ -n "$result" ]; then
                cd "$result" || return 1
            fi
            ;;
        create)
            if [ $# -eq 1 ]; then
                moztree-bin create
            else
                moztree-bin "$@"
            fi
            ;;
        *)
            moztree-bin "$@"
            ;;
    esac
}}

mach() {{
    local root
    root=$(git rev-parse --show-toplevel 2>/dev/null)
    if [ -n "$root" ] && [ -x "$root/mach" ]; then
        (cd "$root" && ./mach "$@")
    else
        command mach "$@"
    fi
}}

if command -v moztree-bin >/dev/null 2>&1; then
    __moztree_load_completions() {{
        local clap_completion
        clap_completion="$(moztree-bin completions zsh 2>/dev/null)"
        [ -n "$clap_completion" ] && eval "$clap_completion"
    }}
    if (( $+functions[compdef] )); then
        __moztree_load_completions
        unfunction __moztree_load_completions
    else
        autoload -Uz add-zsh-hook 2>/dev/null
        if (( $+functions[add-zsh-hook] )); then
            __moztree_late_load() {{
                if (( $+functions[compdef] )); then
                    __moztree_load_completions
                    unfunction __moztree_load_completions
                    add-zsh-hook -d precmd __moztree_late_load
                    unfunction __moztree_late_load
                fi
            }}
            add-zsh-hook precmd __moztree_late_load
        fi
    fi
fi
"#
    );
}

fn print_fish_integration() {
    println!(
        r#"# moztree shell integration for Fish

function moztree
    if test (count $argv) -eq 0
        set -l output (moztree-bin)
        or return $status
        for line in $output
            eval $line
        end
        return 0
    end
    switch $argv[1]
        case switch bug patch
            set output (moztree-bin $argv); or return $status
            if test -n "$output"
                for line in $output
                    eval $line
                end
            end
        case jump back
            set result (moztree-bin $argv); or return $status
            if test -n "$result"
                cd "$result"
            end
        case create
            if test (count $argv) -eq 1
                moztree-bin create
            else
                moztree-bin $argv
            end
        case '*'
            moztree-bin $argv
    end
end

function mach
    set -l root (git rev-parse --show-toplevel 2>/dev/null)
    if test -n "$root" -a -x "$root/mach"
        set -l prev (pwd)
        cd "$root"
        ./mach $argv
        set -l rc $status
        cd "$prev"
        return $rc
    else
        command mach $argv
    end
end

if command -q moztree-bin
    eval (moztree-bin completions fish 2>/dev/null)
end

complete -c moztree -n '__fish_seen_subcommand_from jump' \
    -a '(moztree-bin jump --list-completions 2>/dev/null)' -d 'Worktrees'
complete -c moztree -n '__fish_seen_subcommand_from switch' \
    -a '(moztree-bin switch --list-completions 2>/dev/null)' -d 'Worktrees'
complete -c moztree -n '__fish_seen_subcommand_from remove' \
    -a '(moztree-bin remove --list-completions 2>/dev/null)' -d 'Worktrees'
"#
    );
}
