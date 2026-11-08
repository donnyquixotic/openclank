use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use std::io::Write as _;
use std::path::Path;

pub(super) fn check_if_requested() {
    let Some(root) = std::env::var_os("OPENCLANK_TEST_ROUTE_AUTOMOUNT_FIXTURE") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    for (suffix, fast) in [
        ("terminal-fast", true),
        ("terminal-cold", false),
        ("indirect/fast/m/etc", true),
        ("indirect/cold/m/etc", false),
    ] {
        let path = root.join(suffix);
        let mount = if suffix.starts_with("terminal") {
            path.clone()
        } else {
            root.join(if fast {
                "indirect/fast"
            } else {
                "indirect/cold"
            })
        };
        require_mount(
            &root.join(if suffix.starts_with("terminal") {
                suffix
            } else {
                "indirect"
            }),
            "autofs",
        );
        assert!(!has_mount(&mount, "ext4"));
        let directory = NativeDirectory::open(&path).unwrap();
        assert!(directory.route_method == RouteMethod::ExtMetadata);
        require_mount(&mount, "ext4");
        let held = RouteIdentity::from_stat(&Query::Held.run(&directory).unwrap()).unwrap();
        let expected = root.join(if suffix.starts_with("terminal") {
            "target"
        } else {
            "target/m/etc"
        });
        let expected =
            rustix::fs::statx(rustix::fs::CWD, &expected, AtFlags::empty(), REQUIRED).unwrap();
        assert!(held.same_object(RouteIdentity::from_stat(&expected).unwrap()));
        compare_cold_route(&root, &mount, &directory, fast, held);
    }
    writeln!(io::stderr().lock(), "ROUTE_AUTOMOUNT_DIFFERENTIAL_PROVED").unwrap();
}

fn require_mount(path: &Path, filesystem: &str) {
    assert!(
        has_mount(path, filesystem),
        "{}: {filesystem}",
        path.display()
    );
}

fn has_mount(path: &Path, filesystem: &str) -> bool {
    fs::read_to_string("/proc/self/mountinfo")
        .unwrap()
        .lines()
        .any(|line| {
            let (fields, tail) = line.split_once(" - ").unwrap();
            fields.split_whitespace().nth(4) == path.to_str()
                && tail.split_whitespace().next() == Some(filesystem)
        })
}

fn compare_cold_route(
    root: &Path,
    point: &Path,
    directory: &NativeDirectory,
    fast: bool,
    held: RouteIdentity,
) {
    directory
        .check_local(VerificationControl::unbounded())
        .unwrap();
    directory
        .check_reopened(VerificationControl::unbounded())
        .unwrap();
    let name = point
        .strip_prefix(root)
        .unwrap()
        .to_string_lossy()
        .replace('/', "-");
    let retained = root.join(format!("retained-{name}"));
    fs::create_dir(&retained).unwrap();
    bind_fallback::mount(&[
        std::ffi::OsStr::new("--move"),
        point.as_os_str(),
        retained.as_os_str(),
    ]);
    assert!(!has_mount(point, "ext4"));
    let opens = OpenCountScope::start().unwrap();
    if fast {
        let result = directory.check_local(VerificationControl::unbounded());
        assert!(
            result.is_ok(),
            "ROUTE_AUTOMOUNT_COLD_PRODUCTION {}: {result:?}",
            point.display()
        );
    } else {
        directory
            .check_reopened(VerificationControl::unbounded())
            .unwrap();
    }
    assert_eq!(opens.finish().unwrap(), 2);
    require_mount(point, "ext4");
    let current = RouteIdentity::from_stat(&Query::Held.run(directory).unwrap()).unwrap();
    assert!(held == current);
    for route in [Query::Selected, Query::Canonical] {
        let selected = RouteIdentity::from_stat(&route.run(directory).unwrap()).unwrap();
        assert!(held.same_object(selected));
        assert_ne!(held.mount, selected.mount);
    }
    directory
        .check_local(VerificationControl::unbounded())
        .unwrap();
    directory
        .check_reopened(VerificationControl::unbounded())
        .unwrap();
}
