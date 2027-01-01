# Telescope: design

Shows and controls another computer's screen, for the COSMIC desktop. Windows, Macs and Linux count equally.
Screens only: no terminal, no file transfer protocols, no administration.

## Decided

- Name Telescope, ID `dev.kuiperbelt.Telescope`, package `cosmic-ext-telescope`, AGPL-3.0-only.
- One window per computer. A computer is a card with its last picture; nearby ones come from mDNS and from asking the home network for Remote Desktop.
- The app finds out what a computer offers. It asks only when two ways answer and they differ.
- Passwords live in the keyring. Certificates are trusted on first use; a changed one stops, with Cancel as the default.
- Keys: clicking into the remote picture is enough to type there. Super, Alt+Tab and the like stay here, and go there in full
  screen or with the switch in the header. Ctrl+Alt+Esc always takes them back, and the window always shows who has them.
- Clipboard text and pictures go both ways, with a switch.
- A session asks for the window's size and follows it.

## Parts

- `crates/telescope-session`: the types between a protocol and the window. No protocol, no window.
- `crates/telescope-rdp`: RDP on IronRDP, pinned to one commit. Own session loop on a thread of its own.
- `crates/telescope-vnc`: VNC (RFB), our own client. TLS through the system's OpenSSL.
- `crates/telescope-mac`: a Mac's High Performance mode, ported from pippin; see PIPPIN.md.
- `crates/telescope-hevc`: HEVC decoding on FFmpeg, a shared library of its own that `telescope-mac` opens at run time.
- `crates/telescope-sound`: opens the sound output, for RDP and the Mac.
- `crates/telescope-core`: saved computers, finding them, what they offer, waking them, passwords, trusted certificates.
- `crates/telescope-view`: the libcosmic widget that draws a session, sends pointer and keys, and captures shortcuts.
- `src/`: the app, package `cosmic-ext-telescope`. `src/remote.rs` is where the protocol and the view plug in.

## Windows

- Network Level Authentication only. A server without it ends with `End::Security`. TLS-only with a plain warning comes later.
- Sound needs the device channel (`rdpdr`) too, with no devices in it.
- H.264 AVC420 arrives even from a machine without a graphics card, next to RemoteFX Progressive and ClearCodec. All have to work.
- We ship no H.264 decoder. The system's OpenH264 (`libopenh264.so.8` or `.so.7`, releases 2.4, 2.6 and 2.7) is loaded
  at run time, behind IronRDP's decoder trait, so that a decoder on the graphics card can take its place.
- Without it the server is told that H.264 is off, and sends RemoteFX Progressive, ClearCodec and the like, which take
  more of the network. FFmpeg is not used: its structures change between versions, and Fedora's own build decodes
  H.264 only through OpenH264.
- Scale: ask for the window's real pixels and pass the desktop's scale as a percentage (100 to 500).
- Bulk compression breaks sessions that restart to resize (xrdp). Windows does not restart.

## Mac: the fast mode

- A Mac on port 5900 gets it by itself when the decoder library is there. It takes TCP 5900 and UDP 5900 and 5901.
- When it ends before its first picture, the plain way (VNC) follows, except after a refused password or a declined request.
  It is then asked about, since the sign-in did not say that it is unencrypted (see below).
- Encrypted: the control connection after sign-in (AES-CBC records: keys, pointer, clipboard) and all media (SRTP).
  Readable: the start of the sign-in, the display asked for, and the question to a person at the Mac's screen.
- The Mac has no certificate. It counts as the right one once it sends a picture made with keys that only the password's
  proof unwraps; nothing typed or copied is sent before.
- Size: above 100 % scale the window's logical size at 2x, else its own pixels; past 3840 × 2160 the logical size at 1x.
  One request half a second after the window rests.
- Picture: 4:4:4 planes go to the graphics card as they come from the decoder and are converted in the shader.
- Sound is AAC-ELD with SBR. Ubuntu's libfdk-aac2 and Fedora's fdk-aac-free refuse it; `cosmic-ext-telescope-mac-sound` compiles the full decoder
  from source when it is installed. Without a full one the session runs silently.
- A plain connection that was agreed to earlier does not count after the fast mode failed, unless it was agreed to after such a
  failure and the fast mode has never worked: anybody on the network can make it fail, and the plain sign-in hides the password
  only from listeners.
- Every media packet is taken once. A stream that starts its numbers over is believed after 0.3 s without the old ones.
- The Mac has to prove in the sign-in that it knows the password (SRP's M2, H(A | M1 | K)). One that does
  not is refused, and the plain way does not follow.
- Only `telescope-hevc` needs `libavcodec-dev`, `libavutil-dev` and `libclang-dev`. `just test` and `just check` leave it
  out; `just test-mac` and `just check-mac` build it and run a session against the stand-in.

## Speed

Measured, not judged by eye: input to picture, frames per second, longest gap. Pictures are copied once from the session into the
graphics card, only the changed parts. Input never waits behind video. The pointer is drawn here.

## Safety

- What the other computer sends is not trusted: sizes are checked before memory is taken, a broken stream ends the session, not the app.
- Nothing the person typed is sent before the certificate is trusted.
- Never in logs: passwords, computer names, addresses, clipboard contents, keys.
