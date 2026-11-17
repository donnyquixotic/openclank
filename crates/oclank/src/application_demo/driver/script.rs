//! Real terminal approvals drive compound commands, refusals, cancellation,
//! and crashes around a command's intent that resume then closes.

use super::*;

pub(super) fn exercise(case: &str) {
    let scratch = Scratch::created("script-application");
    let root = fs::canonicalize(&scratch).unwrap();
    let _evidence = Evidence {
        root: root.clone(),
        destination: std::env::var_os("OCLANK_DEMO_EVIDENCE")
            .map(|path| PathBuf::from(path).join(case)),
    };
    configure(&root);
    nix::sys::prctl::set_child_subreaper(true).unwrap();
    let _cleanup = crate::command::fixture_process::Cleanup;
    let mut terminal = launch(&root, case);
    terminal.until(|_| ready(&root, 0));
    terminal.keys("Run the requested script and verify its actual result.\r");
    let first = pending(&root, &mut terminal);
    assert_pending(&root, first);
    assert!(!root.join("work/out").exists());
    if matches!(case, "script-ask" | "script-auto-edit") {
        terminal.keys("y");
        let second = pending_after(&root, &mut terminal, first);
        assert_pending(&root, second);
        assert_eq!(fs::read(root.join("work/out")).unwrap(), b"fixture-first");
        terminal.keys("\r");
        finish(&root, &mut terminal);
        assert_eq!(
            fs::read(root.join("work/out")).unwrap(),
            b"fixture-firstfixture-second"
        );
        verify_success(&root);
    } else if matches!(case, "script-no" | "script-prompt-cancel") {
        refuse(&root, case, first, &mut terminal);
    } else if case == "script-error" {
        terminal.keys("y");
        finish(&root, &mut terminal);
        assert!(
            records(&root)
                .iter()
                .any(|record| record["type"] == "tool_outcome"
                    && record["status"] == "error"
                    && record["exit"]["code"] == 1)
        );
    } else if case.starts_with("script-crash-") {
        crash(&root, case, first, &mut terminal);
    } else {
        terminal.keys("y");
        terminal.until(|_| root.join("work/tree.json").exists());
        if case == "script-cancel" {
            let previous = frame(&root).unwrap()["frame"].as_u64().unwrap();
            terminal.until(|_| ready(&root, previous));
            terminal.keys("\x03");
        }
        finish(&root, &mut terminal);
        let status = if case == "script-cancel" {
            "cancelled"
        } else {
            "timeout"
        };
        assert!(
            records(&root)
                .iter()
                .any(|record| record["type"] == "tool_outcome" && record["status"] == status)
        );
        verify_tree_gone(&root);
        assert!(!root.join("work/out").exists());
    }
    fs::write(root.join("terminal.log"), terminal.shown()).unwrap();
}

fn refuse(root: &Path, case: &str, first: u64, terminal: &mut Terminal) {
    assert_pending(root, first);
    terminal.keys(if case == "script-no" { "n" } else { "\x03" });
    terminal.until(|_| {
        assert!(
            !records(root)
                .iter()
                .any(|record| matches!(record["type"].as_str(), Some("tool_intent"))),
            "denied script dispatched"
        );
        root.join("finished").exists()
    });
    finish(root, terminal);
    let all = records(root);
    assert!(
        !all.iter()
            .any(|record| matches!(record["type"].as_str(), Some("tool_intent")))
    );
    assert!(
        all.iter()
            .any(|record| record["type"] == "tool_outcome" && record["status"] == "denied")
    );
    assert!(!root.join("work/out").exists());
}

fn pending(root: &Path, terminal: &mut Terminal) -> u64 {
    pending_after(root, terminal, 0)
}

fn pending_after(root: &Path, terminal: &mut Terminal, after: u64) -> u64 {
    let mut result = None;
    terminal.until(|_| {
        assert!(
            !root.join("finished").exists(),
            "script settled without a prompt: {:?}",
            records(root)
        );
        let shown = frame(root);
        result = records(root)
            .iter()
            .filter(|record| record["type"] == "approval_requested")
            .filter_map(|record| record["op"].as_u64())
            .find(|op| *op > after && shown.as_ref().is_some_and(|frame| frame["op"] == *op));
        result.is_some()
    });
    result.unwrap()
}

fn assert_pending(root: &Path, op: u64) {
    let all = records(root);
    assert!(
        !all.iter()
            .any(|record| record["op"] == op
                && matches!(record["type"].as_str(), Some("tool_intent")))
    );
    let requested = all
        .iter()
        .find(|record| record["type"] == "approval_requested" && record["op"] == op)
        .unwrap();
    let display = requested["display"].as_str().unwrap();
    assert!(display.starts_with("$ /bin/"), "{display}");
    assert!(display.contains("redirects to a file"), "{display}");
    assert!(requested.get("always").is_none(), "{requested}");
}

fn finish(root: &Path, terminal: &mut Terminal) {
    terminal.until(|_| root.join("finished").exists());
    let previous = frame(root).unwrap()["frame"].as_u64().unwrap();
    terminal.until(|_| ready(root, previous));
    terminal.keys("\x04");
    assert_eq!(terminal.wait(), 0, "{}", terminal.shown());
    assert!(terminal.cooked());
}

fn verify_success(root: &Path) {
    let all = records(root);
    let intents = all
        .iter()
        .filter(|record| record["type"] == "tool_intent")
        .collect::<Vec<_>>();
    assert_eq!(intents.len(), 2);
    assert_eq!(
        all.iter()
            .filter(|record| record["type"] == "approval_requested")
            .count(),
        2
    );
    for intent in intents {
        assert!(intent["args"]["command"].is_string());
        let call = all
            .iter()
            .find(|record| record["type"] == "tool_call" && record["op"] == intent["op"])
            .unwrap();
        let called = all
            .iter()
            .filter(|record| record["type"] == "model_output")
            .flat_map(|output| output["content"].as_array().unwrap())
            .find(|block| block["id"] == call["call_id"])
            .unwrap();
        assert_eq!(called["args"], intent["args"]);
        assert!(
            all.iter()
                .any(|record| record["type"] == "approval_answered"
                    && record["op"] == intent["op"]
                    && record["answer"] == "yes"
                    && record["intent_hash"] == intent["intent_hash"])
        );
    }
    assert_eq!(
        all.iter()
            .filter(|record| record["type"] == "tool_outcome" && record["status"] == "ok")
            .count(),
        2
    );
    assert!(
        !all.iter()
            .any(|record| record["type"] == "approval_answered" && record["answer"] == "always")
    );
}

fn crash(root: &Path, case: &str, op: u64, terminal: &mut Terminal) {
    fs::write(root.join("queue-go"), b"go").unwrap();
    terminal.until(|_| {
        records(root)
            .iter()
            .any(|record| record["type"] == "user_input" && record["text"] == "queued before crash")
    });
    assert_pending(root, op);
    terminal.keys("y");
    terminal.until(|_| root.join("crash-point").exists());
    let started = case == "script-crash-started";
    if started {
        terminal.until(|_| root.join("work/tree.json").exists());
    } else {
        assert!(!root.join("work/invocations").exists());
    }
    let before = records(root);
    assert!(
        before
            .iter()
            .any(|record| record["type"] == "tool_intent" && record["args"]["command"].is_string())
    );
    assert!(!before.iter().any(|record| record["type"] == "tool_outcome"));
    fs::write(root.join("crash-go"), b"go").unwrap();
    assert_eq!(terminal.wait(), 86, "{}", terminal.shown());
    drop(crate::command::fixture_process::Cleanup);
    if started {
        verify_tree_gone(root);
    }
    reopen(root);
}

fn reopen(root: &Path) {
    let id = fs::read_to_string(root.join("id")).unwrap();
    let marker = fs::read(root.join("work/invocations")).ok();
    let intent = records(root)
        .into_iter()
        .find(|record| record["type"] == "tool_intent")
        .unwrap();
    resume_twice(
        root,
        |pass| resume_traced(root, &id, pass),
        || {
            assert_eq!(
                fs::read(root.join("work/invocations")).ok(),
                marker,
                "resume reran the script"
            );
            assert!(!root.join("work/out").exists());
            assert!(records(root).contains(&intent));
        },
    );
}

/// The pre-exec trace belongs to the same PID and namespace as the actual production resume entry.
fn resume_traced(root: &Path, id: &str, pass: usize) -> Terminal {
    const TRACE: &str = r"import json,os,pathlib,sys
root=pathlib.Path(sys.argv[1])
paths=[]
for path in [pathlib.Path('/tmp/.git'),root/'work/.git']:
    try:
        st=path.lstat()
        result={'dev':st.st_dev,'ino':st.st_ino,'mode':st.st_mode,'len':st.st_size}
    except OSError as error:
        result={'error':str(error)}
    paths.append({'path':str(path),'metadata':result})
label='resume-'+sys.argv[2]
(root/('scope-'+label+'.json')).write_text(json.dumps({'stage':label,'pid':os.getpid(),'namespace':os.readlink('/proc/self/ns/mnt'),'paths':paths},indent=2))
(root/('mounts-'+label)).write_bytes(pathlib.Path('/proc/self/mountinfo').read_bytes())
os.execv(sys.argv[3],sys.argv[3:])
";
    let mut command = CommandBuilder::new("/usr/bin/python3");
    command.env_clear();
    command.args(["-I", "-S", "-c", TRACE]);
    command.arg(root);
    command.arg(pass.to_string());
    command.arg(binary());
    command.args(["--resume", id]);
    Terminal::spawn(root, command)
}

#[test]
fn application_compound_commands_ask_each_time_in_ask_and_auto_edit() {
    for case in ["script-ask", "script-auto-edit"] {
        isolated(case);
    }
}
#[test]
fn application_script_no_and_cancel_prevent_dispatch() {
    for case in ["script-no", "script-prompt-cancel"] {
        isolated(case);
    }
}
#[test]
fn application_script_native_cancellation_and_timeout_stop_the_command() {
    for case in ["script-cancel", "script-timeout", "script-error"] {
        isolated(case);
    }
}
#[test]
fn application_script_intent_and_process_crashes_reopen_same_files_once() {
    for case in ["script-crash-intent", "script-crash-started"] {
        isolated(case);
    }
}
