use super::*;
use oclank_core::record::SessionId;

fn id() -> SessionId {
    serde_json::from_str("\"019a6d0e-7c00-7000-8000-000000000001\"").unwrap()
}

struct Notice {
    fail: bool,
    attempts: usize,
    bytes: Vec<u8>,
}

impl Write for Notice {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.attempts += 1;
        if self.fail {
            return Err(io::Error::other("notice"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn fatal_notice_is_attempted_before_terminal_and_notice_failures_are_selected() {
    for terminal_failed in [false, true] {
        for notice_failed in [false, true] {
            let mut notice = Notice {
                fail: notice_failed,
                attempts: 0,
                bytes: Vec::new(),
            };
            let shown = if terminal_failed {
                Err(io::Error::other("terminal"))
            } else {
                Ok(())
            };
            let result = run(
                Err(SessionError::SupervisorHalt(id())),
                shown,
                &Redactor::new(),
                &mut notice,
            );
            assert_eq!(notice.attempts, 1);
            if terminal_failed {
                assert!(
                    matches!(result,Err(InteractiveError::Terminal(error)) if error.to_string()=="terminal")
                );
            } else if notice_failed {
                assert!(
                    matches!(result,Err(InteractiveError::Output(error)) if error.to_string()=="notice")
                );
            } else {
                assert_eq!(result.unwrap(), 3);
                assert_eq!(
                    notice.bytes,
                    report::needs_reopen_line(id(), &Redactor::new()).as_bytes()
                );
            }
        }
    }
}

#[test]
fn ordinary_terminal_precedence_and_completion_remain_unchanged() {
    for ended in [
        Ok(RunCompletion::Completed(None)),
        Ok(RunCompletion::NeedsReopen(id())),
        Err(SessionError::NoInput),
    ] {
        let mut notice = Vec::new();
        assert!(matches!(
            run(
                ended,
                Err(io::Error::other("terminal")),
                &Redactor::new(),
                &mut notice
            ),
            Err(InteractiveError::Terminal(_))
        ));
        assert_eq!(notice, Vec::<u8>::new());
    }
    assert_eq!(
        run(
            Ok(RunCompletion::Completed(None)),
            Ok(()),
            &Redactor::new(),
            &mut Vec::new()
        )
        .unwrap(),
        0
    );
    let error = run(
        Err(SessionError::NoInput),
        Ok(()),
        &Redactor::new(),
        &mut Vec::new(),
    );
    assert!(matches!(
        error,
        Err(InteractiveError::Session(SessionError::NoInput))
    ));
}
