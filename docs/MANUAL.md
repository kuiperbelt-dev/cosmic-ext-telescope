# Telescope manual

Telescope is a remote desktop client for Windows PCs, Macs and Linux computers.

This manual covers using it. For installing and building, see the [README](../README.md). Ports, encryption and formats
are in the [technical details](TECHNICAL.md).

## Contents

- [Getting the other computer ready](#getting-the-other-computer-ready)
- [Your computers](#your-computers)
- [Connecting](#connecting)
- [While connected](#while-connected)
- [Keys](#keys)
- [Clipboard and sound](#clipboard-and-sound)
- [Macs](#macs)
- [Waking a computer](#waking-a-computer)
- [Settings for each computer](#settings-for-each-computer)
- [Keyboard reference](#keyboard-reference)
- [Troubleshooting](#troubleshooting)

## Getting the other computer ready

Turn on sharing on the computer you want to reach.

- **Windows**: Settings › System › Remote Desktop. Home editions of Windows don't have it.
- **Mac**: System Settings › General › Sharing, then Screen Sharing.
- **Linux**: turn on remote desktop in its settings, or run a VNC server.

Use an account on that computer with a password. Windows doesn't let accounts without one sign in from elsewhere.

## Your computers

![Four saved computers as cards, and three more found on the network](images/computers.png)

Each computer you have connected to is a card, with its screen as you left it. The line below says whether it answers:
**Ready**, **Asleep**, **No answer**, or **Sharing off**.

**Nearby** lists the computers Telescope finds on your network. The small circle beside it turns while it is still
looking. **View > Refresh** looks again.

Windows doesn't announce itself on the network, so Telescope asks each address of your home network once. On a network
that isn't yours you may not want that. **View > Show nearby computers** turns the search off.

For a computer that isn't listed, type its name or address at the top and press Enter. That also works over a VPN.

**View > Show last pictures** turns the pictures on the cards off and deletes them.

## Connecting

Click a card, or **Connect** beside a nearby computer, and sign in with an account on that computer. **Remember
password** keeps the password in your keyring.

The first time, Telescope may show a code that identifies the computer. Trust it if it is your computer on your own
network. **How to check** says where to find the same code on a Windows PC.

![The question whether to trust a computer, with its code](images/trust.png)

If that code is different later, Telescope stops and tells you. That is normal after Windows was installed again.
Otherwise, don't connect.

Some computers answer in two ways. **Remote desktop** gives you a session of your own, **Share its screen** shows what
is on the screen there now.

Telescope asks before it connects without encryption. Others on the network could then read what you type and see.

## While connected

![A session, with the size of the picture, its format and its speed](images/session.png)

The other computer's desktop takes the size of your window where that computer allows it. Telescope remembers the
window's size. The buttons at the top:

- **Size**: match the window, fit the whole desktop into it, or show it in its actual size. **Send Ctrl+Alt+Del** is
  here too.
- **Clipboard**: share it or not.
- **Sound**: play it here, play it there, or off.
- **Connection**: the picture's size and format, the speed, and whether it is encrypted.
- **Full screen**: move the pointer to the top edge to get the bar back.

If the connection drops, Telescope tries again by itself for about half a minute.

## Keys

What you type goes to the other computer. Shortcuts such as Super and Alt+Tab act on this computer, until you turn on
**Send all keys** at the top. In full screen it is on by itself.

**Ctrl+Alt+Esc** always takes your shortcuts back.

The keyboard layout you use on this computer is used on the other one too.

On a Mac, Super is Command and Alt is Option.

## Clipboard and sound

Copy on one computer and paste on the other. Text works everywhere, pictures with Windows and with a Mac in High
Performance mode. Files aren't copied. What a password manager marks as secret stays on this computer.

Windows computers play their sound here. VNC has no sound.

## Macs

Without further packages, a Mac is shown through its plain screen sharing. That has no sound and isn't encrypted.

With `cosmic-ext-telescope-mac` installed, Telescope uses the Mac's High Performance mode: a faster, encrypted picture
that fits your window. It needs a Mac with Apple silicon and macOS 14 or later.

The Mac's sound needs `cosmic-ext-telescope-mac-sound`, which comes along on Ubuntu and Pop!_OS. It compiles its sound
decoder on your computer when you install it.

## Waking a computer

A computer you have connected to before can be woken while it is asleep. Click its card, then **Wake**. Telescope
connects as soon as it answers, and tells you if it doesn't.

Waking over the network has to be allowed on the other computer. Many computers only wake from sleep, not when they are
shut down. It doesn't work over a VPN.

## Settings for each computer

Click the three dots on a card, then **Computer settings**.

![The settings of one computer](images/settings.png)

- **Connect with**: Automatic, RDP or VNC.
- **Password**: **Forget** removes it from your keyring.
- **Open in full screen**, **Size**, **Sound** and **Share clipboard**: how a session starts.
- **Send all keys**: off, on, or in full screen.

## Keyboard reference

| Key | Does |
|---|---|
| Ctrl+N | New computer |
| Ctrl+F | Type an address |
| Arrow keys, Enter | Choose a computer and connect |
| Ctrl+Alt+Enter | Full screen |
| Ctrl+Alt+Esc | Take your shortcuts back |
| Ctrl+? | All keys |

## Troubleshooting

**A Windows PC isn't listed.** Turn on Remote Desktop there. If it is on, type the PC's name or address. Some networks
keep computers apart, such as guest Wi-Fi.

**"Wrong name or password" on Windows.** With a Microsoft account, use the account's email address and its password, not
the PIN.

**A Mac is silent.** The sound button says so if this system can't play it. Install
`cosmic-ext-telescope-mac-sound`, or if it is installed, run
`sudo dpkg-reconfigure cosmic-ext-telescope-mac-sound` and read what it says.

**The picture from Windows is slow.** Install your system's OpenH264 library, `libopenh264-8` on Ubuntu 26.04.

**Something else.** `journalctl -t cosmic-ext-telescope` shows what Telescope wrote down. It holds no names, addresses
or passwords. Put it in an [issue](https://github.com/kuiperbelt-dev/cosmic-ext-telescope/issues).
