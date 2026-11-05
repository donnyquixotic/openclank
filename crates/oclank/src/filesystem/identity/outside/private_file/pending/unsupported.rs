use std::fs;

use super::*;
use crate::fixture::Scratch;

#[test]
fn pending_private_file_installation_has_no_unreviewed_platform_fallback() {
    let fixture = Scratch::created("pending-install-unsupported");
    fs::write(fixture.join("pending"), b"original").unwrap();
    let directory = Directory::open(&fixture).unwrap();
    assert!(
        matches!(rename_new(&directory,OsStr::new("pending"),OsStr::new("final")),Err(error) if error.kind()==io::ErrorKind::Unsupported)
    );
    assert_eq!(fs::read(fixture.join("pending")).unwrap(), b"original");
    assert!(!fixture.join("final").exists());
}
