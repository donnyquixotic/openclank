use super::*;

#[test]
fn native_credential_bytes_preserve_matches_beside_invalid_utf8() {
    for value in [KNOWN, API_KEY, CLOUD_KEY, BOT_TOKEN] {
        let mut bytes = vec![b'/', 0xff];
        bytes.extend_from_slice(value.as_bytes());
        bytes.extend_from_slice(&[0x80, b'/']);
        assert!(redactor().finds_credential_bytes(&bytes));
    }
    assert!(!redactor().finds_credential_bytes(b"clean/\xff\x80/native"));
    assert!(!redactor().finds_credential_bytes(format!("/{API_KEY}").as_bytes()));
}

#[test]
fn native_credential_bytes_do_not_join_matches_across_invalid_data() {
    let mut bytes = KNOWN.as_bytes().to_vec();
    bytes.insert(KNOWN.len() / 2, 0xff);
    assert!(!redactor().finds_credential_bytes(&bytes));
    let mut redactor = Redactor::new();
    redactor.add_known_spelling("native-�-identity").unwrap();
    assert!(!redactor.finds_credential_bytes(b"native-\xff-identity"));
    assert!(redactor.finds_credential_bytes("native-�-identity".as_bytes()));
}
