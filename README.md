<img src="https://raw.githubusercontent.com/kuiperbelt-dev/cosmic-ext-telescope/main/res/dev.kuiperbelt.Telescope.svg" alt="" width="96" align="right">

# Telescope

A remote desktop client for Windows PCs, Macs and Linux computers. It connects with Remote Desktop (RDP), VNC, or a Mac's High Performance mode.

[Manual](https://github.com/kuiperbelt-dev/cosmic-ext-telescope/blob/main/docs/MANUAL.md) · [kuiperbelt.dev/telescope](https://kuiperbelt.dev/telescope/) · [Technical details](https://github.com/kuiperbelt-dev/cosmic-ext-telescope/blob/main/docs/TECHNICAL.md) · [What's new](https://github.com/kuiperbelt-dev/cosmic-ext-telescope/blob/main/CHANGELOG.md)

![Four saved computers as cards, and three more found on the network](https://raw.githubusercontent.com/kuiperbelt-dev/cosmic-ext-telescope/main/docs/images/computers.png)

Your computers are cards, each with a picture of its screen as you left it. Telescope lists the computers it finds on your network, and you can type the address of any other. It shares the clipboard, plays a Windows computer's sound, and can wake a sleeping computer. With one more package, a Mac gets a faster, encrypted picture and sound.

## Install

For Pop!_OS, Ubuntu 24.04 or newer, Debian 13, and Fedora 44 and 45, on 64-bit Intel and AMD processors. A Mac's High Performance mode isn't packaged for Fedora yet.

On Pop!_OS, Ubuntu and Debian, add my package source once, and you get updates with the rest of your system:

```sh
wget https://apt.kuiperbelt.dev/kuiperbelt-archive.deb
sudo apt install ./kuiperbelt-archive.deb
sudo apt update
sudo apt install cosmic-ext-telescope
```

After that all my apps are in COSMIC Store too.

For a Mac with Apple silicon and macOS 14 or later, also install the High Performance mode:

```sh
sudo apt install cosmic-ext-telescope-mac
```

That also installs `cosmic-ext-telescope-mac-sound` for the Mac's sound. Ubuntu's sound library lacks a part the Mac needs, so the package builds one on your computer, which takes a few seconds. To skip it, add `--no-install-recommends`. If it was left out although you want it, which can happen while updates are waiting, install it by name.

On Fedora:

```sh
sudo curl -Lo /etc/yum.repos.d/kuiperbelt.repo \
  https://dnf.kuiperbelt.dev/kuiperbelt.repo
sudo dnf install cosmic-ext-telescope
```

To install without the package source, download the `.deb` files from the [releases page](https://github.com/kuiperbelt-dev/cosmic-ext-telescope/releases), open a terminal in that folder and run `sudo apt install ./cosmic-ext-telescope_*_amd64.deb`. The Fedora `.rpm` is on the same page.

## First steps

Turn on sharing on the other computer:

- Windows: **Settings › System › Remote Desktop**. Home editions of Windows have no Remote Desktop.
- Mac: **System Settings › General › Sharing**, then Screen Sharing.
- Linux: turn on remote desktop in its settings, or run a VNC server.

Open Telescope and click the computer under **Nearby**, or type its name or address. Sign in with an account on that computer. The first time, you may be asked to trust its certificate.

While connected, Super, Alt+Tab and the like act on this computer. In full screen, or with the switch at the top of the window, they go to the other one.

| Key | Does |
|---|---|
| Ctrl+N | New computer |
| Ctrl+F | Type an address |
| Ctrl+Alt+Enter | Full screen |
| Ctrl+Alt+Esc | Take your shortcuts back |
| Ctrl+? | All keys |

## Known limits

- One screen for each computer.
- No file transfer, printer or drive sharing, and no microphone.
- No sound over VNC.
- A Mac's plain screen sharing is not encrypted.
- A Mac's sound needs its High Performance mode and the sound package.
- It was tried with Windows 11 Pro, a Mac with Apple silicon, and Linux VNC servers. Tell me how others do.
- Windows has to allow Network Level Authentication, as it does by default.
- English only for now.

## Privacy and files

Telescope doesn't collect anything. It connects to your computers, looks for others on your own network, and for a domain account may contact the domain's sign-in server.

| Where | What |
|---|---|
| `~/.config/cosmic-ext-telescope/` | Your computers and their settings |
| `~/.cache/cosmic-ext-telescope/` | The pictures on the cards, which you can turn off |
| Your keyring | Passwords |

To find Windows computers, which don't announce themselves, Telescope asks each address on your home network once, at the start and on **Refresh**. On a network that isn't yours you may not want that: **View, Show nearby computers** turns it off.

## Build it yourself

You need a current stable [Rust](https://rustup.rs) and these packages:

```sh
sudo apt install build-essential just pkg-config libasound2-dev libssl-dev libwayland-dev libxkbcommon-dev
git clone https://github.com/kuiperbelt-dev/cosmic-ext-telescope
cd cosmic-ext-telescope
just build-release
sudo just install
```

For a Mac's High Performance mode, with FFmpeg's development files:

```sh
sudo apt install libavcodec-dev libavutil-dev libclang-dev
just build-mac
sudo just install-mac
```

For H.264 over Remote Desktop, install your system's OpenH264 library.

## Feedback and contributing

My apps don't phone home, so I only know what you tell me. What broke, what's missing, what gets on your nerves? [Send feedback](https://kuiperbelt.dev/feedback/) or open an [issue](https://github.com/kuiperbelt-dev/cosmic-ext-telescope/issues). Tell me if you like something, too.

If you like to tinker, it's all here. Take Telescope apart, build your own version, send me a pull request. [docs/DESIGN.md](https://github.com/kuiperbelt-dev/cosmic-ext-telescope/blob/main/docs/DESIGN.md) explains how it works inside.

## License

[AGPL-3.0-only](https://github.com/kuiperbelt-dev/cosmic-ext-telescope/blob/main/LICENSE). By Preston Brown and [jonesy827](https://github.com/jonesy827): the Mac's High Performance mode is ported from jonesy827's [pippin](https://github.com/jonesy827/pippin), AGPL-3.0-or-later, by jonesy827 and contributors. [THIRD-PARTY-LICENSES.md](https://github.com/kuiperbelt-dev/cosmic-ext-telescope/blob/main/THIRD-PARTY-LICENSES.md) lists everything built into Telescope.

`cosmic-ext-telescope-mac-sound` holds the unchanged source of the Fraunhofer FDK AAC library, under [its own license](https://github.com/mstorsjo/fdk-aac/blob/v2.0.3/NOTICE). That license allows passing it on and gives no patent license.

COSMIC is a trademark of System76, Inc. Telescope is an independent project and is not affiliated with or endorsed by System76.

This project was written with substantial help from AI coding tools, and reviewed and tested by a human.
