//! Application script calls require real prior captures and preserve a deterministic crash source.

use super::*;

pub(super) fn call(
    model: &Model,
    step: usize,
    previous: Option<(&String, bool)>,
) -> Option<(&'static str, Value)> {
    let case = model.case.as_str();
    if step > 0
        && matches!(
            case,
            "script-prompt-cancel"
                | "script-cancel"
                | "script-timeout"
                | "script-crash-intent"
                | "script-crash-started"
        )
    {
        panic!("stopped or crashed script must not make another model request");
    }
    let source = match case {
        "script-ask" | "script-auto-edit" if step < 2 => {
            if step == 1 {
                let (text, error) = previous.unwrap();
                assert!(
                    !error
                        && text.contains("fixture-first")
                        && text.contains("fixture-first/usr/bin\n"),
                    "actual first capture required: {text}"
                );
                "/bin/printf fixture-second >>out; /bin/cat out"
            } else {
                "/bin/printf fixture-first >out; /bin/cat out; /usr/bin/printenv PATH"
            }
        }
        "script-ask" | "script-auto-edit" => {
            assert_eq!(step, 2);
            let (text, error) = previous.unwrap();
            assert!(
                !error && text.contains("fixture-firstfixture-second"),
                "actual second capture required: {text}"
            );
            return None;
        }
        "script-error" if step == 0 => "/bin/false 2>err.log; /bin/false",
        "script-no" | "script-prompt-cancel" if step == 0 => "/bin/printf never >out; /bin/cat out",
        "script-no" | "script-error" => {
            assert_eq!(step, 1);
            let (_, error) = previous.unwrap();
            assert!(error, "denied script result required");
            return None;
        }
        "script-cancel" | "script-timeout" | "script-crash-intent" | "script-crash-started" => {
            "/bin/printf run >>invocations; /usr/bin/python3 tree.py; /bin/printf never >out"
        }
        _ => panic!("unknown script application case {case}"),
    };
    Some((
        "shell",
        json!({"command":source,"timeout_s":if case=="script-timeout" {1} else {20}}),
    ))
}
