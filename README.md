# Scan to Image

Turn overlapping digital-camera scans of film negatives into one clean positive
image. Everything runs locally in a single native Rust binary: no cloud service,
no OpenCV, no Python and no web view.

## Example

Three overlapping scans of one negative:

![Input frames](docs/example-input.jpg)

Stitched by the app:

![Stitched output](docs/example-output.jpg)

## Install and run

### Packages

`just release` builds the uploadable artifacts for the host in `dist/` and
writes `SHA256SUMS`. Run it on each system and architecture that you publish.
Ubuntu needs `dpkg-deb`; Omarchy/Arch needs `makepkg` from `base-devel`.

| System | Artifact | Install |
| --- | --- | --- |
| Ubuntu/Debian | `scan-to-img_<version>_<arch>.deb` | `sudo apt install ./dist/...deb` |
| Omarchy/Arch | `scan-to-img-<version>-1-<arch>.pkg.tar.zst` | `sudo pacman -U dist/...pkg.tar.zst` |
| macOS | `scan-to-img-<version>-macos-<arch>.dmg` | Open, then drag to Applications |

The same run also writes portable `tar.gz` archives and a macOS `zip`. The
macOS app is ad-hoc signed by default. If Gatekeeper blocks the first launch,
right-click the app and choose Open. Set `CODESIGN_IDENTITY` to sign with a
Developer ID.

### From source

Rust 1.95 or newer is required. Linux needs the usual X11/Wayland development
packages and a working Vulkan or OpenGL driver. macOS uses Metal.

```sh
git clone <repository-url>
cd scan-to-img
just install
```

`just install` puts the binary in `~/.local/bin` and adds a desktop entry on
Linux. On macOS it installs `Scan to Image.app` in `~/Applications` and links
the binary into `~/.local/bin`. Pass a prefix to override the binary location:
`just install /usr/local`.

Without [`just`](https://github.com/casey/just):

```sh
cargo build --release
./target/release/scan-to-img
```

Pass image paths to open them at launch:

```sh
scan-to-img scans/*.jpg
```

## Use

1. Open the folder of a film roll, add images, or drag files onto the window.
   The roll takes the folder name; click the name in the title bar to rename it.
   Frames are numbered in import order.
2. In the sidebar, drag a frame onto another frame to make a panorama, or onto a
   panorama to add it. Drag it onto **Single Photos** to take it out. A panorama
   holds up to 16 frames.
3. Press **Stitch Panorama**, or **Stitch All** to stitch every panorama of the
   roll. If a pair has no usable detail, choose **Rough Arrange…**, drag, rotate
   or scale the frames, and apply.
4. Adjust the photo in the inspector. Pinch or scroll with two fingers to zoom.
   For full contrast, pick the black point on the darkest part of the photo and
   the white point on the lightest part. Use **Crop** in the toolbar to crop.
5. Existing EXIF details appear in the **Info** tab. Add camera, lens, film and
   exposure details there. PNG and JPEG exports embed them as EXIF.
6. Press **Export** to write the roll into a folder named after it. Files are
   named `FSC_001.jpg`, `FSC_002_Lake_at_Dusk.jpg` and so on: panoramas first,
   then single photos. JPEG quality is 95 unless you change it.

Every action is in the menu bar on macOS, with the usual shortcuts (⌘O, ⌘E,
⌘R and so on); Linux uses the same shortcuts with Ctrl. On macOS the app
uses the system Open and Save panels; Linux has a built-in panel laid out the
same way.

Source files are never modified.

Exports are written atomically, so an interrupted save never leaves a partial
image. The app keeps temporary files in an app-owned directory that is removed
when the app exits or a panic unwinds. At startup it removes only its own stale
cache directories from earlier crashes, leaving other applications' files alone.

RAW files are not decoded yet. Convert them to TIFF, JPEG or PNG before
opening them in the app.

## Development

```sh
just check    # formatting, clippy, tests and real-time preview budgets
just perf     # performance tests only
just package  # installers and archives in dist/
just release  # formatting, clippy, tests and package
just build    # release binary
just run      # start the app; rebuilds in seconds, without LTO
```

The workspace keeps the domain and UI-independent state free of GUI, GPU,
filesystem and vision dependencies so the UI and renderer can be replaced.
