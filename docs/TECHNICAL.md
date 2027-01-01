# Telescope: technical details

For people who know their way around networks and Linux. The [README](../README.md) covers everyday use.

## Computers and protocols

Telescope has three ways in.

| Way | For | What you get |
|---|---|---|
| RDP | Windows, and other Remote Desktop servers | A session of your own, with sound |
| VNC | Linux, Macs and others that share their screen | What is on that screen now |
| Mac High Performance | Macs, with `cosmic-ext-telescope-mac` installed | HEVC picture and sound, encrypted |

A computer's **Connect with** setting is Automatic, RDP or VNC. On Automatic, Telescope tries ports 3389 and 5900. If both answer, it asks which one you want, and after you have connected over RDP it goes on using that.

Mac High Performance is chosen by itself when all of these hold:

- the computer is known to be a Mac, and is reached with VNC on port 5900
- the decoder package is installed
- the Mac has an IPv4 address

If it ends before the first picture, Telescope goes on with plain VNC. It does not do that after a wrong password or a declined request to share. The package description asks for a Mac with Apple silicon and macOS 14 or later.

## Ports

| Way | Outgoing | Incoming |
|---|---|---|
| RDP | TCP 3389, or the port you give | |
| VNC | TCP 5900, or the port you give | |
| Mac High Performance | TCP 5900, UDP 5900 and 5901 | UDP 5900 and 5901 |
| Finding computers | UDP 5353 (mDNS), TCP 3389 on the home network | UDP 5353 |
| Waking | UDP 9, broadcast | |

A firewall here has to let the Mac's media in on UDP 5900 and 5901. RDP runs over TCP only. A domain account can make the sign-in also contact the domain's Kerberos server.

## Encryption

| Connection | Encrypted | Readable on the network |
|---|---|---|
| RDP | TLS, then Network Level Authentication | The connection request, which carries the word `telescope` and no user name |
| VNC with a certificate (VeNCrypt X509) | TLS 1.2 or newer | The VNC greeting and the choice of security |
| VNC with VeNCrypt TLS and no certificate | TLS up to 1.2, not verified | The same |
| VNC without VeNCrypt | Nothing | Keys, picture, clipboard |
| Mac High Performance | Control: AES-CBC records. Picture and sound: SRTP | The start of the sign-in, the display asked for, the question to a person at the Mac's screen |

RDP servers that do not offer Network Level Authentication are refused.

Before an unencrypted VNC connection, Telescope asks. It also asks before an encrypted one that has no certificate, since another computer could be posing as yours. A yes is kept with the computer and forgotten when you change its address or port.

A Mac's plain screen sharing is not encrypted. For a Mac on your own network, the sign-in box says so in place of a separate question. If High Performance mode has just failed, or has worked with this Mac before, an earlier yes does not count and you are asked again. Anybody on the network can make that mode fail.

### Weak spots

- A plain VNC password is checked with DES, and only its first 8 characters count. Somebody listening can try passwords against it.
- A Mac's plain sign-in hides the name and password from listeners, not from a computer posing as the Mac.
- The Mac's control records are checked with an unkeyed SHA-1 inside the encryption, as the protocol has it.

## How a computer proves who it is

**RDP and VNC with a certificate.** The first time, Telescope shows the certificate's SHA-256 fingerprint and sends nothing you typed until you trust it. No certificate authority is consulted. After that, only that certificate passes without a question. A changed one stops with Cancel as the default. A computer that once showed a certificate to VNC has to go on showing one.

On Windows, this PowerShell command prints the fingerprints to compare:

```powershell
dir 'Cert:\LocalMachine\Remote Desktop' | % { $_.GetCertHashString('SHA256') }
```

**Mac High Performance.** There is no certificate. The sign-in is SRP, so the password is never sent. The Mac counts as the right one once it sends a picture made with keys that only the password unlocks, and nothing you type or copy goes before that.

## Sign-in and passwords

| Way | Sign-in |
|---|---|
| RDP | Network Level Authentication: NTLM, or Kerberos for domain accounts. `DOMAIN\name` works |
| VNC | VeNCrypt (certificate or anonymous TLS; none, VNC password, or name and password), Apple's name and password, VNC password, or none, in that order of preference |
| Mac High Performance | Apple's SRP sign-in with name and password |

Passwords go to your keyring over the Secret Service, one per computer and protocol, labeled `Telescope: <name>`. The keyring has to be running and unlocked to save one. **Remember password** turns saving off. Removing a computer deletes its password, after 15 seconds in which you can undo.

The settings file holds no password. It holds, for each computer: name, address and port, kind, user and domain names, its settings, the trusted fingerprints, your yes to an unencrypted or unverified connection, the network card's address for waking, when it was last seen, and the window's size.

## Picture

| Way | Formats | Decoded by |
|---|---|---|
| RDP | H.264 | The system's OpenH264, on the processor |
| RDP | RemoteFX Progressive, RemoteFX, ClearCodec, Planar, plain bitmaps | [IronRDP](https://github.com/Devolutions/IronRDP), on the processor |
| VNC | Tight (with JPEG), ZRLE, Hextile, CopyRect, Raw | Telescope, on the processor |
| Mac High Performance | HEVC 4:4:4 | FFmpeg: NVDEC, else VA-API, else on the processor |

The graphics card draws the picture. For HEVC it also converts the video planes to color. Without a graphics card to draw with, the picture is drawn the slower way and always scaled to fit.

**H.264.** No H.264 decoder is built in. Telescope loads `libopenh264.so.8` or `.so.7` if the system has it, releases 2.4, 2.6 or 2.7. Without it, the server is told that H.264 is off and sends the other formats, which take more of the network.

The connection button in a session shows the size, format, frames per second, data rate and security.

## Sound

| Way | Sound |
|---|---|
| RDP | 16-bit stereo PCM, 48 or 44.1 kHz. At most 0.3 s is held back, so it stays with the picture |
| VNC | None |
| Mac High Performance | AAC-ELD with SBR, 48 kHz stereo, through `libfdk-aac`. A reserve of 40 to 200 ms follows the network's unevenness |

The choices are **Play here**, **Play there** and **Off**. Play there is settled when signing in. No microphone is sent.

Ubuntu's `libfdk-aac2` and Fedora's `fdk-aac-free` are built without SBR and cannot play a Mac's sound; Telescope finds that out by setting up a decoder for the Mac's format before it asks for sound, and the session then runs silently here. A `libfdk-aac.so.2` in `/usr/lib/cosmic-ext-telescope/` is used before the system's. `cosmic-ext-telescope-mac-sound` puts one there: it holds the unchanged source of fdk-aac 2.0.3 and compiles the decoder when it is installed, with `/usr/lib/cosmic-ext-telescope/build-mac-sound`. Debian's `libfdk-aac2t64`, in non-free, is complete and serves as well.

## Clipboard

| Way | From there to here | From here to there |
|---|---|---|
| RDP | Text and pictures, up to 64 MiB | Text and pictures |
| VNC | Text up to 16 MiB | Text; no pictures |
| Mac High Performance | Text and pictures | Text up to 8 MiB, PNG up to 32 MiB |

- Here, Telescope takes plain text and PNG, up to 64 MiB.
- What a password manager marks as secret is never passed on.
- Your clipboard is looked at while a session window has the keyboard.
- Line ends are converted between CR LF and LF.
- A VNC server without the extended clipboard takes Latin-1 text only.
- Files are not copied.
- **Share clipboard** turns both directions off.

## Size and scale

**Match window** asks for the window's size in real screen pixels, and follows it. The other choices are 1280 × 720, 1920 × 1080 and 2560 × 1440, scaled to fit.

A screen at 125 % is asked for like this:

| Way | Asked for |
|---|---|
| RDP | The window's real pixels, with a desktop scale of 125 (100 to 500) |
| VNC | The window's real pixels. VNC has no way to ask for a scale, and not every server resizes |
| Mac High Performance | The window's size at 100 %, drawn at 2x and shrunk to the window. Above 3840 × 2160 pixels, at 1x |

A new size is asked for once the window has rested for a quarter second, half a second for a Mac. Some RDP servers start the session over to resize. The widest or highest desktop is 8192 pixels.

The pointer is drawn here, in the shape the other computer sends.

## Keyboard

| Way | What is sent |
|---|---|
| RDP | Key positions (PC scancodes), and at sign-in the Windows identifier of your layout |
| VNC | Key symbols (keysyms), with the position too where the server takes QEMU's key event |
| Mac, both ways | Key symbols |

- The layout is read from COSMIC's settings and the compositor when you connect. A layout Windows has no counterpart for counts as US. A change during a session is not passed on.
- On a Mac, Super is Command and Alt is Option.
- Caps Lock and the other locks are matched on Windows, and on VNC servers that report theirs. A Mac in High Performance mode is left as it is.

Shortcuts are held back from COSMIC with the Wayland keyboard shortcuts inhibit protocol. While they stay here, Super is never sent, and Alt is sent only once another key or a mouse button follows it. Ctrl+Alt+Esc gives them back and Ctrl+Alt+Enter toggles full screen; neither Esc nor Enter is sent.

## Finding and waking computers

- Nearby computers come from Avahi, or from Telescope's own mDNS listener where Avahi is not running. It looks for `_rdp._tcp` and `_rfb._tcp`, and for what Macs announce to tell them apart. Windows does not announce itself: each address of a private IPv4 network with at most 254 computers is asked once on TCP 3389, with the first message of RDP and no name in it, when the app starts and on Refresh. "Show nearby computers" turns both off.
- A plain name that does not resolve is tried again with `.local`.
- The list asks each saved computer whether it answers, about every two minutes while the window has the keyboard. The question carries no name.
- After a connection, the network card's address is read with `ip neighbor`. It is there only for computers on the same network.
- **Wake** sends a magic packet to UDP port 9 on each local broadcast address. Waking has to be enabled on the other computer. It does not cross a router or a VPN.

## Reconnecting

A connection that is lost is tried again after 1, 2, 4, 8 and 15 seconds, with the same sign-in and only the trusted certificate. A computer that goes silent is noticed after about 15 seconds over RDP and VNC, and about 25 seconds in Mac High Performance mode. A session ended or signed out on the other computer is not taken up again.

## Files and the log

| Where | What |
|---|---|
| `~/.config/cosmic-ext-telescope/computers.ron` | The saved computers, readable by you only |
| `~/.config/cosmic-ext-telescope/lock` | Keeps two writes apart |
| `~/.cache/cosmic-ext-telescope/pictures/` | The card pictures, up to 480 pixels wide |
| Your keyring | Passwords |

`XDG_CONFIG_HOME` and `XDG_CACHE_HOME` are followed. A settings file that cannot be read is renamed to `computers.ron.unreadable-N`. **View, Show last pictures** turns the pictures off and deletes them.

Telescope writes to the system log:

```sh
journalctl -t cosmic-ext-telescope
```

The lines carry no names, addresses, keys or clipboard contents. With `KUIPERBELT_LOG=debug` in its environment, a crash also prints its own message, which can contain private text.

## Optional packages

| Package | Gives | Why it is separate |
|---|---|---|
| `libopenh264-8` or `-7` | H.264 over RDP | Telescope ships no H.264 decoder. Recommended by the package |
| A Secret Service such as `gnome-keyring` | Saved passwords | You may already have one. Recommended |
| `cosmic-ext-telescope-mac` | Mac High Performance mode | It needs FFmpeg's libraries; the app itself does not |
| `cosmic-ext-telescope-mac-sound` | A Mac's sound in that mode | It needs a compiler, and its library has a license of its own |

`cosmic-ext-telescope-mac` holds the same small library three times, for libavcodec 60, 61 and 62: `/usr/lib/cosmic-ext-telescope/libtelescope_hevc-*.so`. FFmpeg's structures change between versions, so each is built against its own. The app opens the one that loads.

## Limits

- One window for each computer, one screen in each.
- No file transfer, drive, printer or smart card sharing, and no microphone.
- No view-only mode.
- RDP: no sign-in without Network Level Authentication, no gateway.
- Mac High Performance: IPv4 only. Back and forward mouse buttons are not sent.
- Two sessions to the same Mac cannot both use High Performance mode. Connecting to it again, also under another saved name, brings the open window forward.
- English only.

## Where the protocol knowledge comes from

- **RDP:** [IronRDP](https://github.com/Devolutions/IronRDP) by Devolutions and contributors (MIT or Apache-2.0), at a fixed revision. Telescope runs its own session on top of it.
- **VNC:** Telescope's own client, written from [RFC 6143](https://www.rfc-editor.org/rfc/rfc6143) and the community's [rfbproto](https://github.com/rfbproto/rfbproto) description.
- **Mac High Performance:** ported from [pippin](https://github.com/jonesy827/pippin), commit `f8e5454`, by jonesy827 and contributors (AGPL-3.0-or-later). pippin builds on the protocol work of [iShareScreen](https://github.com/renegadelink/iShareScreen). Apple does not document this protocol, so a macOS update can break it.
