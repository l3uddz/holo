//! Host-side Unix-socket `rclone serve restic --stdio` bridge and container
//! client (`__helper restic-bridge`). Keeps `rclone.conf` and network access
//! on the host while helper containers remain `--network none`.

use std::io::{self, Read as _, Write as _};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use tracing::debug;

use crate::rclone;
use crate::restic::runtime_temp_dir;
use crate::signals::Interrupt;

pub(crate) const SOCKET_NAME: &str = "rclone.sock";
pub(crate) const SENTINEL: &str = "bridge";
const ACCEPT_POLL: Duration = Duration::from_millis(25);

/// Runs `operation` with a live host-side `rclone serve restic --stdio` bridge
/// whose spawned `rclone` children are tracked directly by `interrupt`.
pub(crate) fn with_bridge<T>(
    rclone_repo_path: &str,
    drive_chunk_size: Option<&'static str>,
    interrupt: &Interrupt,
    operation: impl FnOnce(&Path) -> Result<T>,
) -> Result<T> {
    let dir = runtime_temp_dir("holo-rclone-bridge-")?;
    let sock_path = dir.path().join(SOCKET_NAME);
    let listener = UnixListener::bind(&sock_path)
        .with_context(|| format!("bind bridge socket {}", sock_path.display()))?;
    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("set permissions on {}", sock_path.display()))?;
    listener
        .set_nonblocking(true)
        .context("configure non-blocking bridge socket")?;
    let shutdown = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| {
        let stop_flag = Arc::clone(&shutdown);
        let server = scope.spawn(move || {
            accept_loop(
                &listener,
                &stop_flag,
                rclone_repo_path,
                drive_chunk_size,
                |cmd| {
                    interrupt
                        .spawn_bridge(cmd)
                        .map(|(child, ticket)| (child, Some(ticket)))
                        .map_err(|err| io::Error::other(format!("{err:#}")))
                },
            );
        });
        let result = operation(dir.path());
        shutdown.store(true, Ordering::Release);
        let _ = server.join();
        result
    })
}

fn accept_loop<'a>(
    listener: &UnixListener,
    shutdown: &AtomicBool,
    rclone_repo_path: &str,
    drive_chunk_size: Option<&'static str>,
    spawn: impl Fn(
        &mut Command,
    ) -> io::Result<(
        std::process::Child,
        Option<crate::signals::BridgeTicket<'a>>,
    )> + Sync,
) {
    std::thread::scope(|scope| {
        while !shutdown.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let spawn_ref = &spawn;
                    scope.spawn(move || {
                        if let Err(err) =
                            handle_connection(stream, rclone_repo_path, drive_chunk_size, spawn_ref)
                        {
                            debug!("rclone bridge connection ended: {err:#}");
                        }
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(ACCEPT_POLL);
                }
                Err(err) => {
                    debug!("rclone bridge accept stopped: {err}");
                    break;
                }
            }
        }
    });
}

fn handle_connection<'a>(
    stream: UnixStream,
    rclone_repo_path: &str,
    drive_chunk_size: Option<&'static str>,
    spawn: &impl Fn(
        &mut Command,
    ) -> io::Result<(
        std::process::Child,
        Option<crate::signals::BridgeTicket<'a>>,
    )>,
) -> Result<()> {
    let mut cmd = build_serve_command("rclone", rclone_repo_path, drive_chunk_size);
    let (mut child, ticket) = spawn(&mut cmd).context("spawn rclone serve restic")?;
    let mut child_in = child.stdin.take().context("rclone stdin missing")?;
    let mut child_out = child.stdout.take().context("rclone stdout missing")?;
    let child_err = child.stderr.take();
    let mut reader_stream = stream.try_clone().context("clone bridge socket")?;
    let mut writer_stream = stream;
    std::thread::scope(|scope| {
        let err_reader = scope.spawn(move || read_stderr_debug(child_err));
        let to_child = scope.spawn(move || {
            let _ = copy_stream(&mut reader_stream, &mut child_in);
            drop(child_in);
        });
        let _ = copy_stream(&mut child_out, &mut writer_stream);
        // Shut down both halves once rclone closes stdout so `to_child` never
        // blocks waiting for a peer that is waiting on our EOF.
        let _ = writer_stream.shutdown(Shutdown::Both);
        let _ = to_child.join();
        let _ = err_reader.join();
    });
    if let Some(ticket) = ticket {
        let _ = ticket.wait(child);
    } else {
        let _ = child.wait();
    }
    Ok(())
}

fn read_stderr_debug(stderr: Option<std::process::ChildStderr>) {
    let Some(mut stderr) = stderr else { return };
    let mut text = String::new();
    let _ = stderr.read_to_string(&mut text);
    let trimmed = text.trim();
    if !trimmed.is_empty() {
        debug!("rclone serve restic stderr: {trimmed}");
    }
}

pub(crate) fn build_serve_command(
    program: &str,
    rclone_repo_path: &str,
    drive_chunk_size: Option<&str>,
) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(["serve", "restic", "--stdio", rclone_repo_path])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    rclone::apply_env(&mut cmd, drive_chunk_size);
    cmd
}

/// Container-side entry point for `holo __helper restic-bridge <socket> <sentinel>`.
/// Validates `sentinel == "bridge"`, connects to the Unix socket, and splices
/// stdin/stdout bidirectionally with clean half-close on EOF.
pub(crate) fn run_client(socket: &Path, sentinel: &str) -> Result<()> {
    ensure!(
        sentinel == SENTINEL,
        "unexpected restic-bridge target `{sentinel}` (expected `{SENTINEL}`)"
    );
    let stream = UnixStream::connect(socket)
        .with_context(|| format!("connect to bridge socket {}", socket.display()))?;
    splice_stdio(stream)
}

fn splice_stdio(stream: UnixStream) -> Result<()> {
    let mut sock_read = stream.try_clone().context("clone bridge socket")?;
    let mut sock_write = stream;
    // Detached stdin->socket pump so when the server closes stdout (EOF on
    // `sock_read`), the process exits immediately and delivers EOF to Restic's
    // stdout pipe instead of deadlocking in `stdin.read()`.
    let _up = std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        let _ = copy_stream(&mut stdin, &mut sock_write);
        let _ = sock_write.shutdown(Shutdown::Write);
    });
    let mut stdout = io::stdout().lock();
    let down = copy_stream(&mut sock_read, &mut stdout);
    let _ = stdout.flush();
    let _ = sock_read.shutdown(Shutdown::Both);
    down
}

fn copy_stream(reader: &mut impl io::Read, writer: &mut impl io::Write) -> Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        writer.write_all(&buf[..n])?;
        writer.flush()?;
    }
}

/// Returns the container socket path inside `/run/holo`.
pub(crate) fn container_socket_path() -> PathBuf {
    PathBuf::from("/run/holo").join(SOCKET_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_rejects_unexpected_sentinel() {
        let err = run_client(Path::new("/tmp/missing.sock"), "other:remote")
            .unwrap_err()
            .to_string();
        assert!(err.contains("expected `bridge`"), "{err}");
    }

    #[test]
    fn serve_command_strips_rclone_filters_and_sets_drive_chunk_size() {
        let cmd = build_serve_command("rclone", "r2:bucket/nuc/repo", Some("128M"));
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["serve", "restic", "--stdio", "r2:bucket/nuc/repo"]);
        let envs: Vec<_> = cmd.get_envs().collect();
        assert!(
            envs.iter()
                .any(|(k, v)| *k == std::ffi::OsStr::new("RCLONE_MAX_SIZE") && v.is_none())
        );
        assert!(envs.iter().any(|(k, v)| {
            *k == std::ffi::OsStr::new("RCLONE_DRIVE_CHUNK_SIZE")
                && *v == Some(std::ffi::OsStr::new("128M"))
        }));
    }

    #[test]
    fn unix_socket_half_close_splices_cleanly_without_hanging() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join(SOCKET_NAME);
        let listener = UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut input = Vec::new();
            stream.read_to_end(&mut input).unwrap();
            stream.write_all(b"echo:").unwrap();
            stream.write_all(&input).unwrap();
            stream.shutdown(Shutdown::Write).unwrap();
        });
        let mut client = UnixStream::connect(&sock).unwrap();
        client.write_all(b"hello bridge").unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let mut reply = Vec::new();
        client.read_to_end(&mut reply).unwrap();
        server.join().unwrap();
        assert_eq!(reply, b"echo:hello bridge");
    }
}
