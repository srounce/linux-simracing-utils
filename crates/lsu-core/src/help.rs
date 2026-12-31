//! The `--help` of the programs in the user's language. A program writes its
//! own help texts with [`tr!`](crate::tr) in its clap attributes, and
//! [`command`] translates the text that clap adds to them.

use clap::builder::Styles;
use clap::{Arg, ArgAction, Command, CommandFactory, FromArgMatches};

use crate::tr;

/// Parses the command line as `clap::Parser::parse` does, with [`command`].
pub fn parse<T: CommandFactory + FromArgMatches>() -> T {
    let mut matches = command::<T>().get_matches();
    T::from_arg_matches_mut(&mut matches)
        .unwrap_or_else(|err| err.format(&mut command::<T>()).exit())
}

/// The command of `T` with clap's headings and its help and version flags
/// translated. The `help` subcommand is clap's own and stays English.
pub fn command<T: CommandFactory>() -> Command {
    let command = T::command();
    let styles = command.get_styles().clone();
    translated(command, &styles)
}

/// What `--target-dir` does, in every program.
pub fn target_dir() -> &'static str {
    // DIR is the value of the option, translated as the value name "DIR".
    tr!("help" => "Use the portable install in DIR. Default: the XDG directories, or ~/linux-simracing-utils if only that contains an install")
}

/// What `--plugin-index` does in the programs that have no subcommands.
pub fn plugin_index() -> &'static str {
    tr!("help" => "Read the plugin list from this file instead of downloading it")
}

/// The value name of an option that takes a directory.
pub fn dir() -> &'static str {
    // Stands for the directory given to an option, as in --target-dir <DIR>. Help texts refer to it by this word.
    tr!("value name" => "DIR")
}

/// The value name of an option that takes a file.
pub fn file() -> &'static str {
    // Stands for the file given to an option, as in --plugin-index <FILE>. Help texts refer to it by this word.
    tr!("value name" => "FILE")
}

fn options() -> &'static str {
    // The heading over the options in --help. A colon is added after it.
    tr!("help" => "Options")
}

fn translated(command: Command, styles: &Styles) -> Command {
    let usage = styles.get_usage();
    // The heading before the usage line in --help.
    let heading = tr!("help" => "Usage:");
    // clap's default template, which words this heading itself.
    let template = format!(
        "{{before-help}}{{about-with-newline}}\n{usage}{heading}{usage:#} {{usage}}\n\n{{all-args}}{{after-help}}"
    );
    let has_version = command.get_version().is_some() || command.get_long_version().is_some();

    // Under a heading of their own, arguments are listed by display order.
    let mut position = 0usize;
    let headed = |arg: Arg| {
        if arg.get_help_heading().is_some() {
            arg
        } else if arg.is_positional() {
            position += 1;
            // The heading over the arguments in --help. A colon is added after it.
            arg.help_heading(tr!("help" => "Arguments"))
                .display_order(position)
        } else {
            arg.help_heading(options())
        }
    };
    // After the options of the command, as clap's own flags are.
    let last = |arg: Arg| arg.help_heading(options()).display_order(999);

    let mut command = command
        .help_template(template)
        // The heading over the subcommands in --help. A colon is added after it.
        .subcommand_help_heading(tr!("help" => "Commands"))
        // Stands for the subcommand in a usage line, as in lsu [OPTIONS] <COMMAND>.
        .subcommand_value_name(tr!("value name" => "COMMAND"))
        .mut_args(headed)
        .disable_help_flag(true)
        .arg(last(
            Arg::new("help")
                .short('h')
                .long("help")
                .action(ArgAction::Help)
                .help(tr!("help" => "Print help")),
        ));
    if has_version {
        command = command.disable_version_flag(true).arg(last(
            Arg::new("version")
                .short('V')
                .long("version")
                .action(ArgAction::Version)
                .help(tr!("help" => "Print version")),
        ));
    }
    command.mut_subcommands(|sub| translated(sub, styles))
}

/// What the tests of a program check its help with.
#[cfg(any(test, feature = "pseudo"))]
pub mod testing {
    use std::collections::BTreeSet;
    use std::path::Path;

    use clap::error::ErrorKind;
    use clap::Command;

    fn marked(text: &str) -> bool {
        text.starts_with('«') && text.ends_with('»')
    }

    /// The texts in the help of `command` and its subcommands that did not
    /// come from `tr!`, when called with a command made in the pseudo
    /// language. The arguments named in `fixed` keep the value name clap gives them.
    pub fn unmarked(command: &Command, fixed: &[&str]) -> Vec<String> {
        let mut found = Vec::new();
        collect(command, command.get_name(), fixed, &mut found);
        found
    }

    fn collect(command: &Command, path: &str, fixed: &[&str], found: &mut Vec<String>) {
        let mut check = |what: &str, text: Option<String>, needed: bool| match text {
            Some(text) if !marked(&text) => found.push(format!("{path}: {what} {text:?}")),
            None if needed => found.push(format!("{path}: no {what}")),
            _ => {}
        };
        let text = |text: Option<&clap::builder::StyledStr>| text.map(ToString::to_string);
        let word = |word: Option<&str>| word.map(str::to_owned);

        check("about", text(command.get_about()), !command.is_hide_set());
        check("long about", text(command.get_long_about()), false);
        check("before help", text(command.get_before_help()), false);
        check(
            "before long help",
            text(command.get_before_long_help()),
            false,
        );
        check("after help", text(command.get_after_help()), false);
        check(
            "after long help",
            text(command.get_after_long_help()),
            false,
        );
        check(
            "subcommand heading",
            word(command.get_subcommand_help_heading()),
            true,
        );
        check(
            "subcommand value name",
            word(command.get_subcommand_value_name()),
            true,
        );
        for arg in command.get_arguments() {
            let id = arg.get_id().as_str();
            let shown = !arg.is_hide_set();
            check(&format!("help of {id}"), text(arg.get_help()), shown);
            check(
                &format!("long help of {id}"),
                text(arg.get_long_help()),
                false,
            );
            check(
                &format!("heading of {id}"),
                word(arg.get_help_heading()),
                shown,
            );
            if !arg.get_action().takes_values() || fixed.contains(&id) {
                continue;
            }
            let names = arg.get_value_names().unwrap_or_default();
            check(&format!("value name of {id}"), None, names.is_empty());
            for name in names {
                check(
                    &format!("value name of {id}"),
                    Some(name.to_string()),
                    false,
                );
            }
        }
        for sub in command.get_subcommands() {
            let path = format!("{path} {}", sub.get_name());
            collect(sub, &path, fixed, found);
        }
    }

    /// The words that reach each command of the tree, the program's name first.
    fn paths(command: &Command, to: &[String], all: &mut Vec<(Vec<String>, bool)>) {
        let mut path = to.to_vec();
        path.push(command.get_name().to_owned());
        for sub in command.get_subcommands() {
            paths(sub, &path, all);
        }
        all.push((path, command.has_subcommands()));
    }

    /// The help that `args` print. The value of an environment variable,
    /// which clap shows, is left out.
    fn printed(command: &Command, args: &[String]) -> String {
        let result = command.clone().try_get_matches_from(args);
        let err = result.expect_err("help ends the parse");
        assert_eq!(err.kind(), ErrorKind::DisplayHelp, "{args:?}");
        let mut text = err.render().to_string();
        for name in command.get_arguments().filter_map(|arg| arg.get_env()) {
            if let Some(value) = std::env::var_os(name) {
                let (name, value) = (name.to_string_lossy(), value.to_string_lossy());
                text = text.replace(&format!("{name}={value}]"), &format!("{name}=]"));
            }
        }
        text
    }

    /// Fails unless every command of the tree prints the help that `dir` has
    /// for it, in `lsu_plugin_add.txt` for `lsu plugin add`, and `dir` has no
    /// other file. With `UPDATE_HELP=1` the files are written instead.
    pub fn assert_snapshots(command: &Command, dir: &Path) {
        let update = std::env::var_os("UPDATE_HELP").is_some_and(|value| value == "1");
        let mut all = Vec::new();
        paths(command, &[], &mut all);
        let mut wrong = Vec::new();
        let mut names = BTreeSet::new();
        let mut compare = |name: String, text: &str| {
            let file = dir.join(&name);
            if update {
                std::fs::create_dir_all(dir).unwrap();
                std::fs::write(&file, text).unwrap();
            } else if std::fs::read_to_string(&file).ok().as_deref() != Some(text) {
                wrong.push(format!("{name} is not this help:\n{text}"));
            }
            names.insert(name);
        };
        let with = |path: &[String], more: &[&str]| -> Vec<String> {
            let more = more.iter().map(|word| (*word).to_owned());
            path.iter().cloned().chain(more).collect()
        };

        for (path, has_subcommands) in &all {
            let help = printed(command, &with(path, &["--help"]));
            // clap words its help flag for the two, which `help::command` does not.
            let short = printed(command, &with(path, &["-h"]));
            assert_eq!(short, help, "-h and --help of {path:?} differ");
            if path.len() > 1 {
                let mut asked = with(&path[..1], &["help"]);
                asked.extend_from_slice(&path[1..]);
                let asked = printed(command, &asked);
                assert_eq!(asked, help, "the help subcommand for {path:?}");
            }
            compare(format!("{}.txt", path.join("_")), &help);
            if *has_subcommands {
                let help = printed(command, &with(path, &["help", "help"]));
                compare(format!("{}_help.txt", path.join("_")), &help);
            }
        }

        let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
        for file in files.map(|file| file.file_name().to_string_lossy().into_owned()) {
            if !names.contains(&file) {
                wrong.push(format!("{file} is the help of no command"));
            }
        }
        assert!(
            wrong.is_empty(),
            "{}\n\nIf the change is meant, run the test again with UPDATE_HELP=1.",
            wrong.join("\n")
        );
    }
}

#[cfg(test)]
mod tests {
    use clap::{Arg, Command};

    use super::testing::unmarked;
    use super::translated;
    use crate::i18n::pseudo;

    fn sample(about: &'static str) -> Command {
        Command::new("sample")
            .about(about)
            .version("1")
            .arg(Arg::new("file").help("Plain"))
            .arg(
                Arg::new("dir")
                    .long("dir")
                    .value_name("«DIR»")
                    .help("«Marked»"),
            )
            .subcommand(Command::new("sub"))
            .subcommand(Command::new("hidden").hide(true))
    }

    #[test]
    fn text_that_did_not_come_from_tr_is_found() {
        let found = pseudo::with(|| {
            let command = translated(sample("«About»"), &Default::default());
            unmarked(&command, &[])
        });
        assert_eq!(
            found,
            [
                "sample: help of file \"Plain\"",
                "sample: no value name of file",
                "sample sub: no about",
            ]
        );
    }

    #[test]
    fn what_clap_adds_is_translated() {
        let help = pseudo::with(|| {
            let mut command = translated(sample("«About»"), &Default::default());
            command.render_help().to_string()
        });
        for text in [
            "«Usage:» sample",
            "[«COMMAND»]",
            "«Commands»:",
            "«Arguments»:",
            "«Options»:",
            "«Print help»",
            "«Print version»",
        ] {
            assert!(help.contains(text), "{text} is not in:\n{help}");
        }
    }
}
