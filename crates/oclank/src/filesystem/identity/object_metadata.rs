//! Relevant held-object identity and change fields are compared without access or name authority.

use rustix::fs::Stat;

pub(super) const fn same_metadata(first: &Stat, next: &Stat) -> bool {
    first.st_dev == next.st_dev
        && first.st_ino == next.st_ino
        && first.st_mode == next.st_mode
        && first.st_uid == next.st_uid
        && first.st_gid == next.st_gid
        && first.st_nlink == next.st_nlink
        && first.st_size == next.st_size
        && first.st_mtime == next.st_mtime
        && first.st_mtime_nsec == next.st_mtime_nsec
        && first.st_ctime == next.st_ctime
        && first.st_ctime_nsec == next.st_ctime_nsec
}
