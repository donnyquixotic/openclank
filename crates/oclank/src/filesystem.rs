//! Directory handles anchor relative file opens while names can change.

use std::fs::File;
use std::io;
use std::path::Path;

use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};

#[cfg_attr(
    any(not(test), not(any(target_os = "linux", target_os = "macos"))),
    expect(
        dead_code,
        reason = "Unbound or unsupported native identity cannot establish session authority"
    )
)]
pub(crate) mod identity;

pub(crate) mod recovery;

#[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "The private macOS read operation awaits root context, guidance and alias integration"
    )
)]
mod macos_read;

/// Creates a missing data directory privately without changing existing permissions.
pub(crate) fn create_data_directory(path: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// A caller-selected root; obtaining a handle does not grant tool permission.
pub(crate) struct Directory(Dir);

impl Directory {
    /// Opens the selected root once; later operations use its held handle.
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        Dir::open_ambient_dir(path, ambient_authority()).map(Self)
    }

    /// Opens a regular file for reading beneath this root, refusing a final symlink.
    pub(crate) fn open_regular(&self, relative: &Path) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;

            // A FIFO must not wait for a writer before its kind is checked.
            options.custom_flags(libc::O_NONBLOCK);
        }
        #[cfg(all(test, target_os = "linux"))]
        identity::directory_open::counter::record_cap_std_name();
        let file = self.0.open_with(relative, &options)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        Ok(file.into_std())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Read, Write};

    use super::*;
    use crate::fixture::Scratch;

    fn contents(directory: &Directory, path: &Path) -> String {
        let mut text = String::new();
        directory
            .open_regular(path)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        text
    }

    #[test]
    fn confined_file_handles_refuse_parent_and_absolute_escape() {
        let fixture = Scratch::created("confined-files");
        let root = fixture.join("root");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("inside"), "inside").unwrap();
        fs::write(fixture.join("outside"), "outside").unwrap();
        let directory = Directory::open(&root).unwrap();
        assert_eq!(contents(&directory, Path::new("inside")), "inside");
        let mut file = directory.open_regular(Path::new("inside")).unwrap();
        assert!(file.write_all(b"changed").is_err());
        assert_eq!(contents(&directory, Path::new("inside")), "inside");
        for path in [
            Path::new("../outside"),
            fixture.as_ref(),
            fixture.join("outside").as_path(),
        ] {
            assert!(directory.open_regular(path).is_err());
        }
        assert!(directory.open_regular(Path::new(".")).is_err());
        assert!(directory.open_regular(Path::new("missing")).is_err());
    }

    #[test]
    fn confined_file_handles_keep_the_opened_root_when_its_name_changes() {
        let fixture = Scratch::created("confined-root");
        let root = fixture.join("root");
        let moved = fixture.join("moved");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("file"), "original").unwrap();
        let directory = Directory::open(&root).unwrap();
        match fs::rename(&root, &moved) {
            Ok(()) => {
                fs::create_dir(&root).unwrap();
                fs::write(root.join("file"), "replacement").unwrap();
                assert_eq!(contents(&directory, Path::new("file")), "original");
                fs::write(moved.join("file"), "changed").unwrap();
                assert_eq!(contents(&directory, Path::new("file")), "changed");
            }
            Err(error) => {
                #[cfg(windows)]
                assert!(matches!(error.raw_os_error(), Some(5 | 32)), "{error}");
                #[cfg(not(windows))]
                panic!("root rename unexpectedly failed: {error}");
                #[cfg(windows)]
                {
                    assert_eq!(fs::read_to_string(root.join("file")).unwrap(), "original");
                    assert!(!moved.exists());
                    assert_eq!(contents(&directory, Path::new("file")), "original");
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn confined_file_handles_preserve_non_unicode_component_bytes() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        let fixture = Scratch::created("confined-native-name");
        let name = OsString::from_vec(b"file-\xff".to_vec());
        fs::write(fixture.join("file-�"), "must not be substituted").unwrap();
        let directory = Directory::open(&fixture).unwrap();
        match fs::write(fixture.join(&name), "opaque name") {
            Ok(()) => assert_eq!(contents(&directory, Path::new(&name)), "opaque name"),
            Err(error) => {
                assert_eq!(error.raw_os_error(), Some(libc::EILSEQ), "{error}");
                assert!(directory.open_regular(Path::new(&name)).is_err());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn confined_file_handles_refuse_final_links_and_intermediate_escape() {
        use std::os::unix::fs::symlink;

        let fixture = Scratch::created("confined-links");
        let root = fixture.join("root");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("inside"), "inside").unwrap();
        fs::write(fixture.join("outside"), "outside").unwrap();
        symlink("inside", root.join("final")).unwrap();
        symlink("missing", root.join("dangling")).unwrap();
        symlink(&fixture, root.join("escape")).unwrap();
        let directory = Directory::open(&root).unwrap();
        for path in ["final", "dangling", "escape/outside"] {
            assert!(directory.open_regular(Path::new(path)).is_err());
        }
    }
}
