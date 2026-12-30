# Comet Star Trails (彗星星軌縮時)

[繁體中文](README.md) | English

![Finished result: stars with comet-like tails and glowing heads](docs/cover.jpg)

Turns time-lapse photos into videos where every star drags a comet-like tail (Windows). Trails are built only from pixels that were actually captured: no frame interpolation, no generated content, and your original photos are never modified. The only added effect is the optional star glow, which is off by default.

## Download

Get the zip from [Releases](https://github.com/2124362-alt/Timelapse-startail/releases), extract it, and put `ffmpeg.exe` next to `彗星星軌.exe`.

- Requires 64-bit Windows and a processor with AVX2 (roughly 2013 or later)
- `ffmpeg.exe` is not included; download it from [ffmpeg.org](https://ffmpeg.org/download.html). Without it you can still preview and save images, but not export video
- The program is not digitally signed, so Windows may show a warning the first time you run it
- The program's interface is in Traditional Chinese only

**[User manual (PDF, Traditional Chinese)](docs/操作手冊.pdf)**: an illustrated guide to every feature.

## Screenshots

![Main window: preview on the left, controls on the right](docs/app.jpg)

### Star glow (星點光暈)

Makes the leading point of each trail glow. Brighter stars glow more.

| Off (default) | 80% |
|---|---|
| ![Without glow](docs/glow-off.jpg) | ![Glow at 80%](docs/glow-on.jpg) |

Start with a brightness of 80%. Keep the glow size (光暈大小) around 100%; larger values make the sky look hazy.

### Stack the whole sequence into one star-trail photo (整段疊成一張星軌照片)

![All the starlight stacked into a single photo](docs/stack.jpg)

Saved at the resolution of your original photos. The foreground comes only from the one frame you pick, so people walking past are not stacked in, and the sky does not get brighter as frames add up.

### Remove aircraft, keep meteors

| Before | After |
|---|---|
| ![With aircraft trails](docs/plane-before.jpg) | ![Aircraft trails removed, meteor kept](docs/plane-after.jpg) |

## Features

- Comet tails: adjustable length and brightness, or let them accumulate into full star trails
- Star glow: makes the leading point of each trail glow, with adjustable brightness and size
- Separates sky from foreground automatically; touch up the result with a brush
- Removes aircraft and satellites while keeping meteors
- Plain time-lapse intro; endings that shrink tails back to points or build up to full star trails
- Sky deflicker
- Detects different scenes automatically and can queue them for export in one go
- 16:9, vertical 9:16, or original aspect ratio; video up to 4K
- Save photos: the current frame, or the whole sequence stacked into one star-trail image, at the original photo resolution if you like (JPG, PNG, TIFF)
- Remembers folders it has already read, so they open right away next time

Supports numbered sequences of JPG, TIFF, and PNG photos.

## Building from source

The program is written in Rust. Source code and build notes (in Traditional Chinese) are in [`rust/`](rust/README.md).

## Known limitations

- Very faint meteors that fall right on an aircraft trail may be partly cut off
- Meteors that span two consecutive photos may be mistaken for aircraft
- Uses about 2 GB of memory with nearly a thousand photos open, about 3 GB when exporting 4K video, and about 4 GB when saving photos at the original resolution

## License

Third-party open-source packages and their licenses are listed in [`rust/THIRD-PARTY.txt`](rust/THIRD-PARTY.txt). The photos in `docs/` are the author's own work; please do not reuse them.
