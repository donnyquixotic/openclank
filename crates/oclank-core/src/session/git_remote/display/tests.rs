use super::*;

const COMMON: &str = "Git runs with your network access and saved logins.\nThis server can send Git on to other addresses, including ones inside your network, and your saved logins may be used there.\nGit will not ask for a password in OpenClank's terminal. A credential manager, SSH agent or SSH program you installed may open its own sign-in window or browser, including for those other addresses.\n";

#[test]
fn remote_prompt_wording_pins_each_operation_and_helper_disclosure() {
    let urls = vec!["https://git.example.invalid/team/app.git".to_owned()];
    for (operation, line, extra) in [
        (
            RemoteOperation::Fetch { remote: "origin" },
            "Fetch from `origin`?",
            "",
        ),
        (
            RemoteOperation::Pull {
                remote: "origin",
                branch: "refs/heads/main",
            },
            "Pull `refs/heads/main` from `origin`?",
            "Pull also updates your files. Filters you have installed, such as Git LFS, may then contact addresses chosen by files in the repository.\n",
        ),
        (
            RemoteOperation::Push {
                remote: "origin",
                local: "refs/heads/main",
                destination: "refs/heads/review",
            },
            "Push `refs/heads/main` to `origin` as `refs/heads/review`?",
            "What you push may be delivered to those addresses.\n",
        ),
    ] {
        let description = RemoteDescription {
            operation,
            urls: EffectiveRemoteUrls::new(&urls).unwrap(),
        };
        assert_eq!(
            description.display(&Redactor::new()).unwrap(),
            format!(
                "{line}\n{}\n\n{COMMON}{extra}Approve only if you trust this server.",
                urls[0]
            )
        );
    }
}

#[test]
fn remote_prompt_lists_all_urls_in_order_with_plural_server_warning() {
    let urls = vec![
        "ssh://git@first.example.invalid/a".to_owned(),
        "https://second.example.invalid/b".to_owned(),
    ];
    let description = RemoteDescription {
        operation: RemoteOperation::Fetch { remote: "origin" },
        urls: EffectiveRemoteUrls::new(&urls).unwrap(),
    };
    let display = description.display(&Redactor::new()).unwrap();
    assert!(display.starts_with(&format!(
        "Fetch from `origin`?\n{}\n{}\n\n",
        urls[0], urls[1]
    )));
    assert!(display.contains("These servers can send Git on to other addresses, including ones inside your network, and your saved logins may be used there."));
    assert!(display.ends_with("Approve only if you trust these servers."));
}

#[test]
fn ordinary_https_userinfo_is_masked_but_original_credentials_withhold_the_prompt() {
    let mut redactor = Redactor::new();
    redactor.add_known_value("owned-saved-credential").unwrap();
    let urls = vec!["https://ordinary-user@git.example.invalid/repository".into()];
    let description = RemoteDescription {
        operation: RemoteOperation::Fetch { remote: "origin" },
        urls: EffectiveRemoteUrls::new(&urls).unwrap(),
    };
    let display = description.display(&redactor).unwrap();
    assert!(display.contains("https://***@git.example.invalid/repository"));
    assert!(!display.contains("ordinary-user"));
    assert!(urls[0].contains("ordinary-user"));
    for url in [
        "https://owned-saved-credential@git.example.invalid/repository",
        "https://git.example.invalid/owned-saved-credential",
    ] {
        let urls = vec![url.into()];
        let description = RemoteDescription {
            operation: RemoteOperation::Fetch { remote: "origin" },
            urls: EffectiveRemoteUrls::new(&urls).unwrap(),
        };
        assert!(matches!(
            description.display(&redactor),
            Err(DisplayError::Withheld)
        ));
    }
}

#[test]
fn incomplete_or_unsafe_url_lists_refuse_and_over_bound_displays_never_cut() {
    for urls in [
        vec![],
        vec![String::new()],
        vec!["https://example.invalid/a\nb".into()],
        vec!["https://example.invalid/a b".into()],
        vec!["x".repeat(8193)],
        vec!["https://example.invalid".into(); 33],
    ] {
        assert!(matches!(
            EffectiveRemoteUrls::new(&urls),
            Err(DisplayError::Urls)
        ));
    }
    let urls = vec![format!("https://example.invalid/{}", "x".repeat(8155)); 8];
    let description = RemoteDescription {
        operation: RemoteOperation::Fetch { remote: "origin" },
        urls: EffectiveRemoteUrls::new(&urls).unwrap(),
    };
    assert!(matches!(
        description.display(&Redactor::new()),
        Err(DisplayError::TooLarge)
    ));
}
