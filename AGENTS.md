# CineBox (影盒)

Handheld media discovery and personal cloud-drive video player for Gizlet OS (`640×480` R36S screen), combining a collapsible left-rail ambient poster wall, QR login for Baidu Netdisk and Quark Drive, and LibreTV v2 / direct-source playback. Setup, controls, and key files are in [README.md](README.md).

## Commands

Run these from the repository root. `./scripts/dev.sh test` must pass before each commit. Also run `./scripts/dev.sh package` after changing the build, packaging, assets, or `gizlet.toml`.

| Command | Does |
| --- | --- |
| `./scripts/dev.sh run` | Builds the desktop media preview and opens CineBox in a `640×480` window |
| `./scripts/dev.sh build` | Compiles the host binary and `libgizlet_libretv_media.so` with `--locked --features media` |
| `./scripts/dev.sh test` | Runs Rust unit tests (`cargo test --locked --features media`) |
| `./scripts/dev.sh package` | Writes the `.gzl` packages declared in `gizlet.toml` to `dist/` |

## Gizlet rules

- `gizlet.toml` describes the app for the Store and devices, as the [format specification](https://github.com/gizlet/gizlet/blob/main/docs/gizlet-toml.md) defines. Keep `id`, the package targets, and the save layout compatible with released versions.
- Every push to `main` publishes the development release `<version>-dev.<run number>` through CI, to the Store's dev channel. The tag `v<version>` on a commit in `main` publishes the stable release; after it, open a pull request that raises `version`. Keep `version` plain, without a `-` or `+` suffix, and change it only after a stable release or for an agreed release.
- Design for the R36S: a `640×480` screen, every screen usable with the D-pad, A, and B, and keyboard equivalents on desktop. Confirm and back follow the Launcher's A/B setting in `GIZLET_SWAP_AB`.
- Discover uses L2/R2 for main categories and the D-pad for subcategories. L/R switch tabs. Episode selection and Favorites offer visible actions and X shortcuts. Use mapped rayui controls.
- Read the keyboard and controllers through `rayui` (`v0.6.0`, which integrates `gizlet-device-input`), applying the player's mapping everywhere without adding a custom key table. Use `rayui::media` for the system audio session when the Runtime supports it.
- Keep saves, favorites (`favorites.json`), poster cache, and cloud sessions (`cloud.json`, mode `0600`) under `GIZLET_SAVE_DIR`. Choose localized text from `GIZLET_LANG`.
- Use the Y panel's quality tab for cloud and multivariant HLS playback. Keep automatic screen selection separate from explicit cloud preferences. Original requires a direct file. Manage saved network videos under Recent and in `src/network.rs`. Keep full URLs and their progress out of device sync.
- Local videos and downloads are confined to user-selected media folders. Keep local paths, pairing keys, and account data out of diagnostics and TV requests. Test interface changes with `tools/playback-check.py` as described in the README.
- Full-screen playback uses R to discover AirPlay receivers and L to select VOD episodes for caching. Keep automatic discovery in `src/airplay/discovery.rs` active only while the picker is open. List receiver names, require explicit selection before casting, and keep address entry out of the picker. Y opens episode caching on the detail page. Keep cached episodes separate from temporary next-episode prefetching.
- Ship only code and assets the project may redistribute. Record each third-party asset in `ASSETS.md` and keep the license notices of copied code and fonts under `licenses/`.
- Keep `README.md` and this file current when commands, controls, structure, or rules change.

Started with [gizlet/skill](https://github.com/gizlet/skill) at `2f76ee12acfa84d75ff9385fe3c80b717067f6e2`. Use its migration guide to adopt newer conventions.
