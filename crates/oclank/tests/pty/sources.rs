use super::*;
use oclank_core::record::ContentHash;

fn configured(name: &str) -> PathBuf {
    let dir = scratch(name);
    fs::write(dir.join("config/config.toml"), "model='echo/echo'\n").unwrap();
    dir
}

fn baseline(dir: &Path) -> PathBuf {
    let work = fs::canonicalize(dir.join("work")).unwrap();
    let key = ContentHash::of(work.to_str().unwrap().as_bytes());
    dir.join("data/rules")
        .join(format!("{}.project.toml", key.as_str()))
}

fn restricted(dir: &Path) {
    fs::create_dir_all(dir.join("data/rules")).unwrap();
    fs::write(
        baseline(dir),
        "version=1\nmax_mode='ask'\nprotected_paths=['keep']\n",
    )
    .unwrap();
}

fn refused(terminal: &mut Terminal) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(status) = terminal.child.try_wait().unwrap() {
            assert!(!status.success(), "{}", terminal.shown());
            break;
        }
        assert!(Instant::now() < deadline, "{}", terminal.shown());
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn first_contact_needs_no_assertion_or_binding_store() {
    let dir = configured("source-first");
    let mut terminal = Terminal::bare(&dir);
    terminal.wait_for("echo/echo");
    until(
        || has(&records(&dir), "policy", "mode", &json!("ask")),
        "initial policy",
        || terminal.shown(),
    );
    assert!(!terminal.shown().contains("[y/N]"));
    assert!(!dir.join("data/bindings").exists());
    assert!(terminal.quit(), "{}", terminal.shown());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn relaxation_defaults_to_no_before_raw_mode_or_any_record() {
    let dir = configured("source-no");
    restricted(&dir);
    let previous = fs::read(baseline(&dir)).unwrap();
    let mut terminal = Terminal::bare(&dir);
    terminal.wait_for("Accept this relaxation? [y/N]");
    assert!(terminal.cooked());
    assert_eq!(records(&dir), [] as [Value; 0]);
    terminal.answer("");
    refused(&mut terminal);
    assert!(terminal.cooked());
    assert_eq!(records(&dir), [] as [Value; 0]);
    assert_eq!(fs::read(baseline(&dir)).unwrap(), previous);
    drop(terminal);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn accepted_relaxation_recollects_sources_before_publishing_policy() {
    let dir = configured("source-yes");
    restricted(&dir);
    let mut terminal = Terminal::bare(&dir);
    terminal.wait_for("Accept this relaxation? [y/N]");
    assert!(terminal.cooked());
    assert_eq!(records(&dir), [] as [Value; 0]);
    fs::write(
        dir.join("data/rules/global.toml"),
        "version='changed and invalid'\n",
    )
    .unwrap();
    terminal.answer("yes");
    refused(&mut terminal);
    assert_eq!(records(&dir), [] as [Value; 0]);
    fs::remove_file(dir.join("data/rules/global.toml")).unwrap();
    drop(terminal);
    let mut terminal = Terminal::bare(&dir);
    terminal.wait_for("Accept this relaxation? [y/N]");
    terminal.answer("yes");
    until(
        || has(&records(&dir), "policy", "mode", &json!("ask")),
        "accepted initial policy",
        || terminal.shown(),
    );
    assert!(!fs::read_to_string(baseline(&dir)).unwrap().contains("keep"));
    terminal.wait_for("echo/echo");
    assert!(terminal.quit(), "{}", terminal.shown());
    fs::remove_dir_all(dir).unwrap();
}

fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

fn wait_ui(terminal: &Terminal, text: &str) {
    until(
        || compact(&terminal.shown()).contains(&compact(text)),
        text,
        || terminal.shown(),
    );
}

fn running_restricted(name: &str) -> (PathBuf, Terminal) {
    let dir = configured(name);
    fs::create_dir_all(dir.join("work/.oclank")).unwrap();
    fs::write(
        dir.join("work/.oclank/config.toml"),
        "version=1\nmax_mode='ask'\nprotected_paths=['keep']\n",
    )
    .unwrap();
    let terminal = Terminal::bare(&dir);
    terminal.wait_for("echo/echo");
    until(
        || records(&dir).iter().any(|r| r["type"] == "policy"),
        "initial policy",
        || terminal.shown(),
    );
    (dir, terminal)
}

#[test]
fn live_permissions_defaults_to_no_without_model_input_or_baseline_change() {
    let (dir, mut terminal) = running_restricted("live-permissions-no");
    let old = fs::read(baseline(&dir)).unwrap();
    fs::write(dir.join("work/.oclank/config.toml"), "version=1\n").unwrap();
    terminal.submit("/permissions");
    wait_ui(&terminal, "Accept these permission changes?");
    terminal.answer("");
    wait_ui(
        &terminal,
        "Permission changes declined; current permissions retained.",
    );
    assert_eq!(fs::read(baseline(&dir)).unwrap(), old);
    let records = records(&dir);
    assert_eq!(records.iter().filter(|r| r["type"] == "policy").count(), 1);
    assert!(
        !records
            .iter()
            .any(|r| r["type"] == "user_input" || r["type"] == "request_reserved")
    );
    assert!(terminal.quit(), "{}", terminal.shown());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_live_permission_answer_recollects_a_changed_complete_target_before_installing_it() {
    let (dir, mut terminal) = running_restricted("live-permissions-recollect");
    let old = fs::read(baseline(&dir)).unwrap();
    let project = dir.join("work/.oclank/config.toml");
    fs::write(&project, "version=1\n").unwrap();
    terminal.submit("/permissions");
    wait_ui(&terminal, "Accept these permission changes?");
    fs::write(
        &project,
        "version=1\nmax_mode='ask'\nprotected_paths=['other']\n",
    )
    .unwrap();
    terminal.send(b"y");
    wait_ui(&terminal, "Target protected path: \"other\"");
    assert_eq!(fs::read(baseline(&dir)).unwrap(), old);
    terminal.answer("");
    wait_ui(
        &terminal,
        "Permission changes declined; current permissions retained.",
    );
    let before = terminal.shown().len();
    terminal.submit("/permissions");
    until(
        || {
            terminal
                .shown()
                .get(before..)
                .is_some_and(|tail| compact(tail).contains("Acceptthesepermissionchanges?"))
        },
        "fresh prompt after refusal",
        || terminal.shown(),
    );
    terminal.send(b"y");
    until(
        || {
            records(&dir).iter().any(|r| {
                r["type"] == "policy"
                    && r["protected_paths"]
                        .as_array()
                        .is_some_and(|p| p.iter().any(|p| p == "other"))
            })
        },
        "fresh live policy",
        || terminal.shown(),
    );
    let baseline = fs::read_to_string(baseline(&dir)).unwrap();
    assert!(baseline.contains("other"));
    assert!(!baseline.contains("keep"));
    assert!(
        !records(&dir)
            .iter()
            .any(|r| r["type"] == "user_input" || r["type"] == "request_reserved")
    );
    assert!(terminal.quit(), "{}", terminal.shown());
    fs::remove_dir_all(dir).unwrap();
}
