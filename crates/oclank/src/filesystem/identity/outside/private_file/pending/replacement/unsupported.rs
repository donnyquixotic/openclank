use super::*;
use crate::fixture::Scratch;

#[test]
fn atomic_private_replacement_requires_its_supported_native_backend() {
    let fixture = Scratch::created("unsupported-private-replacement");
    std::fs::write(fixture.join("pending"), b"new").unwrap();
    std::fs::write(fixture.join("target"), b"old").unwrap();
    let directory = Directory::open(&fixture).unwrap();
    let error =
        rename_existing(&directory, OsStr::new("pending"), OsStr::new("target")).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    assert_eq!(std::fs::read(fixture.join("pending")).unwrap(), b"new");
    assert_eq!(std::fs::read(fixture.join("target")).unwrap(), b"old");
}
