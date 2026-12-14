# DualVoice (work in progress)

A lightweight LAN intercom for two computers: full-duplex voice, automatic
discovery, favorites, noise reduction. Rewrite of DuoVoice 1.x in pure Rust,
without a WebView, for **Windows and Linux** with the same interface and a
shared protocol, so a Windows PC and a Linux PC can talk to each other.

Status: early scaffolding. Nothing is usable yet.

## Workspace

| Crate | Role |
| --- | --- |
| `crates/core` | Protocol, jitter buffer, discovery, session and favorites logic. No UI, no audio device; tested headlessly in CI. |
| `crates/audio` | Capture, playback, resampling, device selection. |
| `crates/platform` | OS integration: autostart, single instance, paths, tray, thread priority. |
| `crates/ui` | The desktop application (`dualvoice`). |

## Development

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Project decisions and the roadmap are in [NOTES.md](NOTES.md).

## License

[MIT](LICENSE)
