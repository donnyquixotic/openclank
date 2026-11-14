use std::io;

use crate::command::supervisor::{ChildDisposition, install_child_disposition};

use super::*;

pub(super) fn case(root: &Path, executable: &Path, mode: &str) {
    let (writer, _) = writer(root);
    let context = writer.capture_context();
    let disposition = if mode == "ignored-chld" {
        ChildDisposition::Ignored
    } else {
        ChildDisposition::NoChildWait
    };
    install_child_disposition(disposition).unwrap();
    let mut proof = Command::new("/bin/true")
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let expected = io::Error::from(Errno::ECHILD).kind();
    assert_eq!(proof.wait().unwrap_err().kind(), expected);
    let result = run(
        executable,
        &spec(root, "printf out; exit 7", 10000),
        &context,
        &stop(10000),
        |_, _| true,
    )
    .unwrap();
    let (account, stdout, _, _) = result.into_parts();
    let Account::Report { report, .. } = account else {
        panic!("waitable native report missing");
    };
    assert_eq!(report.exit, Exit::Code(7));
    assert_eq!(report.ownership, Ownership::Known);
    assert_eq!(stdout.unwrap().info().inline.text, "out");
}
