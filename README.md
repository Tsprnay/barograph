<img src="docs/images/logo.png" width="96" alt="">

# Barograph

[![Taskbar Widgets v1](https://img.shields.io/badge/taskbar_widgets-v1-2b6cb0)](https://github.com/Tsprnay/taskbar-widgets-protocol)
[![Downloads](https://img.shields.io/github/downloads/Tsprnay/barograph/total?label=downloads&color=2b6cb0)](https://github.com/Tsprnay/barograph/releases)
[![Listed on Rustyard](https://rustyard.store/badge.svg)](https://rustyard.store/apps/barograph/)

CPU, memory, disk, network and GPU graphs right on the Windows taskbar, or in the menu bar
of a Mac.

![Graphs on the taskbar](docs/images/strip.png)

For 64-bit Windows 11. One small exe, no installer and no runtime to install. The graphs sit inside
the taskbar itself and make room for your app buttons and other taskbar widgets.

The [Mac version](#on-a-mac) is new and does a little less.

## Features

- **Pick your graphs**: CPU, memory, disk, network and GPU, in any combination. Each disk
  can have a graph of its own, and receive and send can share one graph or have two.
- **Six styles**, in color or monochrome:

  ![Styles](docs/images/styles.png)

- **Four views**, from graph with numbers to numbers only:

  ![Views](docs/images/views.png)

- **Details on hover**: a larger graph with exact numbers, and for CPU, memory and GPU the
  five apps that use the most. What is behind the card shines through (Windows 11 22H2 or
  later).

  ![Hover card](docs/images/card.png)

- **Every monitor**: shown on all taskbars, and each can be switched off on its own.
- **Shares the taskbar**: stands next to other widgets that support the
  [Taskbar Widgets protocol](https://github.com/Tsprnay/taskbar-widgets-protocol), in the
  order you set, and gives up room when space runs short.
- **Adapts by itself** to display scale, taskbar height and free space. When app buttons
  need room, the graphs get more compact.
- **Six languages**: English, Dutch, French, German, Russian and Spanish, following the
  Windows language or set by hand. More languages are welcome: see
  [Translations](#translations).

## Install

1. Download `Barograph.exe` from the
   [latest release](../../releases/latest) and put it in a folder where it can stay.
2. Run it. The graphs appear next to the tray.
3. On the first run it asks whether to start with Windows. To change that later,
   right-click the graphs and tick or untick **Start with Windows**.

If you move the exe later, run it once from its new place.

Or install it with winget and start it with `barograph`:

```
winget install Tsprnay.Barograph
```

New versions reach winget a little later than the releases page.

The exe is not code-signed, so Windows may show a SmartScreen warning on first start.

## Use

![Menu](docs/images/menu.png)

| Action | Result |
|---|---|
| Right-click | Menu with all settings |
| Click | Opens Task Manager |
| Drag | Moves the graphs along the taskbar, except next to protocol widgets |
| Hover | Shows details |

## On a Mac

For macOS 12 or later, on Apple silicon and Intel. Paste this into Terminal; it installs the
latest release into Applications and starts it:

```
curl -fL -o /tmp/Barograph.dmg https://github.com/Tsprnay/barograph/releases/latest/download/Barograph.dmg &&
hdiutil attach -quiet /tmp/Barograph.dmg &&
{ pkill -x barograph; rm -rf /Applications/Barograph.app; cp -R /Volumes/Barograph/Barograph.app /Applications/; } &&
hdiutil detach -quiet /Volumes/Barograph &&
open /Applications/Barograph.app
```

Or download `Barograph.dmg` from the [latest release](../../releases/latest), open it and drag
Barograph to Applications. The app is not signed with an Apple certificate, so macOS blocks
the first start of a copy from the browser. Allow it in **System Settings → Privacy &
Security → Open Anyway**.

Click the graphs for the menu, hover for details. Differences from Windows:

- The disk graph shows how much is read and written, and there is none per disk.
- The apps that use the most are listed for CPU and memory, and only your own.
- It does not update itself. To update, run the command above again.

To uninstall, untick **Open at login**, quit Barograph and move it to the Trash.

## Light on resources

With three graphs on two monitors it was measured at about 0.35% of one CPU core and 4 MB
of private memory (28-thread desktop). Counters you don't show are not read, and nothing is
drawn under a full-screen game.

## Updates

When Windows starts Barograph, it asks GitHub once whether there is a newer version. If
so, it downloads it, compares its checksum and restarts into it. There are no automatic
checks at any other time, and none if **Start with Windows** is off.

To check by hand, right-click → **Check for updates**.

A copy installed with winget or Scoop never updates itself; they do it
(`winget upgrade Tsprnay.Barograph`, `scoop update barograph`). Close Barograph first.

Right-click → **Automatic updates** has three choices: off, releases only (the default), or
releases and test builds. Each code change on the `dev` branch becomes a test build on the
[releases page](../../releases); those are newer, but may be unstable.

## Translations

The texts are in [`lang`](lang), one JSON file per language, named by its code: `en.json`,
`ru.json`, `pt-BR.json`. To add a language, copy `en.json`, translate the values (not the
keys), set `"name"` to the language's own name, and open a pull request. Keep each `{}`:
it is where a number goes. A key you leave out shows in English.

With Windows in that language, Barograph picks it by itself; the menu offers every
language either way.

## Build

You need [Rust](https://rustup.rs) with the `x86_64-pc-windows-gnu` toolchain.

```
cargo build --release
```

The exe is `target/release/barograph.exe`. On a Mac, `sh mac/build.sh` makes
`dist/Barograph.dmg`. Builds made this way do not update themselves.
Settings are stored in the registry under `HKCU\Software\Barograph`.

## Uninstall

Untick **Start with Windows**, choose **Exit**, then delete the exe and the registry key
above. With winget or Scoop, the last step is `winget uninstall Tsprnay.Barograph` or
`scoop uninstall barograph`.

## License

Copyright (C) 2026 Tsprnay. [GPL-3.0](LICENSE) or later: you may use, change and share
Barograph, but versions you share must stay open source under the same license.

Additional term under section 7(b): copies and modified versions must keep the credit to
the original author, Tsprnay, in their documentation.
