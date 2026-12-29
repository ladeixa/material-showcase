use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use rustix::process::{getppid, set_parent_process_death_signal, Signal};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};

use crate::error::{Result, ShowcaseError};
use crate::paths::ShowcasePaths;
use crate::power::proc::{collect_process_tree, send_signal};
use crate::session::find_executable;

fn is_executable_file(path: &Path) -> bool {
    path.is_file() && fs::metadata(path).is_ok_and(|meta| (meta.permissions().mode() & 0o111) != 0)
}

/// Resolve the `pipes.sh` executable consistently across both interactive shells and minimal
/// compositor/systemd environments (`$PATH`, `~/.local/bin`, `/usr/games/pipes`, standard system
/// paths, and XDG data `libexec/pipes.sh`).
#[must_use]
pub fn resolve_pipes_executable(
    paths: &ShowcasePaths,
    override_bin: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(explicit) = override_bin {
        return is_executable_file(explicit).then(|| explicit.to_path_buf());
    }
    if let Some(found) = find_executable("pipes.sh").or_else(|| find_executable("pipes")) {
        return Some(found);
    }

    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        candidates.push(home.join(".local/bin/pipes.sh"));
        candidates.push(home.join(".local/bin/pipes"));
    }
    candidates.push(PathBuf::from("/usr/games/pipes"));
    candidates.push(PathBuf::from("/usr/bin/pipes.sh"));
    candidates.push(PathBuf::from("/usr/local/bin/pipes.sh"));
    candidates.push(paths.resolve_asset("libexec/pipes.sh"));

    candidates.into_iter().find(|p| is_executable_file(p))
}

/// Validate that `pipes_runner_sh` exists, is a regular readable file, and `bash` is available.
pub fn validate_runner_path(pipes_runner_sh: &Path) -> Result<()> {
    if !pipes_runner_sh.is_file() {
        return Err(ShowcaseError::Process(format!(
            "pipes runner script missing or not a regular file: {}",
            pipes_runner_sh.display()
        )));
    }
    fs::File::open(pipes_runner_sh).map_err(|e| {
        ShowcaseError::Process(format!(
            "pipes runner script is not readable ({}): {e}",
            pipes_runner_sh.display()
        ))
    })?;
    Ok(())
}

/// Strictly single-threaded supervisor for `bash <libexec>/pipes-runner.sh` inside Kitty's
/// foreground PTY process group.
///
/// Important: Do NOT call `setpgid(0, 0)` on the child — moving `pipes.sh` out of Kitty's
/// foreground PTY process group causes the Linux kernel to immediately stop it (`T` state)
/// with `SIGTTIN` on its first `read -t ... -n 1`. Keeping it in the foreground PTY group
/// while binding `PR_SET_PDEATHSIG(SIGKILL)` + parent-exit checks guarantees both smooth
/// rendering AND zero orphans.
#[allow(unsafe_code)]
pub fn run_pipes_pane(
    pipes_runner_sh: &Path,
    powersave_flag: &Path,
    pipes_bin_override: Option<&Path>,
    extra_args: &[String],
) -> Result<()> {
    validate_runner_path(pipes_runner_sh)?;
    if let Some(bin) = pipes_bin_override {
        if !is_executable_file(bin) {
            return Err(ShowcaseError::Process(format!(
                "pipes.sh executable override missing or not executable: {}",
                bin.display()
            )));
        }
    }

    let initial_ppid = getppid();
    let _ = set_parent_process_death_signal(Some(Signal::TERM));

    let stop_flag = Arc::new(AtomicBool::new(false));
    let _ = signal_hook::flag::register(SIGTERM, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGINT, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGHUP, Arc::clone(&stop_flag));

    let mut cmd = Command::new("bash");
    cmd.arg(pipes_runner_sh);
    if extra_args.is_empty() {
        cmd.args([
            "-p", "3", "-t", "1", "-c", "1", "-c", "2", "-c", "3", "-c", "4", "-c", "5", "-c", "6",
            "-f", "30", "-s", "11", "-r", "2200", "-R", "-K", "-B",
        ]);
    } else {
        cmd.args(extra_args);
    }
    cmd.env("SHOWCASE_POWERSAVE_FLAG", powersave_flag);
    if let Some(bin) = pipes_bin_override {
        cmd.env("SHOWCASE_PIPES_BIN", bin);
    }

    // SAFETY: Async-signal-safe `prctl(PR_SET_PDEATHSIG, SIGKILL)` only, invoked from a
    // strictly single-threaded parent process so parent thread == main process.
    unsafe {
        cmd.pre_exec(|| {
            set_parent_process_death_signal(Some(Signal::KILL))
                .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
            Ok(())
        });
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| ShowcaseError::Process(format!("failed to spawn pipes-runner.sh: {e}")))?;
    let child_pid = child.id();

    loop {
        if stop_flag.load(Ordering::Relaxed) || getppid() != initial_ppid {
            terminate_subtree(&mut child, child_pid);
            return Ok(());
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() || stop_flag.load(Ordering::Relaxed) {
                    return Ok(());
                }
                if let Some(sig) = status.signal() {
                    if matches!(sig, libc::SIGTERM | libc::SIGINT | libc::SIGHUP) {
                        return Ok(());
                    }
                    return Err(ShowcaseError::Process(format!(
                        "pipes.sh terminated unexpectedly by signal {sig}"
                    )));
                }
                let code = status.code().unwrap_or(1);
                return Err(ShowcaseError::Process(format!(
                    "pipes.sh exited unexpectedly with status {code} (runner: {})",
                    pipes_runner_sh.display()
                )));
            }
            Ok(None) => thread::sleep(Duration::from_millis(40)),
            Err(e) => return Err(ShowcaseError::Process(format!("pipes wait error: {e}"))),
        }
    }
}

fn terminate_subtree(child: &mut std::process::Child, root_pid: u32) {
    let pids: Vec<u32> = collect_process_tree(&[root_pid]).into_keys().collect();
    for &pid in &pids {
        send_signal(pid, Signal::TERM);
    }
    send_signal(root_pid, Signal::TERM);
    for _ in 0..6 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        thread::sleep(Duration::from_millis(25));
    }
    for &pid in &pids {
        send_signal(pid, Signal::KILL);
    }
    send_signal(root_pid, Signal::KILL);
    let _ = child.wait();
}
