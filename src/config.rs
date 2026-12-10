//! Optional config loaded from `~/.config/actui/config.toml`.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

/// The config file's name, in `dir()`.
const FILE: &str = "config.toml";

/// How the panes are arranged. `auto` reads the terminal's width: below the
/// point where the runs table and a detail pane can't both hold their minimum
/// (see `app::panes::COMPACT_WIDTH`), the body draws one full-screen pane at a
/// time and you drill in with `Enter` — the layout a phone or a narrow split
/// window needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    #[default]
    Auto,
    /// Always side by side, however cramped.
    Wide,
    /// Always one pane at a time, however much room there is.
    Compact,
}

/// Every field is one key of the config file, under its own name: `Config::keys`
/// lists them by serializing the default, so no field may go unserialized (an
/// `Option` left `None`, `skip_serializing_if`) or be read under an `alias`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    /// Seconds between background refreshes when everything is idle.
    pub refresh_secs: u64,
    /// Faster refresh interval used while any run is queued or in progress.
    pub active_refresh_secs: u64,
    /// Tight refresh interval for the one run feeding an open live step view,
    /// so steps advance near real-time. Clamped to 1–10s.
    pub live_refresh_secs: u64,
    /// How many recent runs to pull per repo.
    pub runs_per_repo: u32,
    /// How many to pull for the one repo the sidebar is scoped to, where you're
    /// actually reading its history. Capped at GitHub's 100 per page.
    pub scoped_runs: u32,
    /// Max repos fetched concurrently.
    pub concurrency: usize,
    /// Cap on how many repos to scan, taken from the most-recently-pushed first.
    /// Keeps the API rate limit safe when you belong to large orgs. 0 = no cap.
    pub max_repos: usize,
    /// Skip archived repos.
    pub skip_archived: bool,
    /// Only include repos whose full_name contains one of these substrings.
    /// Empty = include all owned/org repos.
    pub include: Vec<String>,
    /// Exclude repos whose full_name contains one of these substrings.
    pub exclude: Vec<String>,
    /// Post an OS desktop notification when a watched run finishes.
    pub notify: bool,
    /// Ring the terminal bell when a watched run finishes.
    pub bell: bool,
    /// Color theme: "auto" (match the terminal's own colors), "dark", or
    /// "light".
    pub theme: String,
    /// Pane arrangement: "auto" (one pane at a time on a narrow terminal),
    /// "wide" (always side by side) or "compact" (always one pane at a time).
    pub layout: Layout,
    /// Show the repos sidebar on start (`p` toggles it at runtime).
    pub sidebar: bool,
    /// Repos kept at the top of the sidebar, in this order.
    pub pinned: Vec<String>,
    /// Sidebar order below the pinned repos: "alpha" (A→Z, the default) or
    /// "used" (the repos you work in most, decayed over time).
    pub sort: String,
    /// What loading the file skipped. `App::new` lists them with the load errors.
    #[serde(skip)]
    pub warnings: Vec<Warning>,
}

/// Something in the config file that loading skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// A key that names no setting; the rest of the file still applies.
    UnknownKey {
        key: String,
        /// The setting within edit distance 2 of `key`, the one it likely misspells.
        suggestion: Option<String>,
    },
    /// Text that isn't TOML, or a setting with a value of the wrong type: every
    /// setting reads as its default.
    Invalid {
        /// 1-based line of the error, when the parser reports one.
        line: Option<usize>,
        message: String,
    },
}

impl Warning {
    fn invalid(text: &str, err: &toml::de::Error) -> Self {
        let line = err.span().map(|span| text[..span.start].matches('\n').count() + 1);
        let message =
            err.message().lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(", ");
        Self::Invalid { line, message }
    }
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownKey { key, suggestion } => {
                write!(f, "{FILE}: unknown key '{key}' ignored")?;
                match suggestion {
                    Some(setting) => write!(f, ", did you mean '{setting}'?"),
                    None => Ok(()),
                }
            }
            Self::Invalid { line: Some(line), message } => {
                write!(f, "{FILE}:{line}: {message}; using the defaults")
            }
            Self::Invalid { line: None, message } => write!(f, "{FILE}: {message}; using the defaults"),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            refresh_secs: 60,
            active_refresh_secs: 15,
            live_refresh_secs: 2,
            runs_per_repo: 15,
            scoped_runs: 100,
            concurrency: 10,
            max_repos: 60,
            skip_archived: true,
            include: Vec::new(),
            exclude: Vec::new(),
            notify: true,
            bell: true,
            theme: "auto".to_string(),
            layout: Layout::default(),
            sidebar: true,
            pinned: Vec::new(),
            sort: "alpha".to_string(),
            warnings: Vec::new(),
        }
    }
}

/// Where the config and state live: `$XDG_CONFIG_HOME/actui`, else
/// `~/.config/actui` — on macOS too, where a terminal user looks for it rather
/// than in `~/Library/Application Support`.
#[cfg(not(windows))]
pub fn dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(dirs::home_dir()?.join(".config")))?;
    Some(base.join("actui"))
}

/// Where the config and state live: `%APPDATA%\actui`.
#[cfg(windows)]
pub fn dir() -> Option<PathBuf> {
    Some(dirs::config_dir()?.join("actui"))
}

/// Read one of actui's files. Up to 0.7.4 macOS kept them in
/// `~/Library/Application Support/actui`, so that is the fallback until the
/// next save writes the file to `dir()`.
pub fn read(name: &str) -> Option<String> {
    let legacy = || Some(dirs::config_dir()?.join("actui").join(name));
    [dir().map(|d| d.join(name)), legacy()]
        .into_iter()
        .flatten()
        .find_map(|path| std::fs::read_to_string(path).ok())
}

impl Config {
    pub fn load() -> Self {
        read(FILE).map_or_else(Self::default, |text| Self::parse(&text))
    }

    /// The settings in `text`, with what it skipped in `warnings`. Text that
    /// isn't TOML reads as the defaults; so does a setting with a value of the
    /// wrong type, which keeps the unknown keys.
    fn parse(text: &str) -> Self {
        let table = match toml::from_str::<toml::Table>(text) {
            Ok(table) => table,
            Err(e) => return Self { warnings: vec![Warning::invalid(text, &e)], ..Self::default() },
        };
        let settings = Self::keys();
        let mut warnings: Vec<Warning> = table
            .keys()
            .filter(|key| !settings.contains(key))
            .map(|key| Warning::UnknownKey { key: key.clone(), suggestion: closest(key, &settings).cloned() })
            .collect();
        // Parsed from the text rather than the table, so the error has a span.
        match toml::from_str::<Self>(text) {
            Ok(cfg) => Self { warnings, ..cfg },
            Err(e) => {
                warnings.push(Warning::invalid(text, &e));
                Self { warnings, ..Self::default() }
            }
        }
    }

    /// The keys the config file takes.
    fn keys() -> Vec<String> {
        toml::Table::try_from(Self::default())
            .expect("every setting serializes to TOML")
            .into_iter()
            .map(|(key, _)| key)
            .collect()
    }

    /// Runs to request for a repo: the deeper read for the scoped one.
    pub fn runs_for(&self, full_name: &str, scoped: Option<&str>) -> u32 {
        if scoped == Some(full_name) {
            self.scoped_runs.clamp(self.runs_per_repo, 100)
        } else {
            self.runs_per_repo
        }
    }

    pub fn keep_repo(&self, full_name: &str) -> bool {
        if self.exclude.iter().any(|e| full_name.contains(e)) {
            return false;
        }
        if self.include.is_empty() {
            return true;
        }
        self.include.iter().any(|i| full_name.contains(i))
    }
}

/// The setting within edit distance 2 of `key`, the nearest if several are.
fn closest<'a>(key: &str, settings: &'a [String]) -> Option<&'a String> {
    settings
        .iter()
        .map(|setting| (edit_distance(key, setting), setting))
        .filter(|&(distance, _)| distance <= 2)
        .min_by_key(|&(distance, _)| distance)
        .map(|(_, setting)| setting)
}

/// Levenshtein distance: the fewest single-character insertions, deletions and
/// substitutions that turn `a` into `b`.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    // `row[j]`: the distance from the part of `a` read so far to `b[..j]`.
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if ca == cb { diagonal } else { 1 + diagonal.min(above).min(row[j]) };
            diagonal = above;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const EXAMPLE: &str = include_str!("../config.example.toml");

    fn suggestions(cfg: &Config) -> BTreeSet<(&str, Option<&str>)> {
        cfg.warnings
            .iter()
            .filter_map(|w| match w {
                Warning::UnknownKey { key, suggestion } => Some((key.as_str(), suggestion.as_deref())),
                Warning::Invalid { .. } => None,
            })
            .collect()
    }

    fn unknown(key: &str, suggestion: Option<&str>) -> Warning {
        Warning::UnknownKey { key: key.into(), suggestion: suggestion.map(Into::into) }
    }

    /// A new setting or a changed default fails here until the example shows it.
    #[test]
    fn example_shows_every_setting_at_its_default() {
        let example: toml::Table = toml::from_str(EXAMPLE).expect("the example is TOML");
        let defaults = toml::Table::try_from(Config::default()).expect("the default serializes");
        let example_keys: BTreeSet<&String> = example.keys().collect();
        let setting_keys: BTreeSet<&String> = defaults.keys().collect();
        assert_eq!(example_keys, setting_keys, "the example lists every setting, and only those");
        for (key, default) in &defaults {
            assert_eq!(&example[key], default, "the example shows {key}'s default");
        }
    }

    #[test]
    fn example_loads_without_warnings() {
        assert_eq!(Config::parse(EXAMPLE).warnings, []);
    }

    #[test]
    fn clean_file_reports_no_warnings() {
        let cfg = Config::parse("refresh_secs = 30\nlayout = \"wide\"\n");
        assert_eq!(cfg.refresh_secs, 30);
        assert_eq!(cfg.layout, Layout::Wide);
        assert_eq!(cfg.warnings, []);
    }

    #[test]
    fn unknown_key_is_reported_and_the_rest_still_apply() {
        let cfg = Config::parse("concurrency = 4\nwallpaper = \"sea\"\nlayout = \"compact\"\n");
        assert_eq!(cfg.concurrency, 4);
        assert_eq!(cfg.layout, Layout::Compact);
        assert_eq!(cfg.warnings, [unknown("wallpaper", None)]);
        assert_eq!(cfg.warnings[0].to_string(), "config.toml: unknown key 'wallpaper' ignored");
    }

    #[test]
    fn near_miss_suggests_the_setting() {
        let cfg = Config::parse("concurreny = 3\nrefresh_sec = 30\nRefresh-Secs = 30\nbel = false\n");
        assert_eq!(
            suggestions(&cfg),
            BTreeSet::from([
                ("Refresh-Secs", None),
                ("bel", Some("bell")),
                ("concurreny", Some("concurrency")),
                ("refresh_sec", Some("refresh_secs")),
            ])
        );
        assert!(cfg.warnings.contains(&unknown("concurreny", Some("concurrency"))));
        assert_eq!(
            unknown("concurreny", Some("concurrency")).to_string(),
            "config.toml: unknown key 'concurreny' ignored, did you mean 'concurrency'?"
        );
        assert_eq!(cfg.concurrency, Config::default().concurrency, "a misspelled key sets nothing");
    }

    #[test]
    fn wrong_type_reads_as_defaults_and_reports_both() {
        let cfg = Config::parse("concurrency = 4\nrefresh_secs = \"30\"\nconcurreny = 3\n");
        assert_eq!(cfg.refresh_secs, Config::default().refresh_secs);
        assert_eq!(cfg.concurrency, Config::default().concurrency);
        assert_eq!(suggestions(&cfg), BTreeSet::from([("concurreny", Some("concurrency"))]));
        let invalid: Vec<String> = cfg
            .warnings
            .iter()
            .filter(|w| matches!(w, Warning::Invalid { .. }))
            .map(|w| w.to_string())
            .collect();
        assert_eq!(invalid.len(), 1);
        assert!(invalid[0].starts_with("config.toml:2: "), "{}", invalid[0]);
        assert!(invalid[0].ends_with("; using the defaults"), "{}", invalid[0]);
    }

    #[test]
    fn text_that_is_not_toml_reads_as_defaults_and_reports_the_line() {
        let cfg = Config::parse("refresh_secs = 30\nlayout = \n");
        assert_eq!(cfg.refresh_secs, Config::default().refresh_secs);
        assert_eq!(cfg.warnings.len(), 1);
        let shown = cfg.warnings[0].to_string();
        assert!(shown.starts_with("config.toml:2: "), "{shown}");
        assert!(!shown.contains('\n'), "one line in the errors list: {shown}");
    }

    #[test]
    fn edit_distance_counts_single_character_edits() {
        assert_eq!(edit_distance("", "bell"), 4);
        assert_eq!(edit_distance("bell", "bell"), 0);
        assert_eq!(edit_distance("sidebar", "sidbear"), 2);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
    }
}
