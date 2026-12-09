//! Process-group signaling and PID-reserving waits.

use std::process::Child;

use rustix::io::retry_on_intr;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

/// Waits until `child` has exited without reaping it (`WNOWAIT`), keeping its
/// PID reserved so concurrent signal handlers cannot signal a reused PID
/// before locks are updated and [`Child::wait`] reaps the process.
///
/// # Errors
///
/// Returns the underlying `waitid` error if waiting fails.
pub fn wait_exited_nowait(child: &Child) -> rustix::io::Result<()> {
    retry_on_intr(|| {
        waitid(
            WaitId::Pid(Pid::from_child(child)),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        )
    })
    .map(drop)
}

/// Sends `signal` to process group `group`, ignoring errors such as an
/// already-exited group.
pub fn kill_group(group: Pid, signal: Signal) {
    let _ = kill_process_group(group, signal);
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn wait_exited_nowait_keeps_child_reapable() {
        let mut child = Command::new("true").spawn().unwrap();
        wait_exited_nowait(&child).unwrap();
        let status = child.wait().unwrap();
        assert!(status.success());
    }
}
