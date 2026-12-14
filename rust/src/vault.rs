// SPDX-License-Identifier: GPL-2.0-only
//! What a program may read and write. Every path that comes from a program
//! or from the LLM goes through here; the file system below knows only whole
//! paths.
//!
//!   apps/<name>/...   an app: main.lua and what belongs to it
//!   data/<name>/...   what that app keeps
//!   share/...         packages to pass on (package.rs)
//!   tmp/...           for the LLM's tests; emptied after each
//!
//! Paths are checked, not repaired: one that is not plain is refused.

use alloc::vec::Vec;

/// For whom a program runs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Access {
    /// the user, typing at the shell: everything
    User,
    /// a test by the LLM: reads the apps, writes to tmp/
    Test,
    /// an app: reads its own program, reads and writes its own data
    App(Vec<u8>),
}

pub const NAME_MAX: usize = 32;

/// May an app be called this?
pub fn valid_name(name: &[u8]) -> bool {
    (1..=NAME_MAX).contains(&name.len())
        && name.iter().all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// The path, if it is plain: segments that name something, separated by
/// single slashes. A "./" at the start is left out.
pub fn plain(path: &[u8]) -> Option<&[u8]> {
    let path = path.strip_prefix(b"./").unwrap_or(path);
    let text = core::str::from_utf8(path).ok()?;
    let fine = (1..=200).contains(&path.len())
        && !text.chars().any(|c| c.is_control() || c == '\\' || is_invisible(c))
        && path.split(|&c| c == b'/').all(|s| !s.is_empty() && s != b"." && s != b"..");
    fine.then_some(path)
}

/// Characters that show as nothing or change how the others are shown.
pub fn is_invisible(c: char) -> bool {
    matches!(c, '\u{AD}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
}

/// The folder ("apps" or "data"), the app's name and the rest of a path
/// within an app's folder.
pub fn split(path: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let mut parts = path.splitn(3, |&c| c == b'/');
    let (top, name, rest) = (parts.next()?, parts.next()?, parts.next()?);
    (matches!(top, b"apps" | b"data") && valid_name(name) && !rest.is_empty()).then_some((top, name, rest))
}

/// apps/x.lua, as apps used to be kept, means apps/x/main.lua.
pub fn current(path: &[u8]) -> Vec<u8> {
    match path.strip_prefix(b"apps/").and_then(|p| p.strip_suffix(b".lua")) {
        Some(name) if valid_name(name) => main_of(name),
        _ => path.to_vec(),
    }
}

pub fn main_of(name: &[u8]) -> Vec<u8> {
    join(&[b"apps", name, b"main.lua"])
}

pub(crate) fn join(parts: &[&[u8]]) -> Vec<u8> {
    parts.join(&b'/')
}

/// A path as the user or the LLM gives it, as a file to create or look for.
/// What is in apps/ or data/ must be in some app's folder.
pub fn whole(path: &[u8]) -> Option<Vec<u8>> {
    let path = current(plain(path.strip_prefix(b"/").unwrap_or(path))?);
    let top = path.split(|&c| c == b'/').next();
    if matches!(top, Some(b"apps" | b"data")) && split(&path).is_none() {
        return None;
    }
    Some(path)
}

/// A path as the LLM's tools may use it: only in apps/.
pub fn for_llm(path: &[u8]) -> Option<Vec<u8>> {
    whole(path).filter(|p| split(p).is_some_and(|(top, _, _)| top == b"apps"))
}

impl Access {
    /// The files a path may mean, for reading; the first that exists counts.
    pub fn readable(&self, path: &[u8]) -> Vec<Vec<u8>> {
        let mut found = Vec::new();
        match self {
            Access::User => found.extend(whole(path)),
            Access::Test => {
                found.extend(self.writable(path));
                found.extend(for_llm(path));
            }
            Access::App(name) => {
                if let Some(p) = plain(path) {
                    found.push(join(&[b"data", name, p]));
                    found.push(join(&[b"apps", name, p]));
                }
            }
        }
        found
    }

    /// The file a path means, for writing, deleting and renaming.
    pub fn writable(&self, path: &[u8]) -> Option<Vec<u8>> {
        match self {
            Access::User => whole(path),
            Access::Test => Some(join(&[b"tmp", plain(path)?])),
            Access::App(name) => Some(join(&[b"data", name, plain(path)?])),
        }
    }

    /// The files `require` may mean.
    pub fn modules(&self, module: &str) -> Vec<Vec<u8>> {
        let rel = module.replace('.', "/").into_bytes();
        let file = [&rel[..], b".lua"].concat();
        let candidates = match self {
            Access::App(name) => [&file, &join(&[b"lib", &file])].map(|f| plain(f).map(|f| join(&[b"apps", name, f]))).to_vec(),
            _ => [&file, &join(&[b"apps", &file]), &join(&[b"lib", &file])].map(|f| whole(f)).to_vec(),
        };
        let all = candidates.into_iter().flatten();
        match self {
            Access::Test => all.filter_map(|f| for_llm(&f)).collect(),
            _ => all.collect(),
        }
    }

    /// What a file is called by this program; None if it does not see it.
    pub fn name_of<'a>(&self, file: &'a [u8]) -> Option<&'a [u8]> {
        match self {
            Access::User => Some(file),
            Access::Test => file.strip_prefix(b"tmp/").or(file.starts_with(b"apps/").then_some(file)),
            Access::App(name) => split(file).filter(|(_, n, _)| n == name).map(|(_, _, rest)| rest),
        }
    }
}

/// How many bytes and files may be together with this one, and what all of
/// them start with.
pub fn quota(file: &[u8]) -> (usize, usize, Vec<u8>) {
    match split(file) {
        Some((top, name, _)) => {
            let bytes = if top == b"apps" { 512 << 10 } else { 1 << 20 };
            (bytes, 64, [top, b"/", name, b"/"].concat())
        }
        None if file.starts_with(b"tmp/") => (1 << 20, 64, b"tmp/".to_vec()),
        None => (TOTAL, FILES, Vec::new()),
    }
}

/// For all files together.
pub const TOTAL: usize = 16 << 20;
pub const FILES: usize = 2000;

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> Access {
        Access::App(b"me".to_vec())
    }

    #[test]
    fn names() {
        for good in ["a", "snake-2", "my_game", "0"] {
            assert!(valid_name(good.as_bytes()));
        }
        for bad in ["", ".", "..", "A", "a/b", "a.b", "a b", "あ", "a\0", &"x".repeat(33)] {
            assert!(!valid_name(bad.as_bytes()), "{bad}");
        }
    }

    #[test]
    fn refused() {
        for bad in [
            "", "/", "..", ".", "../x", "a/..", "a/../b", "a//b", "a/", "/a", "//a", "a/./b", "././a", "a\0b", "a\nb",
            "a\\b", "..\\x", "a\x1b[31m", "./", "./..", "./../x", "./a/../../you/x", "a\u{202e}b", "\u{feff}a",
        ] {
            assert_eq!(app().writable(bad.as_bytes()), None, "{bad:?}");
            assert!(app().readable(bad.as_bytes()).is_empty(), "{bad:?}");
        }
        assert_eq!(app().writable(b"\xff"), None);
        assert_eq!(app().writable(&[b'x'; 201]), None);
    }

    /// All short strings of the characters that matter: whatever an app
    /// asks for, it is in its own folders.
    #[test]
    fn never_outside() {
        let chars = *b"./a\\\0m";
        let lua = ["apps/you/main.lua", "data/you/s", "apps/you.lua", "you.main", "..you", "apps.you.main"];
        let mut all: Vec<Vec<u8>> = lua.iter().map(|s| s.as_bytes().to_vec()).collect();
        let mut last = vec![Vec::new()];
        for _ in 0..6 {
            last = last.iter().flat_map(|s: &Vec<u8>| chars.iter().map(move |&c| [&s[..], &[c]].concat())).collect();
            all.extend(last.iter().cloned());
        }
        let inside = |f: &[u8], top: &[&str]| {
            let here = top.iter().any(|t| f.starts_with(format!("{t}/me/").as_bytes()));
            here && f.split(|&c| c == b'/').all(|s| !matches!(s, b"" | b"." | b".."))
        };
        for path in &all {
            assert!(app().readable(path).iter().all(|f| inside(f, &["apps", "data"])));
            assert!(app().writable(path).iter().all(|f| inside(f, &["data"])));
            if let Ok(text) = core::str::from_utf8(path) {
                assert!(app().modules(text).iter().all(|f| inside(f, &["apps"])));
            }
            assert!(Access::Test.writable(path).iter().all(|f| f.starts_with(b"tmp/")));
            assert!(Access::Test.readable(path).iter().all(|f| f.starts_with(b"tmp/") || f.starts_with(b"apps/")));
            assert!(for_llm(path).iter().all(|f| f.starts_with(b"apps/") && split(f).is_some()));
        }
    }

    #[test]
    fn meant() {
        assert_eq!(app().writable(b"./s.txt").unwrap(), b"data/me/s.txt");
        assert_eq!(app().modules("a.b"), [&b"apps/me/a/b.lua"[..], b"apps/me/lib/a/b.lua"]);
        assert_eq!(whole(b"apps/x.lua").unwrap(), b"apps/x/main.lua");
        assert_eq!(whole(b"/notes.txt").unwrap(), b"notes.txt");
        assert_eq!(whole(b"apps/x"), None);
        assert_eq!(whole(b"apps/X/main.lua"), None);
        assert_eq!(for_llm(b"data/x/s"), None);
        assert_eq!(for_llm(b"notes.txt"), None);
        assert_eq!(app().name_of(b"data/me/a/b"), Some(&b"a/b"[..]));
        assert_eq!(app().name_of(b"data/mee/a"), None);
        assert_eq!(Access::Test.name_of(b"data/me/a"), None);
        assert_eq!(quota(b"data/me/a"), (1 << 20, 64, b"data/me/".to_vec()));
    }
}
