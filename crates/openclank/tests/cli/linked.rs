//! A configuration linked in from the folder a session works in is the
//! user's to change, not the model's.

use serde_json::json;

use super::*;
use crate::endpoint::command::tool_call;
use crate::endpoint::{KEY, fixture_config, serve, shell_call};

#[test]
fn the_real_file_behind_a_linked_configuration_is_never_changed_unasked() {
    for (mode, copied) in [
        ("ask", ("denied", "user")),
        ("allow", ("denied", "user")),
        // It runs, and the sandbox fails it.
        ("auto", ("error", "")),
    ] {
        let data = data_dir(&format!("linked-{mode}"));
        let (config, work) = (data.join("config"), worktree());
        for dir in [&config, &work.join("dots")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let reply = json!({"choices": [{
            "index": 0,
            "delta": {"content": "Done."},
            "finish_reason": "stop",
        }]});
        let (port, _server) = serve(vec![
            tool_call(
                "write",
                &json!({"path": "dots/config.toml", "content": "x"}),
            ),
            shell_call("cp dots/other.toml dots/config.toml"),
            format!("data: {reply}\n\ndata: [DONE]\n\n"),
        ]);
        let text = fixture_config(port);
        std::fs::write(work.join("dots/config.toml"), &text).unwrap();
        std::fs::write(work.join("dots/other.toml"), "x").unwrap();
        std::os::unix::fs::symlink(work.join("dots/config.toml"), config.join("config.toml"))
            .unwrap();
        let output = binary()
            .current_dir(&work)
            .args(["exec", "--mode", mode, "Change it."])
            .env("OPENCLANK_DATA_DIR", &data)
            .env("OPENCLANK_CONFIG_DIR", &config)
            .env("OPENCLANK_NO_KEYCHAIN", "1")
            .env("OPENCLANK_TEST_KEY", KEY)
            .env_remove("OPENCLANK_MODEL")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let outcomes: Vec<(String, String)> = session_lines(&data)
            .iter()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|record| record["type"] == "tool_outcome")
            .map(|record| {
                let text = |key: &str| record[key].as_str().unwrap_or_default().to_owned();
                (text("status"), text("reason"))
            })
            .collect();
        let expected = [("denied", "protected_path"), copied]
            .map(|(status, reason)| (status.to_owned(), reason.to_owned()));
        assert_eq!(outcomes, expected, "{mode}");
        assert_eq!(
            std::fs::read_to_string(config.join("config.toml")).unwrap(),
            text,
            "{mode}"
        );
    }
}

/// `doctor`'s line on the sandbox, run in `work` with `home` as the home
/// directory.
fn sandbox_line(data: &Path, work: &Path, home: &Path) -> String {
    let output = binary()
        .current_dir(work)
        .arg("doctor")
        .env("HOME", home)
        .env("OPENCLANK_DATA_DIR", data)
        .env("OPENCLANK_CONFIG_DIR", data.join("config"))
        .env("OPENCLANK_NO_KEYCHAIN", "1")
        .env_remove("OPENCLANK_MODEL")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .find(|line| line.contains(" sandbox "))
        .unwrap()
        .to_owned()
}

#[test]
fn doctor_says_why_auto_is_refused_in_a_folder_though_the_sandbox_works() {
    let data = data_dir("linked-doctor");
    let (config, work) = (data.join("config"), worktree());
    std::fs::create_dir_all(&config).unwrap();
    let held = || std::fs::read_dir(&work).unwrap().count();
    let before = held();
    let line = sandbox_line(&data, &work, &data);
    assert!(line.starts_with("ok "), "{line}");
    let line = sandbox_line(&data, &work, &work);
    assert!(
        line.starts_with("note ")
            && line.contains(", but not here: Auto mode doesn't start in your home directory"),
        "{line}"
    );
    std::os::unix::fs::symlink(work.join("rules.toml"), config.join("rules.toml")).unwrap();
    let line = sandbox_line(&data, &work, &data);
    assert!(
        line.starts_with("note ")
            && line.contains(", but not here: the sandbox can't protect `")
            && line.contains("which doesn't exist and a command could make"),
        "{line}"
    );
    assert_eq!(held(), before, "it made nothing");
    let line = sandbox_line(&data, Path::new("/"), &data);
    assert!(
        line.starts_with("note ")
            && line.contains("Auto mode doesn't start in your home directory or at a root")
            && !line.contains("isn't installed"),
        "{line}"
    );
}
