//! Resuming needs a terminal, and refuses a redirected invocation before
//! creating any configuration or session.

#![cfg(test)]

use std::process::{Command, Stdio};

#[test]
fn redirected_resume_refuses_before_setup_or_record_writes() {
    let root = std::env::var_os("OPENCLANK_TEST_TMPDIR")
        .map_or_else(std::env::temp_dir, Into::into)
        .join(format!(
            "openclank-resume-{}",
            openclank_core::record::SessionId::generate()
        ));
    for args in [
        vec!["--resume", "019a6d0e-7c00-7000-8000-000000000001"],
        vec!["--continue"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_openclank"))
            .env_clear()
            .env("HOME", &root)
            .env("OPENCLANK_CONFIG_DIR", root.join("config"))
            .env("OPENCLANK_DATA_DIR", root.join("data"))
            .env("OPENCLANK_NO_KEYCHAIN", "1")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(output.stdout, Vec::<u8>::new());
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "openclank: the interactive session needs a terminal; use `openclank exec`\n"
        );
        assert!(!root.exists());
    }
}
