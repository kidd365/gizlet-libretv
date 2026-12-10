# CineBox

CineBox opens directly to your saved VOD catalog on your Gizlet handheld. You can also scan a QR code to access your Baidu Netdisk or Quark Drive, or connect a self-hosted LibreTV v2 server.

## Main Features

- **Auto-collapsing Deck Rail & Ambient Cinema UI.** A slim collapsible left icon rail with the app icon frees full vertical height for a 4-column 2:3 full-bleed poster wall, one-click Continue Watching strip, and adaptive ambient poster-tinted backdrop; during playback, press `Y` to open the floating 3-tab drawer (Episodes / Quality / Decoder Info) without leaving the video.
- **Home catalogs and grouped categories.** CineBox reopens your last selected source or starts with your first saved source. Press `L2` or `R2` to move between main categories and use the D-pad to choose a subcategory.
- **Favorites & Recent.** Save a title or an individual episode on the Episodes page. Press `R` from Discover to open Favorites, with mini-posters and aligned watch-progress bars in Recent.
- **Handheld VOD playback.** CineBox selects a 540p-or-lower HLS rendition when available. Supported direct HLS sources fetch upcoming segments in parallel and continue buffering while paused.
- **Baidu Netdisk & Quark Drive**: Scan the on-screen QR code with the Baidu Netdisk or Quark phone app to browse your folders in poster-grid or list view, search files with built-in Chinese Pinyin input, auto-play the next episode in natural order, and resume from where you left off.
- **Handheld-Friendly Streaming**: Defaults to smooth 480p transcoded streams suited for the 640×480 screen and handheld Wi-Fi, with instant `X` switching to 720p or original-quality direct playback.
- **Phone LAN Companion & One-Click Source Tester**: Press `START` (or open Settings) to display a local-network QR code, batch-paste your own VOD sources (lines, domains, LibreTV JSON, or TVBox JSON), run concurrent reachability & HLS/MP4 stream checks locally on the handheld, and save only working sources alongside cloud cookies or a self-hosted LibreTV server.
- **Self-Hosted LibreTV & Parallel Direct Sources**: Works seamlessly with self-hosted LibreTV v2 instances (including proxy playback) as well as parallel multi-source search across local custom sources and JSON manifests.

## Tips

- Press `L` and `R` to switch across **Discover**, **Favorites**, **Baidu**, **Quark**, **Recent**, and **Settings**, or to flip pages in lists and Pinyin candidates.
- Press `X` on Discover or inside a cloud drive to open the Chinese Pinyin / Latin search keyboard; during cloud playback, `X` cycles video quality (480p / 720p / Original).
- Press `Y` to refresh the current catalog or folder, or skip to the next episode / video during playback.
- Press `B` to go back or delete text. Press the handheld `FN` key anytime to save progress and exit CineBox.
- Your watch history, cached covers, settings, and cloud sessions (`cloud.json`, mode `0600`) stay inside `GIZLET_SAVE_DIR` and can be cleared anytime from Settings.

## Credits

- Built with Rust, [rayui](https://github.com/gizlet/rayui), and Gizlet OS Runtime 1 GStreamer.
- Chinese Pinyin dictionary generated from [mozillazg/pinyin-data](https://github.com/mozillazg/pinyin-data) (MIT).
- Compatible with [LibreTV v2](https://github.com/LibreSpark/LibreTV).
