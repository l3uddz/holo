//! The GID of the Docker socket that containers mount, so a container such
//! as the dockflare socket proxy can open it through the socket's group
//! instead of running as root.
//!
//! holo asks `docker context inspect` for the endpoint, which resolves
//! `DOCKER_HOST`, `DOCKER_CONTEXT` and the current context the way every
//! later `docker` command does, without contacting the daemon. Log lines
//! carry the GID or a fixed reason only: an endpoint can hold a user name.

use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
use std::path::Path;

use tracing::debug;

use crate::exec::Cmd;
use crate::interrupt::{Interrupt, Interrupted};

/// The socket that templates mount into containers.
const MOUNTED: &str = "/var/run/docker.sock";

/// Group read and write, which connecting through the group needs.
const GROUP_RW: u32 = 0o060;

/// The facts about a path that detection needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PathInfo {
    dev: u64,
    ino: u64,
    uid: u32,
    gid: u32,
    mode: u32,
    is_socket: bool,
}

impl PathInfo {
    /// Reads `path`, following links.
    fn read(path: &Path) -> io::Result<Self> {
        let meta = fs::metadata(path)?;
        Ok(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            uid: meta.uid(),
            gid: meta.gid(),
            mode: meta.mode(),
            is_socket: meta.file_type().is_socket(),
        })
    }
}

/// The GID of the socket that `docker` uses, when it is the root-owned
/// `/var/run/docker.sock` with group access. Anything else gives `None`,
/// logged at `debug` level, and never fails the command.
#[must_use]
pub fn docker_gid(env: &[(String, String)], dir: &Path, interrupt: &Interrupt) -> Option<u32> {
    let inspect = Cmd::new(
        "docker",
        [
            "context",
            "inspect",
            "--format",
            "{{.Endpoints.docker.Host}}",
        ],
    );
    let endpoint = match inspect.interrupt(interrupt).envs(env).output(dir) {
        Ok(endpoint) => endpoint,
        Err(err) if err.is::<Interrupted>() => return None,
        Err(err) => {
            debug!("not detecting the Docker socket's GID: {err:#}");
            return None;
        }
    };
    match gid_of(&endpoint, PathInfo::read) {
        Ok(gid) => {
            debug!("using the Docker socket's GID {gid}");
            Some(gid)
        }
        Err(reason) => {
            debug!("not detecting the Docker socket's GID: {reason}");
            None
        }
    }
}

/// The detection rules, with the file lookup passed in so tests can supply
/// any metadata. The error is a fixed reason that names no path.
fn gid_of(
    endpoint: &str,
    stat: impl Fn(&Path) -> io::Result<PathInfo>,
) -> Result<u32, &'static str> {
    let path = endpoint
        .trim()
        .strip_prefix("unix://")
        .ok_or("the Docker endpoint is not a unix socket")?;
    let socket = stat(Path::new(path)).map_err(|_| "the Docker socket cannot be read")?;
    let mounted = stat(Path::new(MOUNTED))
        .map_err(|_| "the Docker endpoint is not /var/run/docker.sock, which containers mount")?;
    check(
        (socket.dev, socket.ino) == (mounted.dev, mounted.ino),
        "the Docker endpoint is not /var/run/docker.sock, which containers mount",
    )?;
    check(socket.is_socket, "the Docker endpoint is not a socket")?;
    check(
        socket.uid == 0,
        "the Docker socket is not owned by root, as with rootless Docker",
    )?;
    check(
        socket.mode & GROUP_RW == GROUP_RW,
        "the Docker socket's group cannot read and write it",
    )?;
    Ok(socket.gid)
}

fn check(ok: bool, reason: &'static str) -> Result<(), &'static str> {
    if ok { Ok(()) } else { Err(reason) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The usual rootful socket: `root:docker`, mode 660.
    const DOCKER: PathInfo = PathInfo {
        dev: 28,
        ino: 7,
        uid: 0,
        gid: 989,
        mode: 0o140_660,
        is_socket: true,
    };

    /// A lookup that knows `/var/run/docker.sock` as `mounted`, `/run/docker.sock`
    /// as the same file, and `/other` as `other`.
    fn stat(mounted: PathInfo, other: PathInfo) -> impl Fn(&Path) -> io::Result<PathInfo> {
        move |path| match path.to_str() {
            Some("/var/run/docker.sock" | "/run/docker.sock") => Ok(mounted),
            Some("/other") => Ok(other),
            _ => Err(io::Error::from(io::ErrorKind::NotFound)),
        }
    }

    fn gid(endpoint: &str, mounted: PathInfo) -> Result<u32, &'static str> {
        let other = PathInfo { ino: 8, ..DOCKER };
        gid_of(endpoint, stat(mounted, other))
    }

    #[test]
    fn detects_the_mounted_root_socket() {
        assert_eq!(gid("unix:///var/run/docker.sock", DOCKER), Ok(989));
        assert_eq!(gid("unix:///var/run/docker.sock\n", DOCKER), Ok(989));
        // The same file through a link of /var/run.
        assert_eq!(gid("unix:///run/docker.sock", DOCKER), Ok(989));
    }

    #[test]
    fn ignores_another_socket() {
        let err = gid("unix:///other", DOCKER).unwrap_err();
        assert!(err.contains("not /var/run/docker.sock"), "{err}");
    }

    #[test]
    fn ignores_sockets_the_group_cannot_use() {
        let user_owned = PathInfo {
            uid: 1000,
            ..DOCKER
        };
        assert!(gid("unix:///var/run/docker.sock", user_owned).is_err());
        let private = PathInfo {
            mode: 0o140_600,
            ..DOCKER
        };
        assert!(gid("unix:///var/run/docker.sock", private).is_err());
        let read_only = PathInfo {
            mode: 0o140_640,
            ..DOCKER
        };
        assert!(gid("unix:///var/run/docker.sock", read_only).is_err());
    }

    #[test]
    fn ignores_paths_that_are_not_sockets() {
        for mode in [0o040_755, 0o100_660] {
            let file = PathInfo {
                mode,
                is_socket: false,
                ..DOCKER
            };
            let err = gid("unix:///var/run/docker.sock", file).unwrap_err();
            assert_eq!(err, "the Docker endpoint is not a socket");
        }
    }

    #[test]
    fn ignores_other_endpoints_and_names_none_of_them() {
        for endpoint in [
            "tcp://192.0.2.1:2375",
            "ssh://admin@192.0.2.1",
            "npipe:////./pipe/docker_engine",
            "",
            "unix://",
            "unix:///missing.sock",
        ] {
            let err = gid(endpoint, DOCKER).unwrap_err();
            assert!(
                !err.contains("admin") && !err.contains("192.0.2.1"),
                "{err}"
            );
            assert!(!err.contains("missing"), "{err}");
        }
    }

    #[test]
    fn a_missing_default_socket_detects_nothing() {
        let only_other = |path: &Path| match path.to_str() {
            Some("/other") => Ok(DOCKER),
            _ => Err(io::Error::from(io::ErrorKind::NotFound)),
        };
        assert!(gid_of("unix:///other", only_other).is_err());
    }

    #[test]
    fn docker_gid_logs_only_for_non_interrupt_errors() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::sync::{Arc, Mutex};

        #[derive(Clone, Default)]
        struct BufWriter(Arc<Mutex<Vec<u8>>>);
        impl io::Write for BufWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let docker = tmp.path().join("docker");
        fs::write(&docker, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).unwrap();
        let env = [("PATH".to_owned(), tmp.path().to_string_lossy().into_owned())];

        let capture = |interrupt: &Interrupt| {
            let buf = BufWriter::default();
            let writer = buf.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish();
            let res = tracing::subscriber::with_default(subscriber, || {
                docker_gid(&env, tmp.path(), interrupt)
            });
            let logs = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
            (res, logs)
        };

        let (res_err, logs_err) = capture(&Interrupt::noop());
        assert_eq!(res_err, None);
        assert!(
            logs_err.contains("not detecting the Docker socket's GID"),
            "{logs_err}"
        );

        let interrupted = crate::interrupt::test_interrupted();
        let (res_int, logs_int) = capture(&interrupted);
        assert_eq!(res_int, None);
        assert!(
            !logs_int.contains("not detecting the Docker socket's GID"),
            "{logs_int}"
        );
    }
}
