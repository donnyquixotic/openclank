use super::*;
use std::os::unix::fs::symlink;

#[test]
fn retained_search_spellings_and_filtered_fallback_need_no_further_observation() {
    for fallback in [false, true] {
        let scratch = Scratch::created("command-environment-path");
        let work = scratch.join("work");
        let first = scratch.join("first");
        let alias = scratch.join("alias");
        let second = scratch.join("second");
        for directory in [&work, &first, &second] {
            fs::create_dir(directory).unwrap();
        }
        symlink(&first, &alias).unwrap();
        let candidates = [
            work.clone(),
            scratch.join("absent"),
            alias.clone(),
            first.clone(),
            second.clone(),
        ];
        let joined = std::env::join_paths(&candidates).unwrap();
        let search = if fallback {
            SearchPath::new_with_fallback(&work, Some(OsStr::new("")), candidates).unwrap()
        } else {
            SearchPath::new(&work, Some(&joined)).unwrap()
        };
        fs::remove_file(&alias).unwrap();
        fs::rename(&first, scratch.join("moved")).unwrap();
        fs::remove_dir(&second).unwrap();
        let environment = build(&search, &[pair("PATH", SECRET)], &["PATH".to_owned()]);
        assert_eq!(
            environment.variables()["PATH"],
            format!("{}:{}", alias.display(), second.display())
        );
    }
}
