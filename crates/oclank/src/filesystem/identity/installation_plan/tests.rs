use super::*;
use std::collections::HashSet;

const NAMES: [&str; 23] = [
    "git", "ls", "rg", "grep", "find", "wc", "head", "tail", "cat", "file", "pwd", "uname",
    "which", "env", "cargo", "rm", "sudo", "su", "doas", "chmod", "chown", "curl", "wget",
];
const DIRECTORIES: [&str; 3] = ["/usr/local/bin", "/usr/bin", "/bin"];

#[test]
fn installation_plan_visits_exactly_every_program_and_fixed_lookup_in_order() {
    let selected: Vec<_> = slots().collect();
    assert_eq!(selected.len(), 69);
    let (groups, remainder) = selected.as_chunks::<3>();
    assert_eq!(remainder, []);
    for (group, name) in groups.iter().zip(NAMES) {
        for (slot, directory) in group.iter().zip(DIRECTORIES) {
            assert_eq!(slot.program().name(), name);
            let literal: LiteralCommandSelector<'static> = slot.literal().unwrap();
            assert_eq!(literal.as_str(), format!("{directory}/{name}"));
        }
    }
    assert_eq!(
        selected
            .iter()
            .map(|slot| slot.literal().unwrap().as_str())
            .collect::<HashSet<_>>()
            .len(),
        69
    );
}

#[test]
fn installation_plan_metadata_classes_preserve_read_and_deny_only_restrictions() {
    let read = [
        "git", "ls", "rg", "grep", "find", "wc", "head", "tail", "cat", "file", "pwd", "uname",
        "which", "env", "cargo",
    ];
    let deny_only = ["rm", "sudo", "su", "doas", "chmod", "chown", "curl", "wget"];
    for slot in slots() {
        let program = slot.program();
        match program.metadata_class() {
            MetadataClass::Read => assert!(read.contains(&program.name())),
            MetadataClass::DenyOnly => assert!(deny_only.contains(&program.name())),
        }
    }
    assert_eq!(
        slots()
            .filter(|slot| slot.program().metadata_class() == MetadataClass::Read)
            .count(),
        45
    );
    assert_eq!(
        slots()
            .filter(|slot| slot.program().metadata_class() == MetadataClass::DenyOnly)
            .count(),
        24
    );
}
