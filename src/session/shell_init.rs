use clap::ValueEnum;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ShellKind {
    Fish,
    Bash,
    Zsh,
}

/// Quote an executable path safely for POSIX/Bash/Zsh and Fish when it contains whitespace
/// or shell metacharacters, while keeping ordinary paths readable.
fn quote_bin(bin_name: &str) -> String {
    if !bin_name.is_empty()
        && bin_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_'))
    {
        bin_name.to_string()
    } else {
        format!("'{}'", bin_name.replace('\'', "'\\''"))
    }
}

/// Generate a zero-side-effect shell integration snippet for Fish, Bash, or Zsh.
/// Launching commands detach via `setsid` and exit ONLY the invoking local Hyprland
/// interactive terminal (never closing SSH, tmux, or screen sessions).
/// `showcase-stop` and `showcase-status` never close the invoking terminal.
#[must_use]
pub fn render_shell_init(shell: ShellKind, bin_name: &str) -> String {
    let bin_name = quote_bin(bin_name);
    match shell {
        ShellKind::Fish => format!(
            r#"# Material 3 Showcase — Fish Integration
# Sourcing this snippet only defines functions; it executes nothing automatically.

function _showcase_launch_detached --description "Launch Material 3 Showcase detached and close only the invoking local terminal"
    set -l subcmd $argv[1]
    set -l extra $argv[2..-1]

    if status is-interactive; and set -q HYPRLAND_INSTANCE_SIGNATURE; and not set -q SSH_CONNECTION; and not set -q TMUX; and not set -q STY
        set -l state_dir "$XDG_RUNTIME_DIR/material-showcase"
        if test -z "$XDG_RUNTIME_DIR"
            set state_dir "/tmp/material-showcase"
        end
        mkdir -p "$state_dir"
        set -l caller_addr ({bin_name} hyprland active-window 2>/dev/null | string trim)
        set -l wait_args --wait-pid $fish_pid
        if test -n "$caller_addr"
            set wait_args $wait_args --wait-window "$caller_addr"
        end
        setsid -f {bin_name} $subcmd $extra $wait_args >"$state_dir/launcher.log" 2>&1 </dev/null
        exit 0
    else
        {bin_name} $subcmd $extra
    end
end

function showcase --description "Start Material 3 Showcase (multi-window)"
    _showcase_launch_detached start $argv
end

function showcase-single --description "Start Material 3 Showcase (single window with splits)"
    _showcase_launch_detached start --single $argv
end

function showcase-stop --description "Stop Material 3 Showcase without closing this terminal"
    {bin_name} stop $argv
end

function showcase-restart --description "Restart Material 3 Showcase (multi-window)"
    _showcase_launch_detached restart $argv
end

function showcase-restart-single --description "Restart Material 3 Showcase (single window)"
    _showcase_launch_detached restart --single $argv
end

function showcase-status --description "Show Material 3 Showcase runtime status"
    {bin_name} status $argv
end
"#
        ),
        ShellKind::Bash | ShellKind::Zsh => format!(
            r#"# Material 3 Showcase — POSIX/Bash/Zsh Integration
# Sourcing this snippet only defines functions; it executes nothing automatically.

_showcase_launch_detached() {{
    local subcmd="$1"
    shift
    if [ -t 0 ] && [ -n "${{HYPRLAND_INSTANCE_SIGNATURE:-}}" ] && [ -z "${{SSH_CONNECTION:-}}" ] && [ -z "${{TMUX:-}}" ] && [ -z "${{STY:-}}" ]; then
        local state_dir="${{XDG_RUNTIME_DIR:-/tmp}}/material-showcase"
        mkdir -p "$state_dir"
        local caller_addr
        caller_addr="$({bin_name} hyprland active-window 2>/dev/null || true)"
        if [ -n "$caller_addr" ]; then
            setsid -f {bin_name} "$subcmd" "$@" --wait-pid "$$" --wait-window "$caller_addr" >"$state_dir/launcher.log" 2>&1 </dev/null
        else
            setsid -f {bin_name} "$subcmd" "$@" --wait-pid "$$" >"$state_dir/launcher.log" 2>&1 </dev/null
        fi
        exit 0
    else
        {bin_name} "$subcmd" "$@"
    fi
}}

showcase() {{ _showcase_launch_detached start "$@"; }}
showcase-single() {{ _showcase_launch_detached start --single "$@"; }}
showcase-stop() {{ {bin_name} stop "$@"; }}
showcase-restart() {{ _showcase_launch_detached restart "$@"; }}
showcase-restart-single() {{ _showcase_launch_detached restart --single "$@"; }}
showcase-status() {{ {bin_name} status "$@"; }}
"#
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_snippets_define_all_commands_and_guard_ssh_tmux() {
        for shell in [ShellKind::Fish, ShellKind::Bash, ShellKind::Zsh] {
            let code = render_shell_init(shell, "material-showcase");
            for name in [
                "showcase",
                "showcase-single",
                "showcase-stop",
                "showcase-restart",
                "showcase-restart-single",
                "SSH_CONNECTION",
                "TMUX",
                "setsid",
            ] {
                assert!(code.contains(name), "missing '{name}' for {shell:?}");
            }
        }
    }

    #[test]
    fn shell_snippets_safely_quote_paths_with_spaces_or_metacharacters() {
        let tricky = "/tmp/my dir/material'showcase";
        for shell in [ShellKind::Fish, ShellKind::Bash, ShellKind::Zsh] {
            let code = render_shell_init(shell, tricky);
            assert!(
                code.contains("'/tmp/my dir/material'\\''showcase'"),
                "expected safely quoted binary path in {shell:?} init output"
            );
        }
    }
}
