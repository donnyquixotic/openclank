use super::matches_builtin_secret_name;
use std::path::Path;

#[test]
fn component_and_pair_predicates_preserve_native_bytes_and_adjacency() {
    use super::{matches_builtin_secret_component, matches_builtin_secret_pair};

    for name in [
        b".ENV.\xff".as_slice(),
        b"native-\xff.PEM",
        b"CREDENTIALS.json",
    ] {
        assert!(matches_builtin_secret_component(name));
    }
    for name in [
        b"ordinary".as_slice(),
        b".envrc",
        b".oclank",
        b"\xff.pem.old",
    ] {
        assert!(!matches_builtin_secret_component(name));
    }
    for (parent, name, expected) in [
        (b".CONFIG".as_slice(), b"GH".as_slice(), true),
        (b".cargo", b"CREDENTIALS-\xff", true),
        (b".docker", b"config.json", true),
        (b".config", b"gh-cli", false),
        (b"other", b"gh", false),
        (b".docker", b"config.json.old", false),
    ] {
        assert_eq!(matches_builtin_secret_pair(parent, name), expected);
    }
}

#[test]
fn every_fixed_name_family_matches_at_any_depth_and_in_either_case() {
    for name in [
        ".env",
        ".env.production",
        ".env.example",
        ".env.",
        "cert.pem",
        ".pem",
        "signing.key",
        "client.p12",
        "client.pfx",
        "store.jks",
        "vault.kdbx",
        "id_rsa",
        "id_rsa.pub",
        "id_ecdsa_backup",
        "id_ed25519.pub",
        "key.ppk",
        ".netrc",
        ".npmrc",
        ".pypirc",
        ".git-credentials",
        "credentials",
        "credentials.json",
        "value.secret",
        "value.secrets",
        "secrets.json",
        "my-secrets-backup.yaml",
        "SECRETS.yml",
        "terraform.tfstate",
        "terraform.tfstate.backup",
        ".ssh",
        ".aws",
        ".gnupg",
        ".terraform",
        ".docker/config.json",
        ".kube/config",
        ".config/gh",
        ".cargo/credentials_more",
    ] {
        for path in [name.to_owned(), format!("one/two/{name}")] {
            assert!(matches_builtin_secret_name(Path::new(&path)), "{path}");
            assert!(
                matches_builtin_secret_name(Path::new(&path.to_ascii_uppercase())),
                "{path}"
            );
        }
    }
}

#[test]
fn a_matching_ancestor_excludes_every_descendant() {
    for ancestor in [
        ".env",
        "cert.pem",
        "credentials",
        ".ssh",
        ".aws",
        ".gnupg",
        ".terraform",
        ".docker/config.json",
        ".kube/config",
        ".config/gh",
        ".cargo/credentials_more",
    ] {
        let path = format!("nested/{ancestor}/ordinary/data.txt");
        assert!(matches_builtin_secret_name(Path::new(&path)), "{path}");
    }
}

#[test]
fn near_misses_preserve_component_prefix_and_suffix_boundaries() {
    for path in [
        "",
        ".",
        "src/main.rs",
        ".envrc",
        "env",
        ".en",
        "cert.pem.old",
        "my_id_rsa",
        "credentials-more",
        "credential",
        "secrets.txt",
        "secrets.json.old",
        "secret.json",
        "secret-settings.yaml",
        "terraform.tfstat",
        ".terraform.lock.hcl",
        ".ssh-old/key",
        ".aws2/config",
        "docker/config.json",
        ".docker/config.json.old",
        ".docker/config",
        ".kube/config.yaml",
        ".config/gh-cli/config.yml",
        ".config/other/gh/config.yml",
        ".cargo-other/credentials_more",
        ".cargo/credential",
        "folder.pem-old/file",
        ".docker/other/config.json",
        ".docker/../config.json",
        ".config/../gh",
        ".cargo/../credentials_more",
    ] {
        assert!(!matches_builtin_secret_name(Path::new(path)), "{path}");
    }
}

#[test]
fn contextual_and_write_only_protections_are_left_to_the_policy() {
    for path in [
        ".git/config",
        ".oclank/config.toml",
        ".oclank/worktrees/task/src/main.rs",
        "data/sessions/records-000001.jsonl",
        ".docker/other.json",
        ".kube/other",
    ] {
        assert!(!matches_builtin_secret_name(Path::new(path)), "{path}");
    }
}

#[test]
fn native_absolute_paths_use_the_same_name_families() {
    for path in ["/nested/.ENV.production", "/nested/.CONFIG/GH/hosts.yml"] {
        assert!(matches_builtin_secret_name(Path::new(path)), "{path}");
    }
}
