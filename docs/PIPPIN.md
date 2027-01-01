# pippin

The Mac's High Performance mode is ported from [pippin](https://github.com/jonesy827/pippin) by jonesy827 and
contributors, AGPL-3.0-or-later. jonesy827 is named as co-author in About. It is a port and not a library, so fixes made there have to be carried over by hand.

- Ported from: f8e5454 (2026-12-18)
- Looked through to: e2203d4 (2026-12-31)

`tools/pippin-changes.sh` lists what came after the second commit. Go through it, carry over what applies, add a line
below, and move "Looked through to" forward. What we find here and is wrong there too is reported there.

## Where it is

| pippin | Telescope |
|---|---|
| `src/proto/` | `crates/telescope-mac/src/proto/` |
| `src/rtp/` | `crates/telescope-mac/src/rtp/` |
| `src/session/media.rs` | `crates/telescope-mac/src/session/` (`video.rs`, `feedback.rs`, `decode.rs`) and `rtp/tiles.rs` |
| `src/session/control.rs`, `mod.rs` | `crates/telescope-mac/src/session/` (`control.rs`, `mod.rs`) |
| `src/clipboard.rs` | `crates/telescope-mac/src/session/clipboard.rs` |
| `src/audio/` | `crates/telescope-mac/src/sound/` |
| `src/video/` | `crates/telescope-hevc/` |
| `src/ui/` | Not used: Telescope has its own window, keys and drawing |

## Changes looked at

| There | What | Here |
|---|---|---|
| #30 | Sender and receiver reports were taken for media | Right from the start, `rtp::rtcp::is_rtcp` |
| #29 | Neutral chroma is 128 of 255 | Right from the start, `telescope-view/src/planes.rs` |
| #16 | A keyframe after the viewer cleared its picture | Not needed: the picture is cleared as the first tile of the new size is put in |
| #28, #31, #32, #22, #25 | Reconnecting, hidden windows, GLES, touch screens, several displays | Its own window code, not used here |
| #35, open | Cut-down libfdk-aac, size at fractional scales | Has both |
| #37, open | Sound counted per source after a resize | Starts over on a jump in the numbers, `sound::Receiver` |
| #26, open | Pasteboards over one record's size | Sent in parts, `session/control.rs` |
| #27, #36, open | Keeping the Mac's display awake; several displays | Look again when merged |
