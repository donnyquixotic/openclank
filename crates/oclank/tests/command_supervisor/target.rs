use std::fs;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) fn run(role: &str, root: &Path) {
    match role {
        "facts" => facts(root),
        "forker" | "middle" | "leaf" => super::tree::command_role(role, root),
        "flood" => flood(),
        "term" | "flood-hold" => term(root, role == "flood-hold"),
        _ => panic!("unknown command fixture role"),
    }
}

fn facts(root: &Path) {
    let mut byte = [0];
    fs::write(root.join("facts.tmp"), serde_json::to_vec(&serde_json::json!({
        "argv":std::env::args().collect::<Vec<_>>(),
        "environment":std::env::vars().collect::<std::collections::BTreeMap<_,_>>(),
        "cwd":std::env::current_dir().unwrap(),
        "pid":std::process::id(),"pgid":nix::unistd::getpgrp().as_raw(),
        "stdin_eof":std::io::stdin().read(&mut byte).unwrap()==0,
        "stdin_target":fs::read_link("/proc/self/fd/0").unwrap(),
        "extra_fds":(3..64).filter(|fd| nix::fcntl::fcntl(*fd,nix::fcntl::FcntlArg::F_GETFD).is_ok()).collect::<Vec<_>>()
    })).unwrap()).unwrap();
    fs::rename(root.join("facts.tmp"), root.join("facts")).unwrap();
    super::cases::until(Duration::from_secs(10), || root.join("release").exists());
}

pub(super) fn stdout_bytes() -> Vec<u8> {
    (0..524_288)
        .map(|index| u8::try_from(index % 256).unwrap())
        .collect()
}

pub(super) fn stderr_bytes() -> Vec<u8> {
    stdout_bytes().into_iter().map(|byte| 255 - byte).collect()
}

fn writers() -> [std::thread::JoinHandle<()>; 2] {
    [
        std::thread::spawn(|| std::io::stdout().lock().write_all(&stdout_bytes()).unwrap()),
        std::thread::spawn(|| std::io::stderr().lock().write_all(&stderr_bytes()).unwrap()),
    ]
}

fn flood() {
    for thread in writers() {
        thread.join().unwrap();
    }
}

fn term(root: &Path, flood: bool) {
    let observed = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGTERM, Arc::clone(&observed)).unwrap();
    fs::write(root.join("ready.tmp"), std::process::id().to_string()).unwrap();
    fs::rename(root.join("ready.tmp"), root.join("ready")).unwrap();
    let threads = if flood { Some(writers()) } else { None };
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut acknowledged = false;
    while Instant::now() < deadline {
        if observed.load(Ordering::SeqCst) && !acknowledged {
            fs::write(root.join("term-seen"), b"observed").unwrap();
            acknowledged = true;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    if let Some(threads) = threads {
        for thread in threads {
            thread.join().unwrap();
        }
    }
}
