use std::cell::Cell;

use super::*;

#[test]
fn bootstrap_failures_before_and_during_duplication_report_on_initial_stderr() {
    for before_duplication in [true, false] {
        let duplicated = Cell::new(false);
        let executed = Cell::new(false);
        let writer = bootstrap(
            || {
                if before_duplication {
                    Err(io::Error::from_raw_os_error(Errno::EACCES as i32))
                } else {
                    Ok(())
                }
            },
            || {
                duplicated.set(true);
                Err(io::Error::from_raw_os_error(Errno::EMFILE as i32))
            },
        );
        let mut fallback = Vec::new();
        let code = finish(writer, &mut fallback, || {
            executed.set(true);
            Err(Failure::new(Step::Exec, Errno::ENOENT))
        });
        assert_eq!(code, ExitCode::FAILURE);
        assert_eq!(
            fallback,
            if before_duplication {
                [1, 13, 0, 0, 0]
            } else {
                [2, 24, 0, 0, 0]
            }
        );
        assert_eq!(duplicated.get(), !before_duplication);
        assert!(!executed.get());
    }
}

#[test]
fn failures_after_duplication_use_only_the_owned_launch_pipe() {
    let root = crate::fixture::Scratch::created("helper-launch-error");
    let path = root.join("launch");
    let writer = File::create(&path).unwrap();
    let mut fallback = Vec::new();
    let code = finish(Ok(writer), &mut fallback, || {
        Err(Failure::new(Step::Exec, Errno::ENOEXEC))
    });
    assert_eq!(code, ExitCode::FAILURE);
    assert_eq!(fs::read(path).unwrap(), [9, 8, 0, 0, 0]);
    assert_eq!(fallback, [] as [u8; 0]);
}

#[test]
fn failed_launch_report_write_has_an_unsuccessful_exit() {
    struct Closed;
    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let code = Failure::new(Step::Descriptors, Errno::EIO).write(&mut Closed);
    assert_eq!(code, ExitCode::from(2));
}
