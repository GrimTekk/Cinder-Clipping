# Cinder Capture

A fast clipping, screen recording and editing app for Linux (GNOME, KDE
Plasma, Hyprland, Sway and other Wayland compositors, and X11), written in
Rust with [Iced](https://iced.rs).

- **Replay buffer**: always keeps the last 15 s to 30 min. Press a key and it is saved as a clip. The newest footage stays in RAM up to your limit, and older footage spills to disk instead of being dropped. A live estimate shows the RAM, disk and video memory your settings will use.
- **Clip keys**: set the clip length apart from the buffer length, and add extra keys that save their own lengths (say the last 15 s or the last minute). Optionally clear the buffer after each save so clips never overlap.
- **Save feedback**: a chime (or your own sound) and a desktop notification with a picture of the clip, a Play button, and Copy for Discord, which makes a copy that fits your upload limit first when the clip needs one.
- **Public links**: share a clip in full quality with anyone, without uploading it. Cinder serves it from your PC through a free Cloudflare tunnel, only while Cinder is open and until you stop the link. Needs the optional `cloudflared` package.
- **Recording**: start and stop manually, or let Cinder record whole game sessions automatically.
- **Screenshots** of a monitor, a region or a window, copied to the clipboard.
- **Separate audio tracks**: Master (everything, for any player), Game (only detected and added games, several at once, each with its own mute), Mic, and one track per app you choose (Discord, Spotify…). Every sound is on exactly one track, and in Master once; apps that are none of these aren't recorded, and the Audio page lists them with a one-click "Give it a track". Changes made while recording start with the next file, so nothing moves halfway. Noise suppression (RNNoise) is built in.
- **Keystroke overlay**: optional. Keys and mouse buttons are noted while capturing (memory only, saved only with your clips), shown in the Editor and burned into the video when you turn on **Show my keys** while saving; lay out a keyboard, mouse and key history on a canvas in Settings › Overlay.
- **10-bit and HDR10**: 10-bit HEVC and AV1, 10-bit screen capture where the desktop offers it, HDR10 files with mastering metadata, and tone mapping when an HDR screen is saved as SDR.
- **Games-only capture and a never-record list**: buffer only while a game is in front, and pause (with the app's sound never recorded) whenever an app you list comes to the front.
- **Hardware encoding** with VAAPI on AMD and Intel and NVENC on NVIDIA, plus x264, x265 and SVT-AV1 in software. Up to 4K and 240 fps.
- **Game detection** for Steam (native and Proton), Wine, Lutris, Heroic and Bottles games, Flatpak and Snap games (Sober / Roblox included), and anything installed as a game. Add any other game from a list of running apps, by picking its program, or by name. Right-click a game's name to exclude something that isn't one, or list it in Settings › Games.
- **Library** on SQLite: thumbnails, kinds and folders, search, stars, and editable title, game, tags and notes. Clips and recordings are sorted into a folder per game. Automatic cleanup never removes starred captures, and tells you when it can't get under your storage limit because of them. One-click MKV to MP4, MP4 for sharing, or MOV, all without re-encoding.
- **Timeline editor**: a video lane, one lane per audio track and a music lane. Click a clip, or just one track's sound under it, to split, trim, mute, fade or delete only that, from the side panel, toolbar, keys or right-click menu. Split, reorder, trim, duplicate, 0.25x to 4x speed, text you drag and resize on the picture, transitions on cuts (crossfade, fade to black, slide, wipe, zoom), import any video or audio, undo and redo, real-time preview, and export to H.264, HEVC or AV1 in MP4 or MKV, with separate tracks or one mix.
- **Motion blur** on export: blends the frames inside each output frame's shutter (45° to 360°). Record with the Motion blur source preset (240 fps) for the smoothest result, or use Interpolated mode on any footage.
- **Tray control centre** with live status and the actions you choose.
- **First-run setup** for the screen, quality and buffer, microphone and shortcuts, and a daily check for new releases on GitHub.
- **Seven themes**, plus your own accent colour, corner radius, density, font size and motion settings.

Status: **2.0.0**. Everything above is built and covered by tests. Screen
capture, hardware encoders, hardware decoding and global shortcuts depend on
your desktop and GPU: please run the doctor (below) and report what it says.

### New in 2.0.0

- **The screen-share prompt appears once.** Changing settings (microphone,
  audio routing, encoder) restarts only the part that changed; the share
  stays open. Turning the replay buffer off pauses the share instead of
  closing it.
- **Global shortcuts on every desktop**: the Global Shortcuts portal, X11
  key grabs, or reading the keyboard directly, picked automatically, with a
  status page that says what works and what to do if nothing does.
- **Sharp, smooth previews.** Home and Editor previews are drawn at native
  resolution from reused GPU textures (no flicker, no blank frames), the
  Editor decodes on the GPU (VA-API, NVDEC or Vulkan) and plays at up to 60
  fps, and both stop using CPU, GPU and memory when their tab isn't shown.
- **Exact replay length.** A 2:00 buffer holds at most 2:00 (and at least
  2:00 minus one keyframe interval), on every encoder.
- **Better game detection** and a manual game picker.
- **Editor**: trim to playhead (Q / W), tooltips with keys, a timecode while
  trimming, right-click menus on clips; **Library**: right-click and ⋮ menus
  on every capture; cleaner audio meters with the mic gate shown on them.

## Install on Arch

```sh
sudo pacman -S --needed base-devel rust clang ffmpeg pipewire xdg-desktop-portal-hyprland slurp
cd packaging/arch
makepkg -si
```

Or run it straight from the source tree:

```sh
cargo run --release -p cinder-app
```

## First run

1. Start **Cinder Capture** from your launcher, or run `cinder`.
2. The first time the replay buffer starts, your desktop asks which screen to
   share. Pick one and allow it to be remembered. Cinder keeps the permission,
   so you are not asked again.
3. Press **Alt+F10** to save the last 2 minutes.

Closing the window keeps Cinder running in the tray. Use **Quit** in the tray
menu to stop it.

### Check your setup

```sh
cinder doctor              # GPUs, encoders, portals and folders
cinder doctor --record 5   # also records 5 s of your screen to a test file
```

## Editing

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

## Hotkeys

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

## Where things go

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

## Environment variables

| Variable | Effect |
| --- | --- |
| `CINDER_SIM=1` | Use a built-in test pattern and test tones instead of real capture |
| `CINDER_GPU=amd\|nvidia\|intel` | Override GPU detection |
| `CINDER_VAAPI_DEVICE=/dev/dri/renderD129` | Pick a different VAAPI render node |
| `CINDER_FFMPEG=/path/to/ffmpeg` | Render editor exports with a different ffmpeg |
| `CINDER_HWDEC=off\|vaapi\|cuda\|vulkan` | Editor preview decoding (default: the best this GPU has) |
| `RUST_LOG=cinder=debug` | More logging |

## Known limits

- Capture stays on the graphics card (DMA-BUF) where the desktop and encoder allow it, and otherwise copies frames through memory. If your driver misbehaves, turn it off in Settings.
- Editor exports encode in software (x264, x265, SVT-AV1). Hardware export encoding is planned.
- Settings that change a file's streams (video settings, or adding a track)
  wait for a recording in progress to finish.
- Window screenshots need Hyprland. Region screenshots work on any desktop with `slurp`.

## Building and testing

```sh
sudo pacman -S clang ffmpeg pipewire   # headers come with the packages on Arch
cargo test --workspace
```

The workspace has four crates:

- `cinder-core`: config, presets, themes, file name templates, cleanup rules and the editor timeline. It has no system dependencies.
- `cinder-engine`: capture, audio, encoders, the replay ring and its disk spill, muxing, the converter, thumbnails and waveforms, preview playback, timeline rendering, screenshots and game detection.
- `cinder-app`: the Iced UI, tray, hotkeys, Library database and control socket. The binary is `cinder`.
- `cinder-ctl`: a small client for scripts and compositor binds.

## Credits

- [Geist and Geist Mono](https://vercel.com/font) fonts, SIL Open Font License (`assets/fonts/OFL.txt`).
- [Lucide](https://lucide.dev) icons, ISC License (`assets/icons/ui/LICENSE`).

## License

MIT
