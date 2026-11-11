use super::*;
use crate::permissions::{SecretPattern, builtin_policy};
use crate::record::{ConfigSource, PermissionMode};

#[derive(Default)]
struct Supplied {
    guidance: Mutex<Vec<SecretExclusions>>,
    prepared: Mutex<Vec<SecretExclusions>>,
    ran: Arc<Mutex<Vec<String>>>,
}

struct Read {
    path: String,
    exclusions: SecretExclusions,
    ran: Arc<Mutex<Vec<String>>>,
}

fn excluded(exclusions: &SecretExclusions, path: &str) -> bool {
    exclusions
        .as_slice()
        .iter()
        .any(|pattern| pattern.matches_components(path.split('/').map(str::as_bytes)))
}

impl ReadBackend for Supplied {
    fn implements(&self, _: ReadTool) -> bool {
        true
    }
    fn turn_guidance(
        &self,
        exclusions: &SecretExclusions,
        _: &Stop,
    ) -> Result<String, ReadFailure> {
        self.guidance.lock().unwrap().push(exclusions.clone());
        Ok(String::new())
    }
    fn prepare(&self, call: &ReadCall, exclusions: &SecretExclusions, _: &Stop) -> Prepared {
        self.prepared.lock().unwrap().push(exclusions.clone());
        let path = path(call);
        if excluded(exclusions, path) {
            return Prepared::Excluded;
        }
        Prepared::Ready(Box::new(Read {
            path: path.into(),
            exclusions: exclusions.clone(),
            ran: Arc::clone(&self.ran),
        }))
    }
}

impl PreparedRead for Read {
    fn run(self: Box<Self>, _: &Stop) -> Result<String, ReadFailure> {
        assert!(!excluded(&self.exclusions, &self.path));
        self.ran.lock().unwrap().push(self.path);
        Ok("read".into())
    }
}

fn patterns(set: &SecretExclusions) -> Vec<&str> {
    set.as_slice().iter().map(SecretPattern::as_str).collect()
}

#[test]
fn reads_use_snapshot_union_live_and_guidance_uses_the_current_turn_boundary() {
    let fs = SimFs::new();
    let provider = Arc::new(FakeProvider::new(vec![
        calls(&[
            ("s", "read", r#"{"path":"snapshot/file"}"#),
            ("l", "read", r#"{"path":"live/file"}"#),
            ("p", "read", r#"{"path":"public"}"#),
        ]),
        reply("done"),
        calls(&[("s2", "read", r#"{"path":"snapshot/file"}"#)]),
        reply("done"),
    ]));
    let backend = Arc::new(Supplied::default());
    let mut config = setup(Arc::clone(&provider), &PLAIN);
    config.policy = builtin_policy(PermissionMode::ReadOnly, config.policy.sandbox.clone());
    config.policy.secret_exclusions = Some(SecretExclusions::new(["snapshot/**".parse().unwrap()]));
    config.reads = Some(Arc::clone(&backend) as Arc<dyn ReadBackend>);
    let mut live = config.policy.clone();
    live.secret_exclusions = Some(SecretExclusions::new(["live/**".parse().unwrap()]));
    live.source = ConfigSource::RulesFile;
    let (publish, publications) = std::sync::mpsc::channel();
    let (sender, commands) = mpsc::channel(16);
    let mut published = false;
    let sink: EventSink = Box::new(move |event| {
        let EventKind::Record(appended) = event.kind else {
            return;
        };
        match appended.record.body {
            RecordBody::TurnStarted(_) if !published => {
                published = true;
                publish.send(live.clone()).unwrap();
                sender
                    .try_send(Command::Submit(submission("next")))
                    .unwrap();
            }
            RecordBody::TurnFinished(finished) if finished.turn == 2 => {
                sender.try_send(Command::Quit).unwrap();
            }
            _ => {}
        }
    });
    let mut session = Session::start(writer(&fs), config, sink).unwrap();
    session.publications = Some(publications);
    session.submit("go".into(), InputSource::ExecArg).unwrap();
    block_on(session.run(commands, Ending::Exec, CancellationToken::new())).unwrap();
    assert_eq!(
        backend.ran.lock().unwrap().as_slice(),
        ["public", "snapshot/file"]
    );
    let prepared = backend.prepared.lock().unwrap();
    assert_eq!(prepared.len(), 4);
    for set in &prepared[..3] {
        assert_eq!(patterns(set), ["live/**", "snapshot/**"]);
    }
    assert_eq!(patterns(&prepared[3]), ["live/**"]);
    let guidance = backend.guidance.lock().unwrap();
    assert_eq!(guidance.len(), 2);
    assert_eq!(patterns(&guidance[0]), ["snapshot/**"]);
    assert_eq!(patterns(&guidance[1]), ["live/**"]);
}

#[test]
fn absent_historical_fields_add_no_user_patterns_to_either_policy_leg() {
    for (snapshot, live, expected) in [
        (None, Some("live/**"), vec!["live/**"]),
        (Some("snapshot/**"), None, vec!["snapshot/**"]),
        (None, None, vec![]),
    ] {
        let fs = SimFs::new();
        let provider = Arc::new(FakeProvider::new(vec![]));
        let mut config = setup(provider, &PLAIN);
        config.policy.secret_exclusions =
            snapshot.map(|pattern: &str| SecretExclusions::new([pattern.parse().unwrap()]));
        let mut next = config.policy.clone();
        next.secret_exclusions =
            live.map(|pattern: &str| SecretExclusions::new([pattern.parse().unwrap()]));
        let mut session = Session::start(writer(&fs), config, Box::new(|_| {})).unwrap();
        session.publish_policy(next).unwrap();
        assert_eq!(patterns(&session.read_exclusions()), expected);
    }
}
