//! A complete public replacement costs the sum of its affine cuts over the retained topology.
//! One counter spans preparation and installation, including installation's internal
//! durability; collection, validation and reuse durability are measured separately so no work
//! can leave the counted span unnoticed. Every expected schedule is computed from the fixture's
//! shape and scratch path, never read back from the verifier.

use super::{
    BindingScope, Fixture, ReplacementTarget, RulesAccess, SourceKind, project, seed, store,
};
use crate::filesystem::identity::directory_open::counter::{
    CAP_STD_NAME_ATTEMPTS, Measurement, OpenCountScope,
};
use crate::filesystem::identity::discovery::RepositoryDiscovery;
use crate::filesystem::identity::native::{fixture_local_opens, fixture_metadata_enabled};
use crate::filesystem::identity::outside::binding_lock::BindingLock;
use crate::filesystem::identity::protection::InvocationUser;
use std::fs;
use std::path::Component;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

/// Regression ceilings for the ordinary fixture on the metadata checker, generic lookups included.
const PREPARATION_CEILING: u64 = 4096;
const COMPLETION_CEILING: u64 = 8192;

#[derive(Clone, Copy, Debug)]
struct Topology {
    /// Stored associations: the main worktree, then linked worktrees nested inside it.
    associations: u64,
    /// Directories inserted between the scratch root and the data root.
    namespace: u64,
    /// Directories between the innermost worktree and the invocation.
    invocation: u64,
    present: bool,
}

const ORDINARY: Topology = Topology {
    associations: 1,
    namespace: 0,
    invocation: 0,
    present: true,
};

#[derive(Clone, Copy, Debug)]
enum Phase {
    Collection,
    Prepare,
    /// Preparation and installation under one continuous counter.
    Complete,
    Validation,
    Reuse,
}

impl Phase {
    const ALL: [Self; 5] = [
        Self::Collection,
        Self::Prepare,
        Self::Complete,
        Self::Validation,
        Self::Reuse,
    ];
}

struct Phases {
    collection: Measurement,
    prepare: Measurement,
    complete: Measurement,
    validation: Measurement,
    reuse: Measurement,
    /// Normal components of the canonical scratch path.
    scratch_depth: u64,
}

/// Ancestor-sync requests by the namespace directory they start from; each walks to `/`.
#[derive(Clone, Copy)]
struct Requests {
    worktrees: u64,
    bindings: u64,
    rules: u64,
}

impl Requests {
    const NONE: Self = Self {
        worktrees: 0,
        bindings: 0,
        rules: 0,
    };

    const fn and(self, other: Self) -> Self {
        Self {
            worktrees: self.worktrees + other.worktrees,
            bindings: self.bindings + other.bindings,
            rules: self.rules + other.rules,
        }
    }

    /// One directory sync per ancestor: the namespace directory, the data root and its
    /// inserted parents, scratch and each of its ancestors, then `/`.
    const fn directory_syncs(self, topology: Topology, scratch_depth: u64) -> u64 {
        let rules_or_bindings = scratch_depth + topology.namespace + 3;
        self.worktrees * (rules_or_bindings + 1) + (self.bindings + self.rules) * rules_or_bindings
    }
}

/// The guard schedule of one phase. Changing any constant changes the adopted cut schedule,
/// which needs review against the recheck strategy rather than an updated expectation.
struct Schedule {
    requests: Requests,
    /// Frames other than the two complete cuts bracketing each directory sync.
    other_frames: u64,
    /// Whether ancestor plans add scratch's physical ancestors and both selections of `/`.
    ancestry: bool,
    /// Opens outside any frame other than ancestor plans and sync handles. Collection selects
    /// the Project parent twice, opens its file for selection and two readbacks, and opens
    /// each present trusted file; preparation creates the pending file. The Project file and
    /// the pending creation are charged their worst-case attempts.
    direct_opens: u64,
}

impl Topology {
    fn measure(self) -> TestResult<Option<Phases>> {
        let fixture = Fixture::new()?;
        if std::env::var_os("OPENCLANK_TEST_REQUIRE_INSTALLATION_PROFILE").is_some() {
            assert!(
                fixture.is_some(),
                "replacement cost requires the native private profile"
            );
        }
        let Some(fixture) = fixture else {
            return Ok(None);
        };
        let mut worktree = fixture.main.clone();
        let mut bindings = vec![fixture.ordinary()?];
        for index in 1..self.associations {
            let name = format!("linked{index}");
            bindings.push(fixture.linked_within(&worktree, &name)?);
            worktree.push(name);
        }
        let invocation = (0..self.invocation).fold(worktree, |path, _| path.join("d"));
        fs::create_dir_all(&invocation)?;
        let data = (0..self.namespace)
            .fold(fixture.scratch.to_path_buf(), |path, _| path.join("n"))
            .join("data");
        let discovery = RepositoryDiscovery::within_fixture(&invocation, &fixture.scratch)?;
        let lock = BindingLock::acquire(
            &data,
            discovery.repository(),
            discovery.worktree(),
            InvocationUser::capture(),
        )?;
        for binding in &bindings {
            store(&lock, binding)?;
        }
        let mut scope = BindingScope::select(&lock, discovery)?;
        let mut rules = scope.acquire_rules_lock(RulesAccess::Exclusive)?;
        if self.present {
            seed(&mut rules)?;
        }
        project(bindings.last().ok_or("no stored association")?, b"project")?;

        let count = OpenCountScope::start()?;
        let sources = rules.collect_sources()?;
        let collection = count.finish_measured()?;

        let count = OpenCountScope::start()?;
        let prepared =
            sources.prepare_replacement(ReplacementTarget::Repository, b"new".to_vec())?;
        let prepare = count.current()?;
        let mut sources = prepared.install()?;
        let complete = count.finish_measured()?;

        let count = OpenCountScope::start()?;
        let bytes = sources.contents()?;
        assert_eq!(bytes.get(SourceKind::Repository), Some(b"new".as_slice()));
        assert_eq!(bytes.get(SourceKind::Project), Some(b"project".as_slice()));
        for kind in [SourceKind::Global, SourceKind::Baseline] {
            assert_eq!(bytes.get(kind).is_some(), self.present);
        }
        let validation = count.finish_measured()?;

        let count = OpenCountScope::start()?;
        sources.sync_durable()?;
        let reuse = count.finish_measured()?;

        let canonical = fs::canonicalize(&fixture.scratch)?;
        let scratch_depth = canonical
            .components()
            .filter(|component| matches!(component, Component::Normal(_)))
            .count();
        Ok(Some(Phases {
            collection,
            prepare,
            complete,
            validation,
            reuse,
            scratch_depth: u64::try_from(scratch_depth)?,
        }))
    }

    /// Each pass syncs every association's parents followed by both binding-lock namespaces,
    /// both namespaces once more, then the rules lock's parents.
    const fn rules_durability(self) -> Requests {
        Requests {
            worktrees: 1 + 2 * self.associations,
            bindings: 1 + self.associations,
            rules: 1,
        }
    }

    /// Installation and reuse sync each trusted source's parents, present or missing.
    const fn trusted_durability() -> Requests {
        Requests {
            worktrees: 0,
            bindings: 0,
            rules: 3,
        }
    }

    const fn missing(self) -> u64 {
        if self.present { 0 } else { 1 }
    }

    /// Retained selections of the complete source owner without ancestor plans: the invocation
    /// chain, the four-link namespace chain with its inserted parents, the discovery markers,
    /// rules and Project, and eight more for each nested linked worktree.
    const fn owner_nodes(self) -> u64 {
        2 + 8 * self.associations + self.invocation + self.namespace
    }

    const fn schedule(self, phase: Phase) -> Schedule {
        let a = self.associations;
        let missing = self.missing();
        match phase {
            Phase::Collection => Schedule {
                requests: Requests::NONE,
                other_frames: 47 - 6 * missing,
                ancestry: false,
                direct_opens: 2 + 3 * CAP_STD_NAME_ATTEMPTS + 3 * (1 - missing),
            },
            Phase::Prepare => Schedule {
                requests: self.rules_durability(),
                other_frames: 46 + 13 * a,
                ancestry: true,
                direct_opens: CAP_STD_NAME_ATTEMPTS,
            },
            Phase::Complete => Schedule {
                requests: self
                    .rules_durability()
                    .and(self.rules_durability())
                    .and(Self::trusted_durability()),
                other_frames: 136 + 26 * a - 27 * missing,
                ancestry: true,
                direct_opens: CAP_STD_NAME_ATTEMPTS,
            },
            Phase::Validation => Schedule {
                requests: Requests::NONE,
                other_frames: 1,
                ancestry: false,
                direct_opens: 0,
            },
            Phase::Reuse => Schedule {
                requests: self.rules_durability().and(Self::trusted_durability()),
                other_frames: 44 + 13 * a - 4 * missing,
                ancestry: true,
                direct_opens: 0,
            },
        }
    }
}

impl Phases {
    const fn get(&self, phase: Phase) -> &Measurement {
        match phase {
            Phase::Collection => &self.collection,
            Phase::Prepare => &self.prepare,
            Phase::Complete => &self.complete,
            Phase::Validation => &self.validation,
            Phase::Reuse => &self.reuse,
        }
    }
}

/// Pins each phase's schedule and checks every cut, then the phase, against the affine bound.
fn assert_sum_of_cuts(topology: Topology, phases: &Phases) {
    for phase in Phase::ALL {
        let schedule = topology.schedule(phase);
        let measured = phases.get(phase);
        let syncs = schedule
            .requests
            .directory_syncs(topology, phases.scratch_depth);
        let frames = 2 * syncs + schedule.other_frames;
        let largest = topology.owner_nodes()
            + if schedule.ancestry {
                phases.scratch_depth + 1
            } else {
                0
            };
        let context = format!("{topology:?} {phase:?} {measured:?}");
        let cuts = measured.cuts;
        assert_eq!(cuts.directory_syncs, syncs, "{context}");
        assert_eq!(cuts.frames, frames, "{context}");
        assert_eq!(cuts.largest_frame, largest, "{context}");
        assert_eq!(cuts.nested_frames, 0, "{context}");
        assert_eq!(cuts.frames_over_bound, 0, "{context}");
        // A plan over D directories selects D - 1 parents for at most 8 * (D - 1) + 8 opens, and
        // each of its D syncs opens one readable handle: nine per synced directory.
        let outside = 9 * syncs + schedule.direct_opens;
        let opens = measured.opens.directory_upper_bound();
        let uncut = opens - cuts.frame_opens;
        if syncs == 0 {
            assert_eq!(uncut, schedule.direct_opens, "{context}");
        }
        assert!(uncut <= outside, "{context}");
        assert!(opens <= frames * (8 * largest + 32) + outside, "{context}");
    }
}

#[test]
fn source_replacement_open_counts_stay_within_the_ordinary_ceilings() {
    for topology in [
        ORDINARY,
        Topology {
            present: false,
            ..ORDINARY
        },
    ] {
        let Some(phases) = topology.measure().unwrap() else {
            return;
        };
        assert_sum_of_cuts(topology, &phases);
        // Fallback hosts keep the affine bound above; these fixed ceilings describe the
        // metadata checker on its supported target.
        if fixture_metadata_enabled() {
            let context = format!("{topology:?}");
            assert!(
                phases.prepare.opens.directory_upper_bound() <= PREPARATION_CEILING,
                "{context}"
            );
            assert!(
                phases.complete.opens.directory_upper_bound() <= COMPLETION_CEILING,
                "{context}"
            );
        }
    }
}

#[test]
fn source_replacement_open_counts_sum_affine_cuts_over_deep_and_associated_topologies() {
    for topology in [
        Topology {
            namespace: 4,
            ..ORDINARY
        },
        Topology {
            namespace: 8,
            ..ORDINARY
        },
        Topology {
            associations: 2,
            ..ORDINARY
        },
        Topology {
            associations: 2,
            present: false,
            ..ORDINARY
        },
        Topology {
            associations: 3,
            ..ORDINARY
        },
        Topology {
            associations: 2,
            namespace: 3,
            invocation: 2,
            present: true,
        },
    ] {
        let Some(phases) = topology.measure().unwrap() else {
            return;
        };
        assert_sum_of_cuts(topology, &phases);
    }
}

#[test]
fn source_replacement_invocation_depth_adds_only_local_checks_to_every_cut() {
    let deep = Topology {
        invocation: 4,
        ..ORDINARY
    };
    let (Some(flat), Some(nested)) = (ORDINARY.measure().unwrap(), deep.measure().unwrap()) else {
        return;
    };
    assert_sum_of_cuts(deep, &nested);
    let per_node = 2 * u64::try_from(fixture_local_opens()).unwrap();
    for phase in Phase::ALL {
        let (flat, nested) = (flat.get(phase), nested.get(phase));
        let context = format!("{phase:?} {flat:?} {nested:?}");
        assert_eq!(nested.cuts.frames, flat.cuts.frames, "{context}");
        let added = nested.cuts.frame_nodes - flat.cuts.frame_nodes;
        assert!(added > 0, "{context}");
        assert!(added <= deep.invocation * flat.cuts.frames, "{context}");
        assert_eq!(nested.opens.entries, flat.opens.entries, "{context}");
        assert_eq!(
            nested.opens.directories,
            flat.opens.directories + per_node * added,
            "{context}"
        );
    }
}
