//! `holo docker templates check` and `holo docker templates render`: validate
//! a folder of templates before a release, or render one local template folder
//! non-interactively.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use holo_config::Config;
use holo_docker_core::files;
use holo_log::done;
use holo_release::Version as ReleaseVersion;
use rustix::fs::{self as sys, CWD, Mode, OFlags};
use rustix::io::Errno;
use tracing::{error, warn};

use crate::managed::{self, FIRST_LINE_LIMIT};
use crate::questions::Answers;
use crate::render;
use crate::repos::{
    COMPOSE, Contents, Files, LOCAL_REPO, MANIFEST, RepoTemplate, TEMPLATE_FILE_LIMIT,
    read_template,
};
use crate::scaffold;
use crate::template_check::ComposeFile;

/// Options for `holo docker templates render`.
pub struct RenderRequest<'a> {
    /// Local template folder to render.
    pub folder: &'a Path,
    /// Optional service name override (defaults to the folder name).
    pub service: Option<&'a str>,
    /// Optional path to a JSON answers file.
    pub answers: Option<&'a Path>,
    /// Repeated `key=value` answer overrides.
    pub set: &'a [String],
    /// Optional output file path (defaults to stdout).
    pub output: Option<&'a Path>,
}

type FileId = (u64, u64);

/// Renders one local template folder non-interactively to stdout or a file.
///
/// # Errors
///
/// Fails if reading the template or answers fails, answers are invalid,
/// rendering fails, or writing the output fails.
pub fn render(request: &RenderRequest<'_>) -> Result<()> {
    let dir = normalize_dir(request.folder);
    let name = template_dir_name(&dir)?;
    let (contents, mut inputs) = read_local_template(&dir, &name)?;
    let service = request.service.unwrap_or(&name);
    scaffold::check_name(service, None)?;
    let answers_text = match request.answers {
        Some(path) => {
            let (text, id) = read_answers_file(path)?;
            inputs.push(("the --answers file", id));
            Some(text)
        }
        None => None,
    };
    let answers = contents.metadata.questions.resolve_answers(
        service,
        answers_text.as_deref(),
        request.set,
    )?;
    let template = RepoTemplate {
        repo: LOCAL_REPO.to_owned(),
        name: name.clone(),
        version: ReleaseVersion::parse("0.0.0").context("invalid local template version")?,
        metadata: contents.metadata,
        compose: contents.compose,
    };
    let rendered = managed::from_repository(&template, service, &answers)?;
    if let Some(output) = request.output {
        check_output_not_input(output, &inputs)?;
    }
    write_output(&name, &rendered, request.output)
}

/// The most combinations of answers that holo checks for one template.
const COMBINATIONS: usize = 256;

/// Checks each template in `folder` by the rules for a release, and logs
/// one line for a valid template and one error for each problem.
///
/// # Errors
///
/// Fails if `folder` cannot be read or contains no template subdirectories.
pub fn check(folder: &Path, config: &Config) -> Result<ExitCode> {
    let envs = config.preference_exports();
    let mut found = false;
    let mut failed = false;
    for name in subfolders(folder)? {
        let dir = folder.join(&name);
        // A name that is not UTF-8 is invalid, also after this.
        let name = name.to_string_lossy();
        let Some(problems) = check_folder(&dir, &name, &envs) else {
            continue;
        };
        found = true;
        for problem in &problems {
            error!("template {name:?}: {problem}");
        }
        if problems.is_empty() {
            done!("template {name} is valid");
        }
        failed |= !problems.is_empty();
    }
    ensure!(
        found,
        "{} has no template: a folder with a {COMPOSE} and a {MANIFEST}",
        folder.display()
    );
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// The problems of the template in `dir`, or `None` when it holds no
/// template.
fn check_folder(dir: &Path, name: &str, envs: &[(String, String)]) -> Option<Vec<String>> {
    let files = Files {
        compose: read_file(dir, COMPOSE),
        manifest: read_file(dir, MANIFEST),
    };
    if files.compose.is_none() && files.manifest.is_none() {
        return None;
    }
    if dir.is_symlink() {
        return Some(vec![
            "it is a link, and a release holds only the link; use a folder".to_owned(),
        ]);
    }
    Some(
        read_template(name, files)
            .and_then(|template| problems(name, &template, envs))
            .unwrap_or_else(|err| vec![format!("{err:#}")]),
    )
}

/// The names of the direct subfolders, in byte order, also of links to one.
fn subfolders(folder: &Path) -> Result<BTreeSet<OsString>> {
    let cannot_read = || format!("cannot read {}", folder.display());
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(folder).with_context(cannot_read)? {
        let entry = entry.with_context(cannot_read)?;
        let path = entry.path();
        match path.metadata() {
            Ok(meta) if meta.is_dir() => {
                names.insert(entry.file_name());
            }
            Ok(_) => {}
            // A link to nothing holds no template.
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("cannot read {}", path.display()));
            }
        }
    }
    Ok(names)
}

/// The text of a template's file, by the rules for a file of an archive, or
/// `None` when the folder has no such file.
fn read_file(dir: &Path, name: &str) -> Option<Result<String>> {
    read_file_with_id(dir, name).map(|res| res.map(|(text, _)| text))
}

const TEMPLATE_OPEN_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

const ANSWERS_OPEN_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

fn read_file_with_id(dir: &Path, name: &str) -> Option<Result<(String, FileId)>> {
    let path = dir.join(name);
    let file = match sys::openat(CWD, &path, TEMPLATE_OPEN_FLAGS, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return None,
        Err(Errno::LOOP) => {
            return Some(Err(anyhow!("`{name}` must be a regular file, not a link")));
        }
        Err(err) => {
            return Some(
                Err(io::Error::from(err)).with_context(|| format!("cannot read `{name}`")),
            );
        }
    };
    Some(read_regular_bounded(file, &format!("`{name}`")))
}

fn read_regular_bounded(file: File, label: &str) -> Result<(String, FileId)> {
    let meta = file
        .metadata()
        .with_context(|| format!("cannot read {label}"))?;
    ensure!(meta.is_file(), "{label} must be a regular file");
    let id = (meta.dev(), meta.ino());
    let mut bytes = Vec::new();
    file.take(TEMPLATE_FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("cannot read {label}"))?;
    ensure!(
        u64::try_from(bytes.len()).is_ok_and(|len| len <= TEMPLATE_FILE_LIMIT),
        "{label} is larger than 256 KiB"
    );
    let text = String::from_utf8(bytes).with_context(|| format!("{label} is not UTF-8 text"))?;
    Ok((text, id))
}

/// Rebuilds `folder` from its components so trailing slashes or `/.` cannot
/// make `symlink_metadata` follow a symbolic link.
fn normalize_dir(folder: &Path) -> PathBuf {
    let rebuilt: PathBuf = folder.components().collect();
    if rebuilt.as_os_str().is_empty() {
        folder.to_path_buf()
    } else {
        rebuilt
    }
}

fn template_dir_name(dir: &Path) -> Result<String> {
    let meta =
        fs::symlink_metadata(dir).with_context(|| format!("cannot read {}", dir.display()))?;
    ensure!(
        !meta.file_type().is_symlink(),
        "{} is a link, and a release holds only the link; use a folder",
        dir.display()
    );
    ensure!(meta.is_dir(), "{} is not a folder", dir.display());
    let file_name = match dir.file_name() {
        Some(name) => name.to_owned(),
        None => fs::canonicalize(dir)
            .with_context(|| format!("cannot resolve {}", dir.display()))?
            .file_name()
            .with_context(|| format!("{} has no template folder name", dir.display()))?
            .to_owned(),
    };
    Ok(file_name.to_string_lossy().into_owned())
}

fn read_local_template(dir: &Path, name: &str) -> Result<(Contents, Vec<(&'static str, FileId)>)> {
    let mut inputs = Vec::new();
    let compose = read_file_with_id(dir, COMPOSE).map(|res| {
        res.map(|(text, id)| {
            inputs.push(("the template's compose.yml", id));
            text
        })
    });
    let manifest = read_file_with_id(dir, MANIFEST).map(|res| {
        res.map(|(text, id)| {
            inputs.push(("the template's template.toml", id));
            text
        })
    });
    let contents = read_template(name, Files { compose, manifest })?;
    Ok((contents, inputs))
}

fn read_answers_file(path: &Path) -> Result<(String, FileId)> {
    let file = sys::openat(CWD, path, ANSWERS_OPEN_FLAGS, Mode::empty())
        .map(File::from)
        .map_err(io::Error::from)
        .with_context(|| format!("cannot read {}", path.display()))?;
    read_regular_bounded(file, &path.display().to_string())
}

fn check_output_not_input(output: &Path, inputs: &[(&str, FileId)]) -> Result<()> {
    let has_parent_dir = output
        .components()
        .any(|component| component == Component::ParentDir);
    if has_parent_dir && !holo_sys::fs::parent_dir(output).exists() {
        bail!(
            "--output {} contains `..` in a missing parent directory; pass a resolved path",
            output.display()
        );
    }
    let meta = match fs::metadata(output) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(err).with_context(|| format!("cannot inspect {}", output.display()));
        }
    };
    let target = (meta.dev(), meta.ino());
    for &(label, input) in inputs {
        ensure!(
            target != input,
            "--output {} would overwrite {label}",
            output.display()
        );
    }
    Ok(())
}

fn write_output(template_name: &str, contents: &str, output: Option<&Path>) -> Result<()> {
    if let Some(path) = output {
        files::write_durable(path, contents)?;
        done!("rendered {template_name} to {}", path.display());
    } else {
        let mut out = holo_log::stdout();
        out.write_all(contents.as_bytes())
            .context("failed to write rendered template to stdout")?;
        out.flush()
            .context("failed to flush rendered template to stdout")?;
    }
    Ok(())
}

/// Fills in each combination of answers, and checks each different result
/// with Compose. The same problem counts once, for the first combination
/// that has it.
fn problems(name: &str, template: &Contents, envs: &[(String, String)]) -> Result<Vec<String>> {
    let (combinations, more) = template
        .metadata
        .questions
        .combinations(name, COMBINATIONS)?;
    if more {
        warn!(
            "template {name} has more than {COMBINATIONS} combinations of answers; checked only \
             the first {COMBINATIONS}"
        );
    }
    let mut seen = BTreeSet::new();
    let mut messages = BTreeSet::new();
    let mut problems = Vec::new();
    for answers in combinations {
        let Err(err) = check_result(name, template, &answers, envs, &mut seen) else {
            continue;
        };
        let message = format!("{err:#}");
        if messages.insert(message.clone()) {
            problems.push(if answers.is_empty() {
                message
            } else {
                format!("with {answers}: {message}")
            });
        }
    }
    Ok(problems)
}

/// Checks the file for `answers`, unless it is one of `seen`.
fn check_result(
    name: &str,
    template: &Contents,
    answers: &Answers,
    envs: &[(String, String)],
    seen: &mut BTreeSet<String>,
) -> Result<()> {
    let text = render::render(&template.compose, name, answers)?;
    // holo adds its own first lines, and their length depends on the host.
    let added = managed::repository_comments(answers)?.len();
    ensure!(
        u64::try_from(text.len() + added)
            .is_ok_and(|len| len + FIRST_LINE_LIMIT <= holo_sys::dir::FILE_LIMIT),
        "the file would be larger than 1 MiB"
    );
    if !seen.insert(text.clone()) {
        return Ok(());
    }
    let compose = ComposeFile::read(&text, envs)?;
    compose.check_names(name)?;
    compose.check_labels()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;
    use crate::managed::{self, Origin};
    use crate::questions::Answer;

    const TOML: &str = r#"
description = "Media server"

[[questions]]
name = "expose"
ask = "How to expose?"
type = "choice"
choices = [{ value = "lan" }, { value = "caddy" }]

[[questions]]
name = "media"
ask = "Media path"
type = "text"
example = "/srv/media"

[[questions]]
name = "media_read_only"
ask = "Read-only?"
type = "yes-no"
default = true

[[questions]]
name = "MEDIA_DIR"
ask = "Host media dir"
type = "variable"
"#;

    const COMPOSE: &str = "\
services:
  [[ name ]]:
    image: \"example/plex:1.0\"
    volumes:
      - \"[[ media ]]:/media\"
      - \"${MEDIA_DIR}:/extra\"
[% if expose == \"lan\" %]
    ports:
      - \"32400:32400\"
[% else %]
    labels:
      holo.ingress: direct
[% endif %]
    read_only: [[ media_read_only ]]
";

    fn write_template(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("compose.yml"), COMPOSE).unwrap();
        fs::write(dir.join("template.toml"), TOML).unwrap();
        dir
    }

    #[test]
    fn rendered_file_passes_managed_inspect_as_unedited_local_repository() {
        let tmp = TempDir::new().unwrap();
        let template_dir = write_template(tmp.path(), "plex");
        let answers = tmp.path().join("smoke.toml");
        fs::write(
            &answers,
            "expose = \"lan\"\nmedia = \"${SMOKE_TMP_DIR}/media\"\nmedia_read_only = false\n",
        )
        .unwrap();
        let out_dir = tmp.path().join("stack/smoke-plex");
        let out_file = out_dir.join("compose.yml");

        render(&RenderRequest {
            folder: &template_dir,
            service: Some("smoke-plex"),
            answers: Some(&answers),
            set: &[],
            output: Some(&out_file),
        })
        .unwrap();

        let inspected = managed::inspect(&out_dir).unwrap().unwrap();
        assert!(!inspected.edited);
        assert_eq!(inspected.header.template, "plex");
        assert_eq!(inspected.header.service, "smoke-plex");
        assert_eq!(
            inspected.header.origin,
            Origin::Repository {
                repo: LOCAL_REPO.to_owned(),
                version: ReleaseVersion::parse("0.0.0").unwrap(),
            }
        );
        assert_eq!(
            inspected.answers().unwrap(),
            BTreeMap::from([
                ("expose".to_owned(), Answer::Text("lan".to_owned())),
                (
                    "media".to_owned(),
                    Answer::Text("${SMOKE_TMP_DIR}/media".to_owned()),
                ),
                ("media_read_only".to_owned(), Answer::Bool(false)),
            ])
        );
    }

    #[test]
    fn refuses_linked_template_folder_even_with_trailing_slash_while_check_ignores_non_templates() {
        let tmp = TempDir::new().unwrap();
        let real = write_template(tmp.path(), "plex");
        let linked = tmp.path().join("linked");
        symlink(&real, &linked).unwrap();
        let out = tmp.path().join("out.yml");
        let set = ["expose=lan".to_owned(), "media=/srv/media".to_owned()];

        for path in [
            linked.clone(),
            PathBuf::from(format!("{}/", linked.display())),
            linked.join("."),
        ] {
            let err = format!(
                "{:#}",
                render(&RenderRequest {
                    folder: &path,
                    service: Some("plex"),
                    answers: None,
                    set: &set,
                    output: Some(&out),
                })
                .unwrap_err()
            );
            assert!(err.contains("is a link"), "{}: {err}", path.display());
            assert!(!out.exists());
        }

        // `check_folder` still ignores a linked directory holding no template files.
        let scripts = tmp.path().join("scripts");
        fs::create_dir(&scripts).unwrap();
        let linked_scripts = tmp.path().join("linked-scripts");
        symlink(&scripts, &linked_scripts).unwrap();
        assert!(check_folder(&linked_scripts, "linked-scripts", &[]).is_none());
    }

    #[test]
    fn refuses_output_overwriting_inputs_via_direct_hardlink_symlink_or_missing_parent_traversal() {
        let tmp = TempDir::new().unwrap();
        let dir = write_template(tmp.path(), "plex");
        let real_answers = tmp.path().join("real.toml");
        fs::write(&real_answers, "expose = \"lan\"\nmedia = \"/srv/media\"\n").unwrap();
        let linked_answers = tmp.path().join("smoke.toml");
        symlink(&real_answers, &linked_answers).unwrap();
        let hard_compose = tmp.path().join("hard-compose.yml");
        fs::hard_link(dir.join("compose.yml"), &hard_compose).unwrap();

        let missing_traversal = dir.join("missing/../compose.yml");
        let cases = [
            (dir.join("compose.yml"), "compose.yml"),
            (dir.join("template.toml"), "template.toml"),
            (hard_compose, "compose.yml"),
            (real_answers.clone(), "--answers"),
            (linked_answers.clone(), "--answers"),
            (missing_traversal, "missing parent"),
        ];
        for (output, expected) in cases {
            let err = format!(
                "{:#}",
                render(&RenderRequest {
                    folder: &dir,
                    service: Some("plex"),
                    answers: Some(&linked_answers),
                    set: &[],
                    output: Some(&output),
                })
                .unwrap_err()
            );
            assert!(err.contains(expected), "{}: {err}", output.display());
        }
        assert!(!dir.join("missing").exists());
        assert_eq!(
            fs::read_to_string(dir.join("compose.yml")).unwrap(),
            COMPOSE
        );
        assert_eq!(fs::read_to_string(dir.join("template.toml")).unwrap(), TOML);
        assert!(
            fs::symlink_metadata(&linked_answers)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        // A destination symlink pointing to an unrelated file IS replaced without editing its target.
        let unrelated = tmp.path().join("unrelated.yml");
        fs::write(&unrelated, "kept\n").unwrap();
        let dest_link = tmp.path().join("dest.yml");
        symlink(&unrelated, &dest_link).unwrap();
        render(&RenderRequest {
            folder: &dir,
            service: Some("plex"),
            answers: Some(&linked_answers),
            set: &[],
            output: Some(&dest_link),
        })
        .unwrap();
        assert!(
            fs::symlink_metadata(&dest_link)
                .unwrap()
                .file_type()
                .is_file()
        );
        assert_eq!(fs::read_to_string(&unrelated).unwrap(), "kept\n");
    }

    #[test]
    fn check_output_not_input_propagates_non_not_found_metadata_errors() {
        let tmp = TempDir::new().unwrap();
        let blocker = tmp.path().join("blocker");
        fs::write(&blocker, "").unwrap();
        let err = check_output_not_input(&blocker.join("out.yml"), &[])
            .unwrap_err()
            .to_string();
        assert!(err.contains("cannot inspect"), "{err}");
    }
}
