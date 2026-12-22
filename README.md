<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/brand/cinder-lockup.svg">
  <img src="assets/brand/cinder-lockup-light.svg" alt="Cinder Capture" width="400">
</picture>

**Press a key and keep the moment that just happened.**<br>
Instant replays, recordings, screenshots and a real editor for Linux.

[![Release](https://img.shields.io/github/v/release/GrimTekk/Cinder-Clipping?color=FF5A2C&label=release)](https://github.com/GrimTekk/Cinder-Clipping/releases/latest)
[![Check](https://github.com/GrimTekk/Cinder-Clipping/actions/workflows/check.yml/badge.svg)](https://github.com/GrimTekk/Cinder-Clipping/actions/workflows/check.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-E8336E)](LICENSE)

[Install](#install) · [First run](#first-run) · [Shortcuts](#shortcuts) · [Changelog](CHANGELOG.md)

<img src="docs/images/home.webp" alt="Cinder's Home page with recent clips and the replay buffer running" width="900">

</div>

## What it does

- **Instant replay.** Cinder always keeps the last 15 seconds to 30 minutes. One key saves it as a clip, even from a fullscreen game.
- **Recording.** Start and stop by hand, or have whole game sessions recorded for you.
- **Screenshots** of a screen, a region or a window, straight to your clipboard.
- **Knows your games.** Steam and Proton, Wine, Lutris, Heroic, Bottles, Flatpak and Snap games are found on their own, and clips are sorted into a folder for each.
- **Light on your PC.** Hardware encoding on AMD, Intel and NVIDIA (H.264, HEVC and AV1, 10-bit and HDR10), up to 4K and 240 fps.
- **Yours.** No account and no uploads. Your clips are ordinary video files in your own folders.

### A library that keeps itself tidy

Search by title, game or tag, rest the pointer on a clip to play it, and change several at once: tags, game, folder, favourites.

<img src="docs/images/library.webp" alt="The Library with three clips selected and the action bar open" width="900">

### A proper editor

Cut, reorder, speed up or slow down, and add text, music and transitions, with an undoable timeline and a lane for every sound. Save in H.264, HEVC or AV1, with motion blur or your keystrokes on screen if you like.

<img src="docs/images/editor.webp" alt="The Editor with three clips, a transition, a title and music" width="900">

### Every sound on its own track

Game, microphone, Discord and music are recorded separately, so you can turn one down or cut it out later. Noise suppression is built in.

<img src="docs/images/audio.webp" alt="The Audio page with a level meter for each track" width="900">

### Quick to share

Trim a clip where you watch it. Make a copy that fits Discord's limit at up to 60 fps, or share a public link to the full-quality file: it plays from your PC through a free Cloudflare tunnel, and only until you stop it.

<img src="docs/images/clip.webp" alt="Trimming a clip in its popup" width="900">

<sub>The games in these pictures are made up.</sub>

## Install

### Arch Linux, and anything based on it

1. Download the `.pkg.tar.zst` file from the [latest release](https://github.com/GrimTekk/Cinder-Clipping/releases/latest).
2. Install it:

   ```sh
   sudo pacman -U ~/Downloads/cinder-capture-*-x86_64.pkg.tar.zst
   ```

Cinder tells you when there is a new version. If it stops starting after a big FFmpeg update, install the newest release or build it yourself.

Screen capture goes through your desktop's portal: `xdg-desktop-portal-hyprland`, `-kde`, `-gnome` or `-wlr`. Two more packages are optional: `slurp` for region screenshots, and `cloudflared` for public links.

### From source

```sh
sudo pacman -S --needed base-devel git rust clang ffmpeg pipewire
git clone https://github.com/GrimTekk/Cinder-Clipping
cd Cinder-Clipping/packaging/arch
makepkg -si
```

On other distributions, install Rust, clang and the development packages of FFmpeg and PipeWire, then run `cargo run --release -p cinder-app`. Cinder is built and tested on Arch with FFmpeg 9.

## First run

1. Open **Cinder Capture** from your launcher, or run `cinder`. A short setup covers the screen, quality, microphone and shortcuts.
2. Your desktop asks which screen to share. Pick one and allow it to be remembered, so it only asks once.
3. Press **Alt+F10** to save the last minute.

Closing the window keeps Cinder in the tray. Choose **Quit** there to stop it.

If something isn't working, this checks your graphics card, encoders, portals and folders:

```sh
cinder doctor              # add --record 5 to also record a 5-second test
```

## Shortcuts

| Action | Default |
| --- | --- |
| Save clip | Alt+F10 |
| Start or stop recording | Alt+F9 |
| Pause or resume recording | Alt+F8 |
| Screenshot | Alt+F12 |
| Region screenshot | Alt+Shift+F12 |
| Mic on or off | Alt+M |

They work while a fullscreen game has focus, and do exactly what the
buttons in the app do. Each can be turned off in Settings > Hotkeys, which
greys out what it is for (Sessions, for recording). Cinder catches them in the best way your desktop
offers (Settings > Hotkeys shows which is working):

1. **The Global Shortcuts portal** on Wayland desktops (KDE Plasma, GNOME 48
   and later, Hyprland, and others). Some desktops ask you to confirm the
   keys once; some (Hyprland, for one) register the shortcuts but leave
   assigning keys to you in their own settings.
2. **X11 key grabs** on X11 sessions.
3. **Reading the keyboard directly** when neither covers every shortcut.
   This works on any desktop but needs permission to read input devices:

   ```sh
   sudo usermod -aG input "$USER"   # then log out and back in
   ```

You can also bind any key in your desktop's or compositor's own settings to
run `cinder-ctl <action>`; Settings > Hotkeys lists the commands, e.g.:

```ini
# ~/.config/hypr/hyprland.conf
bind = ALT, F10, exec, cinder-ctl save-clip
bind = ALT, F9, exec, cinder-ctl toggle-recording
bind = ALT SHIFT, F12, exec, cinder-ctl screenshot-region
```

`cinder-ctl --help` lists every action, including `screenshot-window`,
`toggle-replay`, `show` and `quit`.

<details>
<summary><b>Editor keys</b></summary>

Open the **Editor** and add clips from your Library, import files, or drop
them onto the window. Audio files land on the music lane at the playhead.

| Key | Does |
| --- | --- |
| Space | Play or pause |
| S | Split at the playhead: the selected sound or track, else the clip |
| Delete, Backspace | Remove what is selected |
| Ctrl+S | Save as a new clip, or over this one |
| Ctrl+D | Duplicate |
| Ctrl+Z, Ctrl+Shift+Z | Undo, redo |
| ← → | Step one frame |
| Shift+← → | Jump between cuts |
| Ctrl+wheel | Zoom the timeline |

Drag a clip to reorder it, drag its edges to trim, and drag music to place it.
Edges and music snap to cuts and the playhead (toggle with Snap). The timeline
saves itself as you work, so it is still there next time.

**Save** (Ctrl+S) makes a new clip, with a name and a folder (or a new one), or
saves over the clip you are editing. The original then goes to the trash, and
Undo brings it back with your edit. New clips are in your Clips folder and show
up in the Library. Rendering uses the `ffmpeg` program from the same FFmpeg that
Cinder links.

</details>

## More

<details>
<summary><b>Where things go</b></summary>

| What | Where |
| --- | --- |
| Clips and edits | `~/Videos/Cinder/Clips` |
| Sessions | `~/Videos/Cinder/Sessions` |
| Screenshots | `~/Pictures/Cinder` |
| Settings | `~/.config/cinder/config.toml` |
| Your themes | `~/.config/cinder/themes/*.toml` |
| Library database, editor timeline | `~/.local/share/cinder/` |
| Thumbnails, spilled replay buffer | `~/.cache/cinder/` |

All folders and file name templates can be changed in Settings > Storage.
Spilled buffer files are deleted when Cinder closes.

</details>

<details>
<summary><b>Environment variables</b></summary>

| Variable | Effect |
| --- | --- |
| `CINDER_SIM=1` | Use a built-in test pattern and test tones instead of real capture |
| `CINDER_GPU=amd\|nvidia\|intel` | Override GPU detection |
| `CINDER_VAAPI_DEVICE=/dev/dri/renderD129` | Pick a different VAAPI render node |
| `CINDER_FFMPEG=/path/to/ffmpeg` | Render editor exports with a different ffmpeg |
| `CINDER_HWDEC=off\|vaapi\|cuda\|vulkan` | Editor preview decoding (default: the best this GPU has) |
| `RUST_LOG=cinder=debug` | More logging |

</details>

<details>
<summary><b>Known limits</b></summary>

- Capture stays on the graphics card (DMA-BUF) where the desktop and encoder allow it, and otherwise copies frames through memory. If your driver misbehaves, turn it off in Settings.
- Editor exports encode in software (x264, x265, SVT-AV1). Hardware export encoding is planned.
- Settings that change a file's streams (video settings, or adding a track)
  wait for a recording in progress to finish.
- Window screenshots need Hyprland. Region screenshots work on any desktop with `slurp`.

</details>

<details>
<summary><b>Working on Cinder</b></summary>

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

The workspace has four crates:

- `cinder-core`: config, presets, themes, file name templates, cleanup rules and the editor timeline. It has no system dependencies.
- `cinder-engine`: capture, audio, encoders, the replay ring and its disk spill, muxing, the converter, thumbnails and waveforms, preview playback, timeline rendering, screenshots and game detection.
- `cinder-app`: the Iced UI, tray, hotkeys, Library database and control socket. The binary is `cinder`.
- `cinder-ctl`: a small client for scripts and compositor binds.

Every push to `main` is built and tested on GitHub. To release a version:

1. Set it in `Cargo.toml` (`version`) and `packaging/arch/PKGBUILD` (`pkgver`), and run `cargo check` to update `Cargo.lock`.
2. List what changed under `## <version>` in `CHANGELOG.md`. The first few lines are what Cinder shows people when it finds the update.
3. Commit, then tag and push: `git tag v2.1.0 && git push origin main v2.1.0`.

GitHub builds the package and publishes it with those notes.

The pictures above are drawn by the `qa_screens_readme` test in `crates/cinder-app/src/qa_screens.rs`.

</details>

## Credits

- [Iced](https://iced.rs), [FFmpeg](https://ffmpeg.org) and [PipeWire](https://pipewire.org), which Cinder is built on.
- [Geist and Geist Mono](https://vercel.com/font), under the SIL Open Font License (`assets/fonts/OFL.txt`).
- [Lucide](https://lucide.dev) icons, under the ISC License (`assets/icons/ui/LICENSE`).

## License

[MIT](LICENSE)
