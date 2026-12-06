# LibreTV

LibreTV turns your Gizlet handheld into a ready-to-watch pocket theater. Launch straight into a live 4-column poster wall, sign in to your own Baidu Netdisk or Quark Drive by scanning a QR code on your phone, or connect a self-hosted LibreTV v2 server and direct JSON catalogs.

## Main Features

- **Auto-Loaded VOD Catalog & Dynamic Categories**: Once you save custom VOD sources or a direct source JSON, the Home Discover screen automatically loads the source's poster wall and dynamic horizontally scrollable categories with pagination, one-press jump to episodes, and instant switching across sources or built-in Hot Picks. Without custom sources, it launches into live *Hot Movies*, *Chinese Dramas*, *Overseas Series*, *Variety Shows*, and *Trending TV* walls.
- **Baidu Netdisk & Quark Drive**: Scan the on-screen QR code with the Baidu Netdisk or Quark phone app to browse your folders in poster-grid or list view, search files with built-in Chinese Pinyin input, auto-play the next episode in natural order, and resume from where you left off.
- **Handheld-Friendly Streaming**: Defaults to smooth 480p transcoded streams suited for the 640×480 screen and handheld Wi-Fi, with instant `X` switching to 720p or original-quality direct playback.
- **Phone LAN Companion & One-Click Source Tester**: Press `START` (or open Settings) to display a local-network QR code, batch-paste your own VOD sources (lines, domains, LibreTV JSON, or TVBox JSON), run concurrent reachability & HLS/MP4 stream checks locally on the handheld, and save only working sources alongside cloud cookies or a self-hosted LibreTV server.
- **Self-Hosted LibreTV & Parallel Direct Sources**: Works seamlessly with self-hosted LibreTV v2 instances (including proxy playback) as well as parallel multi-source search across local custom sources and JSON manifests.

## Tips

- Press `L` and `R` to switch across **Discover**, **Baidu**, **Quark**, **Recent**, and **Settings**, or to flip pages in lists and Pinyin candidates.
- Press `X` on Discover or inside a cloud drive to open the Chinese Pinyin / Latin search keyboard; during cloud playback, `X` cycles video quality (480p / 720p / Original).
- Press `Y` to refresh the current catalog or folder, or skip to the next episode / video during playback.
- `B` only navigates back or deletes text; press the handheld `FN` key anytime to save progress and exit LibreTV.
- Your watch history, cached covers, settings, and cloud sessions (`cloud.json`, mode `0600`) stay inside `GIZLET_SAVE_DIR` and can be cleared anytime from Settings.

## Credits

- Built with Rust, [rayui](https://github.com/gizlet/rayui), and Gizlet OS Runtime 1 GStreamer.
- Chinese Pinyin dictionary generated from [mozillazg/pinyin-data](https://github.com/mozillazg/pinyin-data) (MIT).
- Compatible with [LibreTV v2](https://github.com/LibreSpark/LibreTV).
