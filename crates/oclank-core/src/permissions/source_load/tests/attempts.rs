use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use super::*;

struct Script(Mutex<VecDeque<Attempt>>);

impl PolicySource for Script {
    fn attempt(&self, request: Request) -> SourceFuture {
        assert_eq!(request.current.mode, PermissionMode::Ask);
        assert_eq!(request.max_mode, PermissionMode::AutoEdit);
        assert_eq!(request.activity, Activity::Active);
        assert_eq!(request.acknowledged.unwrap(), question(Activity::Active));
        assert_eq!(request.deferred, question(Activity::Active).deferred());
        Box::pin(std::future::ready(Ok(self
            .0
            .lock()
            .unwrap()
            .pop_front()
            .unwrap())))
    }
}

fn next(source: &dyn PolicySource) -> Attempt {
    let mut attempt = source.attempt(Request {
        current: Arc::new(policy(PermissionMode::Ask)),
        max_mode: PermissionMode::AutoEdit,
        activity: Activity::Active,
        acknowledged: Some(question(Activity::Active)),
        deferred: question(Activity::Active).deferred(),
    });
    match attempt
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(result) => result.unwrap(),
        Poll::Pending => panic!("scripted result should be ready"),
    }
}

#[test]
fn a_source_and_its_future_transfer_typed_attempts_across_threads() {
    let expected = question(Activity::Active);
    let source: Arc<dyn PolicySource> = Arc::new(Script(Mutex::new(VecDeque::from([
        Attempt::Question(expected.clone()),
        Attempt::Restart,
        Attempt::Ready(Ready {
            loaded: Loaded {
                commands: crate::permissions::CommandRules::default(),
                policy: policy(PermissionMode::Ask),
                max_mode: PermissionMode::AutoEdit,
                diagnostics: Vec::new(),
            },
            deferred: expected.deferred(),
        }),
    ]))));
    let other = Arc::clone(&source);
    let Attempt::Question(actual) = std::thread::spawn(move || next(&*other)).join().unwrap()
    else {
        panic!("expected question");
    };
    assert_eq!(actual, expected);
    assert!(matches!(next(&*source), Attempt::Restart));
    let Attempt::Ready(loaded) = next(&*source) else {
        panic!("expected complete candidate");
    };
    assert_eq!(loaded.loaded.policy, policy(PermissionMode::Ask));
    assert_eq!(loaded.loaded.max_mode, PermissionMode::AutoEdit);
    assert_eq!(loaded.deferred, expected.deferred());
}
