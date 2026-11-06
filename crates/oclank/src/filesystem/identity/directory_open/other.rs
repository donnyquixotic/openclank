//! Other platforms retain the existing safe directory selection operations.

use super::{Directory, OsStr, Path, io};
use cap_fs_ext::DirExt;
use cap_std::ambient_authority;

pub(super) fn ambient(path: &Path) -> io::Result<Directory> {
    Directory::open(path)
}
pub(super) fn child(parent: &Directory, name: &OsStr) -> io::Result<Directory> {
    parent.0.open_dir_nofollow(name).map(Directory)
}
pub(super) fn parent(child: &Directory) -> io::Result<Directory> {
    child.0.open_parent_dir(ambient_authority()).map(Directory)
}
pub(super) fn readable(directory: &Directory) -> io::Result<cap_std::fs::File> {
    directory.0.open(".")
}
