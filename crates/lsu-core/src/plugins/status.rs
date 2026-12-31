//! What the plugin list and the summary say about a plugin, as data. All of
//! its wording is here, so that no front end reads meaning out of text.

use crate::frontend::Level;
use crate::{text, tr};

/// The state of one line of the plugin list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    NotInstalled,
    /// Installed, with nothing known about what is available.
    Installed {
        version: String,
    },
    UpToDate {
        version: String,
    },
    UpdateAvailable {
        installed: String,
        available: String,
    },
    /// The plugin is added and its program reports nothing installed.
    NothingInstalled,
    /// Recorded as installed, but its fetched copy cannot be read.
    FilesMissing,
    /// A library that `plugins` need, or that the user added (`by_user`).
    LibraryInUse {
        plugins: Vec<String>,
        by_user: bool,
        origin: String,
    },
    LibraryUnused {
        origin: String,
    },
}

impl Status {
    /// The state of a plugin whose program reports these versions.
    pub fn of(installed: Option<&str>, available: Option<&str>) -> Self {
        match (installed, available) {
            (None, _) => Self::NotInstalled,
            (Some(i), None) => Self::Installed {
                version: i.to_owned(),
            },
            (Some(i), Some(a)) if i == a => Self::UpToDate {
                version: i.to_owned(),
            },
            (Some(i), Some(a)) => Self::UpdateAvailable {
                installed: i.to_owned(),
                available: a.to_owned(),
            },
        }
    }

    /// As the plugin list words it, each under the context "plugin state".
    pub fn text(&self) -> String {
        match self {
            Self::NotInstalled => tr!("plugin state" => "not installed").to_owned(),
            Self::Installed { version } => tr!("plugin state" => "{version} installed", version),
            Self::UpToDate { version } => tr!("plugin state" => "{version}, up to date", version),
            Self::UpdateAvailable {
                installed,
                available,
            } => tr!(
                "plugin state" => "{installed} installed, {available} available",
                installed,
                available
            ),
            Self::NothingInstalled => tr!("plugin state" => "added, nothing installed").to_owned(),
            Self::FilesMissing => tr!("plugin state" => "plugin files missing").to_owned(),
            Self::LibraryInUse {
                plugins,
                by_user,
                origin,
            } => {
                let ids = text::join(plugins);
                match (plugins.is_empty(), by_user) {
                    // The state of a library: the plugins it was added for,
                    // and where it was fetched from.
                    (_, false) => tr!("plugin state" => "for {ids} (from {origin})", ids, origin),
                    // The state of a library that the user added.
                    (true, true) => tr!("plugin state" => "for you (from {origin})", origin),
                    // The state of a library that plugins need and that the
                    // user added too.
                    (false, true) => {
                        tr!("plugin state" => "for {ids}, you (from {origin})", ids, origin)
                    }
                }
            }
            // The state of a library that nothing needs.
            Self::LibraryUnused { origin } => {
                tr!("plugin state" => "unused (from {origin})", origin)
            }
        }
    }
}

/// Something more the plugin list says about a plugin, after its status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tag {
    /// The branch or tag it is at.
    At(String),
    /// Where an unlisted plugin came from.
    From(String),
    Linked,
    Dependency,
}

impl Tag {
    pub fn text(&self) -> String {
        match self {
            // In brackets after the state of a plugin: its branch or tag.
            Self::At(reference) => tr!("plugin tag" => "at {reference}", reference),
            // In brackets after the state of a plugin: where it was fetched from.
            Self::From(origin) => tr!("plugin tag" => "from {origin}", origin),
            // In brackets after the state of a plugin: it is a link to a
            // folder, not a copy.
            Self::Linked => tr!("plugin tag" => "linked").to_owned(),
            // In brackets after the state of a plugin: it was installed
            // because another plugin needs it.
            Self::Dependency => tr!("plugin tag" => "dependency").to_owned(),
        }
    }
}

/// What happened to a plugin this run, for the summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Note {
    LibraryAdded,
    Cancelled,
    UpToDate(String),
    /// With the version, when the plugin reported one.
    Installed(Option<String>),
    Updated {
        from: String,
        to: String,
    },
    Reinstalled(String),
    /// The install step skipped, and this version stays.
    SkippedInstalled(String),
    Skipped,
    NoInstallStep,
    /// A requirement is not met, with the plugin's word on which.
    Unmet(Option<String>),
    Failed(Option<String>),
    NotRemoved,
    RemovedUnused,
}

impl Note {
    /// As the summary of a run words it, each under the context "plugin summary".
    pub fn text(&self) -> String {
        match self {
            Self::LibraryAdded => tr!("plugin summary" => "library added").to_owned(),
            Self::Cancelled => tr!("plugin summary" => "cancelled").to_owned(),
            Self::UpToDate(version) => Status::UpToDate {
                version: version.clone(),
            }
            .text(),
            Self::Installed(Some(version)) => {
                tr!("plugin summary" => "installed {version}", version)
            }
            Self::Installed(None) => tr!("plugin summary" => "installed").to_owned(),
            Self::Updated { from, to } => {
                tr!("plugin summary" => "updated {from} to {to}", from, to)
            }
            Self::Reinstalled(version) => tr!("plugin summary" => "reinstalled {version}", version),
            Self::SkippedInstalled(version) => {
                tr!("plugin summary" => "skipped ({version} installed)", version)
            }
            Self::Skipped => tr!("plugin summary" => "skipped").to_owned(),
            Self::NoInstallStep => tr!("plugin summary" => "added (no install step)").to_owned(),
            // The message is the plugin's own, and says why it skipped.
            Self::Unmet(Some(message)) => tr!("plugin summary" => "skipped ({message})", message),
            Self::Unmet(None) => {
                tr!("plugin summary" => "skipped (requirement not met)").to_owned()
            }
            // The message is the plugin's own, or an error, and says what failed.
            Self::Failed(Some(message)) => tr!("plugin summary" => "failed ({message})", message),
            Self::Failed(None) => tr!("plugin summary" => "failed").to_owned(),
            Self::NotRemoved => tr!("plugin summary" => "failed (not removed)").to_owned(),
            Self::RemovedUnused => tr!("plugin summary" => "removed (unused)").to_owned(),
        }
    }

    /// The error for a new plugin that this left out of the install.
    pub fn not_installed(&self, name: &str) -> String {
        // The states not named here leave the plugin installed.
        match self {
            Self::Skipped => tr!("{name} was not installed: skipped", name),
            Self::Unmet(Some(message)) => {
                tr!(
                    "{name} was not installed: skipped ({message})",
                    name,
                    message
                )
            }
            Self::Unmet(None) => {
                tr!(
                    "{name} was not installed: skipped (requirement not met)",
                    name
                )
            }
            Self::Failed(Some(message)) => {
                tr!(
                    "{name} was not installed: failed ({message})",
                    name,
                    message
                )
            }
            Self::Failed(None) => tr!("{name} was not installed: failed", name),
            _ => tr!("{name} was not installed.", name),
        }
    }

    pub fn level(&self) -> Level {
        match self {
            Self::Failed(_) | Self::NotRemoved => Level::Error,
            Self::SkippedInstalled(_) | Self::Skipped | Self::Unmet(_) => Level::Warn,
            _ => Level::Success,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> String {
        text.to_owned()
    }

    #[test]
    fn status_wording() {
        let text = |installed, available| Status::of(installed, available).text();
        assert_eq!(text(None, Some("2")), "not installed");
        assert_eq!(text(Some("1"), None), "1 installed");
        assert_eq!(text(Some("1"), Some("1")), "1, up to date");
        assert_eq!(text(Some("1"), Some("2")), "1 installed, 2 available");
    }

    #[test]
    fn every_status_keeps_its_wording() {
        let library = |plugins: &[&str], by_user| Status::LibraryInUse {
            plugins: plugins.iter().map(|p| s(p)).collect(),
            by_user,
            origin: s("example.org/lib"),
        };
        let cases = [
            (Status::NotInstalled, "not installed"),
            (Status::Installed { version: s("1.2") }, "1.2 installed"),
            (Status::UpToDate { version: s("1.2") }, "1.2, up to date"),
            (
                Status::UpdateAvailable {
                    installed: s("1.2"),
                    available: s("1.3"),
                },
                "1.2 installed, 1.3 available",
            ),
            (Status::NothingInstalled, "added, nothing installed"),
            (Status::FilesMissing, "plugin files missing"),
            (library(&["a"], false), "for a (from example.org/lib)"),
            (
                library(&["a", "b"], false),
                "for a, b (from example.org/lib)",
            ),
            (
                library(&["a", "b"], true),
                "for a, b, you (from example.org/lib)",
            ),
            (library(&[], true), "for you (from example.org/lib)"),
            (
                Status::LibraryUnused {
                    origin: s("example.org/lib"),
                },
                "unused (from example.org/lib)",
            ),
        ];
        for (status, text) in cases {
            assert_eq!(status.text(), text);
        }
    }

    #[test]
    fn every_tag_keeps_its_wording() {
        assert_eq!(Tag::At(s("v2")).text(), "at v2");
        assert_eq!(Tag::From(s("example.org/a")).text(), "from example.org/a");
        assert_eq!(Tag::Linked.text(), "linked");
        assert_eq!(Tag::Dependency.text(), "dependency");
    }

    #[test]
    fn a_plugin_left_out_says_why_in_one_sentence() {
        let cases = [
            (Note::Skipped, "App was not installed: skipped"),
            (
                Note::Unmet(Some(s("needs x"))),
                "App was not installed: skipped (needs x)",
            ),
            (
                Note::Unmet(None),
                "App was not installed: skipped (requirement not met)",
            ),
            (
                Note::Failed(Some(s("exit 1"))),
                "App was not installed: failed (exit 1)",
            ),
            (Note::Failed(None), "App was not installed: failed"),
        ];
        for (note, text) in cases {
            // The same words as the summary row, after the same lead.
            assert_eq!(text, format!("App was not installed: {}", note.text()));
            assert_eq!(note.not_installed("App"), text);
        }
    }

    #[test]
    fn every_note_keeps_its_wording_and_level() {
        let cases = [
            (Note::LibraryAdded, "library added", Level::Success),
            (Note::Cancelled, "cancelled", Level::Success),
            (Note::UpToDate(s("1")), "1, up to date", Level::Success),
            (Note::Installed(Some(s("2"))), "installed 2", Level::Success),
            (Note::Installed(None), "installed", Level::Success),
            (
                Note::Updated {
                    from: s("1"),
                    to: s("2"),
                },
                "updated 1 to 2",
                Level::Success,
            ),
            (Note::Reinstalled(s("1")), "reinstalled 1", Level::Success),
            (
                Note::SkippedInstalled(s("1")),
                "skipped (1 installed)",
                Level::Warn,
            ),
            (Note::Skipped, "skipped", Level::Warn),
            (
                Note::NoInstallStep,
                "added (no install step)",
                Level::Success,
            ),
            (
                Note::Unmet(Some(s("needs x"))),
                "skipped (needs x)",
                Level::Warn,
            ),
            (
                Note::Unmet(None),
                "skipped (requirement not met)",
                Level::Warn,
            ),
            (
                Note::Failed(Some(s("exit 1"))),
                "failed (exit 1)",
                Level::Error,
            ),
            (Note::Failed(None), "failed", Level::Error),
            (Note::NotRemoved, "failed (not removed)", Level::Error),
            (Note::RemovedUnused, "removed (unused)", Level::Success),
        ];
        for (note, text, level) in cases {
            assert_eq!(note.text(), text);
            assert_eq!(note.level(), level, "{text}");
        }
    }
}
