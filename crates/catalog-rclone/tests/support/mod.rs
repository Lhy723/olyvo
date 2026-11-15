#![allow(dead_code)]

use olyvo_catalog_rclone::RcloneListingSource;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Minimal temporary directory that needs no extra test dependency.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(label: &str) -> Self {
        let counter = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = env::temp_dir().join(format!(
            "olyvo-catalog-rclone-{label}-{}-{counter}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A fake `rclone` executable written as a POSIX shell script.
///
/// Every invocation records its argv (one line per argument) before running the
/// supplied body. `{args}`, `{pid}` and `{dir}` placeholders are replaced with
/// safely single-quoted paths.
pub struct Shim {
    dir: TempDir,
    script: PathBuf,
    args_file: PathBuf,
    pid_file: PathBuf,
}

impl Shim {
    pub fn new(label: &str, body: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new(label);
        let script = dir.path().join("rclone");
        let args_file = dir.path().join("args.txt");
        let pid_file = dir.path().join("pid.txt");
        let body = body
            .replace("{args}", &shell_quote(&args_file))
            .replace("{pid}", &shell_quote(&pid_file))
            .replace("{dir}", &shell_quote(dir.path()));
        let content = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\n{}\n",
            shell_quote(&args_file),
            body
        );
        fs::write(&script, content).expect("write shim");
        let mut permissions = fs::metadata(&script).expect("shim metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).expect("chmod shim");
        Self {
            dir,
            script,
            args_file,
            pid_file,
        }
    }

    pub fn source(&self) -> RcloneListingSource {
        RcloneListingSource::with_executable(self.script.clone())
    }

    pub fn source_with_timeout(&self, timeout: Duration) -> RcloneListingSource {
        self.source().with_timeout(timeout)
    }

    pub fn dir(&self) -> &Path {
        self.dir.path()
    }

    pub fn args(&self) -> Vec<String> {
        fs::read_to_string(&self.args_file)
            .map(|text| text.lines().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    pub fn spawned(&self) -> bool {
        self.args_file.exists()
    }

    pub fn pid(&self) -> Option<u32> {
        fs::read_to_string(&self.pid_file).ok()?.trim().parse().ok()
    }

    pub fn pid_path(&self) -> &Path {
        &self.pid_file
    }

    /// Waits until the recorded shell process is gone (killed and reaped).
    pub fn wait_until_dead(&self, timeout: Duration) -> bool {
        let Some(pid) = self.pid() else {
            return false;
        };
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if !process_alive(pid) {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        !process_alive(pid)
    }
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

fn process_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// One `lsjson` response with a `[` … `]` envelope.
pub fn stream_body(rows: &[&str], close: bool, exit_code: i32) -> String {
    let mut body = String::from("printf '[\\n'\ncat <<'OLYVO_ROWS'\n");
    for (index, row) in rows.iter().enumerate() {
        body.push_str(row);
        if index + 1 != rows.len() {
            body.push(',');
        }
        body.push('\n');
    }
    body.push_str("OLYVO_ROWS\n");
    if close {
        body.push_str("printf ']\\n'\n");
    }
    body.push_str(&format!("exit {exit_code}\n"));
    body
}

pub fn empty_stream() -> String {
    "printf '[\\n]\\n'\nexit 0\n".to_owned()
}

/// Emits `count` slow rows so cancellation/limits can interrupt a live child.
///
/// Every row is written by an external `/bin/echo`: shell builtins may
/// block-buffer their stdout when it is a pipe, which would delay the rows
/// until the child exits and make cancellation tests meaningless.
pub fn slow_stream(count: usize) -> String {
    format!(
        "echo $$ > {{pid}}\n/bin/echo '['\ni=0\nwhile [ \"$i\" -lt {count} ]; do\n  /bin/echo \"{{\\\"Path\\\":\\\"slow/f$i.txt\\\",\\\"Name\\\":\\\"f$i.txt\\\",\\\"IsDir\\\":false,\\\"Size\\\":1}}\"\n  sleep 0.05\n  i=$((i+1))\ndone\n/bin/echo ']'\nexit 0\n"
    )
}

pub fn oversized_stream() -> String {
    "printf '[\\n'\nyes x | head -c 70000\nprintf '\\n]\\n'\nexit 0\n".to_owned()
}
