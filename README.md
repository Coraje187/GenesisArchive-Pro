<div align="center">

# ⚡ GenesisArchive Pro (`v0.2.0`)

### The Modern, Blazing-Fast, 100% Free WinRAR & 7-Zip Alternative for Windows, Linux & macOS.

[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)
[![Release](https://img.shields.io/github/v/release/Coraje187/GenesisArchive-Pro)](https://github.com/Coraje187/GenesisArchive-Pro/releases)
[![Rust](https://img.shields.io/badge/Engine-Rust%202024-orange.svg)](https://www.rust-lang.org/)
[![Tauri v2](https://img.shields.io/badge/UI-Tauri%20v2%20%2B%20React%2019-24C8DB.svg)](https://tauri.app/)
[![Zstandard](https://img.shields.io/badge/Compression-Meta%20Zstandard-0080FF.svg)](https://facebook.github.io/zstd/)
[![Platform](https://img.shields.io/badge/Platform-Windows%20%7C%20Linux%20%7C%20macOS-lightgrey.svg)]()

**No 40-day nag screens. No license fees. No 1990s UI.**  
Built from the ground up in memory-safe Rust with Meta's Zstandard compression engine, zero-copy multi-part split archive support, AES-256 encryption, browser-style tabs, and in-memory quick-look previews.

</div>

---

## 📥 Downloads (`v0.2.0`)

Prebuilt native installers are published on the [GitHub Releases](https://github.com/Coraje187/GenesisArchive-Pro/releases) page:

* **Windows (x64):** `.exe` Setup Installer & `.msi` Enterprise Package
* **Linux (x86_64):** `.AppImage`, `.deb`, and `.rpm`
* **macOS (Apple Silicon):** `.dmg`

---

## 🚀 Why GenesisArchive Pro Beats Classic Archivers

| Feature | Classic WinRAR | GenesisArchive Pro (`v0.2.0`) |
| :--- | :--- | :--- |
| **Price & Licensing** | $29 Shareware / Nag-screen trial | **100% Free & Open Source Forever** |
| **Engine Speed** | Deflate / RAR5 (~50–150 MB/s) | **Meta Zstandard (`.tar.zst`) (1,000–1,600+ MB/s)** ⚡ |
| **Cross-Platform GUI** | Windows only (CLI on Linux/macOS) | **Native GUI on Windows, Linux & macOS** |
| **Split / Multi-Part Archives** | Supported | **Zero-copy `.zip.001`, `.7z.001`, `.z01` + `.zip`, `.tar.001` & Split Creation** |
| **File Previews** | Unpacks to `%TEMP%` & opens external app | **Instant In-Memory Quick-Look** (Images, Code syntax, Hex) |
| **Multi-Archive Tabs** | Spawns multiple top-level OS windows | **Tabbed Interface + Batch Extract + Drag & Drop** |
| **Security Shield** | Basic password prompt | **Pre-Extraction Auditor** (Zip Bombs, Path Traversals) + **AES-256 Encryption** |

---

## ✨ What's New in `v0.2.0`

* 🧩 **Multi-Part / Split Archive Extraction & Creation:**
  * Opens and extracts **`.zip.001`/`.002`/`.003`**, **`.7z.001`/`.002`/`.003`**, **`.z01`/`.z02` + `.zip`**, **`.tar.001`**, **`.tar.gz.001`**, and **`.tar.zst.001`** zero-copy (works no matter which part you click).
  * Create split archives right from **New Archive** (`10 MB Discord`, `25 MB Email`, `100 MB`, `700 MB CD`, `1 GB`, `4 GB FAT32`).
* 📦 **Batch Multi-Archive Extraction:** Select multiple `.zip`, `.7z`, `.rar`, `.tar`, or split archives at once and extract them all into organized subfolders (automatically deduplicates sibling split volumes).
* 🔐 **Password-Protected Archives (Read + Create):** Decrypts password-protected `.zip` (AES-256 & ZipCrypto), `.7z` (AES-256), and `.rar` archives, and creates AES-256 encrypted `.zip` archives.
* 📊 **Live Progress Bar & Cancel Button:** Real-time extraction/compression progress with instant cancellation for multi-GB archives.
* 🖱️ **Drag-and-Drop + 1-Click "Extract Here":** Drop single or multiple archives onto the window to open or batch-extract, or click **Extract Here** to unpack directly beside the archive.

---

## ⚡ Performance Benchmark

Tested live against identical 25 MB payloads using real-world streaming buffers:

```
Algorithm: Meta Zstandard (zstd - Level 3)
  ├── Compression Speed:   1,000 MB/s  (16.6x Faster)
  └── Decompression Speed: 1,667 MB/s  (15.7x Faster)

Algorithm: Standard Deflate / WinRAR style (Gzip - Level 6)
  ├── Compression Speed:   60 MB/s
  └── Decompression Speed: 106 MB/s
```

---

## 🌟 Core Features

* 🗂️ **Browser-Style Tabs:** Open, compare, and manage dozens of archives without cluttering your desktop.
* 👁️ **In-Memory Quick-Look Inspector:** Preview images (`.png`, `.jpg`, `.svg`, `.webp`, `.gif`), code/text, and raw hex bytes without writing to disk.
* 🛡️ **Built-in Security Auditor:** Flags Zip Bombs (>100:1 ratio), blocks `../` and drive-prefix path traversals, and warns on concealed executables/scripts.
* 🗜️ **Universal Format Support:**
  * **Extracts:** `.rar` (RAR4 & RAR5), `.zip`, `.7z`, `.tar`, `.tar.gz`, `.tgz`, `.tar.zst`, `.tzst`, and split volumes (`.001`–`.999`, `.z01`–`.z99`).
  * **Creates:** `.tar.zst`, `.zip` (with optional AES-256 encryption), `.7z`, `.tar.gz` — single file or split into volumes.
* 🌓 **Fluent Dark / Light Themes:** Clean desktop UI across Windows, Linux, and macOS.

---

## 🛠️ Building & Running from Source

### Prerequisites
1. **Node.js**: v20 or newer
2. **Rust Toolchain**: `rustup`, `cargo`, `rustc` (edition 2024)
3. **OS Requirements:**
   * **Windows:** Windows 10/11 (WebView2 pre-installed)
   * **Linux:** `sudo apt install libwebkit2gtk-4.1-dev libsoup-3.0-dev libayatana-appindicator3-dev librsvg2-dev patchelf build-essential libssl-dev`
   * **macOS:** Xcode Command Line Tools

### Development & Production Build
```bash
git clone https://github.com/Coraje187/GenesisArchive-Pro.git
cd GenesisArchive-Pro

npm install
npm run tauri dev      # Development mode
npm run tauri build    # Production installer (.exe/.msi, .AppImage/.deb/.rpm, .dmg)
```

---

## ⚖️ Clean-Room Architecture, License & Trademarks

Copyright © 2026 **Coraje187** / **Genesis Grid Labs** ([genesisgridlabs.com](https://genesisgridlabs.com))

This project is open-source software licensed under the [Apache License 2.0](LICENSE).

GenesisArchive Pro is designed 100% clean-room in Rust and TypeScript using open compression standards (Meta Zstandard, PKWARE ZIP, 7-Zip LZMA, POSIX TAR) and open decompression libraries for RAR4/RAR5. WinRAR® is a registered trademark of win.rar GmbH; any references are strictly descriptive under nominative fair use.

**"GenesisArchive Pro"** and **"Genesis Grid Labs"** are project names and marks owned by Coraje187 / Genesis Grid Labs. You are free to fork, modify, and redistribute the source code under the terms of the Apache-2.0 license, provided you retain the [NOTICE](NOTICE) file and do not use the GenesisArchive Pro or Genesis Grid Labs names, logos, or branding to endorse or represent derivative forks without prior written permission.
