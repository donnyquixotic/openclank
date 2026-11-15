//! Application script calls require real prior captures and preserve a deterministic crash source.

use super::*;
use std::os::unix::fs::PermissionsExt as _;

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
    if case == "script-refresh" && step == 0 {
        let target = model.root.join("work/client");
        fs::copy("/bin/true", &target).unwrap();
        fs::set_permissions(target, fs::Permissions::from_mode(0o700)).unwrap();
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
        "script-wrapper-deny" | "script-wrapper-refresh" | "script-redirect-escape"
            if step == 0 =>
        {
            "/bin/printf never >out; /bin/true"
        }
        "script-error" if step == 0 => "/bin/false; /bin/false",
        "script-no" | "script-prompt-cancel" if step == 0 => "/bin/printf never >out; /bin/cat out",
        "script-refresh" if step == 0 => "./client; /bin/printf never >out",
        "script-no"
        | "script-refresh"
        | "script-error"
        | "script-wrapper-deny"
        | "script-wrapper-refresh"
        | "script-redirect-escape" => {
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
        json!({"script":source,"timeout_s":if case=="script-timeout" {1} else {20}}),
    ))
}
