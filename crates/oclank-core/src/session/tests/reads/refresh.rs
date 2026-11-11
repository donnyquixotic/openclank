use super::*;

#[derive(Clone, Copy)]
enum Scenario {
    Read,
    Guidance,
    GuidanceFailure,
    Cancel,
    CancelOnDrop,
}

struct Refresh {
    publish: std::sync::mpsc::Sender<Policy>,
    sender: mpsc::Sender<Command>,
    next: Policy,
    scenario: Scenario,
    source_load: bool,
    attempts: Mutex<Vec<Instant>>,
    prepared: Arc<Mutex<bool>>,
}

impl Refresh {
    fn load(&self, exclusions: &SecretExclusions, stop: &Stop) -> bool {
        assert!(
            !*self.prepared.lock().unwrap(),
            "previous preparation must be dropped"
        );
        let mut attempts = self.attempts.lock().unwrap();
        attempts.push(stop.deadline());
        if attempts.len() == 1 {
            assert_eq!(exclusions.as_slice(), []);
            if !self.source_load {
                self.publish.send(self.next.clone()).unwrap();
            }
            self.sender
                .try_send(if matches!(self.scenario, Scenario::Cancel) {
                    Command::Cancel
                } else if self.source_load {
                    Command::ReloadPermissions
                } else {
                    Command::Submit(submission("queued"))
                })
                .unwrap();
            true
        } else {
            assert_eq!(attempts.len(), 2);
            assert_eq!(exclusions.as_slice()[0].as_str(), "private/**");
            false
        }
    }
}

struct Held {
    prepared: Arc<Mutex<bool>>,
    on_drop: Option<mpsc::Sender<Command>>,
}
impl Drop for Held {
    fn drop(&mut self) {
        *self.prepared.lock().unwrap() = false;
        if let Some(sender) = &self.on_drop {
            sender.try_send(Command::Cancel).unwrap();
        }
    }
}
impl PreparedRead for Held {
    fn run(self: Box<Self>, _: &Stop) -> Result<String, ReadFailure> {
        panic!("stale read must never dispatch")
    }
}

impl ReadBackend for Refresh {
    fn implements(&self, _: ReadTool) -> bool {
        true
    }
    fn turn_guidance(
        &self,
        exclusions: &SecretExclusions,
        stop: &Stop,
    ) -> Result<String, ReadFailure> {
        if !matches!(
            self.scenario,
            Scenario::Guidance | Scenario::GuidanceFailure
        ) {
            return Ok(String::new());
        }
        if self.load(exclusions, stop) {
            if matches!(self.scenario, Scenario::GuidanceFailure) {
                Err(ReadFailure::Failed("stale failure".into()))
            } else {
                Ok("stale guidance".into())
            }
        } else {
            Ok("fresh guidance".into())
        }
    }
    fn prepare(&self, _: &ReadCall, exclusions: &SecretExclusions, stop: &Stop) -> Prepared {
        if self.load(exclusions, stop) {
            *self.prepared.lock().unwrap() = true;
            Prepared::Ready(Box::new(Held {
                prepared: Arc::clone(&self.prepared),
                on_drop: matches!(self.scenario, Scenario::CancelOnDrop)
                    .then(|| self.sender.clone()),
            }))
        } else {
            Prepared::Excluded
        }
    }
}

fn refresh(scenario: Scenario, source_load: bool) {
    let guidance = matches!(scenario, Scenario::Guidance | Scenario::GuidanceFailure);
    let fs = SimFs::new();
    let responses = if guidance {
        vec![reply("done")]
    } else {
        vec![
            calls(&[("r", "read", r#"{"path":"private/file"}"#)]),
            reply("done"),
        ]
    };
    let provider = Arc::new(FakeProvider::new(responses));
    let mut config = setup(Arc::clone(&provider), &PLAIN);
    let mut next = config.policy.clone();
    next.secret_exclusions = Some(SecretExclusions::new(["private/**".parse().unwrap()]));
    if source_load {
        use super::super::reload::{Script, ready};
        config.sources = Some(Script::new(vec![Ok(ready(
            next.clone(),
            PermissionMode::FullAuto,
        ))]));
    }
    let (publish, publications) = std::sync::mpsc::channel();
    let (sender, commands) = mpsc::channel(8);
    let backend = Arc::new(Refresh {
        publish,
        sender,
        next,
        scenario,
        source_load,
        attempts: Mutex::default(),
        prepared: Arc::default(),
    });
    config.reads = Some(Arc::clone(&backend) as Arc<dyn ReadBackend>);
    let mut session = Session::start(writer(&fs), config, Box::new(|_| {})).unwrap();
    session.publications = Some(publications);
    session.inbox = Some(commands);
    session.submit("go".into(), InputSource::ExecArg).unwrap();
    let finished = block_on(session.run_turn(&CancellationToken::new())).unwrap();
    let attempts = backend.attempts.lock().unwrap();
    if matches!(scenario, Scenario::Cancel | Scenario::CancelOnDrop) {
        assert_eq!(attempts.len(), 1, "cancellation wins over refresh");
        assert_eq!(finished.reason, TurnEnd::Cancelled);
        assert!(!*backend.prepared.lock().unwrap());
        assert!(!bodies_of(&fs).iter().any(|body| matches!(
            body,
            RecordBody::PermissionDecided(_) | RecordBody::ToolIntent(_)
        )));
        return;
    }
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0], attempts[1], "refresh must retain the deadline");
    let bodies = bodies_of(&fs);
    if guidance {
        assert!(
            provider.requests()[0]
                .system
                .iter()
                .any(|block| block.text == "fresh guidance")
        );
        assert!(
            !provider.requests()[0]
                .system
                .iter()
                .any(|block| block.text == "stale guidance")
        );
        assert!(
            !bodies
                .iter()
                .any(|body| matches!(body, RecordBody::Error(_)))
        );
    } else {
        let records = op_records(&bodies, ops(&bodies)[0]);
        assert_eq!(
            records
                .iter()
                .filter(|body| matches!(body, RecordBody::PermissionDecided(_)))
                .count(),
            1
        );
        assert_eq!(outcome(&bodies, ops(&bodies)[0]).status, ToolStatus::Denied);
        assert!(
            !records
                .iter()
                .any(|body| matches!(body, RecordBody::ToolIntent(_)))
        );
    }
}

#[test]
fn policy_change_refreshes_a_read_and_joins_its_discarded_preparation() {
    refresh(Scenario::Read, false);
}
#[test]
fn policy_change_discards_stale_guidance_before_the_turn() {
    refresh(Scenario::Guidance, false);
}
#[test]
fn policy_change_discards_a_stale_guidance_failure() {
    refresh(Scenario::GuidanceFailure, false);
}

#[test]
fn cancellation_with_a_policy_change_stops_without_refresh_or_decision() {
    refresh(Scenario::Cancel, false);
}

#[test]
fn cancellation_during_stale_preparation_drop_stops_without_refresh_or_decision() {
    refresh(Scenario::CancelOnDrop, false);
}

#[test]
fn source_reload_refreshes_reads_and_guidance_before_exposure_or_decision() {
    for scenario in [
        Scenario::Read,
        Scenario::Guidance,
        Scenario::GuidanceFailure,
    ] {
        refresh(scenario, true);
    }
}
