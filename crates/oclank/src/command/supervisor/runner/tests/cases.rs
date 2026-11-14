use super::*;

pub(super) fn script(mode: &str, root: &Path) -> String {
    let read = "while IFS= read -r line; do :; done\nexec 0</dev/null 2>&3 3>&-\n";
    let ready = root
        .join("helper-ready")
        .to_str()
        .unwrap()
        .replace('\'', "'\\''");
    let body = match mode {
        "spec-failure" => "exec 0</dev/null\ntrap '' TERM\n/bin/sleep 10\n".to_owned(),
        "delivery-cancel" | "delivery-timeout" | "reap-expired" => {
            format!("trap '' TERM\n: > '{ready}'\n/bin/sleep 10\n")
        }
        "early-launch-error" | "launch-unknown" | "early-launch-unknown" => {
            "printf '\\011\\002\\000\\000\\000' >&2\nexit 1\n".to_owned()
        }
        "launch-malformed" => "printf '\\011\\000\\000\\000\\000' >&2\nexit 1\n".to_owned(),
        "report-failure" => {
            let release = root.join("out-go").to_str().unwrap().replace('\'', "'\\''");
            let produced = root
                .join("out-produced")
                .to_str()
                .unwrap()
                .replace('\'', "'\\''");
            format!(
                r#"{read}trap '' TERM
remaining=1000
while [ ! -e '{release}' ]; do
    remaining=$((remaining-1))
    [ "$remaining" -gt 0 ] || exit 99
    /bin/sleep 0.01
done
: > '{produced}'
printf out
/bin/sleep 10
"#
            )
        }
        "report-unknown" => format!("{read}/bin/sleep 10 &\nexit 7\n"),
        "expired-writable" => format!("{read}exit 0\n"),
        "running-cancel"
        | "running-timeout"
        | "cancel-then-timeout"
        | "timeout-then-cancel"
        | "executed-before-cancel"
        | "executed-before-timeout" => {
            format!("{read}trap '' TERM\n: > '{ready}'\n/bin/sleep 10\n")
        }
        "stalled-report" => format!("{read}: > '{ready}'\nprintf '%040000d' 0\n"),
        "stalled-report-cancel" => {
            format!("{read}trap 'exit 0' TERM\n: > '{ready}'\nprintf '%040000d' 0\n/bin/sleep 10\n")
        }
        "slow-streams" => {
            format!("{read}(printf '%0262144d' 0) &\nprintf '%0262144d' 1 >&2\nwait\n")
        }
        "source-failure" | "launch-failure" | "control-failure" => {
            format!("{read}printf err >&2\nexit 7\n")
        }
        _ => panic!("unknown native fault mode"),
    };
    format!("#!/bin/sh\n{body}")
}

pub(super) fn prepare(runner: &mut Runner, mode: &str, root: &Path) {
    match mode {
        "source-failure" => {
            runner.owner.process_mut().stdout = crate::command::supervisor::io::Stream::new(
                File::create(root.join("write-only")).unwrap(),
            );
        }
        "launch-failure" => {
            runner.owner.process_mut().launch =
                launch::Launch::new(File::create(root.join("bad-launch")).unwrap());
        }
        "control-failure" => {
            nix::unistd::close(3).unwrap();
        }
        "delivery-cancel" | "delivery-timeout" => {
            runner.owner.process_mut().deliver().unwrap();
            assert!(runner.owner.process_mut().input.is_some());
            assert_eq!(
                nix::unistd::getpgid(Some(Pid::from_raw(
                    i32::try_from(runner.owner.process_mut().child.id()).unwrap()
                )))
                .unwrap()
                .as_raw(),
                i32::try_from(runner.owner.process_mut().child.id()).unwrap()
            );
            helper_ready(root);
            fs::write(root.join("ready"), b"partial spec remains").unwrap();
        }
        "running-cancel"
        | "running-timeout"
        | "cancel-then-timeout"
        | "timeout-then-cancel"
        | "stalled-report"
        | "stalled-report-cancel" => {
            runner.owner.process_mut().deliver().unwrap();
            helper_ready(root);
            let millis = match mode {
                "running-timeout" | "cancel-then-timeout" => 500,
                "timeout-then-cancel" => 100,
                _ => 10000,
            };
            runner.deadline = Instant::now() + Duration::from_millis(millis);
        }
        "executed-before-cancel" | "executed-before-timeout" => {
            runner.owner.process_mut().deliver().unwrap();
            helper_ready(root);
            assert!(matches!(runner.phase, Phase::Launching));
            runner
                .stop(if mode == "executed-before-cancel" {
                    Completion::Cancelled
                } else {
                    Completion::TimedOut
                })
                .unwrap();
        }
        "reap-expired" => {
            let base = Instant::now().checked_sub(Duration::from_secs(8)).unwrap();
            runner.owner.stop(base).unwrap();
            runner
                .owner
                .advance_stop(base + Duration::from_secs(5))
                .unwrap();
        }
        "expired-writable" => expired_writable(runner),
        "spec-failure"
        | "report-failure"
        | "report-unknown"
        | "early-launch-error"
        | "launch-malformed"
        | "launch-unknown"
        | "early-launch-unknown"
        | "slow-streams" => {}
        _ => panic!("unknown native fault mode"),
    }
}

fn expired_writable(runner: &mut Runner) {
    runner.owner.process_mut().deliver().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while runner.owner.status().is_none() {
        runner.owner.poll_wait().unwrap();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    runner.poll_launch().unwrap();
    runner.reports.poll().unwrap();
    assert!(runner.reports.empty());
    let contained = runner.owner.contain(&mut contain::contain_descendants);
    assert_eq!(contained, Some(Ok(())));
    runner.poll_streams().unwrap();
    runner.terminal(contained).unwrap();
    assert!(matches!(runner.phase, Phase::Terminal));
    assert!(!runner.reports.empty());
    runner.drain_deadline = Some(
        Instant::now()
            .checked_sub(Duration::from_millis(1))
            .unwrap(),
    );
}

fn helper_ready(root: &Path) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !root.join("helper-ready").exists() {
        assert!(Instant::now() < deadline, "helper readiness");
        std::thread::sleep(Duration::from_millis(1));
    }
}
