use std::ffi::OsString;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::Config;
use holo_log::detail;
use sha2::{Digest as _, Sha256};

use crate::archive::Stats;
use crate::signals::Interrupt;
use crate::{manifest, proc};

const IMAGE: &str = "holo-helper:empty";
pub(crate) const RESULT_PREFIX: &str = "holo-helper-result ";

pub(crate) struct Helper<'a> {
    config: &'a Config,
    exe: PathBuf,
    interrupt: &'a Interrupt,
}

pub(crate) struct Archived {
    pub sha256: String,
    pub stats: Stats,
}

impl<'a> Helper<'a> {
    pub(crate) fn prepare(config: &'a Config, interrupt: &'a Interrupt) -> Result<Self> {
        let exe = std::env::current_exe()?
            .canonicalize()
            .context("find the holo executable")?;
        let helper = Self {
            config,
            exe,
            interrupt,
        };
        helper.ensure_image()?;
        Ok(helper)
    }

    fn ensure_image(&self) -> Result<()> {
        if proc::docker(self.config)
            .args(["image", "inspect", IMAGE])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("inspect the backup helper image")?
            .success()
        {
            return Ok(());
        }
        let mut child = proc::docker(self.config)
            .args(["import", "-", IMAGE])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("start docker import for the backup helper")?;
        let written = child
            .stdin
            .take()
            .context("docker import stdin is missing")?
            .write_all(&[0; 10_240]);
        let output = child.wait_with_output()?;
        require_success(&output, "make the backup helper image")?;
        written.context("send the empty tar to docker import")?;
        Ok(())
    }

    fn command(&self, source: &Path, name: &str) -> Result<Command> {
        let mut command = proc::docker(self.config);
        command
            .args([
                "run",
                "--rm",
                "-i",
                "--pull",
                "never",
                "--log-driver",
                "none",
                "--network",
                "none",
                "--read-only",
                "--user",
                "0:0",
                "--cap-drop",
                "ALL",
                "--security-opt",
                "no-new-privileges",
                "--label",
                "holo.helper=1",
                "--name",
            ])
            .arg(name)
            .arg("--cap-add")
            .arg("DAC_READ_SEARCH")
            .arg("-v")
            .arg(mount(source, true)?)
            .arg("-v")
            .arg(mount(&self.exe, true)?)
            .arg("--entrypoint")
            .arg(&self.exe)
            .args([IMAGE, "__helper"]);
        Ok(command)
    }

    pub(crate) fn archive(
        &self,
        source: &Path,
        path: &Path,
        workers: u32,
        index: usize,
        rules: &[manifest::Rule],
    ) -> Result<Archived> {
        let file = manifest::private_file(path)?;
        let name = format!("holo-helper-{}-{index}", std::process::id());
        let mut command = self.command(source, &name)?;
        command
            .arg("archive")
            .arg(source)
            .arg(workers.to_string())
            .args(
                rules
                    .iter()
                    .map(|rule| format!("--exclude={}", rule.pattern)),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (mut child, _ticket) = self.interrupt.spawn(&name, &mut command)?;
        let stdout = child
            .stdout
            .take()
            .context("the backup helper stdout is missing")?;
        let (output, (sha256, bytes)) = std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                let result = hash_copy(stdout, &file).and_then(|result| {
                    file.sync_all()?;
                    Ok(result)
                });
                if result.is_err() {
                    let _ = proc::docker_output(self.config, ["kill", &name]);
                }
                result
            });
            let output = child.wait_with_output();
            let received = writer
                .join()
                .map_err(|_| anyhow::anyhow!("archive writer failed"))??;
            Ok::<_, anyhow::Error>((output?, received))
        })?;
        self.interrupt.check()?;
        let stats = result(&output, bytes)?;
        Ok(Archived { sha256, stats })
    }
}

fn mount(path: &Path, readonly: bool) -> Result<OsString> {
    ensure!(
        !path.as_os_str().as_encoded_bytes().contains(&b':'),
        "cannot bind a path containing ':'"
    );
    let mut mount = path.as_os_str().to_owned();
    mount.push(":");
    mount.push(path);
    if readonly {
        mount.push(":ro");
    }
    Ok(mount)
}

pub(crate) fn hash_copy(
    mut input: impl io::Read,
    mut file: impl io::Write,
) -> Result<(String, u64)> {
    let mut sha = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    let mut bytes = 0;
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        sha.update(&buffer[..read]);
        file.write_all(&buffer[..read])?;
        bytes += read as u64;
    }
    Ok((hex(&sha.finalize()), bytes))
}

fn result(output: &Output, bytes: u64) -> Result<Stats> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.code() == Some(255)
        && stderr.contains("exec ")
        && stderr.contains("no such file or directory")
    {
        bail!("the backup helper could not run holo; use the static release binary");
    }
    require_success(output, "the backup helper")?;
    let mut lines = stderr.lines();
    let result = lines
        .next_back()
        .and_then(|line| line.strip_prefix(RESULT_PREFIX))
        .context("the backup helper did not report a result")?;
    for line in lines {
        detail!("{line}");
    }
    let stats: Stats = serde_json::from_str(result).context("invalid backup helper result")?;
    ensure!(
        stats.bytes == bytes,
        "the backup helper reported {} bytes but sent {bytes}",
        stats.bytes
    );
    Ok(stats)
}

fn require_success(output: &Output, operation: &str) -> Result<()> {
    ensure!(
        output.status.success(),
        "{operation} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

pub(crate) fn sweep(config: &Config) -> Result<()> {
    let ids = proc::docker_output(config, ["ps", "-q", "--filter", "label=holo.helper=1"])?;
    for id in ids.split_whitespace() {
        ensure!(
            id.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid stale helper ID"
        );
        holo_log::note!("removing stale backup helper {id}");
        proc::docker_output(config, ["kill", id])?;
    }
    Ok(())
}
