use super::*;
use crate::command::SearchPath;
use crate::command::paths::Qualified;
use crate::fixture::Scratch;
use std::fs;
use std::os::unix::fs::PermissionsExt;

#[test]
fn associated_resolution_errors_are_negative_only_for_not_found_and_only_raw_words_count() {
    let scratch = Scratch::created("command-floor-errors");
    let work = scratch.join("work");
    let bin = scratch.join("bin");
    fs::create_dir(&work).unwrap();
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("chmod"), b"never executed").unwrap();
    fs::set_permissions(bin.join("chmod"), fs::Permissions::from_mode(0o700)).unwrap();
    let search = SearchPath::new(&work, Some(&std::env::join_paths([&bin]).unwrap())).unwrap();
    for (kind, lexical_root, raw, expected) in [
        (io::ErrorKind::NotFound, false, true, false),
        (io::ErrorKind::PermissionDenied, false, true, true),
        (io::ErrorKind::NotFound, true, true, true),
        (io::ErrorKind::PermissionDenied, false, false, false),
    ] {
        let words = vec![
            "-R".to_owned(),
            if raw { "target" } else { "abtarget" }.to_owned(),
        ];
        let argv = std::iter::once("chmod".to_owned())
            .chain(words.iter().cloned())
            .collect();
        let executable = search.prepare(argv).unwrap();
        let mut inputs = PreparedInputs::new(&work, &executable).unwrap();
        let lexical = Qualified::new(
            if lexical_root {
                Path::new("/").to_owned()
            } else {
                work.join("target")
            },
            &work,
        )
        .unwrap();
        inputs
            .entries
            .iter_mut()
            .find(|entry| entry.text == "target")
            .unwrap()
            .input = Input::Qualified {
            lexical,
            resolved: Err(kind.into()),
        };
        let facts = oclank_core::permissions::FloorPathFacts {
            root_targets: inputs.root_targets(&words),
            output_outside_git: inputs.output_outside_git(&words, &GitLocations::NoGit),
        };
        assert_eq!(
            oclank_core::permissions::floor_denial(executable.names(), &words, facts).is_some(),
            expected
        );
    }
}
