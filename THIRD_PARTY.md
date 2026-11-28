# Third-party software

FastWA is MIT licensed (see `LICENSE`). The image ships or links the following software under its
own terms.

## Rust crates

Every crate in `Cargo.lock` is checked by `cargo deny` against the allow list in `deny.toml`. The
WhatsApp protocol comes from [whatsapp-rust](https://github.com/oxidezap/whatsapp-rust) (MIT).

## ffmpeg

The image copies a static ffmpeg build to `/usr/local/bin/ffmpeg`:

- Build: [FFmpeg-Builds](https://github.com/FFmpeg-Builds/FFmpeg-Builds), release tag
  `autobuild-2026-10-31-12-59`, build `n8.1.3-27-g8dca1586f4`, variant `lgpl-8.1`. The sha256 of each
  archive is pinned in the `ffmpeg` stage of the `Dockerfile`.
- Licence: GNU LGPL version 3. The source for that build is published with the release:
  `https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/tag/autobuild-2026-10-31-12-59`, and
  ffmpeg's own source for the same revision is at `https://git.ffmpeg.org/ffmpeg.git`, commit
  `8dca1586f4`. FastWA runs ffmpeg as a separate process and does not link it.
- The build includes OpenH264 (BSD 2-Clause) for H.264 encoding. H.264 is covered by patents in some
  countries; any patent licence a deployment needs is the operator's responsibility.

## Base image

`debian:bookworm-slim`, pinned by digest in the `Dockerfile`, with `ca-certificates` and `tini`
(MIT) from Debian. Their licences are in `/usr/share/doc/*/copyright` inside the image.
