use super::*;

#[test]
fn exact_input_storage_preserves_first_occurrence_empty_values_and_distinct_aliases() {
    let (_scratch, work, bin, _data) = fixture();
    let search = SearchPath::new(&work, Some(&std::env::join_paths([&bin]).unwrap())).unwrap();
    let executable = search
        .prepare(
            ["tool", "a=b=c", "b=c", "", "", "missing.pem", "missing.pem"]
                .map(str::to_owned)
                .into(),
        )
        .unwrap();
    let mut observed = Vec::new();
    let prepared = PreparedPaths::new_with(&work, &executable, &mut |text| {
        observed.push(text.to_owned());
    })
    .unwrap();
    assert_eq!(
        observed,
        ["a=b=c", "b=c", "c", "", "missing.pem", "ssing.pem"]
    );
    assert!(!prepared.unresolvable());
    assert!(matches!(prepared.entries[3].input, Input::Empty));
    assert!(matches!(prepared.entries[4].input, Input::BareMissing(_)));
    assert!(
        prepared
            .native_values()
            .any(|value| value == work.join("missing.pem").as_os_str().as_bytes())
    );
    fs::write(work.join("target"), b"fixture").unwrap();
    symlink("target", work.join("first")).unwrap();
    symlink("target", work.join("second")).unwrap();
    let executable = search
        .prepare(
            ["tool", "first", "second", "first"]
                .map(str::to_owned)
                .into(),
        )
        .unwrap();
    let mut observed = Vec::new();
    let prepared = PreparedPaths::new_with(&work, &executable, &mut |text| {
        observed.push(text.to_owned());
    })
    .unwrap();
    assert_eq!(observed, ["first", "rst", "second", "cond"]);
    assert_eq!(
        prepared
            .resolved_paths()
            .map(|(text, path, presence)| (text, path.to_owned(), presence))
            .collect::<Vec<_>>(),
        [
            ("first", work.join("target"), native::Presence::Existing),
            ("second", work.join("target"), native::Presence::Existing),
        ]
    );
    fs::write(work.join("file"), b"not a directory").unwrap();
    let executable = search
        .prepare(
            ["tool", "./file/child", "./file/child"]
                .map(str::to_owned)
                .into(),
        )
        .unwrap();
    let mut observed = Vec::new();
    let prepared = PreparedPaths::new_with(&work, &executable, &mut |text| {
        observed.push(text.to_owned());
    })
    .unwrap();
    assert_eq!(observed, ["./file/child", "file/child"]);
    assert_eq!(prepared.errors().count(), 2);
    assert!(
        prepared
            .errors()
            .all(|error| error.kind() == io::ErrorKind::NotADirectory)
    );
}
