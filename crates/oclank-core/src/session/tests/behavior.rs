use super::*;
use crate::behavior::implementer_prefix;
use crate::provider::ToolChoice;
use crate::record::ContentHash;

#[test]
fn behavior_reaches_each_frontend_request_and_its_recorded_hash() {
    let expected = implementer_prefix();
    let bytes: String = expected.iter().map(|block| block.text.as_str()).collect();
    let hash = ContentHash::of(bytes.as_bytes());
    for source in [InputSource::Tui, InputSource::Stdin, InputSource::ExecArg] {
        let mut h = harness(vec![reply("First."), reply("Second.")]);
        h.session.system = implementer_prefix();
        for input in ["One.", "Two."] {
            h.session.submit(input.to_owned(), source).unwrap();
            let finished = block_on(h.session.run_turn(&CancellationToken::new())).unwrap();
            assert_eq!(finished.reason, TurnEnd::Completed);
        }
        let requests = h.provider.requests();
        assert_eq!(requests.len(), 2);
        for request in requests {
            assert_eq!(request.system, expected);
            assert_eq!(request.tools, []);
            assert_eq!(request.tool_choice, ToolChoice::None);
        }
        let mut turns = 0;
        let mut reservations = 0;
        for body in h.bodies() {
            match body {
                RecordBody::TurnStarted(started) => {
                    assert_eq!(started.context.prefix_hash, hash);
                    turns += 1;
                }
                RecordBody::RequestReserved(reserved) => {
                    assert_eq!(reserved.prefix_hash, hash);
                    reservations += 1;
                }
                _ => {}
            }
        }
        assert_eq!((turns, reservations), (2, 2));
    }
}
