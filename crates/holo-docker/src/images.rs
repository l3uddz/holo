//! The images that `up` replaced, and their removal.
//!
//! Right before `docker compose up -d`, holo notes the image of each service
//! container of the stack's Compose project; after it, the images of all the
//! project's containers. An image noted before and not after is a candidate.
//! holo removes a candidate without a tag, and one whose only tag is the
//! plain tag the stack used it by, unless a service of the stack still names
//! it by that reference or a container on the host has an image mount. It removes with
//! `docker image rm --no-prune <id>`, without force, so Docker itself refuses
//! an image that any container uses. Nothing here ever fails `up`: problems
//! only keep the images and log why unless the command is interrupted.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use holo_log::{detail, done, note, step};
use serde_json::Value;
use tracing::{debug, warn};

use crate::exec::{Cmd, Runner};
use crate::interrupt::{Interrupt, Interrupted};

/// One line per container: ID, image ID, `oneoff` label and image
/// reference.
const PROJECT_FORMAT: &str = "{{.Id}} {{.Image}} \
     {{index .Config.Labels \"com.docker.compose.oneoff\"}} {{.Config.Image}}";

/// One line per container: ID, then the type of each mount.
const MOUNTS_FORMAT: &str = "{{.Id}}{{range .Mounts}} {{.Type}}{{end}}";

/// One line per image: ID and its tags as JSON.
const TAGS_FORMAT: &str = "{{.Id}} {{json .RepoTags}}";

/// Why holo keeps every replaced image this time.
#[derive(Debug)]
enum Keep {
    /// Something holo should have been able to read failed: a warning.
    Warn(String),
    /// An ordinary reason, such as an image mount: an `info` line.
    Info(String),
    Interrupted(anyhow::Error),
}

impl Keep {
    fn report(self, interrupt: &Interrupt) -> Result<()> {
        match self {
            Self::Warn(why) => interrupt.step(|| warn!("not removing replaced images: {why}"))?,
            Self::Info(why) => interrupt.step(|| note!("keeping the replaced images: {why}"))?,
            Self::Interrupted(err) => return Err(err),
        }
        Ok(())
    }
}

impl From<anyhow::Error> for Keep {
    fn from(err: anyhow::Error) -> Self {
        if err.is::<Interrupted>() {
            Self::Interrupted(err)
        } else {
            Self::Warn(format!("{err:#}"))
        }
    }
}

/// A container of the stack's project, as `docker container inspect` printed
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    container: String,
    image: String,
    oneoff: bool,
    reference: String,
}

/// The images of the stack's service containers right before `up -d`: each
/// image ID with the references the containers used it by.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Before {
    images: BTreeMap<String, BTreeSet<String>>,
}

/// Runs `docker` for this step, with host preference variables.
pub(crate) struct Docker<'a> {
    env: &'a [(String, String)],
    root: &'a Path,
    interrupt: Interrupt,
}

impl<'a> Docker<'a> {
    pub(crate) fn new(env: &'a [(String, String)], root: &'a Path, interrupt: &Interrupt) -> Self {
        Self {
            env,
            root,
            interrupt: interrupt.clone(),
        }
    }

    fn runner(&self) -> Runner<'_> {
        Runner::new(self.root, self.env, &self.interrupt)
    }

    fn output(&self, args: &[&str]) -> Result<String> {
        self.runner().docker_output(args)
    }

    /// The image ID that `reference` resolves to. The reference can hold a
    /// value from `.env`, so logs show it masked.
    fn resolve(&self, reference: &str) -> Result<String> {
        let out = self.runner().output(
            Cmd::new("docker", ["image", "inspect", "--format", "{{.Id}}", "--"])
                .secret_arg(reference),
        )?;
        let id = out.trim();
        ensure!(
            is_image_id(id),
            "`docker image inspect` printed no image ID"
        );
        Ok(id.to_owned())
    }

    /// Lists containers with `filter` (none for the whole host), and inspects
    /// them with `format`. Returns the IDs and the output.
    fn inspect_containers(
        &self,
        filter: Option<&str>,
        format: &str,
    ) -> Result<(Vec<String>, String)> {
        let mut args = vec!["ps", "-a", "-q", "--no-trunc"];
        if let Some(filter) = filter {
            args.extend(["--filter", filter]);
        }
        let ids: Vec<String> = self
            .output(&args)?
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        if ids.is_empty() {
            return Ok((ids, String::new()));
        }
        let mut args = vec!["container", "inspect", "--format", format];
        args.extend(ids.iter().map(String::as_str));
        let out = self.output(&args)?;
        Ok((ids, out))
    }

    /// The containers of the stack's project. `up` checked their folders
    /// before the pull.
    fn project_rows(&self, project: &str) -> Result<Vec<Row>> {
        let filter = format!("label=com.docker.compose.project={project}");
        let (ids, out) = self.inspect_containers(Some(&filter), PROJECT_FORMAT)?;
        parse_rows(&out, &ids)
    }
}

/// Notes the images of the stack's service containers right before `up -d`.
/// `None` means there is nothing to remove later, or holo cannot tell; the
/// reason is already logged.
pub(crate) fn before(docker: &Docker<'_>, project: &str) -> Result<Option<Before>> {
    match docker.project_rows(project) {
        Ok(rows) => {
            let before = before_images(&rows);
            Ok((!before.images.is_empty()).then_some(before))
        }
        Err(err) => {
            Keep::from(err).report(&docker.interrupt)?;
            Ok(None)
        }
    }
}

/// After `up -d`: removes the images the stack replaced. `config` is the
/// resolved configuration that `up` read.
pub(crate) fn remove_replaced(
    docker: &Docker<'_>,
    project: &str,
    before: &Before,
    config: &Value,
) -> Result<()> {
    docker.interrupt.check()?;
    step!("removing images the stack replaced");
    match choose(docker, project, before, config) {
        Ok(chosen) => match remove(docker, &chosen)? {
            0 => note!("no replaced images to remove"),
            removed => done!("removed {removed} replaced image(s)"),
        },
        Err(keep) => keep.report(&docker.interrupt)?,
    }
    Ok(())
}

/// The image IDs to remove, or why to keep them all.
fn choose(
    docker: &Docker<'_>,
    project: &str,
    before: &Before,
    config: &Value,
) -> Result<Vec<String>, Keep> {
    let after: BTreeSet<String> = docker
        .project_rows(project)?
        .into_iter()
        .map(|row| row.image)
        .collect();
    let candidates = present(docker, candidates(before, &after))?;
    if candidates.is_empty() {
        debug!("the stack replaced no image");
        return Ok(Vec::new());
    }
    let tags = image_tags(docker, &candidates)?;
    let declared = service_images(config);
    let mut chosen = Vec::new();
    let mut tagged = Vec::new();
    for (id, tags) in &tags {
        let references = before.images.get(id).cloned().unwrap_or_default();
        match verdict(id, tags, &references, &declared) {
            Verdict::Remove => chosen.push(id.clone()),
            Verdict::Lookup(references) => tagged.push((id.clone(), references)),
            Verdict::Keep(why) => debug!("keeping image {}: {why}", short(id)),
        }
    }
    chosen.extend(owned_tags(docker, tagged, &declared)?);
    if !chosen.is_empty() {
        check_mounts(docker)?;
    }
    Ok(chosen)
}

/// The candidates that are still on the host. One can be gone already: the
/// containerd image store drops an image as soon as a build moves its tag.
fn present(docker: &Docker<'_>, candidates: Vec<String>) -> Result<Vec<String>, Keep> {
    if candidates.is_empty() {
        return Ok(candidates);
    }
    let out = docker.output(&["image", "ls", "-a", "-q", "--no-trunc"])?;
    let ids: HashSet<&str> = out.split_whitespace().collect();
    filter_present(candidates, &ids)
}

fn filter_present(candidates: Vec<String>, ids: &HashSet<&str>) -> Result<Vec<String>, Keep> {
    if !ids.iter().all(|id| is_image_id(id)) {
        return Err(Keep::Warn(
            "`docker image ls` printed an invalid image ID".to_owned(),
        ));
    }
    Ok(candidates
        .into_iter()
        .filter(|id| {
            let here = ids.contains(id.as_str());
            if !here {
                debug!("image {} is already gone", short(id));
            }
            here
        })
        .collect())
}

/// The tagged candidates that a tag the stack used still names, and that no
/// service names by such a tag.
fn owned_tags(
    docker: &Docker<'_>,
    tagged: Vec<(String, Vec<String>)>,
    declared: &BTreeSet<String>,
) -> Result<Vec<String>, Keep> {
    let mut owned = Vec::new();
    for (id, references) in tagged {
        let naming = naming(docker, &references, &id)?;
        if naming.is_empty() {
            debug!("keeping image {}: its tag names another image", short(&id));
        } else if naming.iter().any(|reference| declared.contains(*reference)) {
            debug!(
                "keeping image {}: a service of the stack names it",
                short(&id)
            );
        } else {
            owned.push(id);
        }
    }
    Ok(owned)
}

/// The `references` that still resolve to `id`. A failed lookup keeps every
/// image.
fn naming<'r>(
    docker: &Docker<'_>,
    references: &'r [String],
    id: &str,
) -> Result<Vec<&'r String>, Keep> {
    let mut naming = Vec::new();
    for reference in references {
        let resolved = docker
            .resolve(reference)
            .map_err(|err| lookup_failed(&docker.interrupt, err))?;
        if resolved == id {
            naming.push(reference);
        }
    }
    Ok(naming)
}

fn lookup_failed(interrupt: &Interrupt, err: anyhow::Error) -> Keep {
    match interrupt.before_recovery(err) {
        Ok(err) => Keep::Info(format!("an image name could not be looked up ({err:#})")),
        Err(err) => Keep::Interrupted(err),
    }
}

/// The distinct `image` values of the services in a resolved configuration.
fn service_images(config: &Value) -> BTreeSet<String> {
    config
        .get("services")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|services| services.values())
        .filter_map(|service| service.get("image").and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}

/// Keeps every image when a container on the host has an image mount: the
/// containerd image store does not check those when it removes by ID.
fn check_mounts(docker: &Docker<'_>) -> Result<(), Keep> {
    let host_mounts = || {
        let (ids, out) = docker.inspect_containers(None, MOUNTS_FORMAT)?;
        mounts_image(&out, &ids)
    };
    // A short-lived container can exit between `ps` and `inspect`: try once
    // more.
    if host_mounts().or_else(|err| {
        docker.interrupt.before_recovery(err)?;
        host_mounts()
    })? {
        return Err(Keep::Info(
            "a container on the host has an image mount".to_owned(),
        ));
    }
    Ok(())
}

/// The tags of each candidate, as `docker image inspect` printed them.
fn image_tags(
    docker: &Docker<'_>,
    candidates: &[String],
) -> Result<BTreeMap<String, Vec<String>>, Keep> {
    let mut args = vec!["image", "inspect", "--format", TAGS_FORMAT];
    args.extend(candidates.iter().map(String::as_str));
    let out = docker.output(&args)?;
    Ok(parse_tags(&out, candidates)?)
}

/// Removes each chosen image, lists each removal under the step, and
/// returns how many Docker confirmed.
fn remove(docker: &Docker<'_>, chosen: &[String]) -> Result<usize> {
    let mut removed = 0;
    for id in chosen {
        match docker.output(&["image", "rm", "--no-prune", id]) {
            Ok(_) => {
                detail!("removed image {}", short(id));
                removed += 1;
            }
            Err(err) => {
                let err = docker.interrupt.before_recovery(err)?;
                debug!(
                    "could not confirm the removal of image {}: {err:#}",
                    short(id)
                );
            }
        }
    }
    Ok(removed)
}

/// What to do with one candidate, from its tags, the stack's references and
/// the services' `image` values.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Remove,
    /// Its only tag may be the stack's own: look up these plain references.
    Lookup(Vec<String>),
    /// Keep it, for this reason.
    Keep(&'static str),
}

fn verdict(
    id: &str,
    tags: &[String],
    references: &BTreeSet<String>,
    declared: &BTreeSet<String>,
) -> Verdict {
    if named_by_service(id, references, declared) {
        return Verdict::Keep("a service of the stack names it");
    }
    match tags {
        [] => Verdict::Remove,
        [tag] if !tag.contains('@') => {
            let plain: Vec<String> = references
                .iter()
                .filter(|reference| plain_tag(reference))
                .cloned()
                .collect();
            if plain.is_empty() {
                Verdict::Keep("the stack did not use it by its tag")
            } else {
                Verdict::Lookup(plain)
            }
        }
        _ => Verdict::Keep("it has another tag"),
    }
}

/// Whether a service's `image` names the candidate `id` without a lookup: an
/// ID or ID prefix that `id` starts with, or a digest reference that the
/// stack's containers used it by.
fn named_by_service(id: &str, references: &BTreeSet<String>, declared: &BTreeSet<String>) -> bool {
    let hex = id.strip_prefix("sha256:").unwrap_or(id);
    declared.iter().any(|image| match id_prefix(image) {
        Some(prefix) => hex.starts_with(prefix),
        None => image.contains('@') && references.contains(image),
    })
}

/// The hex part of a reference that Docker may read as an image ID or an ID
/// prefix.
fn id_prefix(reference: &str) -> Option<&str> {
    let hex = reference.strip_prefix("sha256:").unwrap_or(reference);
    (!hex.is_empty() && hex.bytes().all(is_lower_hex)).then_some(hex)
}

/// Whether a reference names an image by tag. A digest pin, a `sha256:` ID
/// and a bare run of hex characters, which Docker may read as an ID prefix,
/// name no tag.
fn plain_tag(reference: &str) -> bool {
    !reference.is_empty()
        && !reference.contains('@')
        && !reference.starts_with("sha256:")
        && !reference.bytes().all(is_lower_hex)
}

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

/// `sha256:` and 64 lowercase hex characters.
fn is_image_id(id: &str) -> bool {
    id.strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(is_lower_hex))
}

/// The first 12 hex characters of an image ID.
pub(crate) fn short(id: &str) -> &str {
    let hex = id.strip_prefix("sha256:").unwrap_or(id);
    hex.get(..12).unwrap_or(hex)
}

fn before_images(rows: &[Row]) -> Before {
    let mut images: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in rows.iter().filter(|row| !row.oneoff) {
        images
            .entry(row.image.clone())
            .or_default()
            .insert(row.reference.clone());
    }
    Before { images }
}

fn candidates(before: &Before, after: &BTreeSet<String>) -> Vec<String> {
    before
        .images
        .keys()
        .filter(|id| !after.contains(*id))
        .cloned()
        .collect()
}

/// Parses the stack listing: one valid line for each listed container, and
/// no other.
fn parse_rows(out: &str, ids: &[String]) -> Result<Vec<Row>> {
    let rows = out
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(parse_row)
        .collect::<Result<Vec<_>>>()?;
    ensure_covers(rows.iter().map(|row| row.container.as_str()), ids)?;
    Ok(rows)
}

fn parse_row(line: &str) -> Result<Row> {
    let mut fields = line.splitn(4, ' ');
    let mut next = || fields.next().context("a container line has too few fields");
    let container = next()?.to_owned();
    let image = next()?.to_owned();
    let oneoff = match next()? {
        "True" => true,
        "False" => false,
        _ => bail!("a container has no valid com.docker.compose.oneoff label"),
    };
    let reference = next()?.to_owned();
    ensure!(is_image_id(&image), "a container has no valid image ID");
    Ok(Row {
        container,
        image,
        oneoff,
        reference,
    })
}

/// Whether the mount listing shows a mount of type `image`, after checking
/// that it has one line for each listed container.
fn mounts_image(out: &str, ids: &[String]) -> Result<bool> {
    let lines: Vec<&str> = out.lines().filter(|line| !line.trim().is_empty()).collect();
    ensure_covers(
        lines
            .iter()
            .map(|line| line.split(' ').next().unwrap_or_default()),
        ids,
    )?;
    Ok(lines
        .iter()
        .any(|line| line.split(' ').skip(1).any(|kind| kind == "image")))
}

/// Checks that `seen` holds each of `ids` exactly once, and nothing else.
fn ensure_covers<'a>(seen: impl Iterator<Item = &'a str>, ids: &[String]) -> Result<()> {
    let mut seen: Vec<&str> = seen.collect();
    seen.sort_unstable();
    let mut wanted: Vec<&str> = ids.iter().map(String::as_str).collect();
    wanted.sort_unstable();
    ensure!(
        seen == wanted,
        "`docker inspect` did not list each ID exactly once"
    );
    Ok(())
}

/// Parses the tags of each candidate: one valid line for each.
fn parse_tags(out: &str, candidates: &[String]) -> Result<BTreeMap<String, Vec<String>>> {
    let mut tags = BTreeMap::new();
    for line in out.lines().filter(|line| !line.trim().is_empty()) {
        let (id, json) = line
            .split_once(' ')
            .context("an image line has too few fields")?;
        // The parser's error would quote the text, which may be a reference.
        let list: Option<Vec<String>> = serde_json::from_str(json)
            .map_err(|_| anyhow!("an image line has no valid tag list"))?;
        ensure!(
            tags.insert(id.to_owned(), list.unwrap_or_default())
                .is_none(),
            "`docker image inspect` listed an image twice"
        );
    }
    ensure_covers(tags.keys().map(String::as_str), candidates)?;
    Ok(tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(digit: char) -> String {
        format!("sha256:{}", digit.to_string().repeat(64))
    }

    fn line(container: &str, image: &str, oneoff: &str, reference: &str) -> String {
        format!("{container} {image} {oneoff} {reference}\n")
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn parses_a_listing() {
        let out = line("c1", &id('1'), "False", "example/app:1");
        let rows = parse_rows(&out, &ids(&["c1"])).unwrap();
        assert_eq!(rows[0].image, id('1'));
        assert_eq!(rows[0].reference, "example/app:1");
        assert!(!rows[0].oneoff);
    }

    #[test]
    fn refuses_an_incomplete_or_odd_listing() {
        let good = line("c1", &id('1'), "False", "app");
        let other = line("c2", &id('2'), "False", "app");
        // A missing line, an extra line, a duplicate, an unknown ID.
        assert!(parse_rows(&good, &ids(&["c1", "c2"])).is_err());
        assert!(parse_rows(&format!("{good}{other}"), &ids(&["c1"])).is_err());
        assert!(parse_rows(&format!("{good}{good}"), &ids(&["c1"])).is_err());
        assert!(parse_rows(&other, &ids(&["c1"])).is_err());
        // An image ID that is not sha256 and 64 lowercase hex characters.
        for image in ["1111", "sha256:1111", &id('1').to_uppercase(), "sha256:"] {
            let bad = line("c1", image, "False", "app");
            assert!(parse_rows(&bad, &ids(&["c1"])).is_err(), "{image}");
        }
        // A missing oneoff label.
        let bad = format!("c1 {}  app\n", id('1'));
        assert!(parse_rows(&bad, &ids(&["c1"])).is_err());
        // A missing reference.
        let bad = format!("c1 {} False\n", id('1'));
        assert!(parse_rows(&bad, &ids(&["c1"])).is_err());
    }

    fn rows(list: &[(&str, bool, &str)]) -> Vec<Row> {
        list.iter()
            .enumerate()
            .map(|(n, (image, oneoff, reference))| Row {
                container: format!("c{n}"),
                image: (*image).to_owned(),
                oneoff: *oneoff,
                reference: (*reference).to_owned(),
            })
            .collect()
    }

    #[test]
    fn finds_the_candidates() {
        let (old, new, job) = (id('1'), id('2'), id('3'));
        let before = before_images(&rows(&[
            (&old, false, "example/app:1"),
            (&job, true, "example/job:1"),
        ]));
        // The one-off before is ignored.
        assert_eq!(before.images.len(), 1);
        let after: BTreeSet<String> = [new.clone()].into();
        assert_eq!(candidates(&before, &after), vec![old.clone()]);
        // An image still used after, also by a one-off, is no candidate.
        let after: BTreeSet<String> = [new, old].into();
        assert_eq!(candidates(&before, &after), Vec::<String>::new());
        // An empty before list gives none.
        assert_eq!(
            candidates(&Before::default(), &BTreeSet::new()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn classifies_references() {
        for plain in [
            "nginx",
            "nginx:1",
            "docker.io/example/app:1",
            "localhost:5000/app",
            "abcdefg",
        ] {
            assert!(plain_tag(plain), "{plain}");
        }
        for none in [
            "example/app:1@sha256:aaaa",
            "example/app@sha256:aaaa",
            "sha256:0123",
            "0123",
            "01234567",
            &"a".repeat(64),
            "",
        ] {
            assert!(!plain_tag(none), "{none}");
        }
    }

    fn refs(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|r| (*r).to_owned()).collect()
    }

    fn tags(list: &[&str]) -> Vec<String> {
        list.iter().map(|t| (*t).to_owned()).collect()
    }

    #[test]
    fn decides_by_the_tags() {
        let (none, old) = (BTreeSet::new(), id('1'));
        let verdict =
            |tags: &[String], references: &BTreeSet<String>| verdict(&old, tags, references, &none);
        // No tag: removed, also when the stack used it by ID.
        assert_eq!(verdict(&[], &refs(&["example/app:1"])), Verdict::Remove);
        assert_eq!(verdict(&[], &refs(&["1111"])), Verdict::Remove);
        // One tag and a plain reference: look it up.
        assert_eq!(
            verdict(&tags(&["example/app:1"]), &refs(&["example/app:1"])),
            Verdict::Lookup(vec!["example/app:1".into()])
        );
        // One tag, but the stack used a digest pin or an ID: kept.
        for reference in ["example/app:1@sha256:aa", "11111111"] {
            assert!(
                matches!(
                    verdict(&tags(&["example/app:1"]), &refs(&[reference])),
                    Verdict::Keep(_)
                ),
                "{reference}"
            );
        }
        // Two tags, or a digest reference among the tags: kept.
        assert_eq!(
            verdict(
                &tags(&["example/app:1", "example/app:stable"]),
                &refs(&["example/app:1"])
            ),
            Verdict::Keep("it has another tag")
        );
        assert_eq!(
            verdict(&tags(&["example/app@sha256:aa"]), &refs(&["example/app:1"])),
            Verdict::Keep("it has another tag")
        );
    }

    proptest::proptest! {
        #[test]
        fn proptest_image_cleanup_protects_exact_id_prefixes_only(
            hex in "[0-9a-f]{64}", len in 1..=64usize, qualified in proptest::bool::ANY,
        ) {
            let id = format!("sha256:{hex}");
            let prefix = if qualified { "sha256:" } else { "" };
            let mut declared = format!("{prefix}{}", &hex[..len]);
            let pulled = refs(&["example/app:1"]);
            assert!(matches!(verdict(&id, &[], &pulled, &refs(&[&declared])), Verdict::Keep(_)));

            let last = declared.pop().unwrap();
            declared.push(if last == '0' { '1' } else { '0' });
            assert_eq!(verdict(&id, &[], &pulled, &refs(&[&declared])), Verdict::Remove);
        }
    }

    #[test]
    fn keeps_what_a_service_names_by_id_or_digest() {
        let old = id('1');
        let named = Verdict::Keep("a service of the stack names it");
        let pulled = refs(&["example/app:1"]);
        // An ID or ID prefix of the image, however the containers used it.
        for image in [old.as_str(), "sha256:1111", "1111"] {
            assert_eq!(
                verdict(&old, &[], &pulled, &refs(&[image])),
                named,
                "{image}"
            );
        }
        // A digest reference the containers used it by.
        let pin = "example/app@sha256:aa";
        assert_eq!(verdict(&old, &[], &refs(&[pin]), &refs(&[pin])), named);
        assert_eq!(verdict(&old, &[], &pulled, &refs(&[pin])), Verdict::Remove);
        // A plain tag can name no untagged image: the update by pull.
        assert_eq!(verdict(&old, &[], &pulled, &pulled), Verdict::Remove);
        // Another image's ID, or a name that only looks like hex, keeps none.
        for image in ["4567", "db"] {
            assert_eq!(
                verdict(&old, &[], &refs(&[image]), &refs(&[image])),
                Verdict::Remove,
                "{image}"
            );
        }
    }

    #[test]
    fn parses_tags() {
        let (a, b) = (id('1'), id('2'));
        let out = format!("{a} [\"example/app:1\"]\n{b} null\n");
        let parsed = parse_tags(&out, &[a.clone(), b.clone()]).unwrap();
        assert_eq!(parsed[&a], tags(&["example/app:1"]));
        assert_eq!(parsed[&b], Vec::<String>::new());
        assert!(parse_tags(&format!("{a} []\n"), &[a.clone(), b.clone()]).is_err());
        assert!(parse_tags(&format!("{a} []\n{a} []\n"), std::slice::from_ref(&a)).is_err());
        assert!(parse_tags(&format!("{a} nope\n"), std::slice::from_ref(&a)).is_err());
        // The error never quotes the text, which may be a reference.
        let err = parse_tags(&format!("{a} \"example/secret:1\"\n"), &[a]).unwrap_err();
        assert!(!format!("{err:#}").contains("secret"), "{err:#}");
    }

    #[test]
    fn finds_image_mounts() {
        let all = ids(&["c1", "c2"]);
        assert!(!mounts_image("c1 bind volume\nc2\n", &all).unwrap());
        assert!(mounts_image("c1 bind\nc2 image\n", &all).unwrap());
        assert!(mounts_image("c1\n", &all).is_err());
        assert!(!mounts_image("", &[]).unwrap());
    }

    #[test]
    fn reads_the_images_of_the_services() {
        let config = serde_json::json!({"services": {
            "a": {"image": "local/worker:1"},
            "b": {"build": {"context": "."}},
            "c": {"image": "local/worker:1"},
        }});
        assert_eq!(
            service_images(&config),
            BTreeSet::from(["local/worker:1".to_owned()])
        );
        assert!(service_images(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn shortens_ids() {
        assert_eq!(short(&id('a')), "aaaaaaaaaaaa");
        assert_eq!(short("sha256:12"), "12");
    }

    #[test]
    fn parse_row_parses_oneoff_true_and_filter_present_logs_missing_ids() {
        struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for LogBuffer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().write(bytes)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let img_a = id('a');
        let img_b = id('b');
        let row = parse_row(&format!("c1 {img_a} True nginx:1")).unwrap();
        assert!(row.oneoff);

        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let writer = std::sync::Arc::clone(&buf);
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_max_level(tracing::level_filters::LevelFilter::DEBUG)
            .with_writer(move || LogBuffer(std::sync::Arc::clone(&writer)))
            .finish();
        let kept = tracing::subscriber::with_default(subscriber, || {
            filter_present(
                vec![img_a.clone(), img_b.clone()],
                &HashSet::from([img_a.as_str()]),
            )
        })
        .unwrap();
        assert_eq!(kept, std::slice::from_ref(&img_a));
        let logs = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
        assert!(logs.contains("bbbbbbbbbbbb is already gone"), "{logs}");
        assert!(!logs.contains("aaaaaaaaaaaa is already gone"), "{logs}");
    }
}
