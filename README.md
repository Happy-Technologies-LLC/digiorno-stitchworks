# digiorno-stitchworks

Rust tools for working with Husqvarna/Viking Designer 1 embroidery media.

This project focuses on practical interoperability with real Designer 1 hardware. It can load and normalize Ink/Stitch JSON exports, write Designer 1 `SHV` design files, build `PHV`/`MHV` menu assets, assemble FAT12 floppy images, and manage Gotek slot images from both a CLI and a desktop GUI.

![Designer 1 GUI screenshot](docs/screenshot.png)

![Designer 1 Gotek Emulator Picture](docs/deskshot.png)

## Features

- Load and convert `.svg` (built-in digitizer), Ink/Stitch `.json`, Husqvarna/Viking `.shv` & `.vp3`, Brother `.pes`, Tajima `.dst`, Janome `.jef`, and Melco/Bernina `.exp` (with `.edr`/`.inf` color sidecars) — and export to `.SHV`, `.DST`, `.PES`, or Ink/Stitch `.json`.
- Validate generated `SHV` files by decoding the emitted stitch stream, with spatial needle-density analysis (`stitches/mm²`), hoop rotation suggestions, and strict preflight CI checks (`--strict`).
- Non-destructive geometry transforms and stitch prep in both CLI and Studio: rotate, mirror, scale, offset, auto-basting box (Stop #1), duplicate SHV stop merging, micro-stitch cleanup, and long-stitch splitting.
- Built-in SVG stitcher with `<style>` CSS parsing, dual fill+stroke border splitting, automatic tatami overlap knockout, nearest-neighbor + 2-opt sewing-order optimization, undo/redo, and interactive routing handles.
- Curated commercial thread spool matching (Madeira Rayon, Isacord, Brother, Sulky Rayon, Robison-Anton) or your own spool inventory (**My Threads**, `--thread-brand mine`) in Studio, CLI `inspect`, and printable operator sew-out sheets.
- Export a Designer 1 disk layout (`MENU_SEL.PHV`, `MENU_0X.MHV`, `DES0X_XX.SHV`) up to 24 designs across Menus 1–4, plus optional one-shot 1.44MB FAT12 `.img` packing (`export-disk --output-img`).
- Manage Gotek workspaces, slot images, device discovery (`list-devices`), verified writes (`--force`), and direct single-design or folder uploads from Studio.
- Preview designs in **Designer 1 Studio** (`egui` + `wgpu`) with PBR 3D fabric/thread materials (Linen, Denim, Terry, Velvet, Canvas; Rayon, Polyester, Cotton, Metallic), headless/GUI high-res 3D PNG mockup export (`render-3d`), 2D spatial density & stitch-length heatmaps, clickable preflight locators, 29-color SHV palette remapping, and real 600 SPM stitch playback.

## Night Court Script

Select **Night Court Script (Satin)** in the Studio lettering panel. Start with a 12–14 mm cap height, 100% spacing, Auto trim and underpath routing enabled. The renderer joins lowercase letters, routes each word together and keeps the dots on i and j separate. It supports A–Z, a–z, a space, comma and period. Digits and additional punctuation use the existing Heritage Serif satin glyphs where available.

Use `font = "night_court_script"` in a lettering recipe, or specify the font on SVG text directly.

```xml
<svg xmlns="http://www.w3.org/2000/svg" xmlns:d1="urn:designer1"
     width="100mm" height="100mm" viewBox="0 0 100 100">
  <text x="50" y="55" text-anchor="middle" font-size="18"
        d1:font="night_court_script">Fireheart</text>
</svg>
```

Designer 1 reads the font selection when it compiles the SVG. Other SVG viewers use their own text fonts. The [editable lettering masters](assets/fonts/night-court.svg) are embedded at build time. Each character group uses a local baseline of zero and 92 units per cap height. The two rails come first in each path, followed by the direction rungs.

- Mark the outgoing column with `data-join="exit"`. Its final curves follow the spacing of the next lowercase letter.
- Mark a separate, optional lead-in with `data-join="entry"`. It only appears after a marked exit. In “stars” the initial s starts with its body and the final s joins the r. Spaces, punctuation and line breaks interrupt the connection.
- Mark an upstroke that belongs to the letter with `data-join="start"`, as on r, x and z. After a marked exit it becomes one continuous column with the previous letter's tail. At the start of a word it is sewn as drawn.

For a generated join, end each exit rail and start each entry rail with at least two cubic Bézier segments. Place the last exit rung and first entry rung at the respective interior nodes. Designer 1 replaces the last exit segment and first entry segment with one smooth curve per rail, using the adjacent handles for direction and the rail positions for width. The joined column sews as part of the outgoing letter. Unmarked strokes such as the dot on i stay separate.

## Project Status

The format work here is empirical and machine-driven. `PHV`/`MHV` generation and the current `SHV` writer have been validated against known-good media and on-machine behavior documented in [FORMAT_NOTES.md](FORMAT_NOTES.md), but the Designer 1 formats are not fully specified by Husqvarna/Viking.

If you are changing machine-facing output, treat byte-for-byte comparisons and on-machine testing as the final authority.

## Binaries

This repository builds three user-facing binaries plus a compatibility CLI entrypoint:

- `designer1`: combined entrypoint; runs CLI subcommands by default and launches the GUI with `--gui`
- `designer1-cli`: CLI-only entrypoint for design conversion, validation, preview, and disk export
- `designer1-gui`: GUI-only entrypoint
- `designer1-gotek`: lower-level Gotek and FAT12 image management CLI
- `floppy-writer`: one-screen app that writes selected designs to a Designer 1 floppy. Windows is the normal sewing-PC build. A macOS build is provided so the owner can try the same screens in test mode.

## Build

```bash
cargo build
cargo build --release
```

Run the combined binary:

```bash
cargo run --bin designer1 -- --help
cargo run --bin designer1 -- --gui
cargo run --bin designer1 -- --gui path/to/design.json
```

Run the dedicated entrypoints:

```bash
cargo run --bin designer1-cli -- --help
cargo run --bin designer1-gui
cargo run --bin designer1-gotek -- --help
```

### Floppy Writer

Normal use writes only to a removable floppy under 1.5 MB:

```bash
cargo run --bin floppy-writer
```

Test mode is off unless `--test-floppy` is given. A folder then acts as a pretend floppy, using the same read, write, backup, replace, and verify steps. Real drives are not listed.

```bash
cargo run --bin floppy-writer -- --test-floppy ./pretend-floppy
cargo run --bin floppy-writer -- --test-floppy ./pretend-floppy --test-disk empty
cargo run --bin floppy-writer -- --test-floppy ./pretend-floppy --test-disk full
cargo run --bin floppy-writer -- --test-floppy ./pretend-floppy --test-disk over-limit
cargo run --bin floppy-writer -- --test-floppy ./pretend-floppy --test-disk unformatted
```

On macOS, unzip the CI artifact and double-click `Start-Test-Mode.command`. That opens test mode with the sample designs. Or run:

```bash
chmod +x floppy-writer
./floppy-writer --test-floppy ./pretend-floppy ./samples/*
```

If macOS blocks the unsigned build, allow it in System Settings → Privacy & Security, or run `xattr -d com.apple.quarantine floppy-writer`.

To build locally on an Apple Silicon Mac:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
cargo build --locked --release --bin floppy-writer
./target/release/floppy-writer --test-floppy ./pretend-floppy ./assets/floppy-writer-samples/*
```

The sample designs in `assets/floppy-writer-samples` were drawn for this app and are covered by the repository license.

### Local Install

Build release binaries and install them along with icons and the GUI desktop entry into `~/.local`:

```bash
./scripts/install-local.sh
# or:
mise run install
```

## CLI Usage

Convert any supported embroidery file (`.svg`, `.json`, `.shv`, `.pes`, `.dst`, `.vp3`, `.jef`, `.exp`) to `SHV`, `DST`, `PES`, or Ink/Stitch `JSON`, with optional transforms, basting box, and cleanup:

```bash
cargo run --bin designer1 -- convert design.pes \
  --output DESIGN01.SHV \
  --rotate 90 \
  --basting-box 5 \
  --merge-stops \
  --filter-short 0.3 \
  --split-long 7.0 \
  --strict \
  --validation-report design-readback.json

cargo run --bin designer1 -- convert design.svg --format dst --output design.dst
cargo run --bin designer1 -- convert design.svg --format pes --output design.pes
```

Inspect normalized design statistics, spatial density hotspots, preflight checks, commercial spool matches, and `.SHV` readback metrics:

```bash
cargo run --bin designer1 -- inspect design.json --thread-brand isacord --strict
cargo run --bin designer1 -- inspect DESIGN01.SHV
```

Render a photorealistic 3D PNG mockup headlessly from the CLI:

```bash
cargo run --bin designer1 -- render-3d design.svg \
  --output mockup.png \
  --fabric denim \
  --finish metallic \
  --cloth "#1f2937" \
  --tilt 28 \
  --width 1600 --height 1200
```

Write a multi-color SVG path preview (with optional jump/hoop/guide overlays) or an operator sew-out sheet:

```bash
cargo run --bin designer1 -- preview-svg design.json \
  --output design-preview.svg \
  --show-jumps \
  --hoop 100x100

cargo run --bin designer1 -- preview-svg DESIGN01.SHV \
  --output sew-out-sheet.svg \
  --sew-sheet \
  --thread-brand madeira
```

Validate a generated `SHV` file:

```bash
cargo run --bin designer1 -- validate-shv DESIGN01.SHV
```

Export a disk folder (and optionally pack a ready-to-write 1.44MB FAT12 `.img` in one step):

```bash
cargo run --bin designer1 -- export-disk ./disk-project \
  --disk-title "My Disk" \
  --menu-label "Menu 1" \
  --output-img ./disk-project.img
```

The disk export reads up to 24 SVG/JSON files from the root folder in filename order. The first six go to Menu 1, the next six to Menu 2, and so on. It writes Designer 1 menu assets alongside generated design files:

```text
disk-project/
  MENU_SEL.PHV
  MENU_01/
    DES01_01.SHV
    DES01_02.SHV
    ...
    MENU_01.MHV
  MENU_02/
    DES02_01.SHV   (7th design)
    ...
    MENU_02.MHV
  MENU_03/
    MENU_03.MHV
  MENU_04/
    MENU_04.MHV
```

## Gotek Workflow

Initialize a managed Gotek workspace:

```bash
cargo run --bin designer1-gotek -- init --root gotek
```

Pack workspace slot folders into `.floppy.img` files:

```bash
cargo run --bin designer1-gotek -- pack --root gotek
```

Write selected slots to a Gotek device or bank file:

```bash
cargo run --bin designer1-gotek -- write --root gotek /dev/sdX 1 2 3 --confirm-device
```

Verify selected slots against the device contents:

```bash
cargo run --bin designer1-gotek -- verify --root gotek /dev/sdX 1 2 3
```

Create a blank FAT12 floppy image:

```bash
cargo run --bin designer1-gotek -- mkimg blank.img --label DESIGNER1
```

Inspect a floppy image:

```bash
cargo run --bin designer1-gotek -- inspect-image blank.img
```

Inspect the Designer 1 menu layout and titles on a Gotek slot, or extract all files from a slot into a folder:

```bash
cargo run --bin designer1-gotek -- inspect-slot /dev/sdX 1
cargo run --bin designer1-gotek -- extract-slot /dev/sdX 1 --output ./slot-001
```

The Gotek CLI also supports raw slot reads, single-slot writes, single-slot verification, and `sync` to pack and write changed workspace slots in one step.

## GUI

Launch the desktop app with either:

```bash
cargo run --bin designer1 -- --gui [PATH]
```

or:

```bash
cargo run --bin designer1-gui [PATH]
```

The GUI is intended as both a working frontend and an inspection surface. It supports opening Ink/Stitch `.json` files, Designer 1 `.shv` files, or 3×2 disk folders (via file picker, startup argument, or drag-and-drop), automatic disk-folder change notifications/auto-reload, dark and light studio themes, preflight diagnostics, 29-color manual SHV palette overrides per stop, operator sew-out sheet SVG export, and direct Gotek slot browsing with in-canvas `.SHV` design preview and extraction.

Canvas shortcuts: `Space` (play/pause stitch order), `Home`/`End` (stitch 0 / final stitch), `←`/`→` and `Shift+←`/`→` (step 1 or 10 stitches), `[`/`]` (previous/next color stop), `V` (2D / 3D), `H` (cycle RGB / 4bpp / Length / Density heatmap), `G` (1 cm grid), `J` (jumps), `U` (placement guides), `F` / `+` / `-` (fit / zoom), `Ctrl+Z` / `Ctrl+Shift+Z` (Stitcher undo/redo), `Esc` (clear solo/selection), `?` (shortcuts help), `1–6` (select slot in the current menu), and `F5` / `Ctrl+R` (reload). Gotek uploads work for both multi-design disk folders (Whole slot or Menu 1–4) and single open designs.

### Placement guides

Guides are shapes you can see but never sew, such as a rivet, strap or cutting line. To make one, add `[guide]` to the Inkscape label of a shape, group or layer, or choose **Guide** as its Stitch Mode in the Stitcher tab. Everything inside a labeled group or layer becomes a guide.

- Guides appear in the 2D and 3D views. Toggle them with **Guides** or `U`.
- They use the SVG's stroke and fill colors. Fills are at most half opaque, and the canvas fills only convex shapes.
- They do not affect stitches, colors, centering, the hoop check or machine files.
- `preview-svg --show-guides` includes them in the preview.
- Ink/Stitch does not know the label. Also set `inkstitch:ignore_object="True"` on the shape, group or layer so it skips them. Designer 1 skips objects marked only with that attribute, without showing them.

### 3D embroidery preview

Open a design and click **3D** in the canvas toolbar, or press `V` to switch between the path and embroidery views. Both views share the playback position and selected thread stop.

- Drag horizontally to rotate and vertically to tilt up to 72° from overhead. The camera stays above the fabric.
- **Jumps** (`J`) lays down the loose thread carried between parts of a color stop, before trimming. Stitches sewn later cover it, so you can see which jumps would be trapped.
- Scroll to zoom toward the pointer. Right-drag or Shift-drag to pan. **Fit** (`F`) returns to a centered overhead view.
- Click the **Cloth** swatch to choose a fabric color and switch between procedural normal-mapped fabrics (**Linen**, **Denim**, **Terry**, **Velvet**, **Canvas**) and thread finishes (**Rayon**, **Polyester**, **Cotton**, **Metallic**). The app remembers your choices across sessions.
- Open **View** to adjust the camera angles, light direction, thread width, and 3D hoop frame overlay, or export a 1600×1200 PNG via **Export → Export 3D Studio Render (.png)…**.

The preview uses the decoded stitch order, original thread colors and any manual SHV color overrides. It estimates thread height at crossings. Fabric stretch, tension and puckering can change the physical result. Preview controls leave the machine files unchanged.

### App updates

Official x86-64 Windows and Linux builds can check for updates under **App updates**
in the GUI. Select **Check for Updates**, review the release notes, and select
**Download and Install** to download the matching GitHub release, verify its
SHA-256 digest, and restart into the new version. Update checks happen only when
requested. The application directory must be writable; if it is not, download the
release manually or run the app with suitable permissions. Package-managed and
other platform builds should use their normal installation method. Existing
versions without the updater must first be updated manually.

## Validation

For format or media changes, a useful workflow is:

```bash
cargo test --quiet
cargo check --quiet --bin designer1-gui --bin designer1-cli
cargo run --bin designer1 -- validate-shv path/to/file.SHV
cargo run --bin designer1 -- export-disk path/to/folder
```

For Gotek and disk image checks, use `designer1-gotek` together with standard tools such as `mdir`, `mcopy`, `xxd`, `cmp`, and `sha256sum`.

## Documentation

- [FORMAT_NOTES.md](FORMAT_NOTES.md): current format notes for `SHV`, `PHV`, `MHV`, disk layout, and verified constants
- `src/`: Rust implementation of the core library, CLI frontends, GUI, and Gotek tooling

## License

Licensed under either of:

- MIT
- Apache-2.0

at your option.

### Windows Gotek devices

The GUI remembers its last opened folder in `%LOCALAPPDATA%\designer1-rs\gui.toml`.
For raw Gotek media, run Designer 1 as administrator, then refresh the device list.
Initialized USB disks appear with their physical disk number, drive letters, capacity,
and slot count. A drive letter such as `D:\` and a path such as
`\\.\PhysicalDrive2` can also be entered directly. Check the disk number and
capacity before writing: slot writes replace data on the selected disk.

The application resolves a drive letter to the whole disk because later Gotek slots
lie beyond the mounted floppy volume. It supports single-extent volumes starting at
the beginning of the disk. Close Explorer windows and other programs using the
stick before writing; Designer 1 locks and dismounts its mounted volume while
writing. If a lock fails, close the other programs and retry. Use Windows' safely
remove hardware action before unplugging the device. Uninitialized media and
partitioned or multi-disk volumes are not automatically selected. Regular bank
image files do not require administrator access.
