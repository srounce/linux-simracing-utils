# linux-simracing-utils

`lsu` installs and runs [SimHub](https://www.simhubdash.com/), [CrewChief](https://thecrewchief.org/), MOZA Pit House and Richard Burns Rally (RSF) on Linux. It installs its own Wine build ([sangria](https://github.com/srounce/wine)), a dedicated Wine prefix and [Winecarte](https://github.com/srounce/winecarte), which bridges game telemetry into that prefix so SimHub and CrewChief can read it from Linux-native and Proton games.

Supported games include Assetto Corsa, Assetto Corsa Competizione, Assetto Corsa Evo, Assetto Corsa Rally, rFactor 2, Automobilista 2, Project Cars 2, Le Mans Ultimate, American and Euro Truck Simulator 2 and TML Bus Simulator.

## Requirements

- x86_64 Linux
- `curl`
- `sha256sum`, required by winetricks
- `git`, only for plugins hosted somewhere other than GitHub

No system Wine, winetricks or cabextract is needed. `lsu` installs its own copy of each.

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/srounce/linux-simracing-utils/master/install.sh | bash
```

This downloads `lsu`, `lsu-tui` and `lsu-gui` to `~/.local/bin`, checks them against the release's `SHA256SUMS` and runs `lsu install`. If `lsu-gui` cannot start on the system, the script prints the reason and installs only the other two. The script requires a tagged release, and none has been published yet. Until then, build from source or use the flake.

With nix:

```bash
nix run github:srounce/linux-simracing-utils -- install
```

From source, with nix providing the toolchain:

```bash
git clone https://github.com/srounce/linux-simracing-utils
cd linux-simracing-utils
nix develop -c cargo build --release
./target/release/lsu install
```

Both methods provide `lsu` and `lsu-tui`. For `lsu-gui` see [below](#lsu-gui-experimental).

`lsu install` sets up Wine, winetricks, the Wine prefix and Winecarte. It prompts for the Wine channel (see [Wine channel](#wine-channel)). Programs are added afterwards:

```bash
lsu plugin list
lsu plugin add simhub
lsu plugin add crewchief
```

## lsu-tui

```bash
lsu-tui
```

`lsu-tui` provides the commands below as full-screen menus: the install, the plugin list with add, update, remove and plugin actions, the app list, and under Tools the Wine programs, wineserver, hidraw devices, launcher repair, migration and self-update. It is keyboard only. The bottom line shows the keys for the current screen and `?` lists all keys. While a job runs, `s` stops it after confirmation, and `lsu-tui` keeps running. Colours follow the terminal's capabilities, and `NO_COLOR=1` disables them.

It requires a terminal and the `lsu` program in the same directory or on `PATH`, because launchers and plugins call `lsu`. It accepts `--target-dir` and `--plugin-index` like `lsu`. For scripts, use `lsu`.

## lsu-gui (experimental)

```bash
nix run .#lsu-gui
```

`lsu-gui` provides the same commands in a desktop window, built with [Slint](https://slint.dev). It is a prototype. From a checkout without the flake package, `nix develop -c cargo run -p lsu-gui` builds and starts it. Like `lsu-tui` it requires `lsu` in the same directory or on `PATH`, and accepts `--target-dir` and `--plugin-index`. The Apps page starts the programs in the Wine prefix.

The `lsu-gui` in releases requires glibc 2.35 or newer, fontconfig, libxkbcommon and the client libraries of Wayland (libwayland-client) or X11 (libX11, libxcb, libXcursor, libXi, libxkbcommon-x11).

## Using the programs

Installed programs appear in the application menu. Their launchers call `lsu run`, which starts the program in the Wine prefix together with winehub. Winehub detects running games and maps their telemetry into the Wine prefix, and stops when the last program in the Wine prefix exits.

`lsu app list` and `lsu app run <name>` start the same programs from a terminal, and `lsu-tui` lists them under Apps. Apps are the shortcuts in the Start Menu and Desktop directories of the Wine prefix, without the uninstallers. Wine prefixes share the desktop directory, so a desktop shortcut is listed only if the program is in this prefix. `lsu` reads the shortcut and starts the program directly in the shortcut's working directory. The exit status is that of the program, and extra arguments are passed to it.

Games require no setup. Launch them from Steam as normal. If a game's launch options still contain `winecarte-run %command%`, it can be removed.

## Commands

```bash
lsu install                      # install or update Wine, the Wine prefix and Winecarte, then update installed plugins
lsu plugin list                  # list available and installed plugins
lsu plugin add <id|source>       # download a plugin and run its install step
lsu plugin update [id...]        # download again and rerun the install step, all plugins if none is given
lsu plugin remove <id>           # run the plugin's remove step, then remove the plugin
lsu do <id> [action] [args]      # status, fixup or an action the plugin declares. Lists the actions if none is given
lsu app list                     # the programs that have a shortcut in the Wine prefix, one name per line
lsu app run <name> [args]        # start an app with winehub. A unique prefix of the name is enough
lsu run <program> [args]         # start a Windows program in the Wine prefix with winehub
lsu wine <args>                  # the bundled Wine in the Wine prefix, without winehub: lsu wine winecfg
lsu wineserver <args>            # the bundled wineserver: lsu wineserver -k stops all programs in the Wine prefix
lsu winetricks <args>            # the bundled winetricks with the bundled Wine: lsu winetricks list-installed
lsu hidraw add <vid> <pid>       # expose a USB device to Wine through hidraw instead of SDL
lsu hidraw remove <vid> <pid>
lsu fix launchers                # write missing launchers and repoint all of this install's launchers
lsu fix migrate                  # move a portable install into the XDG directories
lsu self-update [--check]        # update lsu, and lsu-tui and lsu-gui in the same directory, to the latest release
```

Every command accepts `--target-dir DIR` to use a portable install.

`lsu install` and a bare `lsu plugin update` skip a plugin whose installed version already matches the available one. `lsu plugin update <id>` always reruns the install step.

`lsu plugin remove` on a plugin that others depend on lists all dependent plugins, direct and indirect, and asks for confirmation to remove them. Dependent plugins are removed first, each with its own remove step. With `UNATTENDED=1` the command fails unless `--yes` is given. `--force` removes a plugin even if the remove step fails.

Unused dependencies are removed, with their remove step, after every remove, update and install. `lsu plugin add <id>` on a dependency marks it as added by you, and it is then not removed as unused.

`lsu hidraw` takes 4-digit hex IDs with or without `0x`, as `lsusb` prints them. The change takes effect when wineserver next starts. If wineserver is running, `lsu` asks before restarting it. With `NO_RESTART=1` it is never restarted.

`lsu self-update` fails if `lsu` is in the nix store or in a directory that is not writable.

### Plugin sources

`lsu plugin add` accepts a plugin id from `lsu plugin list` or a plugin source:

```bash
lsu plugin add https://example.org/group/some-plugin#v2    # git URL, with an optional branch or tag
lsu plugin add https://example.org/some-plugin.tar.gz      # .tar.gz, .tgz, .tar.xz or .zip, by URL or path
lsu plugin add /path/to/plugin                             # a directory, copied
lsu plugin add --link /path/to/plugin                      # a directory, symlinked
```

Plugin code runs as your user, so `lsu` asks for confirmation before adding a source that is not in the plugin list. `--yes` skips the confirmation and is required with `UNATTENDED=1`.

`lsu plugin update <id>#<ref>` switches a plugin from a git repository to another branch or tag.

### Launchers

Launchers start the bundled Wine through `lsu run`. Wine's own launcher writer is disabled in the Wine prefix, because its launchers would start whichever `wine` is first on `PATH`.

When a program saves a new shortcut, for example during an update, the launcher is written after all programs in the Wine prefix have exited. `lsu fix launchers` writes launchers immediately. It also repairs launchers after `lsu` or a portable install directory has been moved.

## File locations

By default an install uses the XDG directories:

```
~/.local/share/linux-simracing-utils/    bin/, var/ (Wine), pfx/ (the Wine prefix), plugins/
~/.local/state/linux-simracing-utils/    logs
~/.config/linux-simracing-utils/lsu.conf settings
```

`XDG_DATA_HOME`, `XDG_STATE_HOME` and `XDG_CONFIG_HOME` are honoured.

With `--target-dir DIR` or `TARGET_DIR`, the install is portable: a single directory containing `bin/`, `var/` (with `lsu.conf`), `pfx/`, `plugins/` and `log/`. Launchers of a portable install pass the directory to `lsu`. Launchers of any install call `lsu` by absolute path if it is not on `PATH`.

`~/linux-simracing-utils` is used without `--target-dir` only if it contains the sole install.

### Coming from install.sh

An install made by the old `install.sh` is a portable install in `~/linux-simracing-utils`, and `lsu` uses it in place as long as the XDG directories contain no install. The first `lsu install` detects the programs already in the Wine prefix and records their plugins, repoints the launchers to `lsu run` and removes the old helper scripts.

`lsu install` offers once to move that install into the XDG directories. `lsu fix migrate` moves it later, and `lsu --target-dir DIR fix migrate` moves any portable install. The move fails while programs are running in the Wine prefix.

## Settings

| Variable | Effect |
| --- | --- |
| `UNATTENDED=1` | No prompts. Defaults are used |
| `DEBUG=1` | Verbose Wine output |
| `TARGET_DIR` | Same as `--target-dir` |
| `NO_RESTART=1` | `lsu hidraw` never restarts a running wineserver |
| `LSU_WINE_CHANNEL` | `prerelease` or `release` |
| `LSU_WINE_VERSION` | A sangria release tag to pin, or `latest` to follow the channel |
| `LSU_WINE_REPO` | GitHub repository of the Wine releases. Default `srounce/wine` |
| `LSU_WINECARTE_VERSION` | A Winecarte release tag to pin, for this run |
| `LSU_WINECARTE_PRERELEASE=1` | Use the latest Winecarte release, prereleases included, for this run |
| `LSU_REPO`, `LSU_BRANCH` | Repository and branch of the plugin list and releases. Default `srounce/linux-simracing-utils`, `master` |
| `LSU_PLUGIN_INDEX` | Same as `--plugin-index`: read the plugin list from a local file |
| `LSU_LANG` | Language code such as `de` or `en`. Default: the system locale. `lsu-tui` and `lsu-gui` save it from their Tools page |

The `LSU_WINE_*` settings are saved in `lsu.conf` and apply to later runs.

### Cancelling

Ctrl-C or Ctrl-D at any prompt cancels the job. `lsu` prints `Cancelled.` and exits with status 130. A plugin waiting for the answer is terminated. Answering no to the confirmation of an add, a removal or a move cancels the job in the same way. In `lsu-tui`, Escape cancels a prompt and Enter accepts the default. When piped input ends, prompts use their defaults.

### Wine channel

`lsu install` prompts for the channel, with the last choice as the default:

- **prerelease** (default): the latest build, prereleases included.
- **release**: full releases only.

`lsu` asks before downgrading to an older Wine, because the Wine prefix may not work with it.

```bash
LSU_WINE_CHANNEL=release lsu install
LSU_WINE_VERSION=sangria-11.18-pre3 lsu install
LSU_WINE_VERSION=latest lsu install
```

## NixOS

The Wine release is a generic build. On NixOS `lsu` downloads its libraries, glibc and patchelf from a pinned nixpkgs revision, then patches Wine's executables and Unix-side modules to load them. This requires `nix` with network access during `lsu install`. No nix-ld or system Wine is used.

## Writing a plugin

A plugin is a directory with a `plugin.toml` and the program set as `exec`, in any language. `lsu` runs the program with a verb (`status`, `install`, `fixup`, `remove`, or an action the manifest declares) and talks to it over a JSON protocol.

[`plugins/example/`](plugins/example/) is a working template, and the header of `example.sh` documents the contract. Bash plugins use the [lsu-bash library](https://github.com/SimRacingOnLinux/lsu-lib-bash).

```bash
cp -r plugins/example ~/my-plugin        # then change id in its plugin.toml
lsu plugin add --link ~/my-plugin
lsu do <id> status
```

`plugin.toml` fields beyond `id`, `name`, `description` and `exec`:

- `kind`: `"program"` (the default) installs a program into the Wine prefix. `"library"` is code for other plugins. A library has no steps, and several versions can be installed side by side.
- `depends`: plugins to install first. An id refers to a plugin in the plugin list. A source, such as `"https://github.com/SimRacingOnLinux/lsu-lib-bash#v1"`, refers to that exact version. `lsu helper dep <id>` prints the directory of the dependency at the version given in the calling plugin's `plugin.toml`.
- `min_wine`: the minimum Wine version.
- `[actions.<name>]`: additional actions, run as `lsu do <id> <name>`.

`lsu` tells plugins with the same id apart by their origin. The full name is `<id>@<origin>#<ref>`, for example `simhub@github.com/SimRacingOnLinux/lsu-plugin-simhub#v1`. The short id works wherever it is unambiguous.

To publish a plugin, open a pull request that adds a line to [`plugins/index`](plugins/index).

## Translating

[`po/README.md`](po/README.md) says how to translate `lsu` into another language.

## Troubleshooting

If telemetry stops after an update, run `lsu install` to repair the launchers.

Logs are in `log/` of a portable install, or in `~/.local/state/linux-simracing-utils/`: `install.log`, `prefix_setup.log`, `winehub.log`, `launchers.log` and the plugin logs. `DEBUG=1` adds Wine debug output.

## Related projects

[SimHub_on_Linux](https://github.com/srlemke/SimHub_on_Linux) by [@srlemke](https://github.com/srlemke) provided the initial inspiration for this project and was a helpful reference.
