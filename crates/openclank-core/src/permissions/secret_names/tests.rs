use super::{matches_builtin_secret_component, matches_builtin_secret_name};
use std::path::Path;

#[test]
fn the_built_in_names_match_at_any_depth_and_in_either_case() {
    for path in [
        ".env",
        "app/.ENV.production",
        "certs/server.pem",
        "deploy/tls.KEY",
        "home/.ssh/config",
        "keys/id_ed25519.pub",
        "id_rsa",
        ".aws/credentials",
        "x/.netrc",
        ".pgpass",
    ] {
        assert!(matches_builtin_secret_name(Path::new(path)), "{path}");
    }
}

#[test]
fn examples_and_ordinary_names_are_not_secret() {
    for path in [
        ".env.example",
        "config/.env.SAMPLE",
        ".env.template",
        ".envrc",
        "src/keyboard.rs",
        "credentials.json",
        ".openclank/config.toml",
        "notes.pem.txt",
    ] {
        assert!(!matches_builtin_secret_name(Path::new(path)), "{path}");
    }
}

#[test]
fn components_keep_their_native_bytes() {
    assert!(matches_builtin_secret_component(b".env.\xff"));
    assert!(matches_builtin_secret_component(b"native-\xff.PEM"));
    assert!(!matches_builtin_secret_component(b"\xff.pem.old"));
}
