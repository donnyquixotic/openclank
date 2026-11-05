use super::*;

const WANTED: MountIdentity = MountIdentity {
    id: 77,
    major: 8,
    minor: 3,
};
const SELECTED: &[u8] = b"77 1 8:3 / /work\\040tree rw shared:4 future:a:b - ext4 /dev/a rw\n";

fn query(input: &[u8], chunk_size: usize) -> Result<MountEntry, MountTableError> {
    let mut query = MountTableQuery::new(WANTED);
    for chunk in input.chunks(chunk_size) {
        query.push(chunk)?;
    }
    query.finish()
}

#[test]
fn kernel_mount_table_selects_complete_tuple_at_every_chunk_boundary() {
    let mut input = b"1 999 0:1 / / rw - proc proc rw\n".to_vec();
    input.extend_from_slice(SELECTED);
    input.extend_from_slice(b"999 999 8:4 /sub /other rw unbindable - ext4 /dev/b rw\n");
    for size in 1..=input.len() {
        let entry = query(&input, size).unwrap();
        assert_eq!(entry.mount, WANTED);
        assert_eq!(entry.parent_id, 1);
        assert_eq!(entry.mount_point, b"/work tree");
    }
    let wanted = MountIdentity {
        id: u64::MAX,
        major: u32::MAX,
        minor: u32::MAX,
    };
    let mut query = MountTableQuery::new(wanted);
    query
        .push(b"18446744073709551615 0 4294967295:4294967295 / / rw - ext4 x rw\n")
        .unwrap();
    assert_eq!(query.finish().unwrap().mount, wanted);
}

#[test]
fn kernel_mount_table_checks_aliases_before_and_after_the_selected_entry() {
    assert!(matches!(
        query(b"77 1 8:4 / /wrong rw - ext4 /dev/b rw\n", 1),
        Err(MountTableError::Ambiguous)
    ));
    for other in [
        SELECTED,
        b"88 1 8:3 / /alias rw - ext4 /dev/a rw\n".as_slice(),
        b"77 1 8:4 / /wrong rw - ext4 /dev/b rw\n",
    ] {
        for (first, last) in [(SELECTED, other), (other, SELECTED)] {
            let input = [first, last].concat();
            assert!(matches!(query(&input, 1), Err(MountTableError::Ambiguous)));
        }
    }
    assert!(matches!(query(b"", 1), Err(MountTableError::Missing)));
    assert!(matches!(
        query(b"1 0 0:1 / / rw - proc proc rw\n", 1),
        Err(MountTableError::Missing)
    ));
}

#[test]
fn kernel_mount_table_refuses_subtree_roots_and_preserves_opaque_selected_names() {
    for root in ["/sub", "//", "/./", "/a/.."] {
        let input = format!("77 1 8:3 {root} /work rw - ext4 x rw\n");
        assert!(matches!(
            query(input.as_bytes(), 3),
            Err(MountTableError::Subtree)
        ));
    }
    let entry = query(
        b"77 18446744073709551615 8:3 / /\xff\\134040\r rw - ext4 x rw\n",
        1,
    )
    .unwrap();
    assert_eq!(entry.parent_id, u64::MAX);
    assert_eq!(entry.mount_point, b"/\xff\\040\r");
}

#[test]
fn kernel_mount_table_validates_opaque_unrelated_roots_without_path_authority() {
    let long = vec![b'x'; oclank_core::record::MAX_IDENTITY_PATH_BYTES * 8];
    for root in [
        b"mnt:[123]".as_slice(),
        b"\xff\r",
        b"x\\040y\\011z\\012w\\134040",
        &long,
    ] {
        let row = [b"9 0 0:7 ", root, b" /other rw - nsfs x rw\n"].concat();
        for input in [[SELECTED, &row].concat(), [&row, SELECTED].concat()] {
            for size in [1, 19] {
                assert_eq!(query(&input, size).unwrap().mount_point, b"/work tree");
            }
        }
        let selected = [b"77 0 8:3 ", root, b" /other rw - nsfs x rw\n"].concat();
        assert!(matches!(query(&selected, 1), Err(MountTableError::Subtree)));
        let alias = [b"9 0 8:3 ", root, b" /other rw - nsfs x rw\n"].concat();
        assert!(matches!(
            query(&[SELECTED, &alias].concat(), 1),
            Err(MountTableError::Ambiguous)
        ));
    }
    for root in [
        b"".as_slice(),
        b"x\0",
        b"x\t",
        b"x y",
        b"x\ny",
        b"x\\000",
        b"x\\04",
        b"x\\",
    ] {
        let row = [b"9 0 0:7 ", root, b" /other rw - nsfs x rw\n"].concat();
        assert!(query(&[SELECTED, &row].concat(), 1).is_err());
    }
    let relative_point = b"9 0 0:7 mnt:[123] relative rw - nsfs x rw\n";
    assert!(query(&[SELECTED, relative_point].concat(), 1).is_err());
}

#[test]
fn kernel_mount_table_refuses_malformed_truncated_and_overflowing_rows() {
    for row in [
        "77 1 8:3 / / rw - ext4 x rw",
        "77 1 8:3 / / rw - ext4 x\n",
        "77 1 8:3 / / rw - ext4 x rw extra\n",
        "77 1 8:3 / / rw - ext4 x rw \n",
        "77  1 8:3 / / rw - ext4 x rw\n",
        "77\t1 8:3 / / rw - ext4 x rw\n",
        "77 1 8:3 / / rw tag: - ext4 x rw\n",
        "77 1 8:3 / / rw :x - ext4 x rw\n",
        "77 1 8:3 / / rw ext4 x rw\n",
        "77 1 8:3 / / rw - ext4 x rw\n\n",
        "77 1 8: / / rw - ext4 x rw\n",
        "77 1 :3 / / rw - ext4 x rw\n",
        "77 1 8:3:0 / / rw - ext4 x rw\n",
        "77 +1 8:3 / / rw - ext4 x rw\n",
        "77 18446744073709551616 8:3 / / rw - ext4 x rw\n",
        "18446744073709551616 1 8:3 / / rw - ext4 x rw\n",
        "77 1 4294967296:3 / / rw - ext4 x rw\n",
        "77 1 8:4294967296 / / rw - ext4 x rw\n",
        "77 1 8:3 /bad\\000 / rw - ext4 x rw\n",
        "77 1 8:3 / /bad\\04 rw - ext4 x rw\n",
        "77 1 8:3 / / rw - ext4 \0 rw\n",
    ] {
        assert!(query(row.as_bytes(), 1).is_err(), "{row:?}");
    }
    for suffix in [
        b"x".as_slice(),
        b"bad row\n",
        b"1 1 0:1 /bad\\000 / rw - x x rw\n",
    ] {
        assert!(query(&[SELECTED, suffix].concat(), 7).is_err());
    }
}

#[test]
fn kernel_mount_table_bounds_only_retained_decoded_paths() {
    let max = oclank_core::record::MAX_IDENTITY_PATH_BYTES;
    let point = format!("/{}", "\\040".repeat(max - 1));
    let row = format!("77 1 8:3 / {point} rw - ext4 x rw\n");
    assert_eq!(query(row.as_bytes(), 19).unwrap().mount_point.len(), max);
    let row = format!("77 1 8:3 / {point}x rw - ext4 x rw\n");
    assert!(matches!(
        query(row.as_bytes(), 11),
        Err(MountTableError::Path(MountPathError::TooLong))
    ));
    let long = "a".repeat(max * 16);
    let skipped = format!("1 1 0:1 /{long} /{long} {long} future:{long} - {long} {long} {long}\n");
    assert_eq!(
        query(&[skipped.as_bytes(), SELECTED].concat(), 23)
            .unwrap()
            .mount_point,
        b"/work tree"
    );
}

#[test]
fn kernel_mount_table_latches_errors_and_never_returns_a_selected_prefix() {
    let mut table = MountTableQuery::new(WANTED);
    table.push(SELECTED).unwrap();
    let error = table.push(b"private-canary\0").unwrap_err();
    assert!(!format!("{error:?} {error}").contains("private-canary"));
    assert!(matches!(
        table.push(b"\n"),
        Err(MountTableError::Invalidated)
    ));
    assert!(matches!(table.finish(), Err(MountTableError::Invalidated)));
    for len in 0..SELECTED.len() {
        assert!(query(&SELECTED[..len], 1).is_err());
    }
    let tail = b"1 0 0:1 / / rw - proc proc rw\n";
    for len in 1..tail.len() {
        assert!(query(&[SELECTED, &tail[..len]].concat(), 1).is_err());
    }
}
