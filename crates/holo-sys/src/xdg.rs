//! XDG Base Directory resolution with absolute-path enforcement.

use std::ffi::OsString;
use std::path::PathBuf;

/// Resolves an XDG base directory from `var` when set to an absolute path,
/// falling back to `$HOME/<fallback>` when `HOME` is set to an absolute path.
fn resolve(env: impl Fn(&str) -> Option<OsString>, var: &str, fallback: &str) -> Option<PathBuf> {
    let absolute = |name: &str| {
        env(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute(var).or_else(|| absolute("HOME").map(|home| home.join(fallback)))
}

/// `$XDG_CONFIG_HOME` when absolute, else `$HOME/.config` when `HOME` is absolute.
#[must_use]
pub fn config_home(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    resolve(env, "XDG_CONFIG_HOME", ".config")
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
    fn resolves_absolute_xdg_vars_and_falls_back_to_home() {
        assert_eq!(
            config_home(vars(&[("XDG_CONFIG_HOME", "/cfg"), ("HOME", "/h")])),
            Some(PathBuf::from("/cfg"))
        );
        assert_eq!(
            config_home(vars(&[("XDG_CONFIG_HOME", "rel"), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.config"))
        );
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
        assert_eq!(config_home(vars(&[("XDG_CONFIG_HOME", "rel")])), None);
        assert_eq!(data_home(vars(&[("HOME", "rel")])), None);
    }
}
