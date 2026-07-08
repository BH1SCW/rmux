use std::fs;
use std::io;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;

const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(180);
const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(50);
const LNK1104_RETRY_LIMIT: usize = 3;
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

#[allow(dead_code)]
pub(crate) fn run_cargo_build_with_lnk1104_retry<F>(
    mut make_command: F,
) -> io::Result<process::Output>
where
    F: FnMut() -> process::Command,
{
    for attempt in 0..=LNK1104_RETRY_LIMIT {
        let output = make_command().output()?;
        if output.status.success()
            || !output_contains_lnk1104(&output)
            || attempt == LNK1104_RETRY_LIMIT
        {
            return Ok(output);
        }

        let next_attempt = attempt + 2;
        eprintln!(
            "cargo build hit LNK1104; retrying Windows smoke build attempt {next_attempt}/{}",
            LNK1104_RETRY_LIMIT + 1
        );
        thread::sleep(Duration::from_millis(250 * (1_u64 << attempt)));
    }

    unreachable!("bounded retry loop must return from inside the loop")
}

#[allow(dead_code)]
pub(crate) fn emit_command_output(output: &process::Output) -> io::Result<()> {
    io::stdout().write_all(&output.stdout)?;
    io::stderr().write_all(&output.stderr)?;
    Ok(())
}

fn is_lock_contention(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(32 | 33)) || error.kind() == io::ErrorKind::PermissionDenied
}

fn output_contains_lnk1104(output: &process::Output) -> bool {
    String::from_utf8_lossy(&output.stdout).contains("LNK1104")
        || String::from_utf8_lossy(&output.stderr).contains("LNK1104")
}

impl Drop for WindowsCargoBuildGuard {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}
