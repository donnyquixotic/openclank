use super::*;
use crate::filesystem::identity::DirectoryIdentity;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::mount_ancestors::{MountAncestorError, MountAncestors};
use crate::filesystem::identity::mount_table::MountTableError;
use crate::filesystem::identity::name_profile::directory_mount;
use crate::filesystem::identity::procfs::{Procfs, ProcfsError};
use std::io::Write as _;
use std::os::unix::ffi::OsStrExt as _;
use std::sync::Arc;

pub(super) fn check_if_requested() {
    let Some(root) = std::env::var_os("OPENCLANK_TEST_ROUTE_BIND_FIXTURE") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    let original = root.join("live/m/etc");
    let directory = NativeDirectory::open(&original).unwrap();
    assert!(directory.route_method == RouteMethod::ExtMetadata);
    let owner = DirectoryIdentity::bind(Arc::clone(&directory)).unwrap();
    let cancel = CancellationToken::new();
    let wanted = directory_mount(&directory).unwrap();
    let kernel = Procfs::open().unwrap();
    let initial = kernel
        .read_table(wanted, Instant::now() + Duration::from_secs(10), &cancel)
        .unwrap();
    assert_eq!(
        initial.mount_point,
        root.join("live").as_os_str().as_bytes()
    );
    let observation =
        MountAncestors::observe(owner, Instant::now() + Duration::from_secs(10), &cancel).unwrap();
    observation
        .recheck(Instant::now() + Duration::from_secs(10), &cancel)
        .unwrap();
    directory
        .check_local(VerificationControl::unbounded())
        .unwrap();
    directory
        .check_reopened(VerificationControl::unbounded())
        .unwrap();
    mount(&[
        std::ffi::OsStr::new("--move"),
        root.join("live").as_os_str(),
        root.join("moved").as_os_str(),
    ]);
    let moved = kernel
        .read_table(wanted, Instant::now() + Duration::from_secs(10), &cancel)
        .unwrap();
    assert_eq!(moved.mount_point, root.join("moved").as_os_str().as_bytes());
    mount(&[
        std::ffi::OsStr::new("--bind"),
        root.join("moved").as_os_str(),
        root.join("live").as_os_str(),
    ]);
    assert!(matches!(
        kernel.read_table(wanted, Instant::now() + Duration::from_secs(10), &cancel),
        Err(ProcfsError::Table(MountTableError::Ambiguous))
    ));
    let held = RouteIdentity::from_stat(&Query::Held.run(&directory).unwrap()).unwrap();
    for route in [Query::Selected, Query::Canonical] {
        let selected = RouteIdentity::from_stat(&route.run(&directory).unwrap()).unwrap();
        assert!(held.same_object(selected));
        assert_ne!(held.mount, selected.mount);
    }
    assert_eq!(
        canonical_name(&directory.directory).unwrap(),
        root.join("moved/m/etc")
    );
    let reopened = directory.selection.open().unwrap();
    assert_eq!(canonical_name(&reopened).unwrap(), original);
    assert!(!check(&directory, VerificationControl::unbounded()).unwrap());
    let opens = OpenCountScope::start().unwrap();
    directory
        .check_local(VerificationControl::unbounded())
        .unwrap();
    assert_eq!(opens.finish().unwrap(), 2);
    directory
        .check_reopened(VerificationControl::unbounded())
        .unwrap();
    assert!(matches!(
        observation.recheck(Instant::now() + Duration::from_secs(10), &cancel),
        Err(MountAncestorError::Changed
            | MountAncestorError::Identity(IdentityError::Changed)
            | MountAncestorError::Kernel(ProcfsError::Table(MountTableError::Ambiguous)))
    ));
    writeln!(io::stderr().lock(), "ROUTE_BIND_FALLBACK_PROVED").unwrap();
}

pub(super) fn mount(arguments: &[&std::ffi::OsStr]) {
    let output = std::process::Command::new("mount")
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
