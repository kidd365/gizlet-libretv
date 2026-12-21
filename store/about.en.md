# CineBox

CineBox opens directly to your saved VOD catalog on your Gizlet handheld. You can also scan a QR code to access your Baidu Netdisk or Quark Drive, or connect a self-hosted LibreTV v2 server.

## Main Features

- **Display and playback.** Choose from four interface sizes and set the player size, seek interval and auto-hide time. Press `Y` to open playback settings, including speed, aspect ratio, audio tracks and text subtitles.
- **Local library.** Browse folders and group episodes by season, with artwork, playback progress and support for sidecar SRT and ASS subtitles.
- **Home catalogs and grouped categories.** CineBox reopens your last selected source or starts with your first saved source. Press `L2` or `R2` to move between main categories and use the D-pad to choose a subcategory.
- **Favorites & Recent.** Save a title or an individual episode on the Episodes page. Press `R` from Discover to open Favorites, with mini-posters and aligned watch-progress bars in Recent.
- **Handheld VOD playback.** CineBox picks an HLS rendition to match your display when available. Supported direct HLS sources fetch upcoming segments in parallel and continue buffering while paused.
- **Baidu Netdisk & Quark Drive**: Scan the on-screen QR code with the Baidu Netdisk or Quark phone app to browse your folders in poster-grid or list view, search files with built-in Chinese Pinyin input, auto-play the next episode in natural order, and resume from where you left off.
- **Automatic stream quality**. CineBox prefers 720p on displays with a short edge of at least 720 pixels and 480p on smaller displays. When a cloud drive lacks the preferred resolution, CineBox tries lower resolutions.
- **Phone LAN Companion & One-Click Source Tester**: Press `START` (or open Settings) to display a local-network QR code, batch-paste your own VOD sources (lines, domains, LibreTV JSON, or TVBox JSON), run concurrent reachability & HLS/MP4 stream checks locally on the handheld, and save only working sources alongside cloud cookies or a self-hosted LibreTV server.
- **Self-Hosted LibreTV & Parallel Direct Sources**: Works seamlessly with self-hosted LibreTV v2 instances (including proxy playback) as well as parallel multi-source search across local custom sources and JSON manifests.

## Tips

- Press `L` and `R` to switch across **Discover**, **Favorites**, **Baidu**, **Quark**, **Recent**, and **Settings**, or to flip pages in lists and Pinyin candidates.
- Press `X` on Discover or inside a cloud drive to open the Chinese Pinyin / Latin search keyboard; press `X` during playback to show or hide the controls.
- During playback, press `R` to find AirPlay video receivers on your network and select a TV to start casting.
- Press `Y` on the episode page or `L` during VOD playback. Select the episodes you have permission to download and press `START`. Find them in Local → Episode cache.
- Press `Y` during playback to open the player panel. Use `L / R` inside the panel to switch tabs.
- Press `B` to go back or delete text. `FN` opens the system menu on compatible systems and exits on older versions.
- Your watch history, cached covers, settings, and cloud sessions (`cloud.json`, mode `0600`) stay inside `GIZLET_SAVE_DIR` and can be cleared anytime from Settings.

## Credits

- Built with Rust, [rayui](https://github.com/gizlet/rayui), and Gizlet OS Runtime 1 GStreamer.
- Chinese Pinyin dictionary generated from [mozillazg/pinyin-data](https://github.com/mozillazg/pinyin-data) (MIT).
- Compatible with [LibreTV v2](https://github.com/LibreSpark/LibreTV).
