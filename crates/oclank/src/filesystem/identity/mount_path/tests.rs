use super::*;
use std::error::Error;

fn decoded(
    bytes: &[u8],
    mut decoder: MountPathDecoder,
) -> Result<DecodedMountPath, MountPathError> {
    for byte in bytes {
        decoder.push(*byte)?;
    }
    decoder.finish()
}

#[test]
fn kernel_mount_paths_decode_only_kernel_escapes_once_with_opaque_native_bytes() {
    let path = decoded(
        b"/a\\040b\\011c\\012d\\134040/\xff",
        MountPathDecoder::retaining(),
    )
    .unwrap();
    assert!(!path.is_root());
    assert_eq!(path.into_bytes().unwrap(), b"/a b\tc\nd\\040/\xff");
    let path = decoded(b"/a\rb", MountPathDecoder::retaining()).unwrap();
    assert_eq!(path.into_bytes().unwrap(), b"/a\rb");
}

#[test]
fn kernel_mount_paths_distinguish_exact_root_without_normalizing_spellings() {
    for bytes in [b"/".as_slice(), b"//", b"/a", b"/./", b"/a/.."] {
        let path = decoded(bytes, MountPathDecoder::retaining()).unwrap();
        assert_eq!(path.is_root(), bytes == b"/");
        assert_eq!(path.into_bytes().unwrap(), bytes);
        let path = decoded(bytes, MountPathDecoder::discarding()).unwrap();
        assert_eq!(path.is_root(), bytes == b"/");
        assert!(path.into_bytes().is_none());
    }
    for bytes in [b"".as_slice(), b"relative", b"./a"] {
        assert!(matches!(
            decoded(bytes, MountPathDecoder::retaining()),
            Err(MountPathError::Absolute)
        ));
    }
}

#[test]
fn kernel_mount_paths_refuse_invalid_and_unfinished_escapes_without_input_diagnostics() {
    for bytes in [
        b"/private-canary\\000".as_slice(),
        b"/bad\\057",
        b"/bad\\777",
        b"/bad\\abc",
        b"/bad\\04",
        b"/bad\\",
        b"/bad\\08",
    ] {
        let error = decoded(bytes, MountPathDecoder::retaining()).err().unwrap();
        assert!(matches!(error, MountPathError::Escape));
        assert!(!format!("{error:?} {error}").contains("private-canary"));
        assert!(error.source().is_none());
    }
}

#[test]
fn kernel_mount_paths_refuse_raw_delimiters_and_nul_in_a_field() {
    for bytes in [b"/a b".as_slice(), b"/a\tb", b"/a\nb", b"/a\0b"] {
        assert!(matches!(
            decoded(bytes, MountPathDecoder::retaining()),
            Err(MountPathError::Delimiter)
        ));
    }
}

#[test]
fn kernel_mount_paths_limit_retained_decoded_bytes_and_discard_long_fields() {
    let mut edge = vec![b'/'];
    edge.resize(MAX_IDENTITY_PATH_BYTES, b'a');
    assert_eq!(
        decoded(&edge, MountPathDecoder::retaining())
            .unwrap()
            .into_bytes()
            .unwrap(),
        edge
    );
    edge.push(b'a');
    assert!(matches!(
        decoded(&edge, MountPathDecoder::retaining()),
        Err(MountPathError::TooLong)
    ));
    edge.resize(MAX_IDENTITY_PATH_BYTES * 8, b'a');
    let skipped = decoded(&edge, MountPathDecoder::discarding()).unwrap();
    assert!(!skipped.is_root());
    assert!(skipped.into_bytes().is_none());
    let encoded = format!("/{}", "\\040".repeat(MAX_IDENTITY_PATH_BYTES - 1));
    assert_eq!(
        decoded(encoded.as_bytes(), MountPathDecoder::retaining())
            .unwrap()
            .into_bytes()
            .unwrap()
            .len(),
        MAX_IDENTITY_PATH_BYTES
    );
}

#[test]
fn kernel_mount_paths_never_release_a_prefix_after_any_observed_failure() {
    for input in [b"/safe\\x".as_slice(), b"/safe\0"] {
        let mut decoder = MountPathDecoder::retaining();
        assert!(
            input
                .iter()
                .try_for_each(|byte| decoder.push(*byte))
                .is_err()
        );
        assert!(matches!(
            decoder.push(b'/'),
            Err(MountPathError::Invalidated)
        ));
        assert!(matches!(decoder.finish(), Err(MountPathError::Invalidated)));
    }
    let mut decoder = MountPathDecoder::retaining();
    decoder.push(b'/').unwrap();
    for _ in 1..MAX_IDENTITY_PATH_BYTES {
        decoder.push(b'a').unwrap();
    }
    assert!(matches!(decoder.push(b'a'), Err(MountPathError::TooLong)));
    assert!(matches!(decoder.finish(), Err(MountPathError::Invalidated)));
}
