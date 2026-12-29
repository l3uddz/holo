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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use tracing::debug;

use crate::rclone;
use crate::restic::runtime_temp_dir;
use crate::signals::{Cancelled, Interrupt};

pub(crate) const SOCKET_NAME: &str = "rclone.sock";
pub(crate) const SENTINEL: &str = "bridge";
const ACCEPT_POLL: Duration = Duration::from_millis(25);

/// Runs `operation` with a live host-side `rclone serve restic --stdio` bridge
/// whose spawned `rclone` children are tracked directly by `interrupt`.
/// Every `rclone` stderr line is masked through `mask` before debug logging,
/// and the first error line is attached when `operation` fails.
pub(crate) fn with_bridge<T>(
    rclone_repo_path: &str,
    drive_chunk_size: Option<&'static str>,
    interrupt: &Interrupt,
    mask: impl Fn(&str) -> String + Sync,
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
    let bridge_error: Mutex<Option<String>> = Mutex::new(None);
    let mask_ref = &mask;
    let error_ref = &bridge_error;
    let result = std::thread::scope(|scope| {
        let stop_flag = Arc::clone(&shutdown);
        let server = scope.spawn(move || {
            accept_loop(
                &listener,
                &stop_flag,
                rclone_repo_path,
                drive_chunk_size,
                mask_ref,
                error_ref,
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
    });
    match result {
        Ok(value) => Ok(value),
        Err(err) if err.is::<Cancelled>() => Err(err),
        Err(err) => {
            let cause = bridge_error.into_inner().ok().flatten();
            match cause {
                Some(msg) => Err(anyhow::anyhow!("{err:#} (rclone: {msg})")),
                None => Err(err),
            }
        }
    }
}

fn accept_loop<'a>(
    listener: &UnixListener,
    shutdown: &AtomicBool,
    rclone_repo_path: &str,
    drive_chunk_size: Option<&'static str>,
    mask: &(impl Fn(&str) -> String + Sync),
    bridge_error: &Mutex<Option<String>>,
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
                        if let Err(err) = handle_connection(
                            stream,
                            rclone_repo_path,
                            drive_chunk_size,
                            mask,
                            bridge_error,
                            spawn_ref,
                        ) {
                            debug!(
                                "rclone bridge connection ended: {}",
                                mask(&format!("{err:#}"))
                            );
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
    mask: &(impl Fn(&str) -> String + Sync),
    bridge_error: &Mutex<Option<String>>,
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
        let err_reader = scope.spawn(move || capture_stderr(child_err, mask, bridge_error));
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

fn capture_stderr(
    stderr: Option<std::process::ChildStderr>,
    mask: &(impl Fn(&str) -> String + Sync),
    bridge_error: &Mutex<Option<String>>,
) {
    let Some(mut stderr) = stderr else { return };
    let mut text = String::new();
    let _ = stderr.read_to_string(&mut text);
    record_stderr_text(&text, mask, bridge_error);
}

fn record_stderr_text(
    raw: &str,
    mask: impl Fn(&str) -> String,
    bridge_error: &Mutex<Option<String>>,
) {
    let trimmed_raw = truncate_after_fatal_rclone_line(raw);
    let masked = mask(trimmed_raw);
    let masked_lines: Vec<String> = masked
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    if masked_lines.is_empty() {
        return;
    }
    for line in &masked_lines {
        debug!("rclone serve restic stderr: {line}");
    }
    let is_error = |line: &str| {
        let lower = line.to_ascii_lowercase();
        lower.contains("error")
            || lower.contains("critical")
            || lower.contains("failed")
            || lower.contains("fatal")
    };
    let is_benign = |line: &str| {
        let lower = line.to_ascii_lowercase();
        lower.contains(" notice") || lower.contains(" info ") || lower.contains(" debug ")
    };
    let chosen = masked_lines
        .iter()
        .find(|line| is_error(line))
        .or_else(|| masked_lines.iter().find(|line| !is_benign(line)));
    if let Some(chosen) = chosen
        && let Ok(mut guard) = bridge_error.lock()
        && guard.is_none()
    {
        *guard = Some(chosen.clone());
    }
}

/// Drops all trailing continuation lines in raw `rclone serve restic` stderr
/// after a fatal config, backend-init, or `bearer_token_command` line (which
/// can otherwise include JSON `{...}`, `Warning:`, or `Fatal:` output lines).
fn truncate_after_fatal_rclone_line(raw: &str) -> &str {
    let mut offset = 0usize;
    for chunk in raw.split_inclusive('\n') {
        let lower = chunk.to_ascii_lowercase();
        let is_fatal_sensitive = lower.contains("failed to get bearer token using")
            || lower.contains("failed to create file system")
            || lower.contains("failed to load config file")
            || lower.contains("could not parse line:")
            || lower.contains("couldn't parse config item");
        offset += chunk.len();
        if is_fatal_sensitive {
            return &raw[..offset];
        }
    }
    raw
}

pub(crate) fn build_serve_command(
    program: &str,
    rclone_repo_path: &str,
    drive_chunk_size: Option<&str>,
) -> Command {
    let mut cmd = Command::new(program);
    cmd.args([
        "serve",
        "restic",
        "--stdio",
        "--b2-hard-delete",
        rclone_repo_path,
    ])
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
        match std::num::NonZeroUsize::new(reader.read(&mut buf)?) {
            None => return Ok(()),
            Some(n) => {
                writer.write_all(&buf[..n.get()])?;
                writer.flush()?;
            }
        }
    }
}

/// Returns the container socket path inside `/run/holo`.
pub(crate) fn container_socket_path() -> PathBuf {
    PathBuf::from("/run/holo").join(SOCKET_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StopOnDrop(Arc<AtomicBool>);

    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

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
        assert_eq!(
            args,
            [
                "serve",
                "restic",
                "--stdio",
                "--b2-hard-delete",
                "r2:bucket/nuc/repo"
            ]
        );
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

    #[test]
    fn accept_loop_handles_multiple_sequential_connections() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join(SOCKET_NAME);
        let listener = UnixListener::bind(&sock).unwrap();
        listener.set_nonblocking(true).unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let bridge_error = Mutex::new(None);
        let stop = Arc::clone(&shutdown);

        std::thread::scope(|scope| {
            let server = scope.spawn(move || {
                accept_loop(
                    &listener,
                    &stop,
                    "unused",
                    None,
                    &str::to_owned,
                    &bridge_error,
                    |_cmd| {
                        let mut echo = Command::new("/bin/cat");
                        echo.stdin(Stdio::piped())
                            .stdout(Stdio::piped())
                            .stderr(Stdio::piped());
                        Ok((echo.spawn()?, None))
                    },
                );
            });
            let _stop_guard = StopOnDrop(Arc::clone(&shutdown));
            for msg in [b"first-dry-run".as_slice(), b"second-restore".as_slice()] {
                let mut client = UnixStream::connect(&sock).unwrap();
                client
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                client
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                client.write_all(msg).unwrap();
                client.shutdown(Shutdown::Write).unwrap();
                let mut reply = Vec::new();
                client.read_to_end(&mut reply).unwrap();
                assert_eq!(reply, msg);
            }
            shutdown.store(true, Ordering::Release);
            server.join().unwrap();
        });
    }

    #[test]
    fn record_stderr_text_masks_secrets_and_prefers_error_lines() {
        let slot = Mutex::new(None);
        record_stderr_text(
            "2026/01/01 NOTICE: starting\n2026/01/01 ERROR : auth failed for secret-tok\n",
            |line| line.replace("secret-tok", "********"),
            &slot,
        );
        let captured = slot.into_inner().unwrap().unwrap();
        assert!(captured.contains("ERROR"), "{captured}");
        assert!(captured.contains("********"), "{captured}");
        assert!(!captured.contains("secret-tok"), "{captured}");

        let benign_only = Mutex::new(None);
        record_stderr_text(
            "2026/01/01 NOTICE: Config file not found - using defaults\n",
            str::to_owned,
            &benign_only,
        );
        assert!(benign_only.into_inner().unwrap().is_none());
    }

    #[test]
    fn truncate_after_fatal_rclone_line_drops_json_and_diagnostic_continuations() {
        let raw = concat!(
            "2026/12/24 NOTICE: starting\n",
            "2026/12/24 CRITICAL: Failed to create file system for \"copy:foo\": failed to get bearer token using \"/tmp/tok\": LINE1\n",
            "{\"access_token\":\"TOKEN-JSON\"}\n",
            "Warning: TOKEN-WARN\n",
            "Fatal: TOKEN-FATAL\n",
            "TOKEN-LAST: exit status 1\n",
        );
        let kept = truncate_after_fatal_rclone_line(raw);
        assert!(kept.contains("NOTICE: starting"), "{kept}");
        assert!(kept.contains("failed to get bearer token using"), "{kept}");
        assert!(
            !kept.contains("TOKEN-JSON")
                && !kept.contains("TOKEN-WARN")
                && !kept.contains("TOKEN-FATAL")
                && !kept.contains("TOKEN-LAST"),
            "{kept}"
        );
    }

    #[test]
    fn container_socket_path_and_stderr_classification_cover_all_keywords() {
        assert_eq!(
            container_socket_path(),
            PathBuf::from("/run/holo/rclone.sock")
        );

        for keyword in ["ERROR", "CRITICAL", "failed", "FATAL"] {
            let slot = Mutex::new(None);
            record_stderr_text(
                &format!("2026/01/01 INFO : warmup\nplain prelude line\n{keyword}: detail\n"),
                str::to_owned,
                &slot,
            );
            assert_eq!(
                slot.into_inner().unwrap().as_deref(),
                Some(format!("{keyword}: detail").as_str())
            );
        }

        for benign in ["2026/01/01 INFO : ok\n", "2026/01/01 DEBUG : ok\n"] {
            let slot = Mutex::new(None);
            record_stderr_text(benign, str::to_owned, &slot);
            assert!(slot.into_inner().unwrap().is_none(), "{benign}");
        }
        let fallback = Mutex::new(None);
        record_stderr_text(
            "2026/01/01 INFO : ok\nunexpected line\n",
            str::to_owned,
            &fallback,
        );
        assert_eq!(
            fallback.into_inner().unwrap().as_deref(),
            Some("unexpected line")
        );
    }

    #[test]
    fn truncate_after_fatal_rclone_line_triggers_on_all_five_patterns() {
        for trigger in [
            "failed to get bearer token using \"/tmp/tok\"",
            "failed to create file system for \"r:\"",
            "failed to load config file \"/tmp/rclone.conf\"",
            "could not parse line: bad",
            "couldn't parse config item \"k\"",
        ] {
            let raw = format!("prefix\n{trigger}\nLEAKED_AFTER\n");
            let kept = truncate_after_fatal_rclone_line(&raw);
            assert!(kept.contains(trigger), "{kept}");
            assert!(!kept.contains("LEAKED_AFTER"), "{kept}");
        }
    }

    #[test]
    fn capture_stderr_records_child_error_text() {
        let mut child = Command::new("/bin/sh")
            .args(["-c", "printf 'ERROR: boom\\n' >&2"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let slot = Mutex::new(None);
        capture_stderr(child.stderr.take(), &str::to_owned, &slot);
        assert!(child.wait().unwrap().success());
        assert_eq!(slot.into_inner().unwrap().as_deref(), Some("ERROR: boom"));
    }

    #[test]
    fn with_bridge_attaches_rclone_error_except_on_cancelled_and_client_splices_stdio() {
        const BRIDGE_PROBE_ENV: &str = "HOLO_TEST_BRIDGE_PROBE";
        const SPLICE_PROBE_ENV: &str = "HOLO_TEST_SPLICE_PROBE";
        const SPLICE_SOCK_ENV: &str = "HOLO_TEST_SPLICE_SOCK";

        if crate::test_support::is_probe_child(SPLICE_PROBE_ENV) {
            let sock = std::env::var_os(SPLICE_SOCK_ENV).unwrap();
            run_client(Path::new(&sock), SENTINEL).unwrap();
            return;
        }
        if crate::test_support::is_probe_child(BRIDGE_PROBE_ENV) {
            run_with_bridge_probe();
            return;
        }

        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let short_tmp = crate::test_support::clean_tempdir();
        let fake_rclone = bin_dir.path().join("rclone");
        crate::test_support::write_exec_script(
            &fake_rclone,
            "#!/bin/sh\nprintf 'ERROR: fake-bridge-boom\\n' >&2\nexit 1\n",
        );

        let mut probe_child = Command::new(&exe)
            .args([
                "--exact",
                "bridge::tests::with_bridge_attaches_rclone_error_except_on_cancelled_and_client_splices_stdio",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", bin_dir.path())
            .env("TMPDIR", short_tmp.path())
            .env(BRIDGE_PROBE_ENV, crate::test_support::probe_token())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let probe_out = loop {
            if probe_child.try_wait().unwrap().is_some() {
                break probe_child.wait_with_output().unwrap();
            }
            if std::time::Instant::now() >= deadline {
                let _ = probe_child.kill();
                let out = probe_child.wait_with_output().unwrap();
                panic!(
                    "with_bridge probe child hung\nstdout:\n{}\nstderr:\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let stdout = String::from_utf8_lossy(&probe_out.stdout);
        assert!(
            probe_out.status.success() && stdout.contains("1 passed"),
            "probe failed:\nstdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&probe_out.stderr)
        );
        verify_client_splice_child(&exe, SPLICE_PROBE_ENV, SPLICE_SOCK_ENV);
    }

    fn run_with_bridge_probe() {
        let dir = crate::test_support::clean_tempdir();
        let config =
            holo_config::Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let interrupt = Interrupt::new(&config).unwrap();

        let touch_socket = |bdir: &Path| {
            let mut client = UnixStream::connect(bdir.join(SOCKET_NAME)).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            client
                .set_write_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            client.shutdown(Shutdown::Write).unwrap();
            let mut out = Vec::new();
            let _ = client.read_to_end(&mut out);
        };

        let ok = with_bridge("r2:b/h/repo", None, &interrupt, str::to_owned, |bdir| {
            assert!(bdir.join(SOCKET_NAME).exists());
            touch_socket(bdir);
            Ok(42usize)
        })
        .unwrap();
        assert_eq!(ok, 42);
        let err = with_bridge(
            "r2:b/h/repo",
            None,
            &interrupt,
            str::to_owned,
            |bdir| -> Result<()> {
                touch_socket(bdir);
                anyhow::bail!("op failed");
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("op failed"), "{err}");
        assert!(err.contains("(rclone: ERROR: fake-bridge-boom)"), "{err}");

        let cancel_err = with_bridge(
            "r2:b/h/repo",
            None,
            &interrupt,
            str::to_owned,
            |bdir| -> Result<()> {
                touch_socket(bdir);
                Err(Cancelled.into())
            },
        )
        .unwrap_err();
        assert!(cancel_err.is::<Cancelled>(), "{cancel_err:#}");
    }

    fn accept_unix_bounded(
        listener: &UnixListener,
        stop: &AtomicBool,
        deadline: std::time::Instant,
    ) -> Option<UnixStream> {
        use std::sync::atomic::Ordering;

        loop {
            match listener.accept() {
                Ok((stream, _)) => return Some(stream),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    if stop.load(Ordering::Acquire) || std::time::Instant::now() >= deadline {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => panic!("accept failed: {err}"),
            }
        }
    }

    fn verify_client_splice_child(exe: &Path, probe_env: &str, sock_env: &str) {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        let sock_dir = crate::test_support::clean_tempdir();
        let sock = sock_dir.path().join(SOCKET_NAME);
        let listener = UnixListener::bind(&sock).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let server = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let Some(mut stream) = accept_unix_bounded(&listener, &server_stop, deadline) else {
                return false;
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut incoming = Vec::new();
            stream.read_to_end(&mut incoming).unwrap();
            stream.write_all(b"pong:").unwrap();
            stream.write_all(&incoming).unwrap();
            stream.shutdown(Shutdown::Write).unwrap();
            true
        });
        let stop_guard = crate::test_support::StopOnDrop(stop);

        let mut child = Command::new(exe)
            .args([
                "--exact",
                "bridge::tests::with_bridge_attaches_rclone_error_except_on_cancelled_and_client_splices_stdio",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(probe_env, crate::test_support::probe_token())
            .env(sock_env, &sock)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"ping").unwrap();
        let splice_out = child.wait_with_output().unwrap();
        drop(stop_guard);
        let connected = server.join().unwrap();
        let splice_stdout = String::from_utf8_lossy(&splice_out.stdout);
        assert!(
            connected && splice_out.status.success() && splice_stdout.contains("pong:ping"),
            "splice failed (connected={connected}):\nstdout:\n{splice_stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&splice_out.stderr)
        );
    }

    #[test]
    fn accept_loop_stops_immediately_on_non_wouldblock_accept_error() {
        use std::os::fd::OwnedFd;
        use std::sync::mpsc;

        // Calling accept() on a connected (non-listening) stream socket yields EINVAL.
        let (stream, _peer) = UnixStream::pair().unwrap();
        let bad_listener = UnixListener::from(OwnedFd::from(stream));
        let shutdown = Arc::new(AtomicBool::new(false));
        let stop_guard = StopOnDrop(Arc::clone(&shutdown));
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let server_shutdown = Arc::clone(&shutdown);
        let server = std::thread::spawn(move || {
            let bridge_error = Mutex::new(None);
            let _ = started_tx.send(());
            accept_loop(
                &bad_listener,
                &server_shutdown,
                "unused",
                None,
                &str::to_owned,
                &bridge_error,
                |_cmd| Err(io::Error::other("unexpected spawn")),
            );
            let _ = done_tx.send(());
        });
        started_rx.recv().unwrap();
        let exited = done_rx.recv_timeout(Duration::from_secs(5)).is_ok();
        drop(stop_guard);
        server.join().unwrap();
        assert!(
            exited,
            "accept_loop must exit on non-WouldBlock error without waiting for shutdown"
        );
    }
}
