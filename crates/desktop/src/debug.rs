//! Process-wide switch for developer-only output.
//!
//! `PBRT_UI_DEBUG=1` is the only value that enables debug-only UI and the
//! detailed Console lines that would otherwise read as noise to users.
use std::ffi::OsStr;

pub(crate) fn enabled_from(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

pub(crate) fn enabled() -> bool {
    enabled_from(std::env::var_os("PBRT_UI_DEBUG").as_deref())
}

#[cfg(test)]
mod tests {
    use super::enabled_from;
    use std::ffi::OsStr;

    #[test]
    fn only_the_value_one_enables_debug_output() {
        assert!(enabled_from(Some(OsStr::new("1"))));
        for value in [None, Some(""), Some("0"), Some("true"), Some("yes")] {
            assert!(!enabled_from(value.map(OsStr::new)), "{value:?}");
        }
    }
}
