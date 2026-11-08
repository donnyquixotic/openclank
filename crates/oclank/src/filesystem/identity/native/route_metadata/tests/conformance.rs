use super::*;
use crate::filesystem::identity::native::graph;
use std::ffi::OsStr;
use std::path::PathBuf;

pub(super) fn relative_and_exchange() {
    let scratch = Scratch::created("metadata-route-differential");
    fs::create_dir_all(scratch.join("root/child")).unwrap();
    fs::create_dir_all(scratch.join("other/child")).unwrap();
    symlink("root", scratch.join("alias")).unwrap();
    let mut relative = PathBuf::new();
    for _ in std::env::current_dir().unwrap().components().skip(1) {
        relative.push("..");
    }
    relative.push(scratch.strip_prefix("/").unwrap());
    relative.push("alias/child");
    assert!(relative.is_relative());
    let directory = NativeDirectory::open(&relative).unwrap();
    directory
        .check_local(VerificationControl::unbounded())
        .unwrap();
    directory
        .check_reopened(VerificationControl::unbounded())
        .unwrap();
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        scratch.join("root"),
        rustix::fs::CWD,
        scratch.join("other"),
        rustix::fs::RenameFlags::EXCHANGE,
    )
    .unwrap();
    assert!(matches!(
        directory.check_local(VerificationControl::unbounded()),
        Err(IdentityError::Changed)
    ));
    assert!(matches!(
        directory.check_reopened(VerificationControl::unbounded()),
        Err(IdentityError::Changed)
    ));
}

pub(super) fn query_scaling() {
    for size in [1_u64, 4, 16, 64] {
        let scratch = Scratch::created("metadata-route-affine");
        let queries = Cell::new(0_u64);
        let hook = || queries.set(queries.get() + 1);
        let cancel = CancellationToken::new();
        let control = VerificationControl::with_query_hook(
            Instant::now() + Duration::from_secs(10),
            &cancel,
            &hook,
        );
        let root = NativeDirectory::open_controlled(&scratch, control).unwrap();
        let capture = 14 - root.local_query_count();
        assert_eq!(queries.get(), capture);
        let mut chain_setup = capture;
        let mut fanout_setup = 0;
        let mut chain = std::sync::Arc::clone(&root);
        let mut fanout = Vec::new();
        for index in 1..size {
            fs::create_dir(chain.canonical_path().join("d")).unwrap();
            queries.set(0);
            chain = chain
                .open_child_controlled(OsStr::new("d"), control)
                .unwrap();
            chain_setup += queries.get();
            let name = format!("child-{index}");
            fs::create_dir(scratch.join(&name)).unwrap();
            queries.set(0);
            fanout.push(
                root.open_child_controlled(OsStr::new(&name), control)
                    .unwrap(),
            );
            fanout_setup += queries.get();
        }
        assert_eq!(
            chain_setup,
            capture * size + root.local_query_count() * size * (size - 1)
        );
        assert_eq!(
            fanout_setup,
            (size - 1) * (capture + 2 * root.local_query_count())
        );
        let expected = 2 * size * root.local_query_count();
        assert_eq!(
            count_queries(
                |control| graph::verify_controlled(&chain, control, |_| Ok::<_, IdentityError>(()))
            ),
            expected
        );
        let roots = fanout.iter().map(AsRef::as_ref).chain([root.as_ref()]);
        assert_eq!(
            count_queries(
                |control| graph::verify_roots_controlled(
                    roots,
                    control,
                    |_| Ok::<_, IdentityError>(())
                )
            ),
            expected
        );
    }
}

fn count_queries(
    operation: impl FnOnce(VerificationControl<'_>) -> Result<(), IdentityError>,
) -> u64 {
    let queries = Cell::new(0);
    let hook = || queries.set(queries.get() + 1);
    let cancel = CancellationToken::new();
    operation(VerificationControl::with_query_hook(
        Instant::now() + Duration::from_secs(10),
        &cancel,
        &hook,
    ))
    .unwrap();
    queries.get()
}
