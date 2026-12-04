# Photo Background Remover (`v0.2.1`)

Offline, on-device cross-platform desktop application written in pure Rust (`eframe` / `egui`) for high-detail photo background removal using the MIT-licensed **BiRefNet** ONNX model and **ONNX Runtime** (DirectML on Windows `x64`/`arm64`, CoreML on Apple Silicon macOS, and multi-threaded CPU fallback everywhere).

---

## Why Photo Background Remover?

Unlike Python scripts (`rembg`), node workflows (ComfyUI), or browser/WebView wrappers, **Photo Background Remover** compiles into a native pure-Rust desktop binary and packages the AI model directly inside each platform installer:

- **100% Air-Gapped & Private:** Pre-bundles `BiRefNet` (`1024×1024` FP32 ONNX) inside every installer so it works completely offline on first launch—no API keys, cloud uploads, Hugging Face downloads, or ONNX Runtime telemetry.
- **Zero Runtime Dependencies:** Pure native `eframe`/`egui` UI—no Python, Node.js, Chromium/WebView, or CUDA toolkit needed.
- **Native Hardware Acceleration + Automatic Fallback:** Uses DirectML on Windows (`x64` and `arm64`), CoreML on Apple Silicon (`macOS 13.4+`), and multi-threaded CPU on Linux (`x64` and `arm64`), automatically falling back cleanly to CPU if GPU execution fails.
- **Production-Ready Output Defaults:** Applies EXIF auto-orientation on load, cleans color fringing with multi-level foreground color decontamination, strips camera/GPS EXIF metadata on PNG/WebP export, and prevents overwrites with `_nobg_1` naming.
- **Interactive Inspector & Batch Queue:** Includes a draggable Before/After split view, zoom/pan, backdrop toggles (`Checkerboard`, `Dark`, `Light`), instant edge-cleanup toggle, and recursive folder batch processing.

Download prebuilt installers for **Windows (`x64` & `arm64`)**, **macOS (Apple Silicon `arm64`)**, and **Linux (`x64` & `arm64`)** on the [Releases page](https://github.com/ajfrod-afk/photo-bg-remover/releases/latest).

---

## Screenshots

### Single Photo Mode — Before / After Split Inspector
![Single Photo Mode showing Before and After BiRefNet cutout over checkerboard](docs/screenshots/single-split.png)

### Batch Queue Mode — Recursive Folder Processing
![Batch Queue Mode showing completed multi-photo processing summary](docs/screenshots/batch-queue.png)

---

## Changelog & Summary of All Changes

### `v0.2.1` — Light-Mode Dark Theme Fix, Batch Layout Polish & Screenshots
- **UI Theme & Layout Fixes ([`src/app.rs`](src/app.rs)):**
  - Explicitly locked `configure_visuals` to `egui::Theme::Dark` (`ctx.set_theme(egui::Theme::Dark)` + `ctx.set_visuals_of(egui::Theme::Dark, visuals)`) so systems using Light Mode don't render dark text over dark `#0e1014` panels.
  - Separated the Batch Queue output folder row from the format/Edge Color Cleanup/`Start Batch` controls so long folder paths never clip UI controls.
- **macOS CoreML Linking & Apple Silicon Fixes ([`build.rs`](build.rs), [`packaging/macos/build_dmg.sh`](packaging/macos/build_dmg.sh), [`.github/workflows/release.yml`](.github/workflows/release.yml)):** Added `-fapple-link-rtlib` for macOS CoreML compatibility and set the `13.4` deployment target (`LSMinimumSystemVersion`).
- **Windows & Linux ARM64 & Documentation ([`packaging/`](packaging), [`docs/screenshots/`](docs/screenshots), [`README.md`](README.md)):** Parameterized Windows packaging for `x64` and native `arm64` (`aarch64-pc-windows-msvc`), added native Linux ARM64 (`ubuntu-24.04-arm`, `.deb` & `.tar.gz`) release builds, added real Single Photo and Batch Queue screenshots to the README, and bumped release to `v0.2.1`.

### `v0.2.0` — Versioning, Cross-Platform Installers & GitHub Release Pipeline
- **Software Versioning:** Bumped [`Cargo.toml`](Cargo.toml) to `0.2.0` and displayed `v0.2.0` (`env!("CARGO_PKG_VERSION")`) in the native window title ([`src/main.rs`](src/main.rs)) and top bar ([`src/app.rs`](src/app.rs)).
- **Cross-Platform Runtime & File Explorer Support ([`Cargo.toml`](Cargo.toml), [`build.rs`](build.rs), [`src/model.rs`](src/model.rs), [`src/app.rs`](src/app.rs)):**
  - Target-gated `ort` features in [`Cargo.toml`](Cargo.toml): `directml` on Windows, `coreml` on macOS, and CPU ONNX Runtime on Linux.
  - Added [`build.rs`](build.rs) to embed macOS (`@executable_path/../Frameworks`) and Linux (`$ORIGIN`, `$ORIGIN/../lib/photo-bg-remover`) RPATHs so packaged installers locate bundled ONNX Runtime shared libraries automatically.
  - Generalized `ComputePreference::AutoAccel` and `ActiveProvider` (`DirectMl`, `CoreMl`, `Cpu`) and expanded `discover_default_model()` to locate `birefnet.onnx` inside portable folders, macOS `.app/Contents/Resources/models/`, and Linux `/usr/share/photo-bg-remover/models/`.
  - Updated `reveal_in_explorer` and `open_folder` to use `explorer` (Windows), `open` (macOS), and `xdg-open` (Linux).
- **Multi-Platform Installers & CI/CD ([`packaging/`](packaging), [`.github/workflows/release.yml`](.github/workflows/release.yml)):**
  - **Windows (x64 & ARM64):** Added Inno Setup script ([`packaging/windows/installer.iss`](packaging/windows/installer.iss)) and build script ([`packaging/windows/build_installer.ps1`](packaging/windows/build_installer.ps1)) producing `PhotoBackgroundRemover-v0.2.0-Windows-x64-Setup.exe`, `PhotoBackgroundRemover-v0.2.0-Windows-x64-Portable.zip`, `PhotoBackgroundRemover-v0.2.0-Windows-arm64-Setup.exe`, and `PhotoBackgroundRemover-v0.2.0-Windows-arm64-Portable.zip` (with optional `vc_redist.{x64,arm64}.exe` silent checks).
  - **macOS:** Added [`packaging/macos/build_dmg.sh`](packaging/macos/build_dmg.sh) producing `Photo Background Remover.app` and Apple Silicon (`arm64`) `.dmg` disk images.
  - **Linux:** Added [`packaging/linux/build_deb.sh`](packaging/linux/build_deb.sh) (`.deb` package with `.desktop` launcher) and [`packaging/linux/build_tarball.sh`](packaging/linux/build_tarball.sh) (portable `.tar.gz`).
  - **Model Fetch Helpers:** Added [`scripts/fetch-model.ps1`](scripts/fetch-model.ps1) and [`scripts/fetch-model.sh`](scripts/fetch-model.sh) so source checkouts and CI runners can download `birefnet.onnx` cleanly without committing a 928 MiB binary into Git.
  - **GitHub Actions Release Workflow:** Added [`.github/workflows/release.yml`](.github/workflows/release.yml) to automatically build Windows (`x64` & `arm64`), macOS (Apple Silicon `arm64`), and Linux installers + `SHA256SUMS.txt` and publish them to GitHub Releases on `v*` tags.

### `v0.1.0` — Initial Offline Desktop Application
- **Project Scaffold & Build Profiles ([`Cargo.toml`](Cargo.toml), [`.gitignore`](.gitignore)):** Configured Rust 2024 edition (`opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, `incremental = false`) and Google Drive-safe `.gitignore`.
- **Offline Model (`models/birefnet.onnx`):** Integrated MIT-licensed `onnx-community/BiRefNet-ONNX` FP32 (`972,666,916` bytes, `1024×1024` input) for 100% air-gapped local execution with zero runtime network code.
- **Image Pipeline & Edge Decontamination ([`src/imaging.rs`](src/imaging.rs)):** Added `JPG`, `PNG`, `WebP`, `BMP`, and `TIFF` decoding with EXIF auto-orientation, metadata-stripped PNG/WebP export, SIMD bilinear resizing, sigmoid matte upscaling, multi-level foreground color decontamination (`estimate_foreground_multilevel`), and `_nobg_1` collision numbering.
- **ONNX Runtime Engine & Worker ([`src/model.rs`](src/model.rs), [`src/worker.rs`](src/worker.rs)):** Implemented singleton `ort::Environment` (`with_telemetry(false)`), dynamic I/O tensor inspection, automatic GPU-to-CPU fallback (including DirectML TDR `0x887A0020` handling), background worker channels, and mid-inference cancellation via `RunOptions::terminate()`.
- **Native Desktop UI ([`src/app.rs`](src/app.rs), [`src/main.rs`](src/main.rs)):** Built Single Photo Mode (drag-and-drop, Before/After split slider, zoom/pan, `Checkerboard`/`Dark`/`Light` backdrop toggle, instant edge cleanup toggle, `Save Cutout`/`Save As...`/`Reveal File`) and Batch Queue Mode (files/folders, subfolder toggle, progress bar, cancel, error summary).

---

## Does the End User Need to Install Anything Else?

- **End Users (from GitHub Releases Installers):**
  - **No separate AI model download required:** Every installer and portable archive bundles `birefnet.onnx` (`~928 MiB`) directly inside the package.
  - **Windows (`x64` & `arm64`):** The CI-built `Setup.exe` bundles `DirectML.dll` and the matching `vc_redist.{x64,arm64}.exe` (installing Microsoft Visual C++ Runtime silently only if missing); for the portable `.zip`, most Windows 10/11 PCs already have VC++ Runtime, and no Python, Rust, or CUDA installation is required.
  - **macOS (Apple Silicon `arm64` `.dmg`):** Bundles `libonnxruntime.dylib` and `birefnet.onnx` inside `Photo Background Remover.app` — drag to Applications and open (unsigned open-source builds may require right-click → **Open** on first launch).
  - **Linux (`x64` & `arm64` `.deb` / `.tar.gz`):** Bundles `libonnxruntime` and `birefnet.onnx`. Installing via `sudo apt install ./PhotoBackgroundRemover-v0.2.1-Linux-amd64.deb` (or `Linux-arm64.deb` on ARM64) automatically resolves standard system X11/Wayland/font/OpenGL/Vulkan libraries.

---

## Portable Windows Bundle (`dist/`)

The local Windows portable bundle is ready in [`dist/`](dist):
- [`dist/photo-bg-remover.exe`](dist/photo-bg-remover.exe)
- [`dist/DirectML.dll`](dist/DirectML.dll)
- [`dist/models/birefnet.onnx`](dist/models/birefnet.onnx)

And [`release-artifacts/`](release-artifacts) holds packaged portable archives / installers built locally.

---

## Publishing to GitHub & Building All Installers Automatically

Because `models/*.onnx`, `target/`, `dist/`, and `release-artifacts/` are excluded in [`.gitignore`](.gitignore), pushing the repository stays lightweight while GitHub Actions builds and attaches the ~1 GB offline installers for Windows, macOS, and Linux to your GitHub Release.

1. **Create an empty repository on GitHub** (do not initialize with a README or `.gitignore`).
2. **Initialize Git and push from this folder** (install Git first with `winget install Git.Git` if not installed):
   ```powershell
   cd "g:\My Drive\Photo backround removal"
   git init -b main
   git add .
   git commit -m "Release v0.2.1: offline Rust background remover with multi-platform installers"
   git remote add origin https://github.com/ajfrod-afk/photo-bg-remover.git
   git push -u origin main
   ```
3. **Tag a release to trigger Windows, macOS, and Linux installer builds:**
   ```powershell
   git tag v0.2.1
   git push origin v0.2.1
   ```
4. Open the **Actions** tab on GitHub to monitor the builds; once finished, all installers (`Windows-x64-Setup.exe`, `Windows-x64-Portable.zip`, `Windows-arm64-Setup.exe`, `Windows-arm64-Portable.zip`, `macOS-arm64.dmg`, `Linux-amd64.deb`, `Linux-x64.tar.gz`, `Linux-arm64.deb`, `Linux-arm64.tar.gz`, and `SHA256SUMS.txt`) appear automatically under **Releases**.

---

## Building & Testing Locally

```powershell
# Download offline model (only needed on a fresh source clone)
./scripts/fetch-model.ps1   # Windows
./scripts/fetch-model.sh    # macOS / Linux

# Run unit tests
cargo test --release

# Run unit tests + end-to-end BiRefNet inference smoke test
cargo test --release -- --include-ignored --nocapture

# Build Windows portable zip (and Setup.exe if Inno Setup 6 is installed)
./packaging/windows/build_installer.ps1
./packaging/windows/build_installer.ps1 -ArchLabel arm64   # Cross-build for Windows ARM64
```

---

## License

Licensed under the [MIT License](LICENSE). Model weights are from the MIT-licensed [BiRefNet-ONNX](https://huggingface.co/onnx-community/BiRefNet-ONNX) release.
