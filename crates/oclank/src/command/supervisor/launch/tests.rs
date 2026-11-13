use std::io::Write as _;

use super::*;

fn reader() -> (Launch, File) {
    let (reader, writer) = nix::unistd::pipe2(OFlag::O_CLOEXEC | OFlag::O_NONBLOCK).unwrap();
    (
        Launch {
            input: Some(File::from(reader)),
            bytes: [0; 6],
            used: 0,
        },
        File::from(writer),
    )
}

#[test]
fn helper_failure_keeps_fragmented_bytes_across_would_block_until_eof() {
    let (mut launch, mut writer) = reader();
    writer.write_all(&[9, 2]).unwrap();
    assert!(launch.poll().unwrap().is_none());
    assert_eq!(launch.used, 2);
    assert!(launch.poll().unwrap().is_none());
    assert_eq!(launch.used, 2);
    writer.write_all(&[0, 0, 0]).unwrap();
    drop(writer);
    assert!(launch.poll().unwrap().is_none());
    let Launched::Failed(error) = finish(&mut launch).unwrap() else {
        panic!("missing failure");
    };
    assert_eq!(error, LaunchError { step: 9, errno: 2 });
}

#[test]
fn only_clean_empty_eof_is_launch_success_and_malformed_responses_are_lost() {
    let (mut launch, writer) = reader();
    drop(writer);
    assert!(matches!(finish(&mut launch).unwrap(), Launched::Executed));
    for bytes in [
        &[9][..],
        &[9, 2, 0],
        &[9, 2, 0, 0, 0, 0],
        &[0, 2, 0, 0, 0],
        &[11, 2, 0, 0, 0],
        &[9, 0, 0, 0, 0],
        &[9, 255, 255, 255, 255],
    ] {
        let (mut launch, mut writer) = reader();
        writer.write_all(bytes).unwrap();
        drop(writer);
        let result = finish(&mut launch);
        assert!(
            matches!(result, Err(Cause::Protocol(Protocol::Launch))),
            "response length {}",
            bytes.len()
        );
    }
}

mod native;

fn finish(launch: &mut Launch) -> Result<Launched, Cause> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        if let Some(result) = launch.poll()? {
            return Ok(result);
        }
        assert!(std::time::Instant::now() < deadline, "launch EOF deadline");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn launch_failure_preserves_each_valid_step_and_errno() {
    for step in 1..=10 {
        let (mut launch, mut writer) = reader();
        writer.write_all(&[step, 4, 3, 2, 1]).unwrap();
        drop(writer);
        let Launched::Failed(error) = finish(&mut launch).unwrap() else {
            panic!("missing launch failure for step {step}");
        };
        assert_eq!(
            error,
            LaunchError {
                step,
                errno: 0x0102_0304
            }
        );
    }
}
