use std::io;

use nix::sys::wait::WaitStatus;

use super::*;

pub(super) fn case(root: &Path, executable: &Path, mode: &str) {
    let (writer, layout) = writer(root);
    let context = writer.capture_context();
    fs::write(root.join("secret"), KEY).unwrap();
    let mut spec = spec(root, "cat secret; printf side >&2; exit 7", 10000);
    if mode == "unreaped-launch" {
        spec.lookup = "/missing-native-client-target".into();
    }
    if mode == "unreaped-lost" {
        spec.engine_pid = 0;
    }
    let stop = stop(10000);
    let mut process = launch::spawn(executable, &spec, &stop).unwrap();
    let pid = Pid::from_raw(i32::try_from(process.pid).unwrap());
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        assert!(Instant::now() < deadline, "finite supervisor did not exit");
        process.deliver().unwrap();
        match waitpid(pid, Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::StillAlive) | Err(Errno::EINTR) => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(WaitStatus::Exited(observed, _)) => {
                assert_eq!(observed, pid);
                break;
            }
            other => panic!("unexpected native wait: {other:?}"),
        }
    }
    // An independent waiter consumed the real exit; Child::try_wait must now obtain kernel ECHILD.
    let mut started = 0;
    let result =
        pump::Pump::new(process, capture::Streams::new(&context).unwrap()).drive(&stop, |_, _| {
            started += 1;
            true
        });
    let expected = io::Error::from(Errno::ECHILD).kind();
    assert!(matches!(result, Err(Failure::Wait(kind)) if kind == expected));
    assert_eq!(started, u8::from(mode == "unreaped-report"));
    assert_eq!(fs::read_dir(layout.payloads()).unwrap().count(), 0);
}
