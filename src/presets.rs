//! Sparse-checkout presets for Firefox worktrees.
//!
//! A preset is a named list of non-cone `git sparse-checkout` patterns
//! (gitignore-style, last match wins) that narrows a worktree to a buildable
//! subset of the ~467k-file Firefox tree. Presets compose via `%include
//! <name>`; `#` lines and blank lines are ignored.
//!
//! Built-in presets are embedded at compile time from `presets/`. A user may
//! shadow a built-in or add new presets by dropping a file of the same format
//! at `<config_dir>/fxy/sparse-presets/<name>`.
//!
//! The sentinels `full` and `none` mean "do not sparse" and resolve to no
//! patterns, so callers can treat a preset string uniformly.

use anyhow::{Context, Result};
use std::collections::HashSet;
use std::path::Path;

/// Built-in preset definitions, embedded from the repo's `presets/` directory.
/// `artifact` is an alias for `frontend`.
const BUILTINS: &[(&str, &str)] = &[
    ("base", include_str!("../presets/base")),
    ("frontend", include_str!("../presets/frontend")),
    ("artifact", include_str!("../presets/frontend")),
    ("desktop", include_str!("../presets/desktop")),
];

/// Preset names that mean "check out the whole tree" (no sparse config).
const NO_SPARSE: &[&str] = &["full", "none"];

/// Preset name that means "pick a preset by inspecting the checkout".
const AUTO: &str = "auto";

/// Resolve an optional `--preset` selection into the sparse patterns to apply.
///
/// Returns `Ok(None)` when no sparse-checkout should be configured (preset
/// absent, or one of the [`NO_SPARSE`] sentinels). Returns `Ok(Some(patterns))`
/// otherwise. The special name `auto` chooses a preset from the Firefox source
/// checkout's mozconfig (see [`autodetect`]).
///
/// # Errors
/// Returns an error if the named preset (or one it `%include`s) is unknown.
pub fn patterns_for(preset: Option<&str>) -> Result<Option<Vec<String>>> {
    let Some(name) = preset.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if NO_SPARSE.iter().any(|s| s.eq_ignore_ascii_case(name)) {
        return Ok(None);
    }
    let name = if name.eq_ignore_ascii_case(AUTO) {
        autodetect()
    } else {
        name
    };
    Ok(Some(resolve(name)?))
}

/// Choose a preset by inspecting the configured Firefox source checkout.
///
/// `frontend` when the origin mozconfig enables artifact builds (its absent
/// C/C++/Rust sources are never read), otherwise the always-build-safe `base`.
/// Falls back to `base` when the source or its mozconfig can't be read.
#[must_use]
pub fn autodetect() -> &'static str {
    match crate::storage_ctx::firefox_source() {
        Ok(origin) if mozconfig_enables_artifact(&origin) => "frontend",
        _ => "base",
    }
}

/// True when the origin's mozconfig has an uncommented
/// `ac_add_options --enable-artifact-build[s]`. Resolves the mozconfig from
/// `$MOZCONFIG`, then `<origin>/mozconfig`, then `<origin>/.mozconfig`.
fn mozconfig_enables_artifact(origin: &Path) -> bool {
    let candidates = std::env::var_os("MOZCONFIG")
        .map(std::path::PathBuf::from)
        .into_iter()
        .chain([origin.join("mozconfig"), origin.join(".mozconfig")]);

    for path in candidates {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        return text.lines().any(|line| {
            let line = line.trim();
            !line.starts_with('#') && line.contains("--enable-artifact-build")
        });
    }
    false
}

/// Expand a preset name into its ordered, de-duplicated pattern list,
/// following `%include` directives.
///
/// # Errors
/// Returns an error if `name` or any included preset cannot be found.
pub fn resolve(name: &str) -> Result<Vec<String>> {
    let mut patterns = Vec::new();
    let mut seen_patterns = HashSet::new();
    let mut visiting = HashSet::new();
    resolve_into(name, &mut patterns, &mut seen_patterns, &mut visiting)?;
    if patterns.is_empty() {
        anyhow::bail!("Sparse preset '{}' defines no patterns", name);
    }
    Ok(patterns)
}

fn resolve_into(
    name: &str,
    patterns: &mut Vec<String>,
    seen_patterns: &mut HashSet<String>,
    visiting: &mut HashSet<String>,
) -> Result<()> {
    // Guard against `%include` cycles and redundant re-includes.
    if !visiting.insert(name.to_string()) {
        return Ok(());
    }
    let content = lookup(name).with_context(|| {
        format!(
            "Unknown sparse preset '{}'. Available: {}",
            name,
            available().join(", ")
        )
    })?;
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(included) = line.strip_prefix("%include") {
            resolve_into(included.trim(), patterns, seen_patterns, visiting)?;
        } else if seen_patterns.insert(line.to_string()) {
            patterns.push(line.to_string());
        }
    }
    Ok(())
}

/// The raw text of a preset, preferring a user override file over the built-in.
fn lookup(name: &str) -> Option<String> {
    if let Some(path) = user_preset_path(name) {
        if let Ok(text) = std::fs::read_to_string(&path) {
            return Some(text);
        }
    }
    BUILTINS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, text)| (*text).to_string())
}

/// `<config_dir>/fxy/sparse-presets/<name>`, when a config dir is resolvable
/// and `name` is a plain filename (no path separators).
fn user_preset_path(name: &str) -> Option<std::path::PathBuf> {
    if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return None;
    }
    let dir = dirs::config_dir()?.join("fxy").join("sparse-presets");
    Some(dir.join(name))
}

/// Names that can be passed to `--preset`, for help text and error messages:
/// the `auto` and [`NO_SPARSE`] sentinels plus every built-in.
#[must_use]
pub fn available() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = vec![AUTO];
    names.extend(NO_SPARSE);
    names.extend(BUILTINS.iter().map(|(n, _)| *n));
    names
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn no_preset_means_no_sparse() {
        assert!(patterns_for(None).unwrap().is_none());
        assert!(patterns_for(Some("")).unwrap().is_none());
        assert!(patterns_for(Some("  ")).unwrap().is_none());
    }

    #[test]
    fn full_and_none_sentinels_disable_sparse() {
        assert!(patterns_for(Some("full")).unwrap().is_none());
        assert!(patterns_for(Some("none")).unwrap().is_none());
        assert!(patterns_for(Some("NONE")).unwrap().is_none());
    }

    #[test]
    fn base_starts_with_everything_then_excludes() {
        let p = resolve("base").unwrap();
        assert_eq!(p.first().map(String::as_str), Some("/*"));
        assert!(p.iter().any(|l| l == "!/testing/web-platform/tests/"));
        assert!(p.iter().any(|l| l == "!/docs/"));
    }

    #[test]
    fn frontend_includes_base_then_drops_compiled_sources() {
        let p = resolve("frontend").unwrap();
        // base patterns come first (include-all before excludes)...
        assert_eq!(p.first().map(String::as_str), Some("/*"));
        let wpt = p.iter().position(|l| l == "!/testing/web-platform/tests/").unwrap();
        let cpp = p.iter().position(|l| l == "!*.cpp").unwrap();
        assert!(wpt < cpp, "base excludes must precede frontend excludes");
        assert!(p.iter().any(|l| l == "!*.h"));
        assert!(p.iter().any(|l| l == "!*.rs"));
    }

    #[test]
    fn artifact_is_alias_for_frontend() {
        assert_eq!(resolve("artifact").unwrap(), resolve("frontend").unwrap());
    }

    #[test]
    fn no_duplicate_patterns_across_includes() {
        let p = resolve("frontend").unwrap();
        let mut deduped = p.clone();
        deduped.sort();
        deduped.dedup();
        assert_eq!(p.len(), deduped.len(), "patterns should be de-duplicated");
    }

    #[test]
    fn unknown_preset_lists_available() {
        let err = resolve("bogus").unwrap_err().to_string();
        assert!(err.contains("Unknown sparse preset 'bogus'"));
        assert!(err.contains("frontend"));
    }

    #[test]
    fn mozconfig_artifact_detection() {
        // Pin MOZCONFIG off so the test reads only the temp-dir mozconfig.
        temp_env::with_var_unset("MOZCONFIG", || {
            let dir = tempfile::tempdir().unwrap();
            let origin = dir.path();

            // No mozconfig at all → not artifact.
            assert!(!mozconfig_enables_artifact(origin));

            // Artifact build enabled.
            std::fs::write(
                origin.join("mozconfig"),
                "ac_add_options --enable-artifact-builds\nmk_add_options MOZ_OBJDIR=./objdir\n",
            )
            .unwrap();
            assert!(mozconfig_enables_artifact(origin));

            // Commented out → not artifact.
            std::fs::write(
                origin.join("mozconfig"),
                "# ac_add_options --enable-artifact-builds\nac_add_options --enable-debug\n",
            )
            .unwrap();
            assert!(!mozconfig_enables_artifact(origin));
        });
    }
}
