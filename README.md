# FastThumbnails

A lightweight, blazingly fast Windows File Explorer **Shell Thumbnail Provider** (`IThumbnailProvider` + `IInitializeWithStream`) written in **Rust**.

No background service, no tray icon, and **0% CPU / 0 MB RAM at idle** — Windows Explorer loads the COM DLL on demand only when generating uncached thumbnails.

## Supported Formats

| Format | Extensions | How it works |
| :--- | :--- | :--- |
| **Adobe Photoshop** | `.psd`, `.psb` | Reads only the header and `8BIM` Image Resources (`1036` / `1033`) to extract the embedded JPEG thumbnail in milliseconds without loading layers. Falls back to seeking directly over the Layer & Mask section to decode the flattened composite image if no embedded thumbnail is present. |
| **Adobe Illustrator / PDF** | `.ai`, `.pdf` | Renders page 1 of PDF-compatible `.ai` and `.pdf` files using Windows's built-in `Windows.Data.Pdf` engine on a dedicated MTA worker thread (preventing STA deadlocks in `dllhost.exe`). |
| **SVG** | `.svg`, `.svgz` | Vector-rendered in memory with [`resvg`](https://github.com/RazrFalcon/resvg). |
| **Raster / Game Dev** | `.jpeg`, `.tga`, `.hdr`, `.qoi`, `.webp` | Fast decoding via [`zune-jpeg`](https://github.com/etemesi254/zune-image) and [`image`](https://github.com/image-rs/image). |

## Installation

### Option 1: Standalone Installer (`FastThumbnails-Setup.exe`)

Download `FastThumbnails-Setup.exe` from the [Releases](../../releases) page and run it:
- Installs `psd_thumbnail_provider.dll` to `%LocalAppData%\FastThumbnails`
- Registers the COM handler in `HKCU\Software\Classes` (no administrator privileges required)
- Registers an entry in **Windows Settings → Apps → Installed apps** for clean uninstallation
- Optionally sets **Large Icons** as the default Explorer folder view (`--large-icons`)

CLI flags:
```powershell
# Silent install
FastThumbnails-Setup.exe --quiet

# Silent install + set Large Icons as default Explorer view
FastThumbnails-Setup.exe --quiet --large-icons

# Uninstall
FastThumbnails-Setup.exe --uninstall
```

> **Note:** If you don't see thumbnails immediately in an already-open folder, switch to **Large Icons** (`Ctrl + Shift + 2`) and press **F5** (or restart Explorer / clear the Windows thumbnail cache).

## Building from Source

Requires Rust (`x86_64-pc-windows-gnu` or `x86_64-pc-windows-msvc`).

```powershell
# 1. Run unit tests
cargo test --lib

# 2. Build the COM thumbnail provider DLL first (embedded into the installer)
cargo build --release --lib

# 3. Build the standalone Setup executable
cargo build --release --bin FastThumbnails-Setup
```

The compiled installer will be at `target/release/FastThumbnails-Setup.exe`.

## License

[MIT](LICENSE)
