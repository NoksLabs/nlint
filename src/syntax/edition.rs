//! Rust editions, and finding a file's edition from the nearest `Cargo.toml`.

use std::path::Path;

/// A Rust edition. Keywords depend on it (`async`, `dyn`, `try`, `gen`, reserved prefixes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Edition {
    E2015,
    E2018,
    E2021,
    E2024,
}

impl Edition {
    /// The newest edition we know.
    pub const LATEST: Edition = Edition::E2024;

    pub fn at_least_2018(self) -> bool {
        self >= Edition::E2018
    }

    pub fn at_least_2021(self) -> bool {
        self >= Edition::E2021
    }

    pub fn at_least_2024(self) -> bool {
        self >= Edition::E2024
    }

    /// Parses `"2015"`, `"2018"`, `"2021"` or `"2024"`.
    pub fn from_year(year: &str) -> Option<Edition> {
        match year {
            "2015" => Some(Edition::E2015),
            "2018" => Some(Edition::E2018),
            "2021" => Some(Edition::E2021),
            "2024" => Some(Edition::E2024),
            _ => None,
        }
    }

    /// An `edition` value from a manifest: a known year, or [`Edition::LATEST`] for a later
    /// year (an edition newer than this binary knows is closest to the newest one it knows).
    pub fn from_manifest_year(year: &str) -> Option<Edition> {
        Edition::from_year(year).or_else(|| {
            year.parse::<u16>()
                .ok()
                .filter(|&y| y > Edition::LATEST.year())
                .map(|_| Edition::LATEST)
        })
    }

    pub fn year(self) -> u16 {
        match self {
            Edition::E2015 => 2015,
            Edition::E2018 => 2018,
            Edition::E2021 => 2021,
            Edition::E2024 => 2024,
        }
    }
}

/// The edition of the crate that contains `file`: the `edition` of the nearest `Cargo.toml`
/// with a `[package]` table (following `edition.workspace = true` to the workspace root).
/// Cargo's default for a manifest without `edition` is 2015. Returns `None` when no manifest is
/// found.
pub fn edition_for_file(file: &Path) -> Option<Edition> {
    let mut dir = file.parent();
    while let Some(d) = dir {
        let manifest = d.join("Cargo.toml");
        if let Ok(text) = std::fs::read_to_string(&manifest) {
            match package_edition(&text) {
                Some(ManifestEdition::Year(e)) => return Some(e),
                Some(ManifestEdition::Workspace) => return workspace_edition(d.parent()),
                // A workspace-only manifest is not a crate; keep looking for one above.
                None => {}
            }
        }
        dir = d.parent();
    }
    None
}

enum ManifestEdition {
    Year(Edition),
    Workspace,
}

/// The `[package]` edition of a manifest, or `None` if it has no `[package]` table.
fn package_edition(text: &str) -> Option<ManifestEdition> {
    let mut table = String::new();
    let mut has_package = false;
    let mut edition = None;
    for line in text.lines() {
        let line = strip_comment(line).trim();
        if let Some(header) = line.strip_prefix('[') {
            table = header.trim_end_matches(']').trim().to_string();
            has_package |= table == "package";
            continue;
        }
        if table == "package" {
            match key_value(line) {
                Some(("edition", v)) if v.replace(' ', "") == "{workspace=true}" => {
                    edition = Some(ManifestEdition::Workspace);
                }
                Some(("edition", v)) => {
                    edition = Edition::from_manifest_year(unquote(v)).map(ManifestEdition::Year);
                }
                Some(("edition.workspace", "true")) => {
                    edition = Some(ManifestEdition::Workspace);
                }
                _ => {}
            }
        } else if table == "package.edition"
            && matches!(key_value(line), Some(("workspace", "true")))
        {
            edition = Some(ManifestEdition::Workspace);
        }
    }
    if !has_package {
        return None;
    }
    Some(edition.unwrap_or(ManifestEdition::Year(Edition::E2015)))
}

/// The `[workspace.package]` edition of the nearest workspace manifest at or above `dir`.
fn workspace_edition(mut dir: Option<&Path>) -> Option<Edition> {
    while let Some(d) = dir {
        if let Ok(text) = std::fs::read_to_string(d.join("Cargo.toml")) {
            let mut table = String::new();
            let mut is_workspace = false;
            for line in text.lines() {
                let line = strip_comment(line).trim();
                if let Some(header) = line.strip_prefix('[') {
                    table = header.trim_end_matches(']').trim().to_string();
                    is_workspace |= table.starts_with("workspace");
                    continue;
                }
                if table == "workspace.package"
                    && let Some(("edition", v)) = key_value(line)
                {
                    return Edition::from_manifest_year(unquote(v));
                }
            }
            if is_workspace {
                return Some(Edition::E2015);
            }
        }
        dir = d.parent();
    }
    None
}

fn strip_comment(line: &str) -> &str {
    let mut in_str = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_str = !in_str,
            '#' if !in_str => return &line[..i],
            _ => {}
        }
    }
    line
}

fn key_value(line: &str) -> Option<(&str, &str)> {
    let (k, v) = line.split_once('=')?;
    Some((k.trim(), v.trim()))
}

fn unquote(v: &str) -> &str {
    v.trim_matches(|c| c == '"' || c == '\'')
}
