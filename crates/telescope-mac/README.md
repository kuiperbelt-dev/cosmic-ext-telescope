# telescope-mac

The Mac's High Performance screen sharing: HEVC pictures and sound over encrypted RTP, control over
an encrypted RFB connection, signed in with SRP.

## Credit

Ported from [pippin](https://github.com/jonesy827/pippin), commit `f8e5454`, by its contributors,
AGPL-3.0-or-later. pippin builds on the protocol work of
[iShareScreen](https://github.com/renegadelink/iShareScreen). Every ported file says so at its top.

The picture is decoded by `telescope-hevc`, a library of its own that is opened at run time.

## Building and testing

This crate needs nothing special. `telescope-hevc` needs FFmpeg's development files (`libavcodec-dev`,
`libavutil-dev`) and `libclang-dev`, so plain `cargo build`, `just test` and `just check` leave it out.
`just test-mac` builds it and runs a session against a stand-in Mac on this computer alone; that also
needs `ffmpeg` with libx265 and `unshare`.
