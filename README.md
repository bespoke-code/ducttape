<p align="center">
  <img src="packaging/ducttape.svg" width="96" alt="ducttape icon">
</p>

<h1 align="center">ducttape</h1>

<p align="center">
  <strong>From camera scans of your negatives to finished photos, in one fast desktop app.</strong><br>
  Stitch, invert, adjust, crop and export a whole film roll. Local, native, no cloud.
</p>

<p align="center">
  <a href="#get-it-running">Get it running</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#work-with-an-agent">Work with an agent</a> ·
  <a href="#contribute">Contribute</a> ·
  <a href="https://bespoke-code.github.io/ducttape/">Website</a>
</p>

<p align="center">
  <img alt="macOS and Linux" src="https://img.shields.io/badge/macOS%20%7C%20Linux-x86--64%20%26%20ARM-222?style=flat-square">
  <img alt="Rust 1.95+" src="https://img.shields.io/badge/Rust-1.95%2B-b7410e?style=flat-square">
  <img alt="Source available" src="https://img.shields.io/badge/license-source%20available-f0b429?style=flat-square">
</p>

<p align="center">
  <a href="docs/screenshots/ducttape-ui-medium-format-shot-stitched.jpeg">
    <img src="docs/screenshots/ducttape-ui-medium-format-shot-stitched.jpeg" width="100%" alt="ducttape with a stitched medium-format black-and-white negative of a husky, the roll's panoramas in the sidebar and tone controls in the inspector">
  </a>
  <br>
  <sub>A medium-format frame, scanned in two halves, stitched and inverted. Click the image for full size.</sub>
</p>

---

## Why ducttape?

You scan film with a digital camera. A medium-format or panoramic frame does
not fit in one shot, so you take two, three or more overlapping shots per frame.
Then the hard part starts: one app to stitch, another to invert, a third to fix
levels, then rename and tag every file by hand.

ducttape puts all of that in one place. Open the folder from your SD card,
and the app takes the roll from scans to finished, named and tagged
photos.

**Film shooters:** stitch frames of any size, invert negatives, set the film
base, then fix levels and curves for each frame.
**Digital shooters:** drop in overlapping photos and get a stitched panorama.

## What it does

|   |   |
| --- | --- |
| 🧩 **Stitches automatically** | 2 to 16 overlapping shots per panorama, in rows or grids. Several panoramas per roll, with **Stitch All**. |
| ✋ **Rough Arrange when matching fails** | Featureless sky or plain film grain? Drag the parts into place, and the app does the fine alignment. |
| 🎞 **Inverts negatives** | Turn colour and black-and-white negatives into positives. |
| 🎚 **Adjusts tone** | Exposure, contrast, black and white points, levels per channel and a tone curve. Live preview on the GPU. |
| ✂️ **Crops and straightens** | Crop, rotate, flip and straighten each photo. |
| 🏷 **Keeps your notes** | Add camera, lens, film and exposure details. JPEG and PNG exports embed them as EXIF. |
| 📁 **Exports a roll** | One folder per roll: `FSC_001.jpg`, `FSC_002_Lake_at_Dusk.jpg` and so on. |
| 🔒 **Never touches your scans** | Source files are read-only to the app. Exports are atomic. Nothing leaves your computer. |

One native Rust binary: no OpenCV, no Python, no web view, no account.

## How it works

**In:** three overlapping scans of one frame.

![Three overlapping input scans](docs/example-input.jpg)

**Out:** one clean photo.

![The stitched result](docs/example-output.jpg)

1. **Open** the folder of a roll, or drag files onto the window. The roll
   takes the folder name.
2. **Group** frames in the sidebar: drag a frame onto another frame to make
   a panorama. Drag it onto **Single Photos** to take it out.
3. **Stitch** one panorama, or press **Stitch All**.
4. **Adjust** in the inspector: film base, tone range, levels and curves.
   Use **Crop** in the toolbar.
5. **Export.** The app writes the roll into one folder, panoramas first.

Every action has a menu item and the usual shortcut (⌘O, ⌘E, ⌘R; Ctrl on Linux).

> RAW files are not decoded yet. Convert them to TIFF, JPEG or PNG first.

## Get it running

Download the package for your system from
[Releases](https://github.com/bespoke-code/ducttape/releases):

| System | Package | Install |
| --- | --- | --- |
| Ubuntu 24.04+, Debian 13+ | `.deb` | `sudo apt install ./ducttape_*.deb` |
| Omarchy, Arch | `.pkg.tar.xz` | `sudo pacman -U ./ducttape-*.pkg.tar.xz` |
| macOS, Apple silicon (M1 or newer) | `.pkg` | Open, then follow the installer |

These packages also install the `ducttape` command. For macOS there is a `.dmg`
too, without the command: drag the app to Applications.

Apple has not notarized the app, so macOS blocks each version once. Open the
package, or the app from the `.dmg`, and click **Done** in the warning, not
**Move to Trash**. Then go to **System Settings > Privacy & Security**, scroll
down and click **Open Anyway**, and again in the next warning.

### Build from source

You need [Rust](https://rustup.rs) 1.95 or newer and
[`just`](https://github.com/casey/just). On Linux, install the X11 or Wayland
development packages and a Vulkan or OpenGL driver. macOS uses Metal.

```sh
git clone https://github.com/bespoke-code/ducttape.git
cd ducttape
just run        # build and start the app, fast rebuilds
```

To install it for your user:

```sh
just install    # ~/.local/bin on Linux; ~/Applications on macOS
```

Open scans directly from a terminal:

```sh
ducttape ~/Pictures/roll-42/*.jpg
```

<details>
<summary><strong>Without <code>just</code></strong></summary>

```sh
cargo build --release
./target/release/ducttape
```

</details>

<details>
<summary><strong>Build installers (.deb, Arch package, .pkg, .dmg)</strong></summary>

`just release` runs all checks and writes the installers for the host into
`dist/`, with a `SHA256SUMS` file. Run it on each system and architecture that
you publish.

| System | Artifact | Install |
| --- | --- | --- |
| Ubuntu/Debian | `ducttape_<version>_<arch>.deb` | `sudo apt install ./dist/...deb` |
| Omarchy/Arch | `ducttape-<version>-1-<arch>.pkg.tar.xz` | `sudo pacman -U dist/...pkg.tar.xz` |
| macOS | `ducttape-<version>-macos-<arch>.pkg` | Open, then follow the installer |
| macOS, app only | `ducttape-<version>-macos-<arch>.dmg` | Open, then drag to Applications |

Ubuntu needs `dpkg-deb`. Arch needs `makepkg` from `base-devel`. The macOS app
is ad-hoc signed. Set `CODESIGN_IDENTITY` to sign with a Developer ID.

To publish a release, push a tag that matches the version in `Cargo.toml`, such
as `v0.1.0`. GitHub builds all packages and puts them in a draft release.

</details>

## Work with an agent

Claude Code and OpenCode can work on the roll in the open window: import a
folder, name the roll, group and stitch frames, invert, adjust, crop and export.
You see each step in the window and can pause the agent in the toolbar.

After you install ducttape, run:

```sh
ducttape mcp setup
```

This adds ducttape's MCP server to each of the two that is installed. If an
entry exists, the command checks it, and updates it if ducttape moved.

Without the command, as with the `.dmg`, click **Set Up** in **Settings > Agents**.

| Command | What it does |
| --- | --- |
| `ducttape mcp setup claude` | Set up only Claude Code. |
| `ducttape mcp setup opencode` | Set up only OpenCode. |
| `ducttape mcp setup --check` | Show what is set up. Changes nothing. |

Then open ducttape, start a new session of your agent and ask, for example:

> Import ~/Pictures/roll-42 into ducttape, stitch the panoramas and turn the
> negatives into positives.

To turn agents off, clear **Allow agents** in Settings.

<details>
<summary><strong>Add it by hand</strong></summary>

Use the full path of the program. `just install` puts it in
`~/.local/bin/ducttape`, and the Linux packages in `/usr/bin/ducttape`. On macOS,
the installer and the disk image use
`/Applications/ducttape.app/Contents/MacOS/ducttape`.

Claude Code:

```sh
claude mcp add --scope user ducttape -- ~/.local/bin/ducttape mcp
```

OpenCode 2:

```sh
opencode mcp add ducttape --global -- ~/.local/bin/ducttape mcp
```

Or add this to `~/.config/opencode/opencode.json`:

```json
{
  "mcp": {
    "servers": {
      "ducttape": {
        "type": "local",
        "command": ["/home/you/.local/bin/ducttape", "mcp"]
      }
    }
  }
}
```

</details>

## Contribute

Photographers and engineers are both welcome. A bug report with a pair of
scans that do not stitch is as useful as a pull request.

**Set up once:**

```sh
just install-hooks   # checks every push, cleans up merged branches
```

**Daily commands:**

| Command | What it does |
| --- | --- |
| `just run` | Start the app. Rebuilds in seconds. |
| `just check` | Formatting, clippy, tests and real-time preview budgets. |
| `just perf` | Performance tests only. |
| `just test-mutants` | Mutation tests, isolated in Docker. |

**Where things live:**

```
crates/
  domain/          roll, frame, scan, panorama, edits — no GUI, GPU or I/O
  application/     use cases: import, stitch, library, colour
  vision/          SIFT features, matching, homographies
  imaging/         decoding, compositing, EXIF, cache
  ui-core/         UI state and commands, independent of the toolkit
  renderer-wgpu/   GPU preview shader
  agent/           MCP server for agents, on top of the use cases
  ui-egui/         the window: toolbar, sidebar, inspector, sheets
  app/             the binary
```

The domain and UI state stay free of GUI, GPU, file system and vision
dependencies, so you can replace the UI or the renderer.

**Ground rules** (full list in [AGENTS.md](AGENTS.md)):

- Performance first: fast, low memory, a responsive UI.
- Standard library first; add a crate only when it clearly pays off.
- The UI follows the Apple Human Interface Guidelines. Photos and controls
  only; stitching diagnostics go to the log.
- Tests check behaviour and state, never strings in source or UI text.
- Conventional commits. Tell us *why*.

## License

Source available. Free to use, change and run for personal or commercial work.
You may not resell it or rebrand it. See [LICENSE.md](LICENSE.md).
