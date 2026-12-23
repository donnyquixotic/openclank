use super::*;

mod escape;

#[test]
fn a_windows_without_mxc_says_to_update_it_and_a_failure_stays_short() {
    assert_eq!(
        crate::command::sandbox::unavailable(&Unavailable::NoMxc("not found".to_owned())),
        "unavailable: this Windows has no MXC sandbox (not found); it needs Windows 11 24H2 build 26100.9278 or 25H2 build 26200.9278, or later. Update Windows, then switch to auto again; or run auto without the sandbox, as you: start with --mode auto --no-sandbox, or pick auto (no sandbox) in /permissions"
    );
    assert_eq!(
        crate::command::sandbox::unavailable(&Unavailable::Mxc("access denied".to_owned())),
        "unavailable: MXC failed: access denied. Auto mode runs here only without the sandbox, as you: start with --mode auto --no-sandbox, or pick auto (no sandbox) in /permissions"
    );
}

/// A host with an empty DVD drive at `D:`, a disc at `E:`, a second disk
/// at `T:` and a Dev Drive at `V:`.
fn host() -> [(String, Drive); 6] {
    [
        (r"C:\", Drive::Ready),
        (r"D:\", Drive::NotReady),
        (r"E:\", Drive::WithoutPermissions),
        (r"T:\", Drive::Ready),
        (r"V:\", Drive::TrustedDevVolume),
        (r"Z:\", Drive::Remote),
    ]
    .map(|(root, drive)| (root.to_owned(), drive))
}

/// A request with `network`, reading the drives a container can read on
/// the [`host`], and writing `C:\work` and its temp folder.
fn request(network: bool) -> Request {
    Request {
        command: "cmd.exe /d /c exit 0".to_owned(),
        directory: r"C:\work".to_owned(),
        readable: readable(&host()),
        writable: vec![r"C:\work".to_owned(), r"C:\temp\openclank-1".to_owned()],
        protected: vec![r"C:\work\.git".to_owned(), r"C:\work\.openclank".to_owned()],
        network,
    }
}

/// The sandbox for `workspace`, its temp folder inside it, with `own` as
/// OpenClank's folders, reading `C:`.
fn sandbox(workspace: &Path, own: Vec<PathBuf>) -> Sandbox {
    Sandbox {
        launcher: PathBuf::from("openclank.exe"),
        workspace: workspace.to_owned(),
        temp: workspace.join("temp"),
        own,
        network: Arc::new(false.into()),
        drives: vec![r"C:\".to_owned()],
        dev_drives: Vec::new(),
        lock: None,
    }
}

/// The sandbox for `workspace` on a host whose `V:` is a trusted Dev Drive.
fn with_a_dev_drive(workspace: &Path) -> Sandbox {
    let mut sandbox = sandbox(workspace, Vec::new());
    sandbox.drives = readable(&host());
    sandbox.dev_drives = dev_drives(&host());
    sandbox
}

/// What MXC says when Windows refuses a container over a drive.
const REFUSED: &str = "process container launch failed: failed to create the process security environment: CreateProcessSecurityEnvironment failed (HRESULT = 0x8007000F)";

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
fn the_container_reads_the_local_drives_it_can_and_writes_only_its_places() {
    let container = container(&request(false), vec![("Path".to_owned(), "x".to_owned())]);
    let filesystem = container.filesystem.unwrap();
    assert_eq!(
        filesystem.readwrite_paths,
        [r"C:\work", r"C:\temp\openclank-1"]
    );
    assert_eq!(
        filesystem.readonly_paths,
        [
            r"C:\",
            r"T:\",
            r"V:\",
            r"C:\work\.git",
            r"C:\work\.openclank"
        ]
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
        ("openclank_mxc_request", "{}"),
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
    for folder in [".git", ".openclank", "own"] {
        std::fs::create_dir(workspace.join(folder)).unwrap();
    }
    let sandbox = sandbox(&workspace, vec![workspace.join("own")]);
    assert_eq!(
        sandbox.protected().unwrap(),
        [".git", ".openclank", "own"].map(|folder| workspace.join(folder))
    );
}

#[test]
fn nothing_runs_where_a_command_could_rename_a_folder_above_a_protected_path() {
    let root = crate::fixture::Scratch::created("movable");
    let workspace = std::fs::canonicalize(&root).unwrap();
    std::fs::create_dir_all(workspace.join(r"store\repo")).unwrap();
    std::fs::create_dir_all(workspace.join("repo")).unwrap();
    let sandbox = sandbox(&workspace, Vec::new());
    let environment = Environment::new(std::env::vars_os(), &[]);
    let launch = || sandbox.launch(Path::new("pwsh.exe"), "Get-Date", &environment);
    std::fs::write(workspace.join(".git"), "gitdir: store/repo\n").unwrap();
    let Err(NotRun::Movable { path, folder }) = launch() else {
        panic!("a launch below a movable folder");
    };
    assert_eq!(
        (path, folder),
        (workspace.join(r"store\repo"), workspace.join("store"))
    );
    std::fs::write(workspace.join(".git"), "gitdir: repo\n").unwrap();
    assert!(launch().is_ok());
}

#[test]
fn the_probe_runs_windowss_own_cmd_with_only_the_variables_mxc_needs() {
    let root = crate::fixture::Scratch::created("probe");
    let workspace = std::fs::canonicalize(&root).unwrap();
    let sandbox = sandbox(&workspace, Vec::new());
    let (request, environment) = sandbox.probe_request().unwrap();
    let system = std::env::var("SystemRoot").unwrap();
    assert_eq!(
        request.command,
        format!(r"{system}\System32\cmd.exe /d /c exit 0")
    );
    let names: Vec<&str> = environment.iter().map(|(name, _)| name.as_str()).collect();
    // SystemRoot is always set; the others where the host has them.
    assert!(names.contains(&"SystemRoot"), "{names:?}");
    assert!(
        names.iter().all(|name| PROBE_VARIABLES.contains(name)),
        "{names:?}"
    );
}

#[test]
fn the_launcher_is_refused_where_a_command_could_replace_it() {
    let here = std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
    let folder = here.parent().unwrap();
    let Err(Unavailable::Replaceable(found)) = launcher(&here, &[folder]) else {
        panic!("a launcher inside a writable place");
    };
    assert_eq!(found, here);
    let elsewhere = crate::fixture::Scratch::created("elsewhere");
    let elsewhere = std::fs::canonicalize(&elsewhere).unwrap();
    assert_eq!(launcher(&here, &[&elsewhere]).unwrap(), here);
}

/// Points the junction `link` at `target`, replacing what it pointed at.
fn junction(link: &Path, target: &Path) {
    if link.exists() {
        std::fs::remove_dir(link).unwrap();
    }
    let made = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(made.success());
}

#[test]
fn a_launcher_reached_through_a_junction_is_found_where_it_lives_whatever_the_junction_names_next()
{
    let root = crate::fixture::Scratch::created("launcher");
    let root = std::fs::canonicalize(&root).unwrap();
    let (workspace, tools) = (root.join("work"), root.join("tools"));
    for folder in [&workspace.join("bin"), &tools] {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("openclank.exe"), "").unwrap();
    }
    let link = root.join("link");
    let reached = link.join("openclank.exe");

    junction(&link, &workspace.join("bin"));
    let Err(Unavailable::Replaceable(found)) = launcher(&reached, &[&workspace]) else {
        panic!("a launcher whose junction leads into the workspace");
    };
    assert_eq!(found, workspace.join(r"bin\openclank.exe"));

    junction(&link, &tools);
    let found = launcher(&reached, &[&workspace]).unwrap();
    assert_eq!(found, tools.join("openclank.exe"));
    // A command that points the junction into the workspace between two
    // commands changes nothing the next launch runs.
    junction(&link, &workspace.join("bin"));
    assert_eq!(std::fs::canonicalize(&found).unwrap(), found);
}

#[test]
fn a_command_sets_its_temp_folder_as_you_would_type_it() {
    let root = crate::fixture::Scratch::created("temp");
    let workspace = std::fs::canonicalize(&root).unwrap();
    let sandbox = sandbox(&workspace, Vec::new());
    let environment = Environment::new(std::env::vars_os(), &[]);
    let launch = sandbox
        .launch(Path::new("pwsh.exe"), "Get-Date", &environment)
        .unwrap();
    let (_, request) = launch
        .command
        .get_envs()
        .find(|(name, _)| *name == REQUEST)
        .unwrap();
    let request: Request = serde_json::from_str(request.unwrap().to_str().unwrap()).unwrap();
    let typed = plain(&workspace.join("temp")).display().to_string();
    assert!(
        request
            .command
            .contains(&format!("$env:TEMP = $env:TMP = '{typed}'; Get-Date")),
        "{}",
        request.command
    );
}

#[test]
fn a_container_windows_refuses_over_a_drive_names_the_dev_drives_read() {
    let workspace = Path::new(r"C:\work");
    let refused = with_a_dev_drive(workspace).unmade(REFUSED.to_owned());
    assert!(matches!(refused, Unavailable::DevDrive(_)), "{refused:?}");
    assert_eq!(
        refused.to_string(),
        "Windows refused to sandbox commands that can read the Dev Drive V:"
    );
    let denied = "process container launch failed (HRESULT = 0x80070005)";
    for (sandbox, complaint) in [
        (with_a_dev_drive(workspace), denied),
        (sandbox(workspace, Vec::new()), REFUSED),
    ] {
        let Unavailable::Mxc(said) = sandbox.unmade(complaint.to_owned()) else {
            panic!("{complaint}: not MXC's complaint");
        };
        assert_eq!(said, complaint);
    }
}
