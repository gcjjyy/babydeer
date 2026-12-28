//! The command line of the program, for scripts. Options look as usual in Windows, and
//! as in other self-extracting archives.

use std::{ffi::OsString, path::PathBuf};

use babydeer_core::Password;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Arguments {
    /// Show nothing and ask nothing.
    pub silent: bool,
    pub folder: Option<PathBuf>,
    pub password: Option<Password>,
    /// Replace existing files.
    pub replace: bool,
    /// Do not start anything afterwards.
    pub no_run: bool,
    /// Begin at once, and leave everything afterwards to somebody else. The program passes
    /// this to itself when it needs an administrator for writing the files.
    pub start: bool,
    pub help: bool,
}

impl Arguments {
    /// Whether there must not be a window, even if something else is wrong.
    pub fn want_silence(arguments: impl IntoIterator<Item = OsString>) -> bool {
        let is_silent = |argument: OsString| {
            ["/s", "/auto"]
                .iter()
                .any(|option| argument.eq_ignore_ascii_case(option))
        };
        arguments.into_iter().any(is_silent)
    }

    /// The error is the argument that nobody understands.
    pub fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Self, String> {
        let mut parsed = Arguments::default();
        for argument in arguments {
            // Folders can have names that are not Unicode.
            if let Some(folder) = after_prefix(&argument, "/d=") {
                parsed.folder = Some(PathBuf::from(folder)).filter(|f| !f.as_os_str().is_empty());
                continue;
            }
            let Some(text) = argument.to_str() else {
                return Err(argument.to_string_lossy().into_owned());
            };
            if let Some(password) = after_prefix(&argument, "/p=") {
                let password = password.into_string().unwrap_or_default();
                parsed.password = Some(Password::new(password)).filter(|p| !p.is_empty());
                continue;
            }
            match text.to_ascii_lowercase().as_str() {
                "/s" | "/auto" => parsed.silent = true,
                "/y" => parsed.replace = true,
                "/norun" => parsed.no_run = true,
                "/start" => parsed.start = true,
                "/?" | "/h" | "/help" | "--help" => parsed.help = true,
                _ => return Err(text.to_owned()),
            }
        }
        Ok(parsed)
    }
}

/// What follows `prefix`, which is given in lower case.
fn after_prefix(argument: &OsString, prefix: &str) -> Option<OsString> {
    let bytes = argument.as_encoded_bytes();
    let (start, _) = bytes.split_at_checked(prefix.len())?;
    if !start.eq_ignore_ascii_case(prefix.as_bytes()) {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let wide: Vec<u16> = argument.encode_wide().skip(prefix.len()).collect();
        Some(OsString::from_wide(&wide))
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(OsString::from_vec(bytes[prefix.len()..].to_vec()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Result<Arguments, String> {
        Arguments::parse(arguments.iter().map(OsString::from))
    }

    #[test]
    fn options_are_understood() {
        let expected = Arguments {
            silent: true,
            folder: Some("C:\\새 폴더".into()),
            password: Some(Password::new("a=b")),
            replace: true,
            ..Arguments::default()
        };
        assert_eq!(
            parse(&["/S", "/D=C:\\새 폴더", "/P=a=b", "/Y"]),
            Ok(expected)
        );
        assert!(parse(&["/auto"]).unwrap().silent);
        assert_eq!(parse(&["/D=", "/p="]), Ok(Arguments::default()));
    }

    #[test]
    fn unknown_ones_are_refused() {
        for wrong in ["/x", "file.txt", "/D", "", "한"] {
            assert_eq!(parse(&["/S", wrong]), Err(wrong.into()));
        }
    }
}
