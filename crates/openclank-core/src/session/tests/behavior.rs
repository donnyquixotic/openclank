use super::*;
use crate::behavior::implementer_prefix;
use crate::provider::ToolChoice;

#[test]
fn behavior_reaches_each_frontend_request() {
    let expected = implementer_prefix();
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
    }
}
