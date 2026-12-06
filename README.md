# Klar File

A clean, fast, zero-telemetry cross-platform file manager built in Rust under [klarware](https://github.com/klarware).

## Architecture

- **`crates/klar-file-core`** — Pure Rust file management engine (zero GUI dependencies):
  - Directory listing, sorting (directories first + Name/Type/Size/Modified), live filtering, hidden files toggle
  - Back/Forward/Up navigation history, breadcrumbs, Quick Access & drive discovery
  - Safe file operations: collision-free copy/cut/paste, recursive copy with self-copy prevention, rename, mkdir, Recycle Bin / Trash (`trash`), OS open/reveal/terminal
  - Zero-dependency rotating file logger & panic hook
- **`crates/klar-file-gui`** — Cross-platform `iced` GUI frontend with Klarware dark menu bar, sidebar, clickable breadcrumbs + editable path bar (`Ctrl+L`), live filter (`Ctrl+F`), sortable columns, and confirmation modals
- **`crates/klar-file`** — CLI binary with Windows GUI subsystem and embedded icon

## Usage

```bash
# Run on Linux / WSL
just run [dir]

# Cross-compile and run natively on Windows
just run-win [dir]

# Format, lint, and test
just check
```
