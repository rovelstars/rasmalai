//! Scratch directories that do not outlive the test run.
//!
//! [`dir`] creates a unique directory under the system temp directory and
//! hands back a guard that removes the whole tree when it drops. A test that
//! panics unwinds through the guard, so a failing run leaves nothing behind
//! either.
//!
//! Uniqueness comes from [`tempfile`]: every call mints a fresh random
//! suffix, so two tests in the same process, two processes on the same host,
//! and two hosts sharing a temp filesystem never share one directory. The
//! directory name still carries the `rnx-test-{tag}-{pid}-` prefix for
//! triage (`ls $TMPDIR | grep rnx-test-…`).
//!
//! A test target pulls this in at its crate root:
//!
//! ```ignore
//! #[cfg(test)]
//! #[path = "../testkit/scratch.rs"]
//! mod scratch;
//! ```
//!
//! Sites then read `crate::scratch::dir("tag")`.
//!
//! The attribute has to sit at the crate root rather than inside a `mod tests`
//! block. Nested there, its `..` segments resolve against that module's own
//! directory, which does not exist, and the include fails with ENOENT.
//!
//! Rule for test filesystem use: never write to a hardcoded, shared, or
//! repository-relative path (`/tmp/…`, `target/…`, fixture trees). Always build
//! the tree under `dir()` and run the subject with that directory as its
//! working directory or via absolute paths into it.

use std::path::Path;
use std::process::{Child, Command};

#[cfg(unix)]
use std::os::unix::process::CommandExt;

use tempfile::TempDir;

/// Creates a scratch directory tagged `tag` and removes it when the guard drops.
pub fn dir(tag: &str) -> Scratch {
    let prefix = format!("rnx-test-{tag}-{}-", std::process::id());
    let temp = tempfile::Builder::new()
        .prefix(&prefix)
        .tempdir()
        .unwrap_or_else(|e| panic!("scratch {tag}: create tempdir: {e}"));
    Scratch { temp }
}

/// A scratch directory that removes itself on drop.
#[derive(Debug)]
pub struct Scratch {
    temp: TempDir,
}

impl Scratch {
    // This file is compiled into every test target that uses it, and most
    // targets reach the path only through Deref, so `path` would read as dead
    // code in all of them.
    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        self.temp.path()
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        self.temp.path()
    }
}

// Deref lets a helper keep its original body: a `Scratch` binding stands in for
// the `PathBuf` it replaced, so `dir.join(..)` and `&dir` at a `&Path`
// parameter keep working while the guard still drops with the test.
impl std::ops::Deref for Scratch {
    type Target = Path;

    fn deref(&self) -> &Path {
        self.temp.path()
    }
}

// A long-lived test child (`rnx watch`, `rnx node`, `rnx test --watch`)
// spawned in its own process group. Plain `Child` leaks on every path that
// does not reach an explicit kill -- an assertion panic between polls is
// enough -- and killing only the leader leaves any grandchildren it spawned
// running. The guard terminates the whole group on drop, including during
// panic unwinding, so no daemon outlives the test process.
#[allow(dead_code)]
pub struct ChildGuard {
    child: Child,
}

#[allow(dead_code)]
impl ChildGuard {
    pub fn spawn(cmd: &mut Command) -> std::io::Result<Self> {
        #[cfg(unix)]
        cmd.process_group(0);
        Ok(Self { child: cmd.spawn()? })
    }
}

impl std::ops::Deref for ChildGuard {
    type Target = Child;

    fn deref(&self) -> &Child {
        &self.child
    }
}

impl std::ops::DerefMut for ChildGuard {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

#[cfg(unix)]
#[allow(dead_code)]
fn kill_group(pid: u32, signal: &str) {
    let _ = Command::new("kill")
        .args([format!("-{signal}"), format!("-{pid}")])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

#[cfg(unix)]
#[allow(dead_code)]
fn group_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &format!("-{pid}")])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let pid = self.child.id();
            if !matches!(self.child.try_wait(), Ok(Some(_))) {
                kill_group(pid, "TERM");
                let deadline =
                    std::time::Instant::now() + std::time::Duration::from_secs(2);
                loop {
                    match self.child.try_wait() {
                        Ok(Some(_)) => break,
                        Ok(None) if std::time::Instant::now() < deadline => {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                        _ => {
                            kill_group(pid, "KILL");
                            let _ = self.child.wait();
                            break;
                        }
                    }
                }
            }
            if group_alive(pid) {
                kill_group(pid, "TERM");
                kill_group(pid, "KILL");
            }
        }
        #[cfg(not(unix))]
        {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
