use super::*;
#[cfg(not(target_os = "linux"))]
use crate::filesystem::identity::protection::InvocationUser;
use crate::fixture::Scratch;

#[test]
fn native_binding_protection_refuses_files_without_a_complete_native_access_proof() {
    let fixture = Scratch::created("unsupported-protection-file");
    let path = fixture.join("binding");
    std::fs::write(&path, b"untrusted").unwrap();
    let file = File::open(&path).unwrap();
    let user = InvocationUser::capture();
    assert!(matches!(
        user.check_file(&file),
        Err(ProtectionError::UnsupportedProtection)
    ));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_binding_protection_refuses_directories_without_enforcement_and_acl_proof() {
    let fixture = Scratch::created("unsupported-protection-directory");
    let directory = NativeDirectory::open(&fixture).unwrap();
    let user = InvocationUser::capture();
    assert!(matches!(
        user.check_directory(&directory),
        Err(ProtectionError::UnsupportedProtection)
    ));
}
