//! XDG Base Directory resolution with absolute-path enforcement.

use std::ffi::OsString;
use std::path::PathBuf;

fn absolute(env: &impl Fn(&str) -> Option<OsString>, name: &str) -> Option<PathBuf> {
    env(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// Resolves an XDG base directory from `var` when set to an absolute path,
/// falling back to `$HOME/<fallback>` when `HOME` is set to an absolute path.
fn resolve(env: impl Fn(&str) -> Option<OsString>, var: &str, fallback: &str) -> Option<PathBuf> {
    absolute(&env, var).or_else(|| absolute(&env, "HOME").map(|home| home.join(fallback)))
}

/// `$XDG_CONFIG_HOME` when absolute, else `$HOME/.config` for any non-empty `HOME`.
#[must_use]
pub fn config_home(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    absolute(&env, "XDG_CONFIG_HOME").or_else(|| {
        env("HOME")
            .filter(|value| !value.is_empty())
            .map(|home| PathBuf::from(home).join(".config"))
    })
}

/// `$XDG_DATA_HOME` when absolute, else `$HOME/.local/share` when `HOME` is absolute.
#[must_use]
pub fn data_home(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    resolve(env, "XDG_DATA_HOME", ".local/share")
}

/// `$XDG_STATE_HOME` when absolute, else `$HOME/.local/state` when `HOME` is absolute.
#[must_use]
pub fn state_home(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    resolve(env, "XDG_STATE_HOME", ".local/state")
}

/// `$XDG_CACHE_HOME` when absolute, else `$HOME/.cache` when `HOME` is absolute.
#[must_use]
pub fn cache_home(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    resolve(env, "XDG_CACHE_HOME", ".cache")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn resolves_config_home() {
        assert_eq!(
            config_home(vars(&[("XDG_CONFIG_HOME", "/cfg"), ("HOME", "/h")])),
            Some(PathBuf::from("/cfg"))
        );
        assert_eq!(
            config_home(vars(&[("XDG_CONFIG_HOME", "rel"), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.config"))
        );
        assert_eq!(
            config_home(vars(&[("HOME", "rel")])),
            Some(PathBuf::from("rel/.config"))
        );
        assert_eq!(
            config_home(vars(&[("XDG_CONFIG_HOME", "rel"), ("HOME", "relhome")])),
            Some(PathBuf::from("relhome/.config"))
        );
        assert_eq!(config_home(vars(&[("HOME", "")])), None);
        assert_eq!(config_home(vars(&[("XDG_CONFIG_HOME", "rel")])), None);
    }

    #[test]
    fn resolves_data_and_state_home() {
        assert_eq!(
            data_home(vars(&[("XDG_DATA_HOME", "/data"), ("HOME", "/h")])),
            Some(PathBuf::from("/data"))
        );
        assert_eq!(
            data_home(vars(&[("XDG_DATA_HOME", ""), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.local/share"))
        );
        assert_eq!(
            state_home(vars(&[("XDG_STATE_HOME", "/state"), ("HOME", "/h")])),
            Some(PathBuf::from("/state"))
        );
        assert_eq!(
            state_home(vars(&[("XDG_STATE_HOME", "rel"), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.local/state"))
        );
        assert_eq!(data_home(vars(&[("HOME", "rel")])), None);
        assert_eq!(state_home(vars(&[("HOME", "rel")])), None);
    }

    #[test]
    fn resolves_cache_home() {
        assert_eq!(
            cache_home(vars(&[("XDG_CACHE_HOME", "/cache"), ("HOME", "/h")])),
            Some(PathBuf::from("/cache"))
        );
        assert_eq!(
            cache_home(vars(&[("XDG_CACHE_HOME", "rel"), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.cache"))
        );
        assert_eq!(cache_home(vars(&[("HOME", "rel")])), None);
    }
}
