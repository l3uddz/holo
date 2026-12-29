//! The set of supported preferences: names, defaults, validation and the
//! `HOLO_*` variable each one is exported as.

use std::collections::HashSet;
use std::net::IpAddr;
use std::path::{Component, Path};

use anyhow::{Result, ensure};
use clap::ValueEnum;
use clap::builder::PossibleValue;

pub(crate) const DEFAULT_TEMPLATE_REPOS: &str = "l3uddz/holo-templates";

/// A host preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Key {
    /// Host directory for persistent app data.
    DataDir,
    /// Directory in which `holo stack new` creates stacks.
    StacksDir,
    /// Directory whose `repo` subdirectory holds the local Restic backup repository.
    BackupDir,
    /// rclone remote where holo stores remote Restic backups.
    BackupRemote,
    /// Number of healthy backup runs to keep locally.
    BackupKeepLocal,
    /// Number of healthy backup runs to keep on the remote.
    BackupKeepRemote,
    /// Number of daily healthy backup runs to keep on the remote.
    BackupKeepDaily,
    /// Number of weekly healthy backup runs to keep on the remote.
    BackupKeepWeekly,
    /// Number of monthly healthy backup runs to keep on the remote.
    BackupKeepMonthly,
    /// Minimum free space to leave after a backup.
    BackupMinFree,
    /// Notification service for scheduled backups.
    BackupNotify,
    /// Minimum calendar days between automatic scheduled repository checks.
    BackupVerifyDays,
    /// Amount of pack data read during automatic scheduled repository checks.
    BackupVerifyData,
    /// Prefix for each stack's default Docker network (`<prefix>_<stack>`).
    DockerNetwork,
    /// Public DNS domain for service hostnames.
    PublicDomain,
    /// Public IP address of this host.
    PublicIp,
    /// LAN or private-network IP address of this host.
    LanIp,
    /// Short name of this host.
    Hostname,
    /// IANA time zone, such as `Europe/London`.
    Timezone,
    /// User that owns app data.
    User,
    /// UID that containers run as.
    Uid,
    /// GID that containers run as.
    Gid,
    /// GID of the Docker socket, for containers that use it.
    DockerGid,
    /// Prefix for each stack's tunnel ingress network (`<prefix>_<stack>`).
    TunnelNetwork,
    /// Prefix for each stack's direct ingress network (`<prefix>_<stack>`).
    DirectNetwork,
    /// Dockflare Access group for public tunnel routes.
    DockflarePublicGroup,
    /// Dockflare Access group for private tunnel routes.
    DockflarePrivateGroup,
    /// Label that holo adds for autoheal; unset turns the label off.
    AutohealLabel,
    /// Ordered GitHub repositories that provide community templates.
    TemplateRepos,
}

impl Key {
    /// Every key, in display order.
    pub const ALL: [Self; 29] = [
        Self::DataDir,
        Self::StacksDir,
        Self::BackupDir,
        Self::BackupRemote,
        Self::BackupKeepLocal,
        Self::BackupKeepRemote,
        Self::BackupKeepDaily,
        Self::BackupKeepWeekly,
        Self::BackupKeepMonthly,
        Self::BackupMinFree,
        Self::BackupNotify,
        Self::BackupVerifyDays,
        Self::BackupVerifyData,
        Self::DockerNetwork,
        Self::PublicDomain,
        Self::PublicIp,
        Self::LanIp,
        Self::Hostname,
        Self::Timezone,
        Self::User,
        Self::Uid,
        Self::Gid,
        Self::DockerGid,
        Self::TunnelNetwork,
        Self::DirectNetwork,
        Self::DockflarePublicGroup,
        Self::DockflarePrivateGroup,
        Self::AutohealLabel,
        Self::TemplateRepos,
    ];

    /// Name in the config file and on the command line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::DataDir => "data_dir",
            Self::StacksDir => "stacks_dir",
            Self::BackupDir => "backup_dir",
            Self::BackupRemote => "backup_remote",
            Self::BackupKeepLocal => "backup_keep_local",
            Self::BackupKeepRemote => "backup_keep_remote",
            Self::BackupKeepDaily => "backup_keep_daily",
            Self::BackupKeepWeekly => "backup_keep_weekly",
            Self::BackupKeepMonthly => "backup_keep_monthly",
            Self::BackupMinFree => "backup_min_free",
            Self::BackupNotify => "backup_notify",
            Self::BackupVerifyDays => "backup_verify_days",
            Self::BackupVerifyData => "backup_verify_data",
            Self::DockerNetwork => "docker_network",
            Self::PublicDomain => "public_domain",
            Self::PublicIp => "public_ip",
            Self::LanIp => "lan_ip",
            Self::Hostname => "hostname",
            Self::Timezone => "timezone",
            Self::User => "user",
            Self::Uid => "uid",
            Self::Gid => "gid",
            Self::DockerGid => "docker_gid",
            Self::TunnelNetwork => "tunnel_network",
            Self::DirectNetwork => "direct_network",
            Self::DockflarePublicGroup => "dockflare_public_group",
            Self::DockflarePrivateGroup => "dockflare_private_group",
            Self::AutohealLabel => "autoheal_label",
            Self::TemplateRepos => "template_repos",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::DataDir => "Host directory for persistent app data",
            Self::StacksDir => "Directory in which holo stack new creates stacks",
            Self::BackupDir => "Directory whose repo subdirectory holds local backups",
            Self::BackupRemote => "rclone remote where holo stores remote backups",
            Self::BackupKeepLocal => "Number of healthy backup runs to keep locally",
            Self::BackupKeepRemote => "Number of healthy backup runs to keep on the remote",
            Self::BackupKeepDaily => "Number of daily healthy backup runs to keep on the remote",
            Self::BackupKeepWeekly => "Number of weekly healthy backup runs to keep on the remote",
            Self::BackupKeepMonthly => {
                "Number of monthly healthy backup runs to keep on the remote"
            }
            Self::BackupMinFree => "Minimum free space to leave after a backup",
            Self::BackupNotify => "Notification service for scheduled backups",
            Self::BackupVerifyDays => {
                "Minimum calendar days between automatic scheduled repository checks"
            }
            Self::BackupVerifyData => {
                "Amount of pack data read during automatic scheduled repository checks"
            }
            Self::DockerNetwork => "Prefix for each stack's default Docker network",
            Self::PublicDomain => "Public DNS domain for service hostnames",
            Self::PublicIp => "Public IP address of this host",
            Self::LanIp => "LAN or private-network IP address of this host",
            Self::Hostname => "Short name of this host",
            Self::Timezone => "IANA time zone, such as Europe/London",
            Self::User => "User that owns app data",
            Self::Uid => "UID that containers run as",
            Self::Gid => "GID that containers run as",
            Self::DockerGid => "GID of the Docker socket, for containers that use it",
            Self::TunnelNetwork => "Prefix for each stack's tunnel ingress network",
            Self::DirectNetwork => "Prefix for each stack's direct ingress network",
            Self::DockflarePublicGroup => "Dockflare Access group for public tunnel routes",
            Self::DockflarePrivateGroup => "Dockflare Access group for private tunnel routes",
            Self::AutohealLabel => "Label that holo adds to each service for autoheal",
            Self::TemplateRepos => "Ordered GitHub repositories for community templates",
        }
    }

    /// Variable the value is exported as, such as `HOLO_DATA_DIR`.
    #[must_use]
    pub fn env_var(self) -> String {
        format!("HOLO_{}", self.name().to_ascii_uppercase())
    }

    /// Value used when the key is not set.
    #[must_use]
    pub fn default_value(self) -> Option<&'static str> {
        match self {
            Self::DataDir => Some("/opt"),
            Self::BackupKeepLocal => Some("1"),
            Self::BackupKeepRemote => Some("14"),
            Self::BackupVerifyDays => Some("7"),
            Self::BackupVerifyData => Some("rotate/20"),
            Self::DockerNetwork => Some("holo"),
            Self::TunnelNetwork => Some("holo_tunnel"),
            Self::DirectNetwork => Some("holo_direct"),
            // Dockflare's built-in Access policies.
            Self::DockflarePublicGroup => Some("public-default-bypass"),
            Self::DockflarePrivateGroup => Some("authenticated-default"),
            Self::TemplateRepos => Some(DEFAULT_TEMPLATE_REPOS),
            _ => None,
        }
    }

    /// Finds a key by [`Key::name`].
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.name() == name)
    }

    /// Checks that `value` is acceptable for this key.
    ///
    /// # Errors
    ///
    /// Returns an error describing why the value is invalid.
    pub fn validate(self, value: &str) -> Result<()> {
        let name = self.name();
        ensure!(
            !value.contains('\0'),
            "{name} cannot contain a NUL character"
        );
        if !matches!(
            self,
            Self::BackupKeepLocal
                | Self::BackupKeepRemote
                | Self::BackupKeepDaily
                | Self::BackupKeepWeekly
                | Self::BackupKeepMonthly
                | Self::BackupMinFree
                | Self::BackupNotify
                | Self::BackupVerifyDays
                | Self::BackupVerifyData
        ) {
            ensure!(!value.is_empty(), "{name} cannot be empty");
            ensure!(
                !value.chars().any(char::is_whitespace),
                "{name} cannot contain whitespace"
            );
        }
        match self {
            Self::DataDir | Self::StacksDir | Self::BackupDir => check_host_dir(name, value)?,
            Self::BackupRemote => check_backup_remote(value)?,
            Self::BackupKeepLocal
            | Self::BackupKeepRemote
            | Self::BackupKeepDaily
            | Self::BackupKeepWeekly
            | Self::BackupKeepMonthly => check_backup_keep(name, value, 0)?,
            Self::BackupMinFree => ensure!(
                parse_size(value).is_some(),
                "{name} must be a whole number of bytes or a whole number with K, M, G or T \
                 (optionally followed by iB), within the 64-bit byte range"
            ),
            Self::BackupNotify => ensure!(value == "pushover", "{name} only supports pushover"),
            Self::BackupVerifyDays => check_backup_verify_days(name, value)?,
            Self::BackupVerifyData => check_backup_verify_data(name, value)?,
            Self::AutohealLabel => check_autoheal_label(name, value)?,
            Self::TemplateRepos => check_template_repos(value)?,
            Self::DockerNetwork | Self::TunnelNetwork | Self::DirectNetwork => {
                check_simple_name(name, value)?;
            }
            Self::PublicIp | Self::LanIp => {
                ensure!(
                    value.parse::<IpAddr>().is_ok(),
                    "{name} must be an IP address"
                );
            }
            Self::PublicDomain => {
                check_dns_name(name, value)?;
                ensure!(
                    !value.bytes().any(|byte| byte.is_ascii_uppercase()),
                    "{name} must be in lower case"
                );
            }
            Self::Hostname => check_dns_name(name, value)?,
            Self::Uid | Self::Gid | Self::DockerGid => check_id(name, value)?,
            Self::Timezone
            | Self::User
            | Self::DockflarePublicGroup
            | Self::DockflarePrivateGroup => {}
        }
        Ok(())
    }
}

fn check_template_repos(value: &str) -> Result<()> {
    let mut seen = HashSet::new();
    for repo in value.split(',') {
        ensure!(
            crate::is_repository_name(repo),
            "each repository in template_repos must be `owner/name`"
        );
        ensure!(
            repo.len() <= 140,
            "each repository in template_repos must be at most 140 characters"
        );
        ensure!(
            seen.insert(repo.to_ascii_lowercase()),
            "template_repos lists `{repo}` more than once"
        );
    }
    Ok(())
}

fn check_backup_keep(name: &str, value: &str, min: u16) -> Result<()> {
    ensure!(
        value.bytes().all(|byte| byte.is_ascii_digit())
            && value
                .parse::<u16>()
                .is_ok_and(|count| (min..=1000).contains(&count)),
        "{name} must be a number from {min} to 1000"
    );
    Ok(())
}

fn check_backup_verify_days(name: &str, value: &str) -> Result<()> {
    ensure!(
        value.bytes().all(|byte| byte.is_ascii_digit())
            && value.parse::<u16>().is_ok_and(|days| days <= 365),
        "{name} must be a number from 0 to 365"
    );
    Ok(())
}

fn check_backup_verify_data(name: &str, value: &str) -> Result<()> {
    let valid = value == "off"
        || value == "all"
        || value
            .strip_prefix("rotate/")
            .is_some_and(is_valid_verify_rotate)
        || value.strip_suffix('%').is_some_and(is_valid_verify_percent)
        || is_valid_verify_size(value);
    ensure!(
        valid,
        "{name} must be off, all, rotate/<2..256>, a percentage <p>% (above 0 up to 100), \
         or a positive size <n><K|M|G|T> within the signed 64-bit byte range"
    );
    Ok(())
}

fn is_valid_verify_rotate(raw: &str) -> bool {
    !raw.starts_with('0')
        && raw.bytes().all(|byte| byte.is_ascii_digit())
        && raw
            .parse::<u16>()
            .is_ok_and(|total| (2..=256).contains(&total))
}

fn is_valid_verify_percent(raw: &str) -> bool {
    let (int_part, frac_part) = match raw.split_once('.') {
        Some((int, frac)) if !int.is_empty() && !frac.is_empty() => (int, frac),
        None => (raw, ""),
        Some(_) => return false,
    };
    if !int_part.bytes().all(|byte| byte.is_ascii_digit())
        || !frac_part.bytes().all(|byte| byte.is_ascii_digit())
    {
        return false;
    }
    let int_trimmed = int_part.trim_start_matches('0');
    let has_nonzero_frac = frac_part.bytes().any(|byte| byte != b'0');
    let in_exact_range = match int_trimmed {
        "" => has_nonzero_frac,
        _ => match int_trimmed.parse::<u16>() {
            Ok(0..=99) => true,
            Ok(100) => !has_nonzero_frac,
            _ => false,
        },
    };
    in_exact_range
        && raw
            .parse::<f64>()
            .is_ok_and(|pct| pct.is_finite() && pct > 0.0)
}

fn is_valid_verify_size(value: &str) -> bool {
    let split = value.bytes().take_while(u8::is_ascii_digit).count();
    let (digits, suffix) = value.split_at(split);
    let multiplier: u64 = match suffix {
        "K" => 1 << 10,
        "M" => 1 << 20,
        "G" => 1 << 30,
        "T" => 1 << 40,
        _ => return false,
    };
    digits.parse::<u64>().is_ok_and(|n| {
        n > 0
            && n.checked_mul(multiplier)
                .is_some_and(|bytes| i64::try_from(bytes).is_ok())
    })
}

fn check_autoheal_label(name: &str, value: &str) -> Result<()> {
    check_simple_name(name, value)?;
    // autoheal reads `all` as "watch every container".
    ensure!(
        value != "all",
        "{name} cannot be `all`, which autoheal reads as every container"
    );
    ensure!(
        !value.starts_with("holo."),
        "{name} cannot start with holo., which holo uses for its own labels"
    );
    Ok(())
}

fn check_simple_name(name: &str, value: &str) -> Result<()> {
    ensure!(
        is_simple_name(value),
        "{name} must start with a letter or digit and contain only letters, \
         digits, '_', '.' and '-'"
    );
    Ok(())
}

fn check_dns_name(name: &str, value: &str) -> Result<()> {
    ensure!(
        is_dns_name(value),
        "{name} must contain only letters, digits, '-' and '.'"
    );
    Ok(())
}

fn check_id(name: &str, value: &str) -> Result<()> {
    ensure!(
        value.bytes().all(|byte| byte.is_ascii_digit())
            && value.parse::<u32>().is_ok_and(|id| id != u32::MAX),
        "{name} must be a number from 0 to {} written with digits 0 to 9 only",
        u32::MAX - 1
    );
    Ok(())
}

pub(crate) fn parse_size(size: &str) -> Option<u64> {
    let (digits, suffix) = size.split_at(size.bytes().take_while(u8::is_ascii_digit).count());
    let multiplier = match suffix {
        "" => 1,
        "K" | "KiB" => 1 << 10,
        "M" | "MiB" => 1 << 20,
        "G" | "GiB" => 1 << 30,
        "T" | "TiB" => 1 << 40,
        _ => return None,
    };
    digits.parse::<u64>().ok()?.checked_mul(multiplier)
}

fn check_backup_remote(value: &str) -> Result<()> {
    ensure!(
        value.split_once(':').is_some_and(|(name, path)| {
            let remote_path = Path::new(path);
            is_simple_name(name)
                && !path.contains('\0')
                && !remote_path.is_absolute()
                && !remote_path
                    .components()
                    .any(|part| part == Component::ParentDir)
        }),
        "backup_remote must be an rclone remote such as name: or name:path"
    );
    Ok(())
}

/// Checks a host directory: absolute, not the filesystem root, and
/// without `..`.
fn check_host_dir(name: &str, value: &str) -> Result<()> {
    let path = Path::new(value);
    ensure!(path.is_absolute(), "{name} must be an absolute path");
    ensure!(
        path.parent().is_some(),
        "{name} cannot be the filesystem root"
    );
    ensure!(
        path.components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_))),
        "{name} cannot contain `..`"
    );
    Ok(())
}

/// Docker network and stack names: `[a-zA-Z0-9][a-zA-Z0-9_.-]*`.
pub(crate) fn is_simple_name(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn is_dns_name(value: &str) -> bool {
    value.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

impl ValueEnum for Key {
    fn value_variants<'a>() -> &'a [Self] {
        &Self::ALL
    }

    fn to_possible_value(&self) -> Option<PossibleValue> {
        Some(PossibleValue::new(self.name()).help(self.description()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_map_to_env_vars() {
        for key in Key::ALL {
            assert_eq!(Key::from_name(key.name()), Some(key));
        }
        assert_eq!(Key::DataDir.env_var(), "HOLO_DATA_DIR");
        assert_eq!(Key::PublicDomain.env_var(), "HOLO_PUBLIC_DOMAIN");
        assert_eq!(
            Key::DockflarePrivateGroup.env_var(),
            "HOLO_DOCKFLARE_PRIVATE_GROUP"
        );
        assert_eq!(Key::AutohealLabel.env_var(), "HOLO_AUTOHEAL_LABEL");
        assert_eq!(Key::AutohealLabel.default_value(), None);
        assert_eq!(Key::from_name("nope"), None);
    }

    #[test]
    fn template_repos_rejects_invalid_lists() {
        let key = Key::TemplateRepos;
        for (value, reason) in [
            ("example/templates,", "must be `owner/name`"),
            (
                "https://github.com/example/templates",
                "must be `owner/name`",
            ),
            ("a/repo,A/Repo", "more than once"),
            ("a/repo, b/repo", "whitespace"),
            ("", "cannot be empty"),
            (&format!("a/{}", "b".repeat(139)), "at most 140 characters"),
        ] {
            let error = key.validate(value).unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
        }
        key.validate(&format!("a/{}", "b".repeat(138))).unwrap();
    }

    #[test]
    fn stacks_dir_has_no_static_default() {
        assert_eq!(Key::StacksDir.env_var(), "HOLO_STACKS_DIR");
        // Its default comes from `HOME`, so the config computes it.
        assert_eq!(Key::StacksDir.default_value(), None);
    }

    #[test]
    fn backup_retention_counts_accept_only_whole_numbers_in_range() {
        for key in [
            Key::BackupKeepLocal,
            Key::BackupKeepRemote,
            Key::BackupKeepDaily,
            Key::BackupKeepWeekly,
            Key::BackupKeepMonthly,
        ] {
            for value in ["0", "1", "1000"] {
                assert!(key.validate(value).is_ok(), "{}={value}", key.name());
            }
            for value in ["1001", "-1", "1.5", "many", " 2", ""] {
                assert_eq!(
                    key.validate(value).unwrap_err().to_string(),
                    format!("{} must be a number from 0 to 1000", key.name())
                );
            }
        }
    }

    #[test]
    fn gfs_retention_keys_have_no_defaults_and_expected_env_vars() {
        for (key, env_var) in [
            (Key::BackupKeepDaily, "HOLO_BACKUP_KEEP_DAILY"),
            (Key::BackupKeepWeekly, "HOLO_BACKUP_KEEP_WEEKLY"),
            (Key::BackupKeepMonthly, "HOLO_BACKUP_KEEP_MONTHLY"),
        ] {
            assert_eq!(key.default_value(), None);
            assert_eq!(key.env_var(), env_var);
        }
    }

    proptest::proptest! {
        #[test]
        fn proptest_binary_sizes_agree_with_bytes_and_reject_overflow(
            unit in proptest::sample::select(&[("K", 10), ("M", 20), ("G", 30), ("T", 40)]),
            bytes in 0..=u64::MAX,
        ) {
            let (suffix, shift) = unit;
            let count = bytes >> shift;
            let expected = Some(count << shift);
            assert_eq!(parse_size(&format!("{count}{suffix}")), expected);
            assert_eq!(parse_size(&format!("{count}{suffix}iB")), expected);
            let too_many = (u64::MAX >> shift) + 1;
            assert_eq!(parse_size(&format!("{too_many}{suffix}")), None);
        }
    }

    #[test]
    fn backup_minimum_accepts_bytes_and_binary_units() {
        for (size, bytes) in [
            ("0", 0),
            ("512", 512),
            ("1K", 1 << 10),
            ("1KiB", 1 << 10),
            ("2M", 2 << 20),
            ("2MiB", 2 << 20),
            ("3G", 3 << 30),
            ("3GiB", 3 << 30),
            ("4T", 4 << 40),
            ("4TiB", 4 << 40),
            ("18446744073709551615", u64::MAX),
        ] {
            assert_eq!(parse_size(size), Some(bytes), "{size}");
        }
        for size in [
            "",
            "G",
            "+1",
            "-1",
            "1.5G",
            " 1",
            "1KB",
            "1g",
            "1iB",
            "18446744073709551616",
            "16777216T",
        ] {
            assert_eq!(parse_size(size), None, "{size}");
        }
    }

    #[test]
    fn backup_remote_requires_a_remote_name_and_a_relative_path() {
        assert_eq!(Key::BackupRemote.default_value(), None);
        for name in ["holo_backup:", "name:servers", "1-a.b_c:servers/host/"] {
            assert!(Key::BackupRemote.validate(name).is_ok(), "{name}");
        }
        for name in [
            "/srv/copy",
            ":copy",
            "-name:",
            "name,x=y:",
            "name:/servers",
            "name:../other",
            "name:a/../b",
        ] {
            assert_eq!(
                Key::BackupRemote.validate(name).unwrap_err().to_string(),
                "backup_remote must be an rclone remote such as name: or name:path"
            );
        }
    }

    #[test]
    fn validates_values() {
        let valid = [
            (Key::DataDir, "/srv/data"),
            (Key::StacksDir, "/home/alice/holo"),
            (Key::DockerNetwork, "cloud_flared.net-1"),
            (Key::PublicIp, "203.0.113.7"),
            (Key::LanIp, "fd00::1"),
            (Key::PublicDomain, "example.com"),
            (Key::Hostname, "server-1"),
            (Key::Hostname, "Server-1"),
            (Key::Timezone, "Europe/London"),
            (Key::Uid, "1000"),
            (Key::Uid, "4294967294"),
            (Key::Gid, "4294967294"),
            (Key::DockerGid, "4294967294"),
            (Key::DockerGid, "989"),
            (Key::TunnelNetwork, "holo_tunnel"),
            (Key::DirectNetwork, "holo_direct"),
            (Key::DockflarePrivateGroup, "authenticated-sso"),
            (Key::AutohealLabel, "autoheal"),
            (Key::AutohealLabel, "com.example.autoheal"),
        ];
        for (key, value) in valid {
            assert!(key.validate(value).is_ok(), "{key:?}={value}");
        }
        let invalid = [
            (Key::DataDir, "relative"),
            (Key::DataDir, "/"),
            (Key::DockerNetwork, "-net"),
            (Key::DockerNetwork, "net:x"),
            (Key::DataDir, "/opt/.."),
            (Key::StacksDir, "stacks"),
            (Key::StacksDir, "/"),
            (Key::StacksDir, "/home/a b/holo"),
            (Key::PublicIp, "nope"),
            (Key::PublicDomain, "Example.com"),
            (Key::PublicDomain, "bad_domain.com"),
            (Key::PublicDomain, "a..b"),
            (Key::Hostname, "-x"),
            (Key::Uid, "-1"),
            (Key::Uid, "+1000"),
            (Key::Gid, "+1000"),
            (Key::DockerGid, "+1000"),
            (Key::DockerGid, "docker"),
            (Key::DockerGid, "4294967296"),
            (Key::Uid, "4294967295"),
            (Key::Gid, "4294967295"),
            (Key::DockerGid, "4294967295"),
            (Key::User, "a b"),
            (Key::Timezone, ""),
            (Key::TunnelNetwork, "-tunnel"),
            (Key::DirectNetwork, "direct net"),
            (Key::DockflarePublicGroup, "a b"),
            (Key::AutohealLabel, "all"),
            (Key::AutohealLabel, "autoheal=true"),
            (Key::AutohealLabel, "a b"),
            (Key::AutohealLabel, "-autoheal"),
            (Key::AutohealLabel, "holo.stack"),
            (Key::AutohealLabel, "holo.managed"),
            (Key::DataDir, "/opt/app\0x"),
            (Key::Timezone, "UTC\0"),
            (Key::User, "alice\0"),
            (Key::DockflarePublicGroup, "group\0"),
            (Key::BackupNotify, "pushover\0"),
        ];
        for (key, value) in invalid {
            assert!(key.validate(value).is_err(), "{key:?}={value}");
        }
    }

    #[test]
    fn ingress_keys_have_defaults() {
        assert_eq!(Key::TunnelNetwork.default_value(), Some("holo_tunnel"));
        assert_eq!(Key::DirectNetwork.default_value(), Some("holo_direct"));
        assert_eq!(
            Key::DockflarePublicGroup.default_value(),
            Some("public-default-bypass")
        );
        assert_eq!(
            Key::DockflarePrivateGroup.default_value(),
            Some("authenticated-default")
        );
    }

    #[test]
    fn backup_verify_days_validates_default_and_range() {
        assert_eq!(Key::BackupVerifyDays.default_value(), Some("7"));
        assert_eq!(Key::BackupVerifyDays.env_var(), "HOLO_BACKUP_VERIFY_DAYS");
        for valid in ["0", "1", "7", "365"] {
            assert!(Key::BackupVerifyDays.validate(valid).is_ok(), "{valid}");
        }
        for invalid in ["", "-1", "+7", "366", "weekly", " 7", "7\0"] {
            assert!(
                Key::BackupVerifyDays.validate(invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn backup_verify_data_validates_default_and_forms() {
        assert_eq!(Key::BackupVerifyData.default_value(), Some("rotate/20"));
        assert_eq!(Key::BackupVerifyData.env_var(), "HOLO_BACKUP_VERIFY_DATA");
        for valid in [
            "off",
            "all",
            "rotate/2",
            "rotate/12",
            "rotate/256",
            "0.5%",
            "2.5%",
            "5%",
            "100%",
            "100.0%",
            "1K",
            "9007199254740991K",
            "500M",
            "8796093022207M",
            "2G",
            "8589934591G",
            "8388607T",
        ] {
            assert!(Key::BackupVerifyData.validate(valid).is_ok(), "{valid}");
        }
        let underflow = format!("0.{}1%", "0".repeat(330));
        for invalid in [
            "",
            "0%",
            "0.0%",
            underflow.as_str(),
            "100.000000000000001%",
            "100.1%",
            "101%",
            "-5%",
            "+5%",
            "5.%",
            ".5%",
            "1e1%",
            "rotate/0",
            "rotate/1",
            "rotate/02",
            "rotate/257",
            "rotate/",
            "0M",
            "M",
            "500MiB",
            "5",
            "9007199254740992K",
            "8796093022208M",
            "8589934592G",
            "8388608T",
            "all\0",
        ] {
            assert!(
                Key::BackupVerifyData.validate(invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn every_key_has_a_distinct_non_empty_description() {
        let mut seen = HashSet::new();
        for key in Key::ALL {
            let desc = key.description();
            assert!(!desc.is_empty(), "{key:?}: {desc:?}");
            assert!(seen.insert(desc), "duplicate description for {key:?}");
        }
    }
}
