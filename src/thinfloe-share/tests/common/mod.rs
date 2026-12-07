//! Helpers shared by the daemon's integration tests.

use std::path::Path;

/// Makes the test program at `path` executable (mode 0755) so that it can
/// be run at once, also while other test threads start processes.
///
/// A file this process wrote can fail to run with ETXTBSY ("Text file
/// busy"): a fork by another test thread while the write descriptor was
/// open inherits it until that child execs, and a rename does not help,
/// the inode stays the same. So a child process copies the file to a new
/// inode, which no descriptor of this process ever had open for writing,
/// and renames it over the old one. The same as the menu's
/// `testdir::settle_executable`.
pub fn settle_executable(path: &Path) {
    let tmp = path.with_extension("settle-tmp");
    let ok = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            r#"install -m 0755 "$1" "$2" && mv -f "$2" "$1""#,
            "sh",
        ])
        .arg(path)
        .arg(&tmp)
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "cannot make {} executable", path.display());
}
