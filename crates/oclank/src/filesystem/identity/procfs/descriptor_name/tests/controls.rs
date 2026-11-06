use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;

#[test]
fn descriptor_controls_cover_all_actual_queries_and_both_complete_kernel_guards() {
    let fixture = Scratch::created("descriptor-controls");
    let procfs = Procfs::open().unwrap();
    let fd = metadata(fixture.as_ref());
    let expected = std::fs::canonicalize(fixture.as_ref()).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0_u64);
    let hook = || queries.set(queries.get() + 1);
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    assert_eq!(
        procfs.descriptor_name_controlled(&fd, control).unwrap(),
        expected
    );
    assert_eq!(queries.get(), 55);
    assert_eq!(scope.finish().unwrap(), 6);
    for cancel_at in 1_u64..=55 {
        let cancel = CancellationToken::new();
        let queries = Cell::new(0_u64);
        let hook = || {
            queries.set(queries.get() + 1);
            if queries.get() == cancel_at {
                cancel.cancel();
            }
        };
        let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
        let scope = OpenCountScope::start().unwrap();
        assert_eq!(
            procfs.descriptor_name_controlled(&fd, control),
            Err(DescriptorNameError::Cancelled)
        );
        assert_eq!(queries.get(), cancel_at);
        let opens = [4, 13, 22, 32, 41, 50]
            .iter()
            .filter(|point| **point <= cancel_at)
            .count();
        assert_eq!(scope.finish().unwrap(), u64::try_from(opens).unwrap());
    }
}

#[test]
fn descriptor_controls_expire_original_deadline_after_actual_name_read() {
    let fixture = Scratch::created("descriptor-controls-deadline");
    let procfs = Procfs::open().unwrap();
    let fd = metadata(fixture.as_ref());
    let cancel = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(1);
    let queries = Cell::new(0_u64);
    let hook = || {
        queries.set(queries.get() + 1);
        if queries.get() == 28 {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
        }
    };
    let control = VerificationControl::with_query_hook(deadline, &cancel, &hook);
    let scope = OpenCountScope::start().unwrap();
    assert_eq!(
        procfs.descriptor_name_controlled(&fd, control),
        Err(DescriptorNameError::TimedOut)
    );
    assert_eq!(queries.get(), 28);
    assert_eq!(scope.finish().unwrap(), 3);
}

#[test]
fn descriptor_controls_stop_before_decoding_a_native_nonpath_name() {
    let procfs = Procfs::open().unwrap();
    let fd = rustix::fs::openat(
        rustix::fs::CWD,
        "/proc/self/ns/mnt",
        OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    assert_eq!(
        procfs.read_descriptor_name(&fd, VerificationControl::unbounded()),
        Err(DescriptorNameError::Unrepresentable)
    );
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        cancel.cancel();
    };
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    assert_eq!(
        procfs.read_descriptor_name(&fd, control),
        Err(DescriptorNameError::Cancelled)
    );
    assert_eq!(queries.get(), 1);
}

#[test]
fn descriptor_controls_preserve_actual_name_query_io_error_before_cancellation() {
    let fixture = Scratch::created("descriptor-controls-error");
    let mut procfs = Procfs::open().unwrap();
    let fd = metadata(fixture.as_ref());
    procfs.descriptors =
        Dir::open_ambient_dir(fixture.as_ref(), cap_std::ambient_authority()).unwrap();
    let cancel = CancellationToken::new();
    let queries = Cell::new(0);
    let hook = || {
        queries.set(queries.get() + 1);
        cancel.cancel();
    };
    let control = VerificationControl::with_query_hook(deadline(), &cancel, &hook);
    assert_eq!(
        procfs.read_descriptor_name(&fd, control),
        Err(DescriptorNameError::Io(io::ErrorKind::NotFound))
    );
    assert!(cancel.is_cancelled());
    assert_eq!(queries.get(), 1);
}
