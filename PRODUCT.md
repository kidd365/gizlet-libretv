# Product

<!-- impeccable:product-schema 1 -->

## Platform

Gizlet OS on the R36S handheld. The primary display is 640 × 480, with a direction pad and physical A and B buttons. The desktop build uses the same interface for testing.

## Stack

Rust with Gizlet rayui and the system's GStreamer media libraries. The user selected Rust to prioritize launch time and memory use.

## Users

The handheld owner opens CineBox (影盒) to immediately browse trending movie/TV posters, sign in to personal Baidu Netdisk or Quark Drive accounts via QR code, and optionally connect a LibreTV v2 server or direct source manifest.

## Product Purpose

Provide a visual poster-first cinema experience on R36S with instant discovery, personal cloud drive browsing and playback (Baidu Netdisk & Quark Drive), and unified resume history.

## Capabilities and Constraints

- Open immediately to a visual 4-column poster wall cached on disk without requiring prior server setup.
- Support phone QR login and LAN companion cookie setup for Baidu Netdisk and Quark Drive, with cover browsing, in-drive search, next-video folder playback, and resume progress.
- Operate every essential screen using handheld controls, including Chinese Pinyin entry.
- In Auto, prefer 720p for displays with a short edge of at least 720 pixels and 480p otherwise. Allow manual cloud quality selection including original file playback and manual HLS variant selection. Preserve position and pause on seekable streams.
- Users can import M3U8 URLs by phone or handheld and manage saved network videos under Recent.
- Store local preferences, progress, poster cache, and 0600-protected credentials under `$GIZLET_SAVE_DIR`.
- Use the installation and verification targets in `../../docs/libretv-r36s-plan.md`. A working reference instance and actual board capabilities must be confirmed during testing.
