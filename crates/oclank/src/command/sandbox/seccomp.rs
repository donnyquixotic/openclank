//! The seccomp filter bubblewrap installs in the sandbox: it refuses, with
//! `EPERM`, making a Unix or VM socket, making a Unix socket pair other than
//! a stream or seqpacket one, since a datagram pair can be pointed at another
//! program's socket, setting up an `io_uring`, whose operations can make
//! sockets past the filter, and any call through a 32-bit entry point, where
//! the system call numbers differ.

/// The processor the filter expects calls from, as the kernel's audit
/// architecture names it.
#[cfg(target_arch = "x86_64")]
const ARCHITECTURE: Option<u32> = Some(0xc000_003e);
#[cfg(target_arch = "aarch64")]
const ARCHITECTURE: Option<u32> = Some(0xc000_00b7);
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const ARCHITECTURE: Option<u32> = None;

/// Set in the number of a call through the 32-bit x32 entry point of
/// `x86_64`.
const X32_CALL: u32 = 0x4000_0000;

/// The bits of a socket's type that name its kind; the kernel ignores the
/// rest, where `SOCK_NONBLOCK` and `SOCK_CLOEXEC` go.
const SOCK_TYPE_MASK: u32 = 0xf;

/// Where `struct seccomp_data` keeps the call's number, its architecture
/// and the low halves of its first two arguments, ints both for `socket`
/// and for `socketpair`.
const NUMBER: u32 = 0;
const ARCH: u32 = 4;
const FIRST_ARGUMENT: u32 = 16;
const SECOND_ARGUMENT: u32 = 24;

/// The classic BPF instructions the filter uses: load a word of
/// `struct seccomp_data`, mask the loaded word, jump on equal, jump on any
/// bit set, and return.
const LOAD: u16 = 0x20;
const AND: u16 = 0x54;
const EQUALS: u16 = 0x15;
const HAS_BITS: u16 = 0x45;
const RETURN: u16 = 0x06;

/// The filter as the array of `struct sock_filter` that bubblewrap's
/// `--seccomp` reads, or `None` on a processor it has no numbers for.
pub(super) fn program() -> Option<Vec<u8>> {
    let architecture = ARCHITECTURE?;
    let refuse = libc::SECCOMP_RET_ERRNO | libc::EPERM.cast_unsigned();
    let unix = libc::AF_UNIX.cast_unsigned();
    // Each jump counts the instructions it skips; the socket pair's checks
    // start at 10, `ALLOW` is at 16 and `REFUSE` at 17.
    let instructions = [
        (LOAD, 0, 0, ARCH),
        (EQUALS, 0, 15, architecture),
        (LOAD, 0, 0, NUMBER),
        (HAS_BITS, 13, 0, X32_CALL),
        (EQUALS, 12, 0, number(libc::SYS_io_uring_setup)),
        (EQUALS, 4, 0, number(libc::SYS_socketpair)),
        (EQUALS, 0, 9, number(libc::SYS_socket)),
        (LOAD, 0, 0, FIRST_ARGUMENT),
        (EQUALS, 8, 0, unix),
        (EQUALS, 7, 6, libc::AF_VSOCK.cast_unsigned()),
        (LOAD, 0, 0, FIRST_ARGUMENT),
        (EQUALS, 0, 4, unix),
        (LOAD, 0, 0, SECOND_ARGUMENT),
        (AND, 0, 0, SOCK_TYPE_MASK),
        (EQUALS, 1, 0, libc::SOCK_STREAM.cast_unsigned()),
        (EQUALS, 0, 1, libc::SOCK_SEQPACKET.cast_unsigned()),
        (RETURN, 0, 0, libc::SECCOMP_RET_ALLOW),
        (RETURN, 0, 0, refuse),
    ];
    Some(
        instructions
            .into_iter()
            .flat_map(|(code, if_true, if_false, value): (u16, u8, u8, u32)| {
                let mut bytes = [0; 8];
                bytes[..2].copy_from_slice(&code.to_ne_bytes());
                bytes[2] = if_true;
                bytes[3] = if_false;
                bytes[4..].copy_from_slice(&value.to_ne_bytes());
                bytes
            })
            .collect(),
    )
}

/// A system call's number, in the 32 bits a filter compares.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "system call numbers are small and positive"
)]
const fn number(call: libc::c_long) -> u32 {
    call as u32
}
