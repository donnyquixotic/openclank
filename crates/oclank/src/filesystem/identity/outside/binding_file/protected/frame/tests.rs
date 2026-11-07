use super::*;
use crate::fixture::Scratch;
use std::cell::Cell;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[test]
fn fixed_association_read_keeps_typed_read_failure_before_late_cancellation() {
    let fixture = Scratch::created("association-byte-read-error");
    let file = File::options()
        .write(true)
        .create_new(true)
        .open(fixture.join("body"))
        .unwrap();
    let queries = Cell::new(0);
    let cancel = CancellationToken::new();
    let error = compare_bytes(
        &file,
        b"expected",
        VerificationControl::with_query_hook(
            Instant::now() + Duration::from_secs(10),
            &cancel,
            &|| {
                queries.set(queries.get() + 1);
                if queries.get() == 2 {
                    cancel.cancel();
                }
            },
        ),
    )
    .unwrap_err();
    assert!(
        matches!(error, ProtectedSnapshotError::Read(BindingFileError::Io(error))
        if error.raw_os_error() == Some(rustix::io::Errno::BADF.raw_os_error()))
    );
    assert_eq!(queries.get(), 2);
    assert!(cancel.is_cancelled());
}
