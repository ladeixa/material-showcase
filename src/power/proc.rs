use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use rustix::fs::{flock, FlockOperation};
use rustix::process::{kill_process, kill_process_group, Pid, Signal};

use crate::error::{Result, ShowcaseError};

/// Exclusive non-blocking advisory lock (`flock`) guarding a Showcase runtime instance.
/// Automatically released by the kernel on clean drop OR sudden crash (`SIGKILL`).
pub struct InstanceLock {
    _file: File,
    pub path: PathBuf,
}

impl InstanceLock {
    pub fn try_acquire(lock_path: &Path) -> Result<Option<Self>> {
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .mode(0o600)
            .open(lock_path)?;

        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Some(Self {
                _file: file,
                path: lock_path.to_path_buf(),
            })),
            Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
            Err(err) => Err(ShowcaseError::Power(format!(
                "flock failed on {}: {err}",
                lock_path.display()
            ))),
        }
    }

    /// Check if another live process currently holds `lock_path`.
    #[must_use]
    pub fn is_locked(lock_path: &Path) -> bool {
        if !lock_path.exists() {
            return false;
        }
        match Self::try_acquire(lock_path) {
            Ok(Some(_guard)) => false,
            Ok(None) => true,
            Err(_) => false,
        }
    }
}

/// Collect `{pid -> cmdline}` for the given root PIDs and all recursive descendants via `/proc`.
#[must_use]
pub fn collect_process_tree(roots: &[u32]) -> HashMap<u32, String> {
    if roots.is_empty() {
        return HashMap::new();
    }

    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut cmdlines: HashMap<u32, String> = HashMap::new();

    let Ok(entries) = fs::read_dir("/proc") else {
        return HashMap::new();
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Ok(pid) = name.to_string_lossy().parse::<u32>() else {
            continue;
        };
        let stat_path = entry.path().join("stat");
        let cmd_path = entry.path().join("cmdline");
        let Ok(stat_raw) = fs::read_to_string(stat_path) else {
            continue;
        };
        let Some((_, after_comm)) = stat_raw.rsplit_once(')') else {
            continue;
        };
        let mut fields = after_comm.split_whitespace();
        let _state = fields.next();
        let Some(parent_pid) = fields.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let cmd = fs::read(cmd_path).map_or_else(
            |_| String::new(),
            |bytes| {
                String::from_utf8_lossy(
                    &bytes
                        .into_iter()
                        .map(|b| if b == 0 { b' ' } else { b })
                        .collect::<Vec<u8>>(),
                )
                .trim()
                .to_string()
            },
        );
        children.entry(parent_pid).or_default().push(pid);
        cmdlines.insert(pid, cmd);
    }

    let mut result = HashMap::new();
    let mut stack: Vec<u32> = roots.to_vec();
    let mut seen: HashSet<u32> = HashSet::new();

    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        if let Some(cmd) = cmdlines.get(&pid) {
            result.insert(pid, cmd.clone());
            if let Some(kids) = children.get(&pid) {
                stack.extend(kids.iter().copied());
            }
        }
    }

    result
}

/// Walk `/proc/<pid>/stat` parent links from `start_pid` up to PID 1 (bounded to 32 hops),
/// returning the exact set of ancestor PIDs (excluding `start_pid` itself).
/// Used to prove that the active Hyprland window is strictly the terminal that invoked us.
#[must_use]
pub fn ancestor_pids(start_pid: u32) -> HashSet<u32> {
    let mut ancestors = HashSet::new();
    let mut cur = start_pid;
    for _ in 0..32 {
        let Ok(stat_raw) = fs::read_to_string(format!("/proc/{cur}/stat")) else {
            break;
        };
        let Some((_, after_comm)) = stat_raw.rsplit_once(')') else {
            break;
        };
        let mut fields = after_comm.split_whitespace();
        let _state = fields.next();
        let Some(ppid) = fields.next().and_then(|s| s.parse::<u32>().ok()) else {
            break;
        };
        if ppid <= 1 || !ancestors.insert(ppid) {
            break;
        }
        cur = ppid;
    }
    ancestors
}

/// Check whether raw NUL-delimited `/proc/<pid>/cmdline` bytes contain `tokens` as an
/// exact contiguous argv slice (preventing substring prefix collisions like `alpha` vs `alpha2`).
#[must_use]
pub fn cmdline_matches_argv_sequence(raw_cmdline: &[u8], tokens: &[&str]) -> bool {
    if tokens.is_empty() {
        return false;
    }
    let argv: Vec<String> = raw_cmdline
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect();
    argv.windows(tokens.len())
        .any(|w| w.iter().zip(tokens.iter()).all(|(a, b)| a == b))
}

/// Find running PIDs whose `/proc/<pid>/cmdline` contains the exact contiguous argv token sequence.
#[must_use]
pub fn find_pids_matching_argv_sequence(tokens: &[&str]) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if let Ok(bytes) = fs::read(entry.path().join("cmdline")) {
            if cmdline_matches_argv_sequence(&bytes, tokens) {
                out.push(pid);
            }
        }
    }
    out.sort_unstable();
    out
}

/// Find running PIDs whose `/proc/<pid>/cmdline` contains `needle`.
#[must_use]
pub fn find_pids_matching_cmdline(needle: &str) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if let Ok(bytes) = fs::read(entry.path().join("cmdline")) {
            let replaced: Vec<u8> = bytes
                .into_iter()
                .map(|b| if b == 0 { b' ' } else { b })
                .collect();
            let cmd = String::from_utf8_lossy(&replaced);
            if cmd.contains(needle) {
                out.push(pid);
            }
        }
    }
    out.sort_unstable();
    out
}

/// Find running PIDs whose `/proc/<pid>/environ` contains `env_needle` (used to catch any
/// orphaned showcase `pipes.sh` without touching unrelated user processes).
#[must_use]
pub fn find_pids_matching_env(cmd_needle: &str, env_needle: &[u8]) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return out;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if let Ok(cmd_bytes) = fs::read(entry.path().join("cmdline")) {
            let cmd = String::from_utf8_lossy(&cmd_bytes);
            if !cmd.contains(cmd_needle) {
                continue;
            }
            if let Ok(env_bytes) = fs::read(entry.path().join("environ")) {
                if env_bytes.windows(env_needle.len()).any(|w| w == env_needle) {
                    out.push(pid);
                }
            }
        }
    }
    out.sort_unstable();
    out
}

/// Check if a process is still alive.
#[must_use]
pub fn is_pid_alive(pid: u32) -> bool {
    let Ok(raw) = i32::try_from(pid) else {
        return false;
    };
    let Some(rpid) = Pid::from_raw(raw) else {
        return false;
    };
    rustix::process::test_kill_process(rpid).is_ok()
}

/// Send a POSIX signal to a single PID cleanly (ignores `ESRCH`).
pub fn send_signal(pid: u32, signal: Signal) {
    if let Ok(raw) = i32::try_from(pid) {
        if let Some(rpid) = Pid::from_raw(raw) {
            let _ = kill_process(rpid, signal);
        }
    }
}

/// Send a POSIX signal to an entire process group (`-pgid`).
pub fn send_signal_group(pgid: u32, signal: Signal) {
    if let Ok(raw) = i32::try_from(pgid) {
        if let Some(rpid) = Pid::from_raw(raw) {
            let _ = kill_process_group(rpid, signal);
        }
    }
}

/// Switch Linux scheduling policy reversibly between `SCHED_OTHER` (0) and `SCHED_BATCH` (3).
/// Unlike `renice(+15)` which Linux forbids unprivileged users (`RLIMIT_NICE=0`) from reversing,
/// `SCHED_BATCH` <-> `SCHED_OTHER` is 100% reversible without root.
#[allow(unsafe_code)]
pub fn set_scheduling_policy<I>(pids: I, powersave: bool) -> usize
where
    I: IntoIterator<Item = u32>,
{
    let policy = if powersave {
        libc::SCHED_BATCH
    } else {
        libc::SCHED_OTHER
    };
    let param = libc::sched_param { sched_priority: 0 };
    let mut updated = 0;

    for pid in pids {
        let Ok(raw_pid) = libc::pid_t::try_from(pid) else {
            continue;
        };
        // SAFETY: `param` is a valid initialized `libc::sched_param` struct and `policy` is a
        // valid Linux scheduling policy (`SCHED_OTHER` or `SCHED_BATCH`) with priority 0.
        let rc = unsafe { libc::sched_setscheduler(raw_pid, policy, &raw const param) };
        if rc == 0 {
            updated += 1;
        }
    }
    updated
}

/// Read the current Linux scheduling policy of `pid` (used in tests & diagnostics).
#[must_use]
#[allow(unsafe_code)]
pub fn get_scheduling_policy(pid: u32) -> Option<i32> {
    let raw_pid = libc::pid_t::try_from(pid).ok()?;
    // SAFETY: `sched_getscheduler` is a read-only syscall on a valid `pid_t`.
    let rc = unsafe { libc::sched_getscheduler(raw_pid) };
    if rc >= 0 {
        Some(rc)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn flock_instance_lock_prevents_concurrent_acquisition() {
        let dir = tempdir().unwrap();
        let lock_path = dir.path().join("daemon.lock");

        let guard = InstanceLock::try_acquire(&lock_path)
            .unwrap()
            .expect("first acquire should succeed");
        assert!(InstanceLock::is_locked(&lock_path));
        assert!(InstanceLock::try_acquire(&lock_path).unwrap().is_none());

        drop(guard);
        assert!(!InstanceLock::is_locked(&lock_path));
        assert!(InstanceLock::try_acquire(&lock_path).unwrap().is_some());
    }

    #[test]
    fn sched_batch_to_sched_other_is_reversible_unprivileged() {
        let me = std::process::id();
        assert_eq!(set_scheduling_policy([me], true), 1);
        assert_eq!(get_scheduling_policy(me), Some(libc::SCHED_BATCH));
        assert_eq!(set_scheduling_policy([me], false), 1);
        assert_eq!(get_scheduling_policy(me), Some(libc::SCHED_OTHER));
    }
}
