use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::config::ComponentId;
use crate::session::find_executable;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "family", rename_all = "snake_case")]
pub enum Distro {
    Arch { id: String },
    Fedora { version: String },
    Debian { version_major: u32 },
    Ubuntu { version: String },
    Unsupported { id: String, version: String },
}

impl Distro {
    /// Detect Linux distribution from `/etc/os-release`.
    #[must_use]
    pub fn detect() -> Self {
        let raw = fs::read_to_string("/etc/os-release").unwrap_or_default();
        Self::parse_os_release(&raw)
    }

    /// Pure parser for `/etc/os-release` contents (hermetically unit-testable across all distros).
    #[must_use]
    pub fn parse_os_release(raw: &str) -> Self {
        let mut id = String::new();
        let mut id_like = String::new();
        let mut version_id = String::new();

        for line in raw.lines() {
            let trimmed = line.trim();
            if let Some((k, v)) = trimmed.split_once('=') {
                let clean = v.trim().trim_matches('"').to_string();
                match k {
                    "ID" => id = clean.to_ascii_lowercase(),
                    "ID_LIKE" => id_like = clean.to_ascii_lowercase(),
                    "VERSION_ID" => version_id = clean,
                    _ => {}
                }
            }
        }

        if id == "arch"
            || id == "cachyos"
            || id == "endeavouros"
            || id == "manjaro"
            || id_like.contains("arch")
        {
            return Self::Arch {
                id: if id.is_empty() {
                    "arch".to_string()
                } else {
                    id
                },
            };
        }
        if id == "fedora" || id_like.contains("fedora") {
            return Self::Fedora {
                version: version_id,
            };
        }
        if id == "ubuntu" || id_like.contains("ubuntu") {
            return Self::Ubuntu {
                version: version_id,
            };
        }
        if id == "debian" || id_like.contains("debian") {
            let major = version_id
                .split('.')
                .next()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(13);
            return Self::Debian {
                version_major: major,
            };
        }
        Self::Unsupported {
            id: if id.is_empty() {
                "unknown".to_string()
            } else {
                id
            },
            version: version_id,
        }
    }

    #[must_use]
    pub fn package_manager(&self) -> Option<&'static str> {
        match self {
            Self::Arch { .. } => Some("pacman"),
            Self::Fedora { .. } => Some("dnf"),
            Self::Debian { .. } | Self::Ubuntu { .. } => Some("apt-get"),
            Self::Unsupported { .. } => None,
        }
    }

    /// Build the exact native package-manager install command (displayed for user consent; never run silently).
    #[must_use]
    pub fn install_command(&self, packages: &[String]) -> Option<Vec<String>> {
        if packages.is_empty() {
            return None;
        }
        let mut cmd = match self {
            Self::Arch { .. } => vec![
                "sudo".to_string(),
                "pacman".to_string(),
                "-S".to_string(),
                "--needed".to_string(),
            ],
            Self::Fedora { .. } => {
                vec!["sudo".to_string(), "dnf".to_string(), "install".to_string()]
            }
            Self::Debian { .. } | Self::Ubuntu { .. } => {
                vec![
                    "sudo".to_string(),
                    "apt-get".to_string(),
                    "install".to_string(),
                ]
            }
            Self::Unsupported { .. } => return None,
        };
        cmd.extend(packages.iter().cloned());
        Some(cmd)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DepStatus {
    Installed,
    MissingNative { package: String },
    MissingManual { guidance: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct DependencyCheck {
    pub name: String,
    pub required: bool,
    pub version: Option<String>,
    pub status: DepStatus,
}

/// Audit all dependencies relevant to the chosen component list on the given distro.
#[must_use]
pub fn audit_dependencies(distro: &Distro, components: &[ComponentId]) -> Vec<DependencyCheck> {
    let mut checks = Vec::new();

    // 1. Hyprland (compositor prerequisite — never force-installed by Showcase installer)
    let hypr_ver = capture_first_line("hyprctl", &["version"]);
    checks.push(DependencyCheck {
        name: "hyprland".to_string(),
        required: true,
        version: hypr_ver.clone(),
        status: if hypr_ver.is_some() {
            DepStatus::Installed
        } else {
            DepStatus::MissingManual {
                guidance: match distro {
                    Distro::Arch { .. } => "Install Hyprland via: sudo pacman -S hyprland".to_string(),
                    Distro::Fedora { .. } => {
                        "Hyprland on Fedora requires user-consented COPR (solopasha/hyprland) — see https://wiki.hypr.land/Getting-Started/Installation/".to_string()
                    }
                    Distro::Debian { version_major } if *version_major >= 13 => {
                        "Install Hyprland via: sudo apt-get install hyprland".to_string()
                    }
                    _ => "Install Hyprland following https://wiki.hypr.land/Getting-Started/Installation/".to_string(),
                },
            }
        },
    });

    // 2. Kitty (mandatory core host terminal)
    let kitty_ver = capture_first_line("kitty", &["--version"]);
    checks.push(DependencyCheck {
        name: "kitty".to_string(),
        required: true,
        version: kitty_ver.clone(),
        status: if kitty_ver.is_some() {
            DepStatus::Installed
        } else {
            native_or_manual(distro, "kitty")
        },
    });

    // 3. Optional enabled visualizers
    for &comp in components {
        match comp {
            ComponentId::Clock => {}
            ComponentId::Fastfetch => {
                let ver = capture_first_line("fastfetch", &["--version"]);
                let status = if ver.is_some() {
                    DepStatus::Installed
                } else {
                    match distro {
                        Distro::Debian { version_major } if *version_major < 13 => {
                            DepStatus::MissingManual {
                                guidance: "fastfetch is absent from Debian 12 repos; download official .deb from https://github.com/fastfetch-cli/fastfetch/releases or omit fastfetch".to_string(),
                            }
                        }
                        Distro::Ubuntu { version } if version.starts_with("24.04") => {
                            DepStatus::MissingManual {
                                guidance: "fastfetch is absent from Ubuntu 24.04 universe; download official .deb from https://github.com/fastfetch-cli/fastfetch/releases or omit fastfetch".to_string(),
                            }
                        }
                        _ => native_or_manual(distro, "fastfetch"),
                    }
                };
                checks.push(DependencyCheck {
                    name: "fastfetch".to_string(),
                    required: false,
                    version: ver,
                    status,
                });
            }
            ComponentId::Cava => {
                let ver = capture_first_line("cava", &["-v"]);
                checks.push(DependencyCheck {
                    name: "cava".to_string(),
                    required: false,
                    version: ver.clone(),
                    status: if ver.is_some() {
                        DepStatus::Installed
                    } else {
                        native_or_manual(distro, "cava")
                    },
                });
            }
            ComponentId::Matrix => {
                let ver = capture_first_line("cmatrix", &["-V"]);
                checks.push(DependencyCheck {
                    name: "cmatrix".to_string(),
                    required: false,
                    version: ver.clone(),
                    status: if ver.is_some() {
                        DepStatus::Installed
                    } else {
                        native_or_manual(distro, "cmatrix")
                    },
                });
            }
            ComponentId::Pipes => {
                let is_exec = |p: &Path| {
                    p.is_file()
                        && fs::metadata(p).is_ok_and(|m| (m.permissions().mode() & 0o111) != 0)
                };
                let pipes_found = find_executable("pipes.sh")
                    .or_else(|| find_executable("pipes"))
                    .or_else(|| {
                        std::env::var_os("HOME")
                            .map(std::path::PathBuf::from)
                            .and_then(|h| {
                                [h.join(".local/bin/pipes.sh"), h.join(".local/bin/pipes")]
                                    .into_iter()
                                    .find(|p| is_exec(p))
                            })
                    })
                    .or_else(|| {
                        let p = Path::new("/usr/games/pipes");
                        is_exec(p).then(|| p.to_path_buf())
                    });
                let ver = pipes_found
                    .as_deref()
                    .and_then(|p| capture_first_line(&p.display().to_string(), &["-v"]));
                let status = if pipes_found.is_some() {
                    DepStatus::Installed
                } else {
                    match distro {
                        Distro::Debian { .. } | Distro::Ubuntu { .. } => DepStatus::MissingNative {
                            package: "pipes-sh".to_string(),
                        },
                        Distro::Arch { .. } => DepStatus::MissingManual {
                            guidance: "pipes.sh is AUR-only on Arch (e.g. `paru -S pipes.sh`), or install pinned MIT v1.3.0 rootless via installer, or disable `pipes` in config.toml".to_string(),
                        },
                        Distro::Fedora { .. } | Distro::Unsupported { .. } => {
                            DepStatus::MissingManual {
                                guidance: "pipes.sh is absent from base repos; install pinned MIT v1.3.0 from https://github.com/pipeseroni/pipes.sh or disable `pipes` in config.toml".to_string(),
                            }
                        }
                    }
                };
                checks.push(DependencyCheck {
                    name: "pipes.sh".to_string(),
                    required: false,
                    version: ver.or_else(|| pipes_found.map(|p| p.display().to_string())),
                    status,
                });
            }
        }
    }

    // 4. Optional Nerd Font check (graceful ASCII fallback if missing)
    let has_nerd_font = Command::new("fc-list")
        .args([":", "family"])
        .output()
        .is_ok_and(|out| {
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .any(|l| l.to_ascii_lowercase().contains("nerd font"))
        });
    checks.push(DependencyCheck {
        name: "nerd-font".to_string(),
        required: false,
        version: has_nerd_font.then(|| "installed".to_string()),
        status: if has_nerd_font {
            DepStatus::Installed
        } else {
            match distro {
                Distro::Arch { .. } => DepStatus::MissingNative {
                    package: "ttf-jetbrains-mono-nerd".to_string(),
                },
                _ => DepStatus::MissingManual {
                    guidance: "Optional: install JetBrainsMono Nerd Font, or Showcase will automatically use crisp ASCII icon fallback".to_string(),
                },
            }
        },
    });

    checks
}

fn native_or_manual(distro: &Distro, pkg: &str) -> DepStatus {
    match distro {
        Distro::Arch { .. }
        | Distro::Fedora { .. }
        | Distro::Debian { .. }
        | Distro::Ubuntu { .. } => DepStatus::MissingNative {
            package: pkg.to_string(),
        },
        Distro::Unsupported { id, .. } => DepStatus::MissingManual {
            guidance: format!(
                "Unsupported distro '{id}'; install '{pkg}' via your system package manager"
            ),
        },
    }
}

fn capture_first_line(bin: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(bin).args(args).output().ok()?;
    let combined = if out.stdout.is_empty() {
        String::from_utf8_lossy(&out.stderr).into_owned()
    } else {
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    combined
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(ToString::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_supported_and_unsupported_os_release_files() {
        assert_eq!(
            Distro::parse_os_release("ID=arch\nNAME=\"Arch Linux\"\n"),
            Distro::Arch {
                id: "arch".to_string()
            }
        );
        assert_eq!(
            Distro::parse_os_release("ID=fedora\nVERSION_ID=41\n"),
            Distro::Fedora {
                version: "41".to_string()
            }
        );
        assert_eq!(
            Distro::parse_os_release("ID=debian\nVERSION_ID=\"12\"\n"),
            Distro::Debian { version_major: 12 }
        );
        assert_eq!(
            Distro::parse_os_release("ID=debian\nVERSION_ID=\"13\"\n"),
            Distro::Debian { version_major: 13 }
        );
        assert_eq!(
            Distro::parse_os_release("ID=ubuntu\nVERSION_ID=\"24.04\"\n"),
            Distro::Ubuntu {
                version: "24.04".to_string()
            }
        );
        assert_eq!(
            Distro::parse_os_release("ID=gentoo\nVERSION_ID=\"2.17\"\n"),
            Distro::Unsupported {
                id: "gentoo".to_string(),
                version: "2.17".to_string()
            }
        );
    }

    #[test]
    fn builds_native_package_commands_without_third_party_repos() {
        let arch = Distro::Arch {
            id: "arch".to_string(),
        };
        assert_eq!(
            arch.install_command(&["kitty".to_string(), "cava".to_string()]),
            Some(vec![
                "sudo".to_string(),
                "pacman".to_string(),
                "-S".to_string(),
                "--needed".to_string(),
                "kitty".to_string(),
                "cava".to_string(),
            ])
        );

        let unsup = Distro::Unsupported {
            id: "nixos".to_string(),
            version: "25.05".to_string(),
        };
        assert!(unsup.install_command(&["kitty".to_string()]).is_none());
    }
}
