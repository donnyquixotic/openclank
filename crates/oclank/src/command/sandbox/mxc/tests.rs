use super::*;

mod escape;

/// A request with `network`, writing `C:\work` and its temp folder.
fn request(network: bool) -> Request {
    Request {
        command: "cmd.exe /d /c exit 0".to_owned(),
        directory: r"C:\work".to_owned(),
        writable: vec![r"C:\work".to_owned(), r"C:\temp\oclank-1".to_owned()],
        protected: vec![r"C:\work\.git".to_owned(), r"C:\work\.oclank".to_owned()],
        network,
    }
}

#[test]
fn an_argument_is_quoted_as_a_c_runtime_splits_it_back() {
    for (argument, expected) in [
        ("plain", "plain"),
        ("", r#""""#),
        ("two words", r#""two words""#),
        (r#"say "hi""#, r#""say \"hi\"""#),
        (r"C:\Program Files\", r#""C:\Program Files\\""#),
        (r#"a\"b"#, r#""a\\\"b""#),
        (r"C:\no\spaces", r"C:\no\spaces"),
    ] {
        assert_eq!(quoted(argument), expected, "{argument}");
    }
}

#[test]
fn the_container_reads_every_local_drive_and_writes_only_its_places() {
    let container = container(&request(false), vec![("Path".to_owned(), "x".to_owned())]);
    let filesystem = container.filesystem.unwrap();
    assert_eq!(
        filesystem.readwrite_paths,
        [r"C:\work", r"C:\temp\oclank-1"]
    );
    assert!(filesystem.readonly_paths.iter().any(|path| path == r"C:\"));
    assert!(
        filesystem
            .readonly_paths
            .ends_with(&[r"C:\work\.git".to_owned(), r"C:\work\.oclank".to_owned()])
    );
    assert_eq!(filesystem.denied_paths, Vec::<String>::new());
    assert!(container.network.is_none());
    assert!(!container.ui.unwrap().disable);
    let Containment::ProcessContainer(config) = container.containment else {
        panic!("not a process container");
    };
    assert_eq!(config.capabilities, ["registryRead"]);
    assert_eq!(container.working_directory.as_deref(), Some(r"C:\work"));
    assert_eq!(
        container.environment,
        Some(vec![("Path".to_owned(), "x".to_owned())])
    );
}

#[test]
fn with_the_network_on_everything_is_reached() {
    let network = container(&request(true), Vec::new()).network.unwrap();
    assert_eq!(network.egress.unwrap().default, Some(NetworkAction::Allow));
    let ingress = network.ingress.unwrap();
    assert_eq!(ingress.default, Some(NetworkAction::Allow));
    assert_eq!(ingress.host_loopback, Some(NetworkAction::Allow));
}

#[test]
fn the_container_gets_the_launchers_variables_without_its_request() {
    let variables = [
        ("Path", "C:\\bin"),
        (REQUEST, "{}"),
        ("oclank_mxc_request", "{}"),
        ("TEMP", "C:\\t"),
    ]
    .map(|(name, value)| (name.into(), value.into()));
    assert_eq!(
        environment(variables).unwrap(),
        [
            ("Path".to_owned(), "C:\\bin".to_owned()),
            ("TEMP".to_owned(), "C:\\t".to_owned())
        ]
    );
    let unpaired = std::os::windows::ffi::OsStringExt::from_wide(&[0xD800]);
    assert!(environment([("BAD".into(), unpaired)]).is_err());
}

#[test]
fn the_protected_paths_are_found_under_a_drive() {
    let root = crate::fixture::Scratch::created("protected");
    let workspace = std::fs::canonicalize(&root).unwrap();
    for folder in [".git", ".oclank", "own"] {
        std::fs::create_dir(workspace.join(folder)).unwrap();
    }
    let sandbox = Sandbox {
        launcher: std::path::PathBuf::from("oclank.exe"),
        workspace: workspace.clone(),
        temp: workspace.join("temp"),
        own: vec![workspace.join("own")],
        network: false.into(),
    };
    assert_eq!(
        sandbox.protected().unwrap(),
        [".git", ".oclank", "own"].map(|folder| workspace.join(folder))
    );
}
