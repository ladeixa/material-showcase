use clap::ValueEnum;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ShellKind {
    Fish,
    Bash,
    Zsh,
}

/// Primary command names registered for native shell completions.
pub const COMPLETION_COMMANDS: [&str; 2] = ["showcase", "material-showcase"];

/// Generate native, zero-side-effect shell completion definitions for Fish, Bash, or Zsh.
/// Does not define any aliases, wrapper functions, or shell overrides.
#[must_use]
pub fn render_completions(shell: ShellKind, command_name: &str) -> String {
    let cmd = sanitize_command_name(command_name);
    match shell {
        ShellKind::Fish => render_fish(&cmd),
        ShellKind::Bash => render_bash(&cmd),
        ShellKind::Zsh => render_zsh(&cmd),
    }
}

fn sanitize_command_name(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    if clean.is_empty() {
        "showcase".to_string()
    } else {
        clean
    }
}

fn render_fish(cmd: &str) -> String {
    format!(
        r#"# Native Fish completions for `{cmd}` (Material 3 Showcase)
# Installed automatically; defines completions only (no aliases or wrapper functions).

complete -c {cmd} -e

# Subcommands
complete -c {cmd} -f -n '__fish_use_subcommand' -a start -d 'Start Material 3 Showcase in active workspace'
complete -c {cmd} -f -n '__fish_use_subcommand' -a stop -d 'Stop running Showcase windows and daemon'
complete -c {cmd} -f -n '__fish_use_subcommand' -a restart -d 'Stop and cleanly relaunch Showcase'
complete -c {cmd} -f -n '__fish_use_subcommand' -a status -d 'Show runtime status as JSON'
complete -c {cmd} -f -n '__fish_use_subcommand' -a completions -d 'Print native shell completion script'
complete -c {cmd} -f -n '__fish_use_subcommand' -a config -d 'Inspect or validate configuration and XDG paths'
complete -c {cmd} -f -n '__fish_use_subcommand' -a hyprland -d 'Inspect Hyprland IPC version, monitors, and workspace'
complete -c {cmd} -f -n '__fish_use_subcommand' -a doctor -d 'Run non-destructive environment and dependency diagnostics'
complete -c {cmd} -f -n '__fish_use_subcommand' -a install -d 'Install standalone command, assets, icons, and completions'
complete -c {cmd} -f -n '__fish_use_subcommand' -a uninstall -d 'Remove manifest-owned files and shell completions'
complete -c {cmd} -f -n '__fish_use_subcommand' -a upgrade -d 'Check or apply SHA-256-verified GitHub Release upgrade'

# Global flags
complete -c {cmd} -s v -l verbose -d 'Increase log verbosity (-v info, -vv debug)'
complete -c {cmd} -s q -l quiet -d 'Suppress non-error log output'
complete -c {cmd} -l log-format -r -f -a 'text json' -d 'Log output format on stderr'
complete -c {cmd} -l config -r -F -d 'Override configuration file path'
complete -c {cmd} -s h -l help -d 'Print help information'
complete -c {cmd} -s V -l version -d 'Print version information'

# Launch flags (valid at top level or under start/restart)
complete -c {cmd} -n '__fish_use_subcommand; or __fish_seen_subcommand_from start restart' -l tiled -d 'Use tiled (dwindle) layout profile'
complete -c {cmd} -n '__fish_use_subcommand; or __fish_seen_subcommand_from start restart' -l floating -d 'Use adaptive floating layout profile'
complete -c {cmd} -n '__fish_use_subcommand; or __fish_seen_subcommand_from start restart' -l single -d 'Use single Kitty window with responsive splits'
complete -c {cmd} -n '__fish_use_subcommand; or __fish_seen_subcommand_from start restart' -l multi -d 'Use multi-window mode'
complete -c {cmd} -n '__fish_use_subcommand; or __fish_seen_subcommand_from start restart' -l keep-terminal -d 'Keep invoking terminal open instead of closing it'
complete -c {cmd} -n '__fish_use_subcommand; or __fish_seen_subcommand_from start restart stop status' -l instance -r -f -a 'default' -d 'Instance identifier'

# Context-aware --layout subprofile values
complete -c {cmd} -n 'begin; __fish_use_subcommand; or __fish_seen_subcommand_from start restart; end; and contains -- --tiled (commandline -opc)' -l layout -r -f -a 'balanced\t"Asymmetric tiled Bento baseline" master\t"Full-height Clock hero + supporting rail" columns\t"Three-column landscape / two-column portrait"' -d 'Tiled layout subprofile'
complete -c {cmd} -n 'begin; __fish_use_subcommand; or __fish_seen_subcommand_from start restart; end; and contains -- --floating (commandline -opc)' -l layout -r -f -a 'studio\t"Precision asymmetric floating Bento" desk\t"Organic, human-arranged floating desk" gallery\t"Spacious 2-over-3 exhibition showcase"' -d 'Floating layout subprofile'
complete -c {cmd} -n 'begin; __fish_use_subcommand; or __fish_seen_subcommand_from start restart; end; and not contains -- --tiled (commandline -opc); and not contains -- --floating (commandline -opc)' -l layout -r -f -a 'balanced\t"Tiled: asymmetric Bento baseline" master\t"Tiled: Clock hero + supporting rail" columns\t"Tiled: vertical column rhythm" studio\t"Floating: precision asymmetric Bento" desk\t"Floating: organic personal desk" gallery\t"Floating: spacious exhibition showcase"' -d 'Layout subprofile'

# Subcommand arguments
complete -c {cmd} -f -n '__fish_seen_subcommand_from completions' -a 'fish\t"Fish shell completions" bash\t"Bash shell completions" zsh\t"Zsh shell completions"'
complete -c {cmd} -n '__fish_seen_subcommand_from completions' -l command -r -f -a 'showcase material-showcase' -d 'Target command name for completions'

complete -c {cmd} -f -n '__fish_seen_subcommand_from config' -a 'paths\t"Print resolved XDG paths as JSON" show\t"Print effective configuration as TOML" validate\t"Validate config.toml"'
complete -c {cmd} -f -n '__fish_seen_subcommand_from hyprland' -a 'version\t"Print Hyprland version and protocol" monitors\t"Print monitors JSON" workspace\t"Print active workspace JSON" options\t"Print layout options JSON" active-window\t"Print active window address"'

complete -c {cmd} -n '__fish_seen_subcommand_from install' -l profile -r -f -a 'full\t"All five applications" minimal\t"Clock and Fastfetch only"' -d 'Installation profile'
complete -c {cmd} -n '__fish_seen_subcommand_from install' -l components -r -f -a 'clock,fastfetch,cava,matrix,pipes' -d 'Custom comma-separated components'
complete -c {cmd} -n '__fish_seen_subcommand_from install' -l dry-run -d 'Preview plan without modifying files'
complete -c {cmd} -n '__fish_seen_subcommand_from install' -s y -l yes -d 'Non-interactive confirmation'
complete -c {cmd} -n '__fish_seen_subcommand_from install' -l install-packages -d 'Offer native package manager installation'
complete -c {cmd} -n '__fish_seen_subcommand_from install' -l migrate-legacy -d 'Back up and migrate legacy quotes and configs'
complete -c {cmd} -n '__fish_seen_subcommand_from install' -l source-assets -r -a '(__fish_complete_directories)' -d 'Explicit bundled assets directory'

complete -c {cmd} -n '__fish_seen_subcommand_from uninstall' -l purge-config -d 'Also remove user config.toml'
complete -c {cmd} -n '__fish_seen_subcommand_from uninstall' -s y -l yes -d 'Non-interactive confirmation'

complete -c {cmd} -n '__fish_seen_subcommand_from upgrade' -l check -d 'Check for newer GitHub Release without installing'
complete -c {cmd} -n '__fish_seen_subcommand_from upgrade' -s y -l yes -d 'Skip interactive confirmation'
"#
    )
}

fn render_bash(cmd: &str) -> String {
    format!(
        r#"# Native Bash completions for `{cmd}` (Material 3 Showcase)
# Installed automatically; defines completions only (no aliases or wrapper functions).

_material_showcase_complete() {{
    local cur prev subcmd="" i has_tiled=0 has_floating=0
    cur="${{COMP_WORDS[COMP_CWORD]}}"
    prev=""
    if (( COMP_CWORD > 0 )); then
        prev="${{COMP_WORDS[COMP_CWORD-1]}}"
    fi

    local subcommands="start stop restart status completions config hyprland doctor install uninstall upgrade"
    local top_flags="--tiled --floating --single --multi --layout --keep-terminal --instance --config --log-format --verbose --quiet --help --version"

    for (( i=1; i < COMP_CWORD; i++ )); do
        case "${{COMP_WORDS[i]}}" in
            start|stop|restart|status|completions|config|hyprland|doctor|install|uninstall|upgrade)
                if [[ -z "$subcmd" ]]; then
                    subcmd="${{COMP_WORDS[i]}}"
                fi
                ;;
            --tiled) has_tiled=1 ;;
            --floating) has_floating=1 ;;
        esac
    done

    case "$prev" in
        --layout)
            if (( has_tiled )); then
                COMPREPLY=( $(compgen -W "balanced master columns" -- "$cur") )
            elif (( has_floating )); then
                COMPREPLY=( $(compgen -W "studio desk gallery" -- "$cur") )
            else
                COMPREPLY=( $(compgen -W "balanced master columns studio desk gallery" -- "$cur") )
            fi
            return 0
            ;;
        --log-format)
            COMPREPLY=( $(compgen -W "text json" -- "$cur") )
            return 0
            ;;
        --profile)
            COMPREPLY=( $(compgen -W "full minimal" -- "$cur") )
            return 0
            ;;
        --command)
            COMPREPLY=( $(compgen -W "showcase material-showcase" -- "$cur") )
            return 0
            ;;
        --instance)
            COMPREPLY=( $(compgen -W "default" -- "$cur") )
            return 0
            ;;
        --config|--source-assets)
            COMPREPLY=( $(compgen -f -- "$cur") )
            return 0
            ;;
    esac

    case "$subcmd" in
        "")
            if [[ "$cur" == -* ]]; then
                COMPREPLY=( $(compgen -W "$top_flags" -- "$cur") )
            else
                COMPREPLY=( $(compgen -W "$subcommands" -- "$cur") )
            fi
            ;;
        start|restart)
            COMPREPLY=( $(compgen -W "--tiled --floating --single --multi --layout --keep-terminal --instance --help" -- "$cur") )
            ;;
        stop|status)
            COMPREPLY=( $(compgen -W "--instance --help" -- "$cur") )
            ;;
        completions)
            if [[ "$cur" == -* ]]; then
                COMPREPLY=( $(compgen -W "--command --help" -- "$cur") )
            else
                COMPREPLY=( $(compgen -W "fish bash zsh" -- "$cur") )
            fi
            ;;
        config)
            COMPREPLY=( $(compgen -W "paths show validate --help" -- "$cur") )
            ;;
        hyprland)
            COMPREPLY=( $(compgen -W "version monitors workspace options active-window --help" -- "$cur") )
            ;;
        install)
            COMPREPLY=( $(compgen -W "--profile --components --dry-run --yes --install-packages --migrate-legacy --source-assets --help" -- "$cur") )
            ;;
        uninstall)
            COMPREPLY=( $(compgen -W "--purge-config --yes --help" -- "$cur") )
            ;;
        upgrade)
            COMPREPLY=( $(compgen -W "--check --yes --help" -- "$cur") )
            ;;
        doctor)
            COMPREPLY=( $(compgen -W "--help" -- "$cur") )
            ;;
    esac
}}

complete -F _material_showcase_complete {cmd}
"#
    )
}

fn render_zsh(cmd: &str) -> String {
    let fn_name = format!("_{}", cmd.replace('-', "_"));
    format!(
        r#"#compdef {cmd}
# Native Zsh completions for `{cmd}` (Material 3 Showcase)
# Installed automatically; defines completions only (no aliases or wrapper functions).

{fn_name}_layout_values() {{
    local -a layouts
    if (( $+words[(r)--tiled] )); then
        layouts=(
            'balanced:Asymmetric tiled Bento baseline'
            'master:Full-height Clock hero with supporting rail'
            'columns:Three-column landscape / two-column portrait'
        )
    elif (( $+words[(r)--floating] )); then
        layouts=(
            'studio:Precision asymmetric floating Bento'
            'desk:Organic, human-arranged floating desk'
            'gallery:Spacious 2-over-3 exhibition showcase'
        )
    else
        layouts=(
            'balanced:Tiled asymmetric Bento baseline'
            'master:Tiled Clock hero with supporting rail'
            'columns:Tiled vertical columns'
            'studio:Floating precision asymmetric Bento'
            'desk:Floating organic personal desk'
            'gallery:Floating spacious exhibition showcase'
        )
    fi
    _describe -t layouts 'layout subprofile' layouts
}}

{fn_name}() {{
    local context state line
    local -a commands
    commands=(
        'start:Start Material 3 Showcase in active workspace'
        'stop:Stop running Showcase windows and daemon'
        'restart:Stop and cleanly relaunch Showcase'
        'status:Show runtime status as JSON'
        'completions:Print native shell completion script'
        'config:Inspect or validate configuration and XDG paths'
        'hyprland:Inspect Hyprland IPC version, monitors, and workspace'
        'doctor:Run non-destructive environment and dependency diagnostics'
        'install:Install standalone command, assets, icons, and completions'
        'uninstall:Remove manifest-owned files and shell completions'
        'upgrade:Check or apply SHA-256-verified GitHub Release upgrade'
    )

    _arguments -C \
        '(-v --verbose)'{{-v,--verbose}}'[Increase log verbosity]' \
        '(-q --quiet)'{{-q,--quiet}}'[Suppress non-error log output]' \
        '--log-format[Log output format]:format:(text json)' \
        '--config[Override configuration file path]:file:_files' \
        '--tiled[Use tiled layout profile]' \
        '--floating[Use adaptive floating layout profile]' \
        '--single[Use single Kitty window with splits]' \
        '--multi[Use multi-window mode]' \
        "--layout[Layout subprofile]:layout:{fn_name}_layout_values" \
        '--keep-terminal[Keep invoking terminal open]' \
        '--instance[Instance identifier]:instance:(default)' \
        '1: :->subcmd' \
        '*::arg:->args'

    case "$state" in
        subcmd)
            _describe -t commands '{cmd} command' commands
            ;;
        args)
            case "$line[1]" in
                start|restart)
                    _arguments \
                        '--tiled[Use tiled layout profile]' \
                        '--floating[Use adaptive floating layout profile]' \
                        '--single[Use single Kitty window with splits]' \
                        '--multi[Use multi-window mode]' \
                        "--layout[Layout subprofile]:layout:{fn_name}_layout_values" \
                        '--keep-terminal[Keep invoking terminal open]' \
                        '--instance[Instance identifier]:instance:(default)'
                    ;;
                stop|status)
                    _arguments '--instance[Instance identifier]:instance:(default)'
                    ;;
                completions)
                    _arguments \
                        '--command[Target command name]:command:(showcase material-showcase)' \
                        '1:shell:(fish bash zsh)'
                    ;;
                config)
                    _values 'config action' \
                        'paths[Print resolved XDG paths as JSON]' \
                        'show[Print effective configuration as TOML]' \
                        'validate[Validate config.toml]'
                    ;;
                hyprland)
                    _values 'hyprland action' \
                        'version[Print Hyprland version and protocol]' \
                        'monitors[Print monitors JSON]' \
                        'workspace[Print active workspace JSON]' \
                        'options[Print layout options JSON]' \
                        'active-window[Print active window address]'
                    ;;
                install)
                    _arguments \
                        '--profile[Installation profile]:profile:(full minimal)' \
                        '--components[Custom component list]:components:(clock,fastfetch,cava,matrix,pipes)' \
                        '--dry-run[Preview plan without modifying files]' \
                        '(-y --yes)'{{-y,--yes}}'[Non-interactive confirmation]' \
                        '--install-packages[Offer native package manager installation]' \
                        '--migrate-legacy[Back up and migrate legacy quotes and configs]' \
                        '--source-assets[Explicit bundled assets directory]:dir:_files -/'
                    ;;
                uninstall)
                    _arguments \
                        '--purge-config[Also remove user config.toml]' \
                        '(-y --yes)'{{-y,--yes}}'[Non-interactive confirmation]'
                    ;;
                upgrade)
                    _arguments \
                        '--check[Check for newer GitHub Release without installing]' \
                        '(-y --yes)'{{-y,--yes}}'[Skip interactive confirmation]'
                    ;;
            esac
            ;;
    esac
}}

{fn_name} "$@"
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completions_cover_all_commands_and_subprofiles_without_legacy_aliases() {
        for cmd in COMPLETION_COMMANDS {
            for shell in [ShellKind::Fish, ShellKind::Bash, ShellKind::Zsh] {
                let script = render_completions(shell, cmd);
                for required in [
                    "start",
                    "stop",
                    "restart",
                    "status",
                    "completions",
                    "balanced",
                    "master",
                    "columns",
                    "studio",
                    "desk",
                    "gallery",
                    cmd,
                ] {
                    assert!(
                        script.contains(required),
                        "missing '{required}' in {shell:?} completions for '{cmd}'"
                    );
                }
                for forbidden in [
                    "_showcase_launch_detached",
                    "showcase-floating",
                    "showcase-desk",
                    "showcase-single",
                    "showcase-stop",
                    "showcase-restart",
                    "showcase-status",
                    "init fish",
                    "init bash",
                    "init zsh",
                ] {
                    assert!(
                        !script.contains(forbidden),
                        "legacy helper '{forbidden}' leaked into {shell:?} completions"
                    );
                }
            }
        }
    }
}
