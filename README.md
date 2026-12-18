# digiorno-stitchworks

Rust tools for working with Husqvarna/Viking Designer 1 embroidery media.

This project focuses on practical interoperability with real Designer 1 hardware. It can load and normalize Ink/Stitch JSON exports, write Designer 1 `SHV` design files, build `PHV`/`MHV` menu assets, assemble FAT12 floppy images, and manage Gotek slot images from both a CLI and a desktop GUI.

![Designer 1 GUI screenshot](docs/screenshot.png)

![Designer 1 Gotek Emulator Picture](docs/deskshot.png)

## Features

- Convert Ink/Stitch JSON into Designer 1 `SHV` files.
- Validate generated `SHV` files by decoding the emitted stitch stream.
- Export a single-menu Designer 1 disk layout with `MENU_SEL.PHV`, `MENU_0X.MHV`, and `DES01_XX.SHV`.
- Build and inspect 1.44MB FAT12 floppy images for Designer 1 media.
- Manage Gotek workspaces, slot images, device writes, and verification.
- Replace a complete Gotek slot or update only Menu 1–4 while preserving the other menus.
- Preview designs and machine-style graphics in an `egui` desktop app (Designer 1 Studio) with dark/light themes, zoom-aware stitch depth, stitch-length heatmap, preflight diagnostics, 29-color SHV palette remapping, color-stop scrubbing, operator sew-out sheet export, and live folder change detection.
- Export multi-color vector previews and print-friendly SVG operator sew-out sheets from either JSON or `SHV` inputs.
- Browse, preview in-canvas, save, or extract files directly from individual Gotek floppy slots.

## Project Status

The format work here is empirical and machine-driven. `PHV`/`MHV` generation and the current `SHV` writer have been validated against known-good media and on-machine behavior documented in [FORMAT_NOTES.md](FORMAT_NOTES.md), but the Designer 1 formats are not fully specified by Husqvarna/Viking.

If you are changing machine-facing output, treat byte-for-byte comparisons and on-machine testing as the final authority.

## Binaries

This repository builds three user-facing binaries plus a compatibility CLI entrypoint:

- `designer1`: combined entrypoint; runs CLI subcommands by default and launches the GUI with `--gui`
- `designer1-cli`: CLI-only entrypoint for design conversion, validation, preview, and disk export
- `designer1-gui`: GUI-only entrypoint
- `designer1-gotek`: lower-level Gotek and FAT12 image management CLI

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

### Local Install

Build release binaries and install them along with icons and the GUI desktop entry into `~/.local`:

```bash
./scripts/install-local.sh
# or:
mise run install
```

## CLI Usage

Convert Ink/Stitch JSON to `SHV`:

```bash
cargo run --bin designer1 -- convert design.json \
  --output DESIGN01.SHV \
  --signature official \
  --validation-report design-readback.json
```

Inspect normalized design statistics, preflight checks, and `.SHV` readback metrics from either `.json` or `.shv`:

```bash
cargo run --bin designer1 -- inspect design.json
cargo run --bin designer1 -- inspect DESIGN01.SHV
```

Write a multi-color SVG path preview (with optional jump/hoop overlays) or an operator sew-out sheet from either `.json` or `.shv`:

```bash
cargo run --bin designer1 -- preview-svg design.json \
  --output design-preview.svg \
  --show-jumps \
  --hoop 100x100

cargo run --bin designer1 -- preview-svg DESIGN01.SHV \
  --output sew-out-sheet.svg \
  --sew-sheet
```

Validate a generated `SHV` file:

```bash
cargo run --bin designer1 -- validate-shv DESIGN01.SHV
```

Export a single-menu disk folder from JSON inputs in a directory:

```bash
cargo run --bin designer1 -- export-disk ./disk-project \
  --disk-title "My Disk" \
  --menu-label "Menu 1"
```

The disk export expects JSON files in the root folder and writes Designer 1 menu assets alongside generated design files:

```text
disk-project/
  MENU_SEL.PHV
  MENU_01/
    DES01_01.SHV
    DES01_02.SHV
    ...
    MENU_01.MHV
  MENU_02/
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

Canvas shortcuts: `Space` (play/pause stitch order), `←`/`→` and `Shift+←`/`→` (step 1 or 10 stitches), `[`/`]` (previous/next color stop), `H` (cycle RGB / 4bpp / Stitch-Length Heatmap), `G` (1 cm grid), `J` (jumps), `F` (fit/reset view), `1–6` (select slot), and `F5` / `Ctrl+R` (rebuild folder). Gotek uploads can either replace the complete slot with the existing single-menu layout or replace one selected `MENU_0X` directory while preserving the other menus and root files.

### 3D embroidery preview

Open a design and click **3D** in the canvas toolbar, or press `V` to switch between the path and embroidery views. Both views share the playback position and selected thread stop.

- Drag horizontally to rotate and vertically to tilt up to 72° from overhead. The camera stays above the fabric.
- Scroll to zoom toward the pointer. Right-drag or Shift-drag to pan. **Fit** (`F`) returns to a centered overhead view.
- Click the **Cloth** swatch to choose a fabric color. The app remembers it across sessions.
- Open **View** to adjust the camera angles, light direction and thread width.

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
