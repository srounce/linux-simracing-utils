# Translating lsu

`lsu.pot` is the template. It holds every English message of `lsu`, `lsu-tui` and `lsu-gui`. A translation is a gettext `.po` file named after its language code, such as `de.po` or `pt_BR.po`. A PO editor or a text editor will do.

## Starting a language

1. Copy `lsu.pot` to `<lang>.po` in this directory.
2. In the header at the top, set `Language` to the code and `Plural-Forms` to the rule of the language. For German the rule is `nplurals=2; plural=(n != 1);`. A file that still has the rule of the template is rejected.
3. Fill in each `msgstr`. A message with an empty `msgstr`, or one marked `#, fuzzy`, is shown in English.
4. Open a pull request with the file. It is compiled into the programs, and the build fails if the file has an error.

A user whose locale is `de_AT` gets `de_AT.po` if it exists, otherwise `de.po`.

## Reading an entry

- `#.` lines are notes from the developers to you. `#:` lines name the source files that use the message.
- `msgctxt` is the context. It says where a short text is used, such as `"button"`, `"heading"` or `"key hint"`, so that the same English word can have a different translation in each place. Leave the `msgctxt` line as it is.
- `{name}` is a placeholder, which the program replaces with a value. Keep its name. You can put placeholders in another order, repeat one or leave one out. A placeholder that the `msgid` does not have is an error. In a message that has placeholders, write `{{` and `}}` for a brace.
- An entry with `msgid_plural` needs one `msgstr[n]` for each form of your `Plural-Forms` rule. A form can use the placeholders of both the `msgid` and the `msgid_plural`.
- An entry whose `msgid` is no longer in the template is ignored.

## Special entries

- `msgctxt "language name"`, `msgid "English"`: the name of your language in that language, such as `Deutsch`. `lsu-tui` and `lsu-gui` list the language under this name.
- `msgctxt "answer letter"`, `msgid "y"` and `msgid "n"`: the keys that answer yes and no to a question, shown in hints such as `[y/N]`. One lowercase letter each. `y` and `n` always work as well.
- `msgctxt "select letter"`, `msgid "a"` and `msgid "n"`: the keys that select every item or no item of a list in `lsu`. One lowercase letter each. `a` and `n` always work as well.
- `msgctxt "help"`: the text of `--help`. The program adds a colon after the headings `Commands`, `Arguments` and `Options`.
- `msgctxt "value name"`: the word that stands for a value in a usage line, such as `DIR` in `--target-dir <DIR>`. Write it in capitals and without spaces. Where a help text names the value, as in `Use the portable install in DIR`, use the same word there.

## Trying a file without building

Put the file in `~/.config/linux-simracing-utils/po/`, or under `$XDG_CONFIG_HOME` if that is set, and name the language in `LSU_LANG`:

```bash
mkdir -p ~/.config/linux-simracing-utils/po
cp de.po ~/.config/linux-simracing-utils/po/
LSU_LANG=de lsu plugin list
```

The file replaces the compiled-in translation of that language. The two are not merged. If the file has an error, the program ignores it and prints one line on stderr that names the file and the error.

## What is not translated

- Text that comes from plugins.
- What other programs read: settings files, launcher commands and the names of the Wine channels.
- In the output of `--help`: the names of commands, options and environment variables, `[OPTIONS]` in a usage line, and the line and the help of the `help` command.
- The error for a command line that cannot be read, such as `error: unexpected argument`, and the word `Usage:` under it.

## Updating the template

After a change to the messages in the code, run this and commit the result:

```bash
scripts/update-pot.sh
```

The script uses `xtr` from `PATH`. Without it, it builds `xtr` with `nix run .#xtr`.

`nix flake check` fails while `lsu.pot` is out of date. A `//` comment directly above the line of a `tr!` call is copied into the template as a `#.` note, so write those for translators.
