//! Behavior of the `oclank` command line.

// The crate only compiles as a test, and the attribute lets the test
// exemptions for `unwrap`, `expect` and `panic` apply to the helpers too.
#![cfg(test)]

use std::process::{Command, Output};

fn oclank(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oclank"))
        .args(args)
        .output()
        .expect("the oclank binary runs")
}

#[test]
fn version_reports_the_crate_version() {
    let output = oclank(&["--version"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        stdout.trim_end(),
        concat!("oclank ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_is_pinned() {
    let output = oclank(&["--help"]);
    assert!(output.status.success());
    insta::assert_snapshot!(String::from_utf8(output.stdout).unwrap());
}

#[test]
fn no_arguments_fails_with_a_message() {
    let output = oclank(&[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(stderr.trim_end(), "oclank: this build starts no session");
}
