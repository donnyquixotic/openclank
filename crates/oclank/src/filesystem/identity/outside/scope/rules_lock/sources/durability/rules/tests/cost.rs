use super::*;
use crate::filesystem::identity::native::fixture_local_opens as native_opens;

#[test]
fn source_rules_durability_counts_every_complete_cut_and_grows_linearly_with_original_depth() {
    let mut baseline = 0;
    for depth in [0, 3, 9] {
        let Some(fixture) = fixture().unwrap() else {
            return;
        };
        let relative = std::iter::repeat_n("d", depth)
            .collect::<Vec<_>>()
            .join("/");
        fs::create_dir_all(fixture.main.join(&relative)).unwrap();
        let discovery = fixture.discover(&relative).unwrap();
        let lock = fixture.lock(&discovery).unwrap();
        let binding = fixture.ordinary().unwrap();
        store(&lock, &binding).unwrap();
        let mut scope = BindingScope::select(&lock, discovery).unwrap();
        let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
        seed(&mut rules).unwrap();
        project(&binding, b"project").unwrap();
        let mut sources = rules.collect_sources().unwrap();
        let count = OpenCountScope::start().unwrap();
        sources
            .sync_rules(VerificationControl::unbounded())
            .unwrap();
        let count = count.finish_counts().unwrap();
        let requests = [
            "data/bindings/worktrees",
            "data/bindings",
            "data/bindings/worktrees",
            "data/bindings",
            "data/bindings/worktrees",
            "data/rules",
        ];
        let root = schedule::root(&fixture).unwrap();
        let parents = requests.map(|relative| root.join(relative).ancestors().count());
        let regular_cuts = 2 + 2 * 4 + requests.len();
        let plan_cuts = parents
            .iter()
            .map(|&directories| 2 * directories + 2)
            .sum::<usize>();
        let cuts = u64::try_from(regular_cuts + plan_cuts).unwrap();
        let nodes = u64::try_from(depth + 10).unwrap();
        let bound = 2
            * u64::try_from(native_opens()).unwrap()
            * nodes
            * u64::try_from(regular_cuts).unwrap()
            + parents
                .into_iter()
                .map(|directories| {
                    let directories = u64::try_from(directories).unwrap();
                    (2 * directories + 2) * (8 * (nodes + directories) + 32)
                        + 8 * (directories - 1)
                        + 8
                        + directories
                })
                .sum::<u64>();
        // Requests add physical selections above the fixture and their independent root.
        let extra_nodes = u64::try_from(root.ancestors().count()).unwrap();
        let minimum = 2
            * u64::try_from(native_opens()).unwrap()
            * nodes
            * u64::try_from(regular_cuts).unwrap()
            + parents
                .into_iter()
                .map(|directories| {
                    let directories = u64::try_from(directories).unwrap();
                    (2 * directories + 2)
                        * (2 * u64::try_from(native_opens()).unwrap() * (nodes + extra_nodes)
                            + 2 * (directories - 1))
                        + directories
                })
                .sum::<u64>();
        assert!(
            count.directories >= minimum,
            "missing original graph or physical-edge work: {count:?} < {minimum}"
        );
        assert_eq!(count.entries, 15 * cuts);
        assert!(
            count.directories <= bound,
            "depth{depth}: {count:?} > {bound}"
        );
        if depth == 0 {
            baseline = count.directories;
        }
        assert_eq!(
            count.directories,
            baseline + 2 * u64::try_from(native_opens() * depth).unwrap() * cuts
        );
    }
}

#[test]
fn source_rules_durability_keeps_inclusive_associations_and_each_repeated_lock_request() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let binding = fixture.linked().unwrap();
    let outer = fixture.ordinary().unwrap();
    let discovery = fixture.discover("branch/deep").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    store(&lock, &outer).unwrap();
    store(&lock, &binding).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    seed(&mut rules).unwrap();
    project(&binding, b"project").unwrap();
    let names = [
        fixture.scratch.join(format!(
            "data/bindings/worktrees/{}.json",
            binding.worktree_key().as_str()
        )),
        fixture.scratch.join(format!(
            "data/bindings/worktrees/{}.json",
            outer.worktree_key().as_str()
        )),
        fixture.scratch.join("data/bindings/lock"),
        fixture.scratch.join(format!(
            "data/rules/{}.lock",
            binding.repository_key().as_str()
        )),
    ];
    let identities = names.map(|name| {
        let metadata = fs::metadata(name).unwrap();
        (metadata.dev(), metadata.ino())
    });
    let mut sources = rules.collect_sources().unwrap();
    let files = RefCell::new(Vec::new());
    let directories = RefCell::new(Vec::new());
    sources
        .observations
        .as_mut()
        .unwrap()
        .verification(sources.lock)
        .unwrap()
        .sync_rules_with(
            VerificationControl::unbounded(),
            |file| {
                let metadata = file.metadata()?;
                let index = identities
                    .iter()
                    .position(|&identity| identity == (metadata.dev(), metadata.ino()))
                    .ok_or_else(|| io::Error::other("unexpected file"))?;
                files.borrow_mut().push(index);
                file.sync_all()
            },
            |directory| {
                directories
                    .borrow_mut()
                    .push(directory.canonical_path().to_owned());
                sync_directory_controlled(directory.directory(), VerificationControl::unbounded())
            },
        )
        .unwrap();
    assert_eq!(*files.borrow(), [0, 2, 1, 2, 2, 3]);
    let requests = [
        "data/bindings/worktrees",
        "data/bindings",
        "data/bindings/worktrees",
        "data/bindings/worktrees",
        "data/bindings",
        "data/bindings/worktrees",
        "data/bindings",
        "data/bindings/worktrees",
        "data/rules",
    ];
    let expected = requests
        .into_iter()
        .flat_map(|name| parents(&fixture.scratch.join(name)).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(*directories.borrow(), expected);
    sources.recheck().unwrap();
}

fn required_rule_named_checks(fixture: &Fixture) -> Result<u64, Box<dyn std::error::Error>> {
    let root = schedule::root(fixture)?;
    let requests = [
        "data/bindings/worktrees",
        "data/bindings",
        "data/bindings/worktrees",
        "data/bindings",
        "data/bindings/worktrees",
        "data/rules",
    ];
    let cuts = 2
        + 2 * 4
        + requests.len()
        + requests
            .into_iter()
            .map(|name| 2 * root.join(name).ancestors().count() + 2)
            .sum::<usize>();
    let named_facts = 2 + 2 + 2 + 1 + 3 * 2 + 2;
    Ok(named_facts * u64::try_from(cuts)?)
}

#[test]
fn source_rules_durability_public_source_sync_dispatches_complete_source_guards() {
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let binding = fixture.ordinary().unwrap();
    store(&lock, &binding).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Shared).unwrap();
    seed(&mut rules).unwrap();
    project(&binding, b"project").unwrap();
    let mut sources = rules.collect_sources().unwrap();
    let count = OpenCountScope::start().unwrap();
    sources.sync_durable().unwrap();
    let count = count.finish_counts().unwrap();
    let ancestors = schedule::root(&fixture)
        .unwrap()
        .join("data/rules")
        .ancestors()
        .count();
    let trusted_cuts = 5 + 3 * (8 + 2 * ancestors);
    assert_eq!(
        count.entries,
        required_rule_named_checks(&fixture).unwrap() + 15 * u64::try_from(trusted_cuts).unwrap()
    );
    assert_eq!(
        sources
            .contents()
            .unwrap()
            .get(super::super::super::super::SourceKind::Repository),
        Some(b"repository".as_slice())
    );
}

#[test]
fn source_rules_durability_public_preparation_dispatches_complete_source_guards() {
    use crate::filesystem::identity::outside::scope::rules_lock::sources::replacement::ReplacementTarget;
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let binding = fixture.ordinary().unwrap();
    store(&lock, &binding).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
    seed(&mut rules).unwrap();
    project(&binding, b"project").unwrap();
    let sources = rules.collect_sources().unwrap();
    let count = OpenCountScope::start().unwrap();
    let prepared = sources
        .prepare_replacement(ReplacementTarget::Repository, b"proposed".to_vec())
        .unwrap();
    let count = count.finish_counts().unwrap();
    let exposed_guards = 3 * 15 + 16 + 2 * 17;
    let access_and_namespace = 2 * 15;
    let creation_cuts = 2 * 15 + 2 * 16;
    let pending_write_and_sync = 2 * 16 + 17 * 17;
    let exclusive_creation =
        crate::filesystem::identity::directory_open::counter::CAP_STD_NAME_ATTEMPTS;
    assert_eq!(
        count.entries,
        required_rule_named_checks(&fixture).unwrap()
            + exposed_guards
            + access_and_namespace
            + creation_cuts
            + exclusive_creation
            + pending_write_and_sync
    );
    drop(prepared);
    assert_eq!(
        rules
            .collect_sources()
            .unwrap()
            .contents()
            .unwrap()
            .get(super::super::super::super::SourceKind::Repository),
        Some(b"repository".as_slice())
    );
}

#[test]
fn source_rules_durability_public_installation_dispatches_complete_original_guards() {
    use crate::filesystem::identity::outside::scope::rules_lock::sources::replacement::ReplacementTarget;
    let Some(fixture) = fixture().unwrap() else {
        return;
    };
    let discovery = fixture.discover(".").unwrap();
    let lock = fixture.lock(&discovery).unwrap();
    let binding = fixture.ordinary().unwrap();
    store(&lock, &binding).unwrap();
    let mut scope = BindingScope::select(&lock, discovery).unwrap();
    let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive).unwrap();
    seed(&mut rules).unwrap();
    project(&binding, b"project").unwrap();
    let prepared = rules
        .collect_sources()
        .unwrap()
        .prepare_replacement(ReplacementTarget::Repository, b"proposed".to_vec())
        .unwrap();
    let count = OpenCountScope::start().unwrap();
    let mut installed = prepared.install().unwrap();
    let count = count.finish_counts().unwrap();
    let ancestors = schedule::root(&fixture)
        .unwrap()
        .join("data/rules")
        .ancestors()
        .count();
    let trusted_sync_cuts = 5 + 3 * (8 + 2 * ancestors);
    let outer_guards = 17 + 2 * 15;
    // Pending-name statat probes are checked separately from named-entry opens.
    let recipe_guards = 13 * 17 + 30 * 15;
    assert_eq!(
        count.entries,
        required_rule_named_checks(&fixture).unwrap()
            + 15 * u64::try_from(trusted_sync_cuts).unwrap()
            + outer_guards
            + recipe_guards
    );
    assert_eq!(
        installed
            .contents()
            .unwrap()
            .get(super::super::super::super::SourceKind::Repository),
        Some(b"proposed".as_slice())
    );
}
