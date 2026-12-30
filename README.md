# linux-simracing-utils

`lsu` gets [SimHub](https://www.simhubdash.com/), [CrewChief](https://thecrewchief.org/), MOZA Pit House and Richard Burns Rally (RSF) running on Linux. It installs its own Wine build ([sangria](https://github.com/srounce/wine)), a dedicated Wine prefix and [Winecarte](https://github.com/srounce/winecarte), which bridges game telemetry into that prefix so SimHub and CrewChief can read it from Linux-native and Proton games.

Supported games include Assetto Corsa, Assetto Corsa Competizione, Assetto Corsa Evo, Assetto Corsa Rally, rFactor 2, Automobilista 2, Project Cars 2, Le Mans Ultimate, American and Euro Truck Simulator 2 and TML Bus Simulator.

## Requirements

- x86_64 Linux
- `curl`
- `sha256sum`, which winetricks uses
- `git`, only for plugins hosted somewhere other than GitHub

No system Wine, winetricks or cabextract is needed. `lsu` installs its own copy of each.

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/srounce/linux-simracing-utils/master/install.sh | bash
```

This downloads `lsu`, `lsu-tui` and `lsu-gui` to `~/.local/bin`, checks them against the release's `SHA256SUMS` and runs `lsu install`. Where `lsu-gui` cannot start it says so and installs the other two. It depends on a tagged release, and none has been published yet. Until one is, build from source or use the flake.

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

These two give you `lsu` and `lsu-tui`. For `lsu-gui` see [below](#lsu-gui-experimental).

`lsu install` sets up Wine, winetricks, the prefix and Winecarte. It asks which Wine channel to follow (see [Wine channel](#wine-channel)). Programs are added afterwards:

```bash
lsu plugin list
lsu plugin add simhub
lsu plugin add crewchief
```

## lsu-tui

```bash
lsu-tui
```

`lsu-tui` is the same thing behind full-screen menus, with no arguments to remember. Every command below is reachable from it: the install, the plugin list with add, update, remove and each plugin's actions, the apps to start, and under Tools the Wine programs, the wineserver, hidraw devices, launcher repair, migration and updating itself. It is keyboard only. The bottom line shows the keys of the screen you are on and `?` lists them all. While a job runs, `s` stops it after asking and leaves `lsu-tui` open. Colours follow what the terminal offers, and `NO_COLOR=1` turns them off.

It needs a terminal, and the `lsu` program next to it or on PATH, because launchers and plugins call `lsu`. It takes `--target-dir` and `--plugin-index` like `lsu`. For scripts, use `lsu`.

## lsu-gui (experimental)

```bash
nix run .#lsu-gui
```

`lsu-gui` is the same again as a desktop window, built with [Slint](https://slint.dev). It is a prototype. From a checkout without the flake package, `nix develop -c cargo run -p lsu-gui` builds and starts it. Like `lsu-tui` it needs `lsu` next to it or on PATH, and takes `--target-dir` and `--plugin-index`. Its Apps page starts the programs in the prefix.

The `lsu-gui` in releases needs glibc 2.35 or newer, fontconfig, libxkbcommon and the client libraries of Wayland (libwayland-client) or X11 (libX11, libxcb, libXcursor, libXi, libxkbcommon-x11).

## Using the programs

Installed programs appear in your application menu. Their launchers call `lsu run`, which starts the program in the prefix together with winehub. Winehub detects running games and maps their telemetry into the prefix, and stops when the last program in the prefix exits.

`lsu app list` and `lsu app run <name>` start the same programs from a terminal, and `lsu-tui` lists them under Apps. They are the shortcuts in the prefix's Start Menu and Desktop folders, without the uninstallers. Wine prefixes share your desktop, so a shortcut there is listed only if its program is in this prefix. `lsu` reads a shortcut and starts its program directly, in the shortcut's working directory, so the exit status is the program's and arguments you add reach it.

Games need no setup. Launch them from Steam as normal. If a game's launch options still contain `winecarte-run %command%`, you can remove it.

## Commands

```bash
lsu install                      # install or update Wine, the prefix and Winecarte, then update installed plugins
lsu plugin list                  # published plugins and what is installed
lsu plugin add <id|source>       # fetch a plugin and run its install step
lsu plugin update [id...]        # fetch again and rerun the install step, all plugins when none is named
lsu plugin remove <id>           # run the plugin's remove step, then delete the plugin
lsu do <id> [action] [args]      # status, fixup or an action the plugin declares. Lists them when none is named
lsu app list                     # the programs that have a shortcut in the prefix, one name per line
lsu app run <name> [args]        # start one of them with winehub. The start of a name is enough when only one app has it
lsu run <program> [args]         # start a Windows program in the prefix with winehub
lsu wine <args>                  # the bundled Wine in the prefix, without winehub: lsu wine winecfg
lsu wineserver <args>            # the bundled wineserver: lsu wineserver -k stops every program in the prefix
lsu winetricks <args>            # the bundled winetricks with the bundled Wine: lsu winetricks list-installed
lsu hidraw add <vid> <pid>       # expose a USB device to Wine through hidraw instead of SDL
lsu hidraw remove <vid> <pid>
lsu fix launchers                # write missing launchers and repoint all of this install's launchers
lsu fix migrate                  # move a portable install into the XDG directories
lsu self-update [--check]        # replace lsu, and lsu-tui and lsu-gui next to it, with the newest release
```

Every command takes `--target-dir DIR` to work on a portable install.

`lsu install` and a bare `lsu plugin update` skip a plugin whose installed version already matches the available one. Naming the plugin always reruns its install step.

`lsu plugin remove` on a plugin that others depend on lists every plugin that needs it, directly or through another, and asks whether to remove them all. They are removed first, each with its own remove step. With `UNATTENDED=1` it refuses unless `--yes` is given. `--force` deletes a plugin whose remove step fails.

A plugin that was installed only as a dependency is removed, with its remove step, once no installed plugin needs it. This happens after every remove, update and install. `lsu plugin add <id>` on such a plugin makes it yours, and it is then kept.

`lsu hidraw` takes 4-digit hex IDs with or without `0x`, as `lsusb` prints them. The change applies when the wineserver next starts. If one is running, `lsu` asks before restarting it, and `NO_RESTART=1` never restarts it.

`lsu self-update` refuses when `lsu` is in the nix store or in a folder you cannot write to.

### Plugin sources

`lsu plugin add` takes an id from `lsu plugin list` or a source outside that list:

```bash
lsu plugin add https://example.org/group/some-plugin#v2    # git URL, with an optional branch or tag
lsu plugin add https://example.org/some-plugin.tar.gz      # .tar.gz, .tgz, .tar.xz or .zip, by URL or path
lsu plugin add /path/to/plugin                             # a folder, copied
lsu plugin add --link /path/to/plugin                      # a folder, linked
```

A plugin runs its own code as your user, so `lsu` shows a source outside the list and asks first. `--yes` skips the question and is required with `UNATTENDED=1`.

`lsu plugin update <id>#<ref>` moves a plugin from a git repository to another branch or tag.

### Launchers

Launchers start this install's Wine through `lsu run`. Wine's own launcher writer is switched off in the prefix, because it would point them at whichever `wine` is first on `PATH`.

When a program saves a new shortcut, for example during an update, its launcher is written once every program in the prefix has closed. `lsu fix launchers` writes them straight away. It also repairs launchers after `lsu` or a portable install folder has moved.

## Where things live

When `lsu` is on `PATH`:

```
~/.local/share/linux-simracing-utils/    bin/, var/ (Wine), pfx/ (the prefix), plugins/
~/.local/state/linux-simracing-utils/    logs
~/.config/linux-simracing-utils/lsu.conf settings
```

`XDG_DATA_HOME`, `XDG_STATE_HOME` and `XDG_CONFIG_HOME` are honoured.

When `lsu` is not on `PATH`, or with `--target-dir` or `TARGET_DIR`, the install is portable: one folder holding `bin/`, `var/` (with `lsu.conf`), `pfx/`, `plugins/` and `log/`. The default folder is `~/linux-simracing-utils`, and `lsu install` asks for it. Launchers then name the folder, and `lsu` by absolute path when it is not on `PATH`.

### Coming from install.sh

An install made by the old `install.sh` is a portable install in `~/linux-simracing-utils`, and `lsu` keeps using it in place. The first `lsu install` finds the programs already in the prefix and records their plugins, repoints the launchers at `lsu run` and removes the old helper scripts.

With `lsu` on `PATH`, `lsu install` offers once to move that install into the XDG directories. `lsu fix migrate` does it later, and `lsu --target-dir DIR fix migrate` moves any portable install. It refuses while programs are running in the prefix.

## Settings

| Variable | Effect |
| --- | --- |
| `UNATTENDED=1` | No questions. Defaults are used |
| `DEBUG=1` | Verbose Wine output |
| `TARGET_DIR` | Same as `--target-dir` |
| `NO_RESTART=1` | `lsu hidraw` never restarts a running wineserver |
| `LSU_WINE_CHANNEL` | `prerelease` or `release` |
| `LSU_WINE_VERSION` | A sangria release tag to pin, or `latest` to follow the channel |
| `LSU_WINE_REPO` | GitHub repository to take Wine releases from. Default `srounce/wine` |
| `LSU_WINECARTE_VERSION` | A Winecarte release tag to pin, for this run |
| `LSU_WINECARTE_PRERELEASE=1` | Take the newest Winecarte release of any kind, for this run |
| `LSU_REPO`, `LSU_BRANCH` | Where the plugin list and releases come from. Default `srounce/linux-simracing-utils`, `master` |
| `LSU_PLUGIN_INDEX` | Same as `--plugin-index`: read the plugin list from a local file |

The `LSU_WINE_*` settings are saved in `lsu.conf` and apply to later runs.

### Cancelling

Ctrl-C or Ctrl-D at any question cancels the run. `lsu` stops there, prints `Cancelled.` and exits with status 130. A plugin that asked the question is stopped. Answering no to whether an add, a removal or a move should go ahead ends the run the same way. In `lsu-tui`, Escape cancels a question and Enter takes its default. When input is piped and runs out, questions take their defaults.

### Wine channel

`lsu install` asks which channel to follow, with your last choice as the default:

- **prerelease** (default): the newest build, prereleases included.
- **release**: full releases only.

Moving to an older Wine than the one installed asks first, because the prefix may not work with it.

```bash
LSU_WINE_CHANNEL=release lsu install
LSU_WINE_VERSION=sangria-11.18-pre3 lsu install
LSU_WINE_VERSION=latest lsu install
```

## NixOS

The Wine release is a generic build. On NixOS `lsu` fetches its libraries, glibc and patchelf from a pinned nixpkgs revision, sets the loader of Wine's executables and writes wrappers in `bin/` that add the libraries. This needs `nix` with network access during `lsu install`. No nix-ld or system Wine is used.

## Writing a plugin

A plugin is a folder with a `plugin.toml` and the program it names, in any language. `lsu` runs that program with a verb (`status`, `install`, `fixup`, `remove`, or an action the manifest declares) and talks to it over a JSON protocol.

[`plugins/example/`](plugins/example/) is a working template, and the header of `example.sh` documents the contract. Bash plugins use the [lsu-bash library](https://github.com/SimRacingOnLinux/lsu-lib-bash).

```bash
cp -r plugins/example ~/my-plugin        # then change id in its plugin.toml
lsu plugin add --link ~/my-plugin
lsu do <id> status
```

`plugin.toml` fields beyond `id`, `name`, `description` and `exec`:

- `kind`: `"program"` (the default) installs something into the prefix. `"library"` is code for other plugins. It has no steps, and several versions can be installed side by side.
- `depends`: plugins to install first. An id means a published plugin. A source, such as `"https://github.com/SimRacingOnLinux/lsu-lib-bash#v1"`, means that exact one. `lsu helper dep <id>` prints the folder of the copy the calling plugin named.
- `min_wine`: the oldest Wine it runs on.
- `[actions.<name>]`: extra things it can do, run as `lsu do <id> <name>`.

`lsu` tells plugins with the same id apart by where they came from. The full name is `<id>@<origin>#<ref>`, for example `simhub@github.com/SimRacingOnLinux/lsu-plugin-simhub#v1`. The short id works wherever it is unambiguous.

To publish a plugin, open a pull request that adds a line to [`plugins/index`](plugins/index).

## Troubleshooting

Not receiving telemetry after an update? Run `lsu install`, which repairs the launchers.

Logs are in `log/` of a portable install, or in `~/.local/state/linux-simracing-utils/`: `install.log`, `prefix_setup.log`, `winehub.log`, `launchers.log` and the plugins' own. `DEBUG=1` adds Wine debug output.

## Related projects

[SimHub_on_Linux](https://github.com/srlemke/SimHub_on_Linux) by [@srlemke](https://github.com/srlemke) provided the initial inspiration for this project and was a helpful reference.
