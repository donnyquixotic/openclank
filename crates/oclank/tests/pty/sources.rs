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
