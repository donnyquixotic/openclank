use super::*;
use oclank_core::record::MAX_IDENTITY_PATH_BYTES;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

fn next_name(pending: &mut PathRemainders, name: &OsStr, origin: PathOrigin) {
    assert_eq!(
        pending.next_step(),
        Some(PathStep {
            component: NativeComponent::Name(name),
            origin
        })
    );
}

fn next_component(
    pending: &mut PathRemainders,
    component: NativeComponent<'_>,
    origin: PathOrigin,
) {
    assert_eq!(pending.next_step(), Some(PathStep { component, origin }));
}

#[test]
fn native_path_remainders_resume_original_only_after_nested_targets_finish() {
    use PathOrigin::{LinkTarget, Original};

    let mut pending = PathRemainders::new(OsStr::new("alias/original-tail")).unwrap();
    next_name(&mut pending, OsStr::new("alias"), Original);
    pending
        .push_link(OsStr::new("first/alias/target-tail"))
        .unwrap();
    next_name(&mut pending, OsStr::new("first"), LinkTarget);
    next_name(&mut pending, OsStr::new("alias"), LinkTarget);
    pending.push_link(OsStr::new("nested")).unwrap();
    next_name(&mut pending, OsStr::new("nested"), LinkTarget);
    assert!(pending.has_more());
    next_name(&mut pending, OsStr::new("target-tail"), LinkTarget);
    assert!(pending.has_more());
    next_name(&mut pending, OsStr::new("original-tail"), Original);
    assert!(!pending.has_more());
    assert_eq!(pending.next_step(), None);
}

#[test]
fn native_path_remainders_absolute_target_keeps_original_suffix_and_native_dot_steps() {
    use NativeComponent::{Current, Parent, Root};
    use PathOrigin::{LinkTarget, Original};

    let mut pending = PathRemainders::new(OsStr::new("/alias/tail")).unwrap();
    next_component(&mut pending, Root, Original);
    next_name(&mut pending, OsStr::new("alias"), Original);
    pending
        .push_link(OsStr::new("///target/./../directory/"))
        .unwrap();
    next_component(&mut pending, Root, LinkTarget);
    next_name(&mut pending, OsStr::new("target"), LinkTarget);
    next_component(&mut pending, Current, LinkTarget);
    next_component(&mut pending, Parent, LinkTarget);
    next_name(&mut pending, OsStr::new("directory"), LinkTarget);
    next_component(&mut pending, Current, LinkTarget);
    next_name(&mut pending, OsStr::new("tail"), Original);
    assert_eq!(pending.next_step(), None);
}

#[test]
fn native_path_remainders_target_directory_requirement_precedes_original_missing_name() {
    use PathOrigin::{LinkTarget, Original};

    let mut pending = PathRemainders::new(OsStr::new("alias/missing")).unwrap();
    next_name(&mut pending, OsStr::new("alias"), Original);
    pending.push_link(OsStr::new("directory/")).unwrap();
    next_name(&mut pending, OsStr::new("directory"), LinkTarget);
    next_component(&mut pending, NativeComponent::Current, LinkTarget);
    next_name(&mut pending, OsStr::new("missing"), Original);
    assert_eq!(pending.next_step(), None);
}

#[test]
fn native_path_remainders_own_native_inputs_without_concatenation_or_expansion() {
    use PathOrigin::{LinkTarget, Original};

    let original = OsString::from_vec(b"alias/\xff $HOME".to_vec());
    let mut pending = PathRemainders::new(&original).unwrap();
    next_name(&mut pending, OsStr::new("alias"), Original);
    let mut target = OsString::from_vec(b"target-\xfe".to_vec());
    pending.push_link(&target).unwrap();
    target.push("changed");
    next_name(
        &mut pending,
        &OsString::from_vec(b"target-\xfe".to_vec()),
        LinkTarget,
    );
    next_name(
        &mut pending,
        &OsString::from_vec(b"\xff $HOME".to_vec()),
        Original,
    );
    assert_eq!(pending.next_step(), None);
    let suffix = "x".repeat(MAX_IDENTITY_PATH_BYTES - 6);
    let original = format!("alias/{suffix}");
    let target = "y".repeat(MAX_IDENTITY_PATH_BYTES);
    let mut pending = PathRemainders::new(OsStr::new(&original)).unwrap();
    next_name(&mut pending, OsStr::new("alias"), Original);
    pending.push_link(OsStr::new(&target)).unwrap();
    next_name(&mut pending, OsStr::new(&target), LinkTarget);
    next_name(&mut pending, OsStr::new(&suffix), Original);
    assert_eq!(pending.next_step(), None);
}

#[test]
fn native_path_remainders_failed_target_push_preserves_the_original_pending_suffix() {
    use PathOrigin::{LinkTarget, Original};

    let mut pending = PathRemainders::new(OsStr::new("alias/tail")).unwrap();
    next_name(&mut pending, OsStr::new("alias"), Original);
    pending.push_link(OsStr::new("target/remaining")).unwrap();
    next_name(&mut pending, OsStr::new("target"), LinkTarget);
    assert_eq!(
        pending.push_link(OsStr::new("")),
        Err(NativePathError::Invalid)
    );
    assert_eq!(
        pending.push_link(OsStr::new("a\0b")),
        Err(NativePathError::Invalid)
    );
    let over = "x".repeat(MAX_IDENTITY_PATH_BYTES + 1);
    assert_eq!(
        pending.push_link(OsStr::new(&over)),
        Err(NativePathError::TooLong)
    );
    next_name(&mut pending, OsStr::new("remaining"), LinkTarget);
    next_name(&mut pending, OsStr::new("tail"), Original);
    assert_eq!(pending.next_step(), None);
}

#[test]
fn native_path_remainders_exhaustion_is_stable_after_completed_targets_are_popped() {
    let mut pending = PathRemainders::new(OsStr::new("alias")).unwrap();
    next_name(&mut pending, OsStr::new("alias"), PathOrigin::Original);
    pending.push_link(OsStr::new("/")).unwrap();
    next_component(&mut pending, NativeComponent::Root, PathOrigin::LinkTarget);
    assert!(!pending.has_more());
    for _ in 0..3 {
        assert_eq!(pending.next_step(), None);
        assert!(!pending.has_more());
    }
}
