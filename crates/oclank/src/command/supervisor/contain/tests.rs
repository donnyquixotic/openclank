use std::cell::Cell;

use nix::unistd::getpid;

use super::*;

mod discovery;
mod native;

#[test]
fn signal_targets_reject_zero_and_negative_pids() {
    for raw in [0, -1, -7] {
        assert_eq!(signal_target(Pid::from_raw(raw)), Err(Errno::EINVAL));
    }
}
