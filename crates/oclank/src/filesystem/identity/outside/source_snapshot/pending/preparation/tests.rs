use super::*;
use crate::filesystem::identity::outside::source_snapshot::tests::parent;
use crate::fixture::Scratch;
use std::cell::Cell;
use std::ffi::OsStr;
use std::io::Write as _;

fn checked_parent(
    fixture: &Scratch,
) -> Option<std::sync::Arc<crate::filesystem::identity::outside::private::PrivateDirectory>> {
    let selected = parent(fixture).unwrap();
    if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
        assert!(selected.is_some());
    }
    selected
}

#[test]
fn source_pending_io_retains_original_readback_and_never_seals_a_wrong_successful_write() {
    let fixture = Scratch::created("pending-io-readback");
    let Some(parent) = checked_parent(&fixture) else {
        return;
    };
    let file = PendingFile::create_new(&parent, OsStr::new(".pending-readback")).unwrap();
    let calls = Cell::new(0);
    let result = PendingSourceSnapshot::write_sources_with(
        file,
        b"proposed".to_vec(),
        |_| {
            calls.set(calls.get() + 1);
            Ok(())
        },
        |file, _| {
            let mut writer = file.file();
            writer.write_all(b"incorrect")
        },
    );
    assert!(matches!(
        result,
        Err(ReplacementError::Snapshot(SourceSnapshotError::Changed))
    ));
    assert_eq!(calls.get(), 7);
}

#[test]
fn source_pending_io_preserves_native_write_read_and_sync_errors_before_postguards() {
    for operation in 0..3 {
        let fixture = Scratch::created("pending-io-native-error");
        let Some(parent) = checked_parent(&fixture) else {
            return;
        };
        let file = PendingFile::create_new(&parent, OsStr::new(".pending-native-error")).unwrap();
        let calls = Cell::new(0);
        let mut guard = |_: PendingVerification<'_>| {
            calls.set(calls.get() + 1);
            Ok(())
        };
        let error = match operation {
            0 => PendingSourceSnapshot::write_sources_with(
                file,
                b"proposed".to_vec(),
                &mut guard,
                |_, _| Err(io::Error::from_raw_os_error(5)),
            )
            .err()
            .unwrap(),
            1 => require_readback(file.checked(), b"", &mut guard, |_| {
                Err(SourceSnapshotError::Io(io::Error::from_raw_os_error(5)))
            })
            .unwrap_err(),
            2 => PendingSourceSnapshot::write_new(file, b"proposed".to_vec())
                .unwrap()
                .sync_sources_with(&mut guard, |_| Err(io::Error::from_raw_os_error(5)))
                .err()
                .unwrap(),
            _ => unreachable!(),
        };
        match error {
            ReplacementError::Snapshot(
                SourceSnapshotError::Io(error)
                | SourceSnapshotError::File(PrivateFileError::Io(error)),
            ) => assert_eq!(error.raw_os_error(), Some(5)),
            error => panic!("native body cause was lost: {error:?}"),
        }
        assert_eq!(calls.get(), if operation == 2 { 6 } else { 2 });
    }
}

#[test]
fn source_pending_io_keeps_bounds_raw_bytes_and_all_original_cuts_before_return() {
    for length in [0, 1_048_576, 1_048_577] {
        let fixture = Scratch::created("pending-io-bound");
        let Some(parent) = checked_parent(&fixture) else {
            return;
        };
        let file = PendingFile::create_new(&parent, OsStr::new(".pending-bound")).unwrap();
        let calls = Cell::new(0);
        let bytes = vec![0xff; length];
        let mut guard = |pending: PendingVerification<'_>| {
            calls.set(calls.get() + 1);
            match pending {
                PendingVerification::Unmaterialized(file) => {
                    file.recheck().map_err(SourceSnapshotError::from)?;
                }
                PendingVerification::Materialized { file, bytes } => file
                    .parent()
                    .verify_source_bytes(
                    file,
                    bytes,
                    crate::filesystem::identity::native::control::VerificationControl::unbounded(),
                )?,
            }
            Ok(())
        };
        let result = PendingSourceSnapshot::write_for_sources(file, bytes.clone(), &mut guard);
        if length > super::super::MAX_SOURCE_BYTES {
            assert!(matches!(
                result,
                Err(ReplacementError::Snapshot(SourceSnapshotError::TooLarge))
            ));
            assert_eq!(calls.get(), 0);
            continue;
        }
        let selected = result.unwrap();
        assert_eq!(calls.get(), 7);
        assert_eq!(selected.bytes, bytes);
        let synced = selected.sync_for_sources(&mut guard).unwrap();
        assert_eq!(calls.get(), 19);
        assert_eq!(synced.0.bytes, bytes);
    }
}
