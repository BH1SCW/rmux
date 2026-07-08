use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;

const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(180);
const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(50);
#[allow(dead_code)]
const PRIVATE_TARGET_DIR: &str = "rmux-windows-smoke-build";
#[allow(dead_code)]
const PROCESS_BINARY_DIR: &str = "rmux-windows-smoke-bins";

pub(crate) struct WindowsCargoBuildGuard {
    file: Option<fs::File>,
    path: PathBuf,
}

pub(crate) fn acquire() -> io::Result<WindowsCargoBuildGuard> {
    let path = std::env::temp_dir().join("rmux-windows-cargo-build.lock");
    let started = Instant::now();
    loop {
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create(true);
        #[cfg(windows)]
        options.share_mode(0);

        match options.open(&path) {
            Ok(file) => {
                return Ok(WindowsCargoBuildGuard {
                    file: Some(file),
                    path,
                });
            }
            Err(error) if is_lock_contention(&error) => {
                if started.elapsed() >= LOCK_WAIT_TIMEOUT {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!(
                            "timed out waiting for Windows cargo build lock '{}'",
                            path.display()
                        ),
                    ));
                }
                thread::sleep(LOCK_POLL_INTERVAL);
            }
            Err(error) => return Err(error),
        }
    }
}

#[allow(dead_code)]
pub(crate) fn private_target_dir(parent_target_dir: &Path) -> PathBuf {
    parent_target_dir.join(PRIVATE_TARGET_DIR)
}

#[allow(dead_code)]
pub(crate) fn copy_binary_for_current_process(
    source: &Path,
    parent_target_dir: &Path,
) -> io::Result<PathBuf> {
    let destination_dir = parent_target_dir.join("debug").join(PROCESS_BINARY_DIR);
    fs::create_dir_all(&destination_dir)?;

    let suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let destination = destination_dir.join(format!("rmux-{}-{suffix}.exe", process::id()));
    fs::copy(source, &destination)?;
    Ok(destination)
}

fn is_lock_contention(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(32 | 33)) || error.kind() == io::ErrorKind::PermissionDenied
}

impl Drop for WindowsCargoBuildGuard {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}
