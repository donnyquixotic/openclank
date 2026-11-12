use super::*;
use clap::Parser as _;

#[test]
fn recovery_requires_both_terminal_streams() {
    for (input, output, accepted) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (true, true, true),
    ] {
        let streams = Streams { input, output };
        assert_eq!(terminal(streams), accepted);
        if !accepted {
            assert_eq!(main(Choice::Continue, streams), ExitCode::FAILURE);
        }
    }
}

#[test]
fn invalid_ids_have_a_fixed_cause_and_never_select_a_path_or_directory() {
    let redactor = Arc::new(Redactor::new());
    let mut ids: Vec<std::ffi::OsString> = [
        "../outside",
        "fixture-key-0123456789",
        "019a6d0e-7c00-4000-8000-000000000001",
        "019a6d0e-7c00-7000-0000-000000000001",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        ids.push(std::ffi::OsString::from_vec(vec![0xff]));
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt as _;
        ids.push(std::ffi::OsString::from_wide(&[0xd800]));
    }
    for raw in ids {
        let cli = crate::Cli::try_parse_from([
            std::ffi::OsString::from("oclank"),
            std::ffi::OsString::from("--resume"),
            raw,
        ])
        .unwrap();
        let mut input = io::Cursor::new("d\n");
        let mut output = Vec::new();
        let error = run(
            cli.recovery().unwrap(),
            Path::new("unused"),
            &redactor,
            || panic!("explicit recovery never needs the current directory"),
            &mut input,
            &mut output,
        )
        .unwrap_err();
        assert!(matches!(error, Error::InvalidId));
        assert_eq!(
            error.to_string(),
            "invalid session id: expected a UUID version 7"
        );
        assert_eq!(input.position(), 0);
        assert_eq!(output, Vec::<u8>::new());
    }
}
