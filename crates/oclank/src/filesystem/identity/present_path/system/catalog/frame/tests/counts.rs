use super::*;
use crate::filesystem::identity::directory_open::counter::OpenCountScope;
use crate::filesystem::identity::native::fixture_local_opens;
use crate::filesystem::identity::present_path::system::SystemPathMetadata;
use std::collections::HashSet;

fn native_queries<'a>(roots: impl Iterator<Item = &'a NativeDirectory>) -> u64 {
    let roots: Vec<_> = roots.collect();
    measured(|control| {
        graph::verify_roots_controlled(roots.iter().map(|root| &**root), control, |checked| {
            Ok(checked.checkpoint()?)
        })
    })
}

fn local_facets(owner: &SystemPathMetadata<'_, '_>) -> u64 {
    let native = native_queries(owner.native_roots());
    measured(|control| {
        graph::verify_roots_controlled(owner.native_roots(), control, |checked| {
            for facet in &owner.directories {
                facet
                    .recheck_within(&checked)
                    .map_err(SystemPathError::from)?;
            }
            Ok(())
        })
    }) - native
}

pub(super) fn union_query_counts(catalog: &InstallationCatalog<'_>) -> (u64, u64) {
    let native = native_queries(
        catalog
            .slots
            .iter()
            .flat_map(|slot| slot.observation.native_roots()),
    );
    let facets = catalog
        .system_facets(VerificationControl::unbounded())
        .unwrap();
    let profile = measured(|control| {
        graph::verify_roots_controlled(
            catalog
                .slots
                .iter()
                .flat_map(|slot| slot.observation.native_roots()),
            control,
            |checked| check_facets(&facets, &checked),
        )
    }) - native;
    (native, profile)
}

#[test]
fn catalog_owner_retains_every_standalone_local_query_and_both_shared_owner_sweeps() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let Some(catalog) = catalog(&kernel, &cancel) else {
        return;
    };
    let invocation = measured(|control| {
        kernel
            .recheck_controlled(control)
            .map_err(|error| catalog.invocation_error(error.into()))
    });
    let (native, facet_pass) = union_query_counts(&catalog);
    let mut local = 0;
    let mut initial = 0;
    let mut names = 0;
    let mut tails = 0;
    let mut objects = 0;
    for slot in &catalog.slots {
        let owner = &slot.observation;
        let cold = measured(|control| {
            kernel
                .recheck_system_path(owner, control)
                .map_err(CatalogError::from)
        });
        let links = u64::try_from(owner.original.graph().links.len()).unwrap();
        let (slot_initial, slot_names, slot_tail, slot_objects) = match owner.original {
            OriginalPath::Present { .. } => (0, 2 * (links + 1), 3, 1),
            OriginalPath::Missing(_) => (1, 2 * links, 1, 0),
        };
        local += cold
            - 2 * invocation
            - native_queries(owner.native_roots())
            - 2 * local_facets(owner)
            - slot_initial
            - slot_names
            - slot_tail;
        initial += slot_initial;
        names += slot_names;
        tails += slot_tail;
        objects += slot_objects;
    }
    let expected =
        initial + 2 * invocation + native + 2 * facet_pass + 2 * local + names + tails + objects;
    assert_eq!(queries(&catalog), expected);
}

#[test]
fn catalog_owner_counts_all_original_nodes_edges_and_distinct_facets_on_every_fresh_cut() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let Some(catalog) = catalog(&kernel, &cancel) else {
        return;
    };
    let mut pending: Vec<_> = catalog
        .slots
        .iter()
        .flat_map(|slot| slot.observation.native_roots())
        .collect();
    let mut nodes = HashSet::new();
    let mut edges = 0;
    while let Some(node) = pending.pop() {
        if nodes.insert(std::ptr::from_ref(node))
            && let Some(anchor) = node.original_anchor()
        {
            edges += 1;
            pending.push(anchor);
        }
    }
    let profiles: HashSet<_> = catalog
        .slots
        .iter()
        .flat_map(|slot| slot.observation.directories.iter())
        .map(|stamp| std::ptr::from_ref(stamp.as_ref()))
        .collect();
    let kernels: HashSet<_> = catalog
        .slots
        .iter()
        .map(|slot| std::ptr::from_ref(slot.observation.original.graph().kernel))
        .collect();
    let endpoints: HashSet<_> = catalog
        .slots
        .iter()
        .filter_map(|slot| match &slot.observation.original {
            OriginalPath::Present { path, .. } => Some(std::ptr::from_ref(&path.endpoint)),
            OriginalPath::Missing(_) => None,
        })
        .collect();
    let aliases: HashSet<_> = catalog
        .slots
        .iter()
        .flat_map(|slot| slot.observation.original.graph().links.iter())
        .map(std::ptr::from_ref)
        .collect();
    // Each invocation retains three original procfs directories and one mount subject.
    let subjects = 4 * kernels.len() + endpoints.len() + aliases.len();
    assert_eq!(catalog.slots.len(), 69);
    assert_eq!(kernels.len(), 1);
    assert_eq!(
        catalog
            .system_facets(VerificationControl::unbounded())
            .unwrap()
            .len(),
        profiles.len()
    );
    let expected = 2 * u64::try_from(fixture_local_opens() * nodes.len()).unwrap()
        + 2 * u64::try_from(profiles.len()).unwrap()
        + 6;
    let mut entry_lookups = 0;
    for slot in &catalog.slots {
        let links = u64::try_from(slot.observation.original.graph().links.len()).unwrap();
        entry_lookups += 6 + match slot.observation.original {
            OriginalPath::Present { .. } => 4 * links,
            OriginalPath::Missing(_) => 8 * links,
        };
    }
    let bound = 8 * u64::try_from(nodes.len() + edges + profiles.len() + subjects).unwrap() + 32;
    for _ in 0..2 {
        let count = OpenCountScope::start().unwrap();
        catalog.recheck(deadline(), &cancel).unwrap();
        let opens = count.finish_counts().unwrap();
        assert_eq!(opens.directories, expected);
        assert_eq!(opens.entries, entry_lookups);
        assert!(opens.directory_upper_bound() <= bound);
    }
}

#[test]
fn catalog_owner_keeps_distinct_system_captures_for_the_same_original_native_allocation() {
    let kernel = Procfs::open().unwrap();
    let cancel = CancellationToken::new();
    let Some(mut catalog) = catalog(&kernel, &cancel) else {
        return;
    };
    let before = catalog
        .system_facets(VerificationControl::unbounded())
        .unwrap()
        .len();
    let count = OpenCountScope::start().unwrap();
    catalog.recheck(deadline(), &cancel).unwrap();
    let original_opens = count.finish().unwrap();
    let native = Arc::clone(&catalog.slots[0].observation.original.graph().root);
    let separate = Arc::new(SystemDirectoryMetadata::observe(native, deadline(), &cancel).unwrap());
    assert!(std::ptr::eq(
        separate.original_directory(),
        catalog.slots[0].observation.directories[0].original_directory()
    ));
    assert!(!Arc::ptr_eq(
        &separate,
        &catalog.slots[0].observation.directories[0]
    ));
    catalog.slots[0].observation.directories[0] = separate;
    assert_eq!(
        catalog
            .system_facets(VerificationControl::unbounded())
            .unwrap()
            .len(),
        before + 1
    );
    let count = OpenCountScope::start().unwrap();
    catalog.recheck(deadline(), &cancel).unwrap();
    assert_eq!(count.finish().unwrap(), original_opens + 2);
}
