use super::*;
use serde_json::Value;

fn git() -> GitDirectories {
    GitDirectories::new("/work/proj/.git".to_owned(), "/work/proj/.git".to_owned()).unwrap()
}

fn edit_headers(fs: &SimFs, mut edit: impl FnMut(&mut Value)) {
    for segment in 1..=2 {
        let path = layout().segment(segment);
        let Some(bytes) = fs.snapshot().get(&path).cloned() else {
            continue;
        };
        let mut output = Vec::new();
        for line in String::from_utf8(bytes).unwrap().lines() {
            let mut value: Value = serde_json::from_str(line).unwrap();
            if value["type"] == "header" {
                edit(&mut value);
            } else if value["type"] == "segment_closed" {
                edit(&mut value["next_header"]);
            }
            serde_json::to_writer(&mut output, &value).unwrap();
            output.push(b'\n');
        }
        fs.put(&path, &output);
    }
}

fn assert_introduced(records: &[Record]) {
    let headers: Vec<_> = records
        .iter()
        .filter_map(|record| match &record.body {
            RecordBody::Header(header) => Some(header),
            _ => None,
        })
        .collect();
    assert_eq!(headers.len(), 2);
    assert_eq!(headers[0].git, None);
    assert_eq!(headers[1].git, Some(git()));
    assert!(
        headers
            .iter()
            .all(|header| header.repository == "/work/proj" && header.worktree == "/work/proj")
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| matches!(record.body, RecordBody::Policy(_)))
            .count(),
        1
    );
}

#[test]
fn schema_upgrade_records_are_complete_before_and_after_git_introduction() {
    for resume_directly in [false, true] {
        let fs = Builder::new(PermissionMode::Ask).crash();
        let bytes = fs.snapshot()[&layout().segment(1)].clone();
        let mut output = Vec::new();
        for (index, line) in String::from_utf8(bytes)
            .unwrap()
            .lines()
            .take(2)
            .enumerate()
        {
            let mut value: Value = serde_json::from_str(line).unwrap();
            if index == 0 {
                value["schema"] = json!(0);
            }
            serde_json::to_writer(&mut output, &value).unwrap();
            output.push(b'\n');
        }
        fs.put(&layout().segment(1), &output);
        let records = if resume_directly {
            let mut resumed = try_resume(&fs).unwrap();
            resumed.upgrade_git(git()).unwrap();
            assert_eq!(resumed.records().len(), 7);
            assert_eq!(
                resumed.replay,
                Replay::fold(resumed.records(), &Payloads::new(&fs, &layout())).unwrap()
            );
            resumed.records().to_vec()
        } else {
            let opened = open(Arc::new(fs.clone()), Arc::new(Redactor::new()), layout()).unwrap();
            assert_eq!(opened.records.len(), 4);
            opened.records
        };
        assert_eq!(
            records.iter().map(|record| record.seq).collect::<Vec<_>>(),
            (1..=records.len() as u64).map(Seq).collect::<Vec<_>>()
        );
        assert_eq!(records_of(&fs), records);
    }
}

#[test]
fn upgrade_git_keeps_records_replay_and_original_header_consistent() {
    let fs = Builder::new(PermissionMode::Ask).crash();
    let mut resumed = try_resume(&fs).unwrap();
    let original = resumed.records().to_vec();
    resumed.upgrade_git(git()).unwrap();
    assert_eq!(&resumed.records()[..original.len()], original);
    assert_eq!(resumed.records().len(), original.len() + 2);
    assert_eq!(
        resumed.replay,
        Replay::fold(resumed.records(), &Payloads::new(&fs, &layout())).unwrap()
    );
    assert_introduced(resumed.records());
    let after = resumed.records().to_vec();
    fs.plan(0, Fault::Fail);
    resumed.upgrade_git(git()).unwrap();
    assert_eq!(fs.steps(), 0);
    assert_eq!(resumed.records(), after);
    let other = GitDirectories::new("/different".to_owned(), "/different".to_owned()).unwrap();
    assert!(matches!(
        resumed.upgrade_git(other),
        Err(GitUpgradeError::Mismatch)
    ));
    assert_eq!(fs.steps(), 0);
    assert!(matches!(
        resumed.session.writer.rotate_with_git(git()),
        Err(WriteError::GitAlreadyBound)
    ));
    assert_eq!(fs.steps(), 0);
    fs.plan(usize::MAX, Fault::Fail);
    let mut writer = resumed.into_writer();
    writer.rotate().unwrap();
    drop(writer);
    let records = records_of(&fs);
    let last = records
        .iter()
        .rev()
        .find_map(|record| match &record.body {
            RecordBody::Header(header) => Some(header),
            _ => None,
        })
        .unwrap();
    assert_eq!(last.git, Some(git()));
}

#[test]
fn legacy_root_changes_refuse_before_rotation_and_leave_the_writer_usable() {
    for field in ["repository", "worktree"] {
        let mut builder = Builder::new(PermissionMode::Ask);
        builder.writer.rotate().unwrap();
        let fs = builder.crash();
        edit_headers(&fs, |header| {
            if header["segment"] == 2 {
                header[field] = json!("/different");
            }
        });
        let mut resumed = try_resume(&fs).unwrap();
        let original = resumed.records().to_vec();
        fs.plan(0, Fault::Fail);
        assert!(matches!(
            resumed.upgrade_git(git()),
            Err(GitUpgradeError::Mismatch)
        ));
        assert_eq!(fs.steps(), 0);
        assert_eq!(resumed.records(), original);
        assert_eq!(resumed.writer().damage(), None);
    }
}

#[test]
fn every_fresh_upgrade_identity_is_screened_before_io() {
    const KEY: &str = "git-upgrade-known-value";
    for field in ["repository", "worktree", "git", "common"] {
        let fs = Builder::new(PermissionMode::Ask).crash();
        if matches!(field, "repository" | "worktree") {
            edit_headers(&fs, |header| header[field] = json!(format!("/work/{KEY}")));
        }
        let mut redactor = Redactor::new();
        redactor.add_known_value(KEY).unwrap();
        let effects: Arc<dyn Effects> = Arc::new(fs.clone());
        let mut resumed = resume(
            &effects,
            &Arc::new(redactor),
            &layout(),
            &Found,
            &Rules::default(),
        )
        .unwrap();
        let identity = GitDirectories::new(
            if field == "git" {
                format!("/work/{KEY}")
            } else {
                "/work/proj/.git".to_owned()
            },
            if field == "common" {
                format!("/work/{KEY}")
            } else {
                "/work/proj/.git".to_owned()
            },
        )
        .unwrap();
        let original = resumed.records().to_vec();
        fs.plan(0, Fault::Fail);
        assert!(matches!(
            resumed.upgrade_git(identity),
            Err(GitUpgradeError::Write(WriteError::CredentialInExecutable))
        ));
        assert_eq!(fs.steps(), 0);
        assert_eq!(resumed.records(), original);
        assert_eq!(resumed.writer().damage(), None);
    }
}

#[test]
fn invalid_legacy_paths_remain_readable_but_cannot_gain_fresh_git_identity() {
    for field in ["repository", "worktree"] {
        let fs = Builder::new(PermissionMode::Ask).crash();
        edit_headers(&fs, |header| header[field] = json!("old\nroot"));
        let mut resumed = try_resume(&fs).unwrap();
        fs.plan(0, Fault::Fail);
        assert!(matches!(
            resumed.upgrade_git(git()),
            Err(GitUpgradeError::Write(WriteError::InvalidIdentityPath(_)))
        ));
        assert_eq!(fs.steps(), 0);
        assert_eq!(resumed.writer().damage(), None);
    }
}

#[test]
fn a_successor_declaration_alone_cannot_change_the_recorded_roots() {
    for field in ["repository", "worktree"] {
        let fs = Builder::new(PermissionMode::Ask).crash();
        let mut resumed = try_resume(&fs).unwrap();
        let RecordBody::Header(mut header) = resumed.records()[0].body.clone() else {
            unreachable!()
        };
        header.segment = 2;
        header.previous = Some(Layout::segment_name(1));
        header.first_seq = Seq(resumed.records().last().unwrap().seq.0 + 2);
        if field == "repository" {
            header.repository = "/different".to_owned();
        } else {
            header.worktree = "/different".to_owned();
        }
        let next_header = Record {
            seq: header.first_seq,
            at: header.created_at.clone(),
            body: RecordBody::Header(header),
            redacted: false,
        };
        resumed
            .append(RecordBody::SegmentClosed(SegmentClosed {
                next: Layout::segment_name(2),
                next_header: Box::new(next_header),
            }))
            .unwrap();
        let original = resumed.records().to_vec();
        fs.plan(0, Fault::Fail);
        assert!(matches!(
            resumed.upgrade_git(git()),
            Err(GitUpgradeError::Mismatch)
        ));
        assert_eq!(fs.steps(), 0);
        assert_eq!(resumed.records(), original);
        assert_eq!(resumed.writer().damage(), None);
    }
}

#[test]
fn every_rotation_failure_and_crash_cut_recovers_one_git_introduction() {
    for fault in [Fault::Fail, Fault::Stop] {
        for at in 0.. {
            let fs = Builder::new(PermissionMode::Ask).crash();
            let mut resumed = try_resume(&fs).unwrap();
            resumed.sync_pending().unwrap();
            fs.plan(at, fault);
            let result = resumed.upgrade_git(git());
            let reached = fs.steps() > at;
            if result.is_err() {
                assert!(resumed.writer().damage().is_some());
            }
            drop(resumed);
            for keep in [0, usize::MAX] {
                let crashed = fs.crash(keep);
                let mut recovered = try_resume(&crashed).unwrap();
                recovered.upgrade_git(git()).unwrap();
                assert_introduced(recovered.records());
                assert_eq!(
                    recovered.replay,
                    Replay::fold(recovered.records(), &Payloads::new(&crashed, &layout())).unwrap()
                );
                recovered.sync_pending().unwrap();
                drop(recovered);
                assert_introduced(&records_of(&crashed));
            }
            if !reached {
                break;
            }
        }
    }
}
