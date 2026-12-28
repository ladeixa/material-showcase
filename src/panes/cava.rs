use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use rustix::process::{set_parent_process_death_signal, Signal};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM, SIGUSR1, SIGUSR2};

use crate::error::{Result, ShowcaseError};
use crate::power::proc::{collect_process_tree, send_signal};

/// Supervise external `cava -p <cava_conf>` inside Kitty's foreground PTY process group,
/// forwarding `SIGUSR1` (framerate reload) and `SIGUSR2` (color reload) from the unified daemon.
///
/// Important: Do NOT call `setpgid(0, 0)` on the child — doing so moves `cava` out of Kitty's
/// foreground PTY process group and causes the Linux kernel to immediately suspend it (`Tl`)
/// with `SIGTTIN`/`SIGTTOU` before it draws a single frame. Instead, keep `cava` in Kitty's
/// foreground group and use `PR_SET_PDEATHSIG(SIGKILL)` + parent-death termination for zero orphans.
#[allow(unsafe_code)]
pub fn run_cava_pane(cava_conf: &Path) -> Result<()> {
    let _ = set_parent_process_death_signal(Some(Signal::TERM));

    let stop_flag = Arc::new(AtomicBool::new(false));
    let usr1_flag = Arc::new(AtomicBool::new(false));
    let usr2_flag = Arc::new(AtomicBool::new(false));
    let _ = signal_hook::flag::register(SIGTERM, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGINT, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGHUP, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGUSR1, Arc::clone(&usr1_flag));
    let _ = signal_hook::flag::register(SIGUSR2, Arc::clone(&usr2_flag));

    let mut cmd = Command::new("cava");
    cmd.arg("-p").arg(cava_conf);

    // SAFETY: `pre_exec` runs post-fork/pre-exec with a single async-signal-safe `prctl` syscall,
    // invoked from a strictly single-threaded supervisor process.
    unsafe {
        cmd.pre_exec(|| {
            set_parent_process_death_signal(Some(Signal::KILL))
                .map_err(|e| std::io::Error::from_raw_os_error(e.raw_os_error()))?;
            Ok(())
        });
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| ShowcaseError::Process(format!("failed to spawn cava: {e}")))?;
    let child_pid = child.id();

    loop {
        if stop_flag.load(Ordering::Relaxed) {
            terminate_subtree(&mut child, child_pid);
            return Ok(());
        }
        if usr1_flag.swap(false, Ordering::Relaxed) {
            send_signal(child_pid, Signal::USR1);
        }
        if usr2_flag.swap(false, Ordering::Relaxed) {
            send_signal(child_pid, Signal::USR2);
        }
        match child.try_wait() {
            Ok(Some(_status)) => return Ok(()),
            Ok(None) => thread::sleep(Duration::from_millis(40)),
            Err(e) => return Err(ShowcaseError::Process(format!("cava wait error: {e}"))),
        }
    }
}

fn terminate_subtree(child: &mut std::process::Child, root_pid: u32) {
    let pids: Vec<u32> = collect_process_tree(&[root_pid]).into_keys().collect();
    for &pid in &pids {
        send_signal(pid, Signal::TERM);
    }
    send_signal(root_pid, Signal::TERM);
    for _ in 0..8 {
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
