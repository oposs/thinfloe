//! Fixture directories for the tests. Each run creates thousands of files;
//! without the removal on drop they piled up in $TMPDIR run after run.

use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Makes the test program at `path` executable (mode 0755) so that it can
/// be run at once, also while other test threads start processes.
///
/// A file this process wrote can fail to run with ETXTBSY ("Text file
/// busy"): a fork by another test thread while the write descriptor was
/// open inherits it until that child execs, and a rename does not help,
/// the inode stays the same. So a child process copies the file to a new
/// inode, which no descriptor of this process ever had open for writing,
/// and renames it over the old one.
// main.rs compiles this file again for the bin's tests, which run no program.
#[allow(dead_code)]
pub fn settle_executable(path: &Path) {
    let tmp = path.with_extension("settle-tmp");
    let ok = std::process::Command::new("/bin/sh")
        .args(["-c", r#"install -m 0755 "$1" "$2" && mv -f "$2" "$1""#, "sh"])
        .arg(path)
        .arg(&tmp)
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "cannot make {} executable", path.display());
}

/// A fresh, empty directory under $TMPDIR, removed with its contents when
/// dropped. The pid in the name keeps parallel runs apart, a sequence
/// number the tests of one run: two tests with the same tag never share a
/// directory, so one's `make` cannot remove the other's files.
pub struct TestDir(PathBuf);

/// The next sequence number of this process for `new`.
static SEQ: AtomicUsize = AtomicUsize::new(0);

/// The next sequence number for `sockets`, counted apart from `new`, so
/// the many plain directories do not use up the short socket sequence.
static SOCKET_SEQ: AtomicUsize = AtomicUsize::new(0);

/// A socket directory's sequence number takes this many base-36 digits.
const SEQ_DIGITS: usize = 2;

/// The longest $TMPDIR the socket tests must fit under: a worktree's
/// `.tmp` (57 bytes for `/scratch/oetiker/claude-worktrees/thinfloe-mediakeys/.tmp`)
/// and 21 more for a longer checkout path in CI.
pub const LONG_TMPDIR: usize = 78;

/// The longest socket path a test may use under `LONG_TMPDIR`. `sun_path`
/// takes 107 bytes and the NUL; the rest is a margin.
pub const SOCKET_PATH_MAX: usize = 99;

/// pid_max is 4194304 on 64-bit Linux at most.
const PID_DIGITS: usize = 7;

impl TestDir {
    pub fn new(module: &str, tag: &str) -> TestDir {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        TestDir::make(format!("thinfloe-menu-{module}-{tag}-{}-{n}", std::process::id()))
    }

    /// A directory for Unix sockets, `$TMPDIR/tf-<tag>-<pid>-<seq>` with
    /// the sequence number in two base-36 digits: short, so a socket path in
    /// it fits `sun_path` also under a long $TMPDIR. Take the socket paths
    /// from `socket`.
    pub fn sockets(tag: &str) -> TestDir {
        let n = SOCKET_SEQ.fetch_add(1, Ordering::Relaxed);
        TestDir::make(format!("tf-{tag}-{}-{}", std::process::id(), base36(n)))
    }

    fn make(name: String) -> TestDir {
        let d = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        TestDir(d)
    }

    /// The socket `name` in this directory. Panics if the path could pass
    /// `SOCKET_PATH_MAX` with a $TMPDIR of `LONG_TMPDIR` bytes and a 7-digit
    /// pid, whatever $TMPDIR and the pid are in this run.
    pub fn socket(&self, name: &str) -> PathBuf {
        let dir = self.0.file_name().map_or(0, |n| n.len());
        let pid = std::process::id().to_string().len();
        // `sockets` names end in `-<seq>`, always SEQ_DIGITS long.
        let worst = worst_socket_len(dir - pid + PID_DIGITS, name);
        assert!(
            worst <= SOCKET_PATH_MAX,
            "socket path {}/{name} can reach {worst} bytes (at most {SOCKET_PATH_MAX}): shorten the tag or the name",
            self.0.display()
        );
        self.0.join(name)
    }
}

/// `n` in `SEQ_DIGITS` base-36 digits. Panics past the last one: a run
/// with that many socket directories needs a longer sequence.
fn base36(n: usize) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    assert!(
        n < 36usize.pow(SEQ_DIGITS as u32),
        "socket test directory number {n}: one run made more socket directories than {SEQ_DIGITS} base-36 digits count; raise SEQ_DIGITS and check that the socket paths still fit SOCKET_PATH_MAX"
    );
    (0..SEQ_DIGITS)
        .rev()
        .map(|i| DIGITS[n / 36usize.pow(i as u32) % 36] as char)
        .collect()
}

/// `<LONG_TMPDIR>/<dir>/<name>`, in bytes.
fn worst_socket_len(dir: usize, name: &str) -> usize {
    LONG_TMPDIR + 1 + dir + 1 + name.len()
}

impl Deref for TestDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A socket file whose socket is gone: bound by a child process that
/// has exited. A socket bound and dropped here is not gone for sure:
/// another test thread's fork() between the bind and the drop leaves a
/// copy in that child until its exec closes it, and a send in that
/// window is delivered.
// main.rs compiles this file again for the bin's tests, which use no socket.
#[allow(dead_code)]
pub fn stale_socket(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: an all-zero sockaddr_un is valid.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    let bytes = path.as_os_str().as_bytes();
    assert!(bytes.len() < addr.sun_path.len(), "{path:?} fits sun_path");
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    for (d, s) in addr.sun_path.iter_mut().zip(bytes) {
        *d = *s as libc::c_char;
    }
    let len = std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t;
    // SAFETY: the child calls only socket, bind and _exit, which are
    // async-signal-safe, on memory prepared before the fork.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork: {}", std::io::Error::last_os_error());
    if pid == 0 {
        unsafe {
            let fd = libc::socket(libc::AF_UNIX, libc::SOCK_DGRAM, 0);
            let bound = fd >= 0 && libc::bind(fd, (&raw const addr).cast(), len) == 0;
            libc::_exit(if bound { 0 } else { 1 });
        }
    }
    let mut status = 0;
    // SAFETY: waits for the child just made; status is a valid int.
    assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
    assert!(
        libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
        "the child bound {path:?}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_directory_and_its_contents_go_on_drop() {
        let d = TestDir::new("testdir", "drop");
        fs::create_dir_all(d.join("a/b")).unwrap();
        fs::write(d.join("a/b/c"), "x").unwrap();
        let path = d.to_path_buf();
        drop(d);
        assert!(!path.exists());
    }

    #[test]
    fn a_socket_path_fits_sun_path_under_a_long_tmpdir() {
        let d = TestDir::sockets("ab");
        let s = d.socket("st");
        assert_eq!(s.parent(), Some(&*d));
        // tf-ab-1234567-zz is 16 bytes.
        assert_eq!(worst_socket_len(16, "st"), 78 + 1 + 16 + 1 + 2);
        assert!(worst_socket_len(16, "st") <= SOCKET_PATH_MAX);
        // A $TMPDIR longer than LONG_TMPDIR fails here, not at a bind.
        assert!(s.as_os_str().len() <= SOCKET_PATH_MAX);
    }

    #[test]
    #[should_panic(expected = "shorten the tag or the name")]
    fn a_socket_path_that_could_overflow_panics() {
        TestDir::sockets("ab").socket("a-socket-name-that-is-too-long");
    }

    /// Two tests with one tag get two directories: neither's `make` or drop
    /// removes the other's files.
    #[test]
    fn the_same_tag_gives_two_directories() {
        let a = TestDir::new("testdir", "same");
        let b = TestDir::new("testdir", "same");
        assert_ne!(a.to_path_buf(), b.to_path_buf());
        fs::write(a.join("f"), "x").unwrap();
        drop(TestDir::new("testdir", "same"));
        assert!(a.join("f").exists(), "a later TestDir left the first alone");
        let (c, d) = (TestDir::sockets("sa"), TestDir::sockets("sa"));
        assert_ne!(c.to_path_buf(), d.to_path_buf());
        fs::write(c.join("f"), "x").unwrap();
        drop(d);
        assert!(c.join("f").exists());
    }

    #[test]
    fn the_sequence_is_two_base36_digits() {
        assert_eq!(base36(0), "00");
        assert_eq!(base36(35), "0z");
        assert_eq!(base36(36), "10");
        assert_eq!(base36(1295), "zz");
    }

    #[test]
    #[should_panic(expected = "made more socket directories than 2 base-36 digits count")]
    fn a_socket_sequence_past_the_digits_names_the_cause() {
        base36(1296);
    }
}
