# Orbeam

Orbeam plays everything you hear on your Windows PC on a HomePod or HomePod mini, over your own network.

- About a tenth of a second of delay, so video stays in sync.
- Steps aside when your iPhone takes the HomePod, and comes back when it lets go.
- Reconnects by itself after a Wi-Fi drop.
- Silences the PC's own speakers while it plays, and always gives them back.
- Shows your HomePod in its own colour, with a glow that moves to the music.
- Lives next to the clock, and can start with Windows.

It sends no data anywhere except to the HomePod you pick.

## What you need

- 64-bit Windows 10 or 11.
- A HomePod or HomePod mini on the same network, set to allow everyone on that network and without a password.

It has been tried on one real HomePod mini with software 27.2.1. Other models should work but have not been tried. Stereo pairs are not supported yet.

## Build it

You need Rust, and on Linux also `mingw-w64` and `nsis`.

```sh
rustup target add x86_64-pc-windows-gnu
cargo build --release --bin orbeam --target x86_64-pc-windows-gnu
cd installer
makensis -DVERSION=0.11.0 -DEXE=../target/x86_64-pc-windows-gnu/release/orbeam.exe -DOUT=Orbeam-Setup.exe orbeam.nsi
```

`cargo test` runs the tests. It also works on Linux, which needs `libwayland-dev`.

| Where | What |
|---|---|
| `src/lib.rs` | Finds speakers, connects, and sends the sound |
| `src/ptp.rs`, `src/crypto.rs` | The shared clock and the encryption |
| `src/live.rs` | Records what the PC is playing |
| `src/mute.rs` | Silences the PC's speakers and gives them back |
| `src/bin/orbeam.rs` | The window and the icon next to the clock |
| `art/` | The 3D pictures and the scripts that draw them |
| `installer/` | The Windows installer |

## Licence

GPL-3.0-only, see [LICENSE](LICENSE). The libraries it uses have their own licences, see [THIRD-PARTY.txt](THIRD-PARTY.txt).

Orbeam is not made or approved by Apple. HomePod and AirPlay are trademarks of Apple Inc. The pictures of the speakers are our own 3D drawings.
