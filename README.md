<p align="center">
  <img src="docs/glow.gif" width="380" alt="A black HomePod mini with orange and pink light moving around it">
</p>

<h1 align="center">Orbeam</h1>

<p align="center">
  Play everything you hear on your Windows PC on a HomePod or HomePod mini.<br>
  Free and open source.
</p>

<p align="center">
  <a href="https://github.com/tanujverse/orbeam/releases/latest"><b>Download for Windows</b></a>
</p>

![Orbeam ready to play, playing, and waiting while another device uses the HomePod](docs/screenshots.png)

## What it does

- **Plays all of your PC's sound:** music, videos, games and calls, from any app.
- **Keeps video in sync:** the delay is about a tenth of a second.
- **Shares the HomePod:** it steps aside when your iPhone plays something, and carries on when the iPhone is done.
- **Mutes your PC meanwhile:** the PC's own speakers come back when you stop. You can also play on both.
- **Looks like your HomePod:** it shows the right model and colour by itself, with a glow that moves to your music.
- **Stays out of the way:** it sits next to the clock, and can start with Windows if you want.

## Install it

1. Download `Orbeam-Setup.exe` from the [latest release](https://github.com/tanujverse/orbeam/releases/latest).
2. Open it. Windows may warn about an unknown publisher, because the app isn't signed yet. Choose **More info**, then **Run anyway**.
3. Pick your HomePod and press play. If Windows asks about the firewall, allow private networks.

It installs for your user only and needs no administrator rights. To remove it, go to **Settings > Apps > Orbeam**.

## What you need

- Windows 10 or 11, 64-bit.
- A HomePod or HomePod mini on the same network as the PC.
- In the Home app, speaker access set to **Anyone on the Same Network**, with no password.

So far it has been tried on one real HomePod mini with software 27.2.1. Other models should work. Please [open an issue](https://github.com/tanujverse/orbeam/issues) to say how yours did.

## If something goes wrong

| Problem | Try this |
|---|---|
| No HomePod found | Check that both are on the same network, and that the firewall lets Orbeam use private networks. A VPN can also get in the way. |
| It finds the HomePod but can't play | Check speaker access in the Home app, as above. |
| The colour is wrong | Click the picture of the HomePod until it matches. |
| The window is gone | Look for the icon next to the clock, behind the **^** arrow. |

Still stuck? [Open an issue](https://github.com/tanujverse/orbeam/issues) and describe what you saw. The file `orbeam-log.txt`, in `%LOCALAPPDATA%\Programs\Orbeam`, often shows the cause. It contains the names and addresses of devices on your network, so remove what you don't want to share.

## Not there yet

- Two HomePods as a stereo pair, or several at once.
- HomePods that need a password.

## Privacy

Orbeam has no account, no ads and no tracking. It sends your PC's sound to the HomePod you pick, and nothing to anyone else.

## Build it yourself

You need [Rust](https://rustup.rs). These steps are for Linux, with `mingw-w64` and `nsis` installed.

```sh
rustup target add x86_64-pc-windows-gnu
cargo build --release --bin orbeam --target x86_64-pc-windows-gnu
cd installer
makensis -DVERSION=1.0.0 -DEXE=../target/x86_64-pc-windows-gnu/release/orbeam.exe -DOUT=Orbeam-Setup.exe orbeam.nsi
```

`cargo test` runs the tests. On Linux it also needs `libwayland-dev`.

| Where | What |
|---|---|
| `src/lib.rs` | Finds speakers, connects, and sends the sound |
| `src/ptp.rs`, `src/crypto.rs` | The shared clock and the encryption |
| `src/live.rs` | Records what the PC is playing |
| `src/mute.rs` | Mutes the PC's speakers and gives them back |
| `src/bin/orbeam.rs` | The window and the icon next to the clock |
| `art/` | The 3D pictures and the scripts that draw them |
| `installer/` | The Windows installer |

## Licence

[GPL-3.0](LICENSE). The libraries it uses have their own licences, listed in [THIRD-PARTY.txt](THIRD-PARTY.txt).

Orbeam is not made or approved by Apple. HomePod, iPhone and AirPlay are trademarks of Apple Inc. The pictures of the speakers are our own 3D drawings.
