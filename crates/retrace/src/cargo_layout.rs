//! Where cargo puts a test binary, and so where a recording of it and the crate's own binaries are: the one rule
//! `runner.rs` (the trace directory, which binaries are tests) and `record --children` (the root a recorded
//! program's child binaries must lie under, handed to the box as a path) share.
use std::ffi::OsStr;
use std::path::Path;

fn is_hash16(h: &str) -> bool { h.len() == 16 && h.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) }

/// A name that ends in `-<16 lowercase hex digits>`: `(stem, hash)`.
pub fn hashed_name(name: &str) -> Option<(&str, &str)> {
    let (stem, hash) = name.rsplit_once('-')?;
    (!stem.is_empty() && is_hash16(hash)).then_some((stem, hash))
}

/// For cargo's newer layout `<target>/<profile>/build/<pkg>/<H>/out/<name>-<H>`, the `<target>` directory.
pub fn build_layout_target(p: &Path) -> Option<&Path> {
    let name = p.file_name()?.to_str()?;
    let (_, hash) = hashed_name(name)?;
    let out = p.parent().filter(|d| d.file_name() == Some(OsStr::new("out")))?;
    let h = out.parent().filter(|d| d.file_name() == Some(OsStr::new(hash)))?;
    let pkg = h.parent()?;
    let build = pkg.parent().filter(|d| d.file_name() == Some(OsStr::new("build")))?;
    let target = build.parent()?.parent()?;
    Some(target)
}

/// The cargo target directory of a program in `<target>/<profile>/deps` or in the newer build layout, whatever
/// its name. `None` for a program outside both.
pub fn target_dir(p: &Path) -> Option<&Path> {
    if let Some(t) = build_layout_target(p) { return Some(t); }
    let deps = p.parent().filter(|d| d.file_name() == Some(OsStr::new("deps")))?;
    deps.parent()?.parent()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_directory_of_each_layout() {
        let t = |s: &str| target_dir(Path::new(s)).map(|p| p.to_str().unwrap().to_string());
        assert_eq!(t("/w/target/debug/deps/cli-844be10fb1d57b0c").as_deref(), Some("/w/target"));
        assert_eq!(t("/w/target/debug/build/clitool/844be10fb1d57b0c/out/cli-844be10fb1d57b0c").as_deref(), Some("/w/target"));
        assert_eq!(t("/w/target/debug/clitool"), None);
        assert_eq!(t("/w/target/debug/build/clitool/0000000000000000/out/cli-844be10fb1d57b0c"), None);
    }
}
