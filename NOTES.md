# Project notes

Context file kept up to date between work sessions. Read it first.

## Goal

Rewrite DuoVoice 1.x (Tauri + WebView, Windows; separate Linux preview) as one
pure-Rust application: same features and same interface on Windows and Linux,
a Windows PC and a Linux PC can talk to each other. The 1.x source is at
`github.com/NayxYann/DuoVoice`.

## Decisions

- **Name:** the product is **DualVoice** (same as the repository). "DuoVoice"
  only refers to the old 1.x app. The name is the `APP_NAME` constant in `core`.
- **No WebView.** Native UI with egui.
- **Tray:** identical native menu on both OSes (connect/disconnect, mute, open,
  settings, quit; detected machines in a submenu). No custom styled popup.
  Windows: `tray-icon`. Linux: StatusNotifier (`ksni`). Without a tray
  (e.g. GNOME without extension): show the window, closing quits.
- **Security:** each machine has a key pair. First connection to a machine is
  pairing: both screens show a fingerprint to compare. Afterwards the peer's
  public key is trusted, so favorites reconnect automatically at startup with
  no manual check. A changed key blocks automatic connection and warns.
  Packets are encrypted and authenticated (replay protection).
- **Protocol:** new version, not compatible with 1.x. Opus instead of raw PCM.
- **Updates:** none built in. Users download the new installer from the
  releases page. Optional "new version available" notice with a link; off by
  default (it contacts GitHub).
- **Releases:** triggered by a tag, built in CI for Windows and Linux, created
  as a **draft** with installers, SHA-256 sums and build provenance. The owner
  publishes after testing. Installers are not code-signed.
- **License:** MIT.
- **Languages:** English (default), French, Spanish, German, on both OSes.
- **Settings** live in a config file, not in browser storage.

## Features to keep from 1.x (see its README)

Full-duplex voice, automatic discovery, manual IPv4, favorites, custom machine
name, microphone/output selection (changeable while connected), remote volume up
to 200 %, mute, RNNoise with intensity, live latency, close to tray or quit,
start with the system and start minimized, themes and accent colors, single
instance, rotating diagnostic log.

**Startup auto-connect to favorites** (off by default): wait for discovery and
restore audio settings first; first available favorite in the order added;
only one peer at a time; at most three attempts per address (5 s, then 15 s);
any manual connect or disconnect disarms it until next launch; no reconnect
after a disconnection. The remote app must connect back.

## Adjustments for Windows/Linux parity

- Built-in resampler, so a device without 48 kHz still works.
- Stable device identifiers with name fallback; hide "monitor" sources on Linux.
- Discovery by broadcasting on each network interface.
- Single instance via an OS lock (named mutex / Unix socket), not a TCP port.
- Resizable window with a minimum size, native decorations, HiDPI.
- Config and log paths from one module (`%LOCALAPPDATA%` / XDG).
- Removed from 1.x: version selector, custom tray popups, per-desktop Linux layouts.

## Roadmap

1. [x] Workspace, license, CI.
2. [x] `core`: jitter buffer, startup favorites state machine.
3. [x] `core`: wire format, identity, trust store, replay window, Noise sessions,
       call state machine (`link.rs`).
4. [x] `audio`: devices (cpal), resampler, Opus (10 ms frames, DTX), RNNoise with
       intensity, capture/playback chains tested without a sound card.
5. [x] `net`: discovery (per-interface broadcast), call runtime, end-to-end tests
       over loopback with a fake sound card.
6. [x] `platform`: single instance (+ "show window" signal), autostart, safe file
       store, tray (Windows: own message-loop thread; Linux: StatusNotifierItem).
7. [x] `ui`: egui window, controller thread (startup favorites, tray, saving all
       work while the window is hidden), themes, 4 languages, diagnostic log.
8. [x] Packaging and draft release workflow (NSIS installer + portable zip,
       .deb + tar.gz, SHA-256 sums, build provenance).
9. [ ] Not done yet (post alpha.1): optional "new version available" notice (off by
       default; needs an HTTPS client), AppImage, MMCSS/real-time thread priority on
       Windows, wgpu fallback for machines without OpenGL 2, exe icon embedding,
       log-file viewer/export in the UI.

## Alpha status

Everything above compiles and is tested on Linux and Windows CI, and the window
was exercised in a virtual display. **Never tested on real hardware yet**: real
microphones/speakers, the Windows tray, autostart on both OSes, the installers.
That is what the alpha is for.

## Working rules

- Work on a branch and open a PR; keep `main` green.
- No `unwrap`/`expect`/`panic`/slice indexing in non-test code (clippy enforces
  it). Network input is untrusted.
- `unsafe` only in `crates/platform`, small, with a `SAFETY` comment.
- Real audio, tray and installers can only be validated by the owner on real
  Windows and Linux machines.

## Security design (implemented in `core`)

- **Handshake:** Noise `XX` (25519, ChaChaPoly, BLAKE2s) over UDP datagrams, via
  the `snow` crate; no home-made cryptography. Prologue binds protocol version
  and session id. The initiator learns the responder's key after step 2 and can
  abort before revealing its own (step 3).
- **Transport:** one key per direction, 64-bit counter used as nonce, datagram
  header authenticated as additional data, 128-packet replay window updated only
  after authentication. Failed packets leave no trace.
- **Identity:** X25519 key pair per machine, private key zeroized on drop.
  Fingerprint = first 80 bits of BLAKE2s(domain || public key), shown as
  `AAAA BBBB CCCC DDDD EEEE`. 80 bits so that grinding a key to match a target
  fingerprint is not practical (a short code derived from the transcript would
  be, which is why pairing compares fingerprints and not a 6-digit code).
- **Pairing:** unknown key -> user compares both fingerprints on both screens ->
  key added to the trust store. Trusted key -> automatic. Unknown key with the
  name of a trusted machine -> `KeyChanged`, never automatic.
- **Discovery announcements are NOT signed** (this corrects an earlier idea of
  signing them). They only carry name, fingerprint and port. A spoofed one can
  at worst make the app attempt a handshake, which fails the key check. Identity
  is proven by the handshake only.
- **Open points for the app layer:** the responder does X25519 work for any
  datagram sent to it, so only answer step 1 in pairing mode or from addresses
  of known favorites, and rate-limit. Handshake retransmission and timeouts.

## Findings while porting

- The 1.x playback logic had a flaw: after a long gap, when the stream resumed
  far ahead of the expected sequence, it concealed two non-existent frames and
  rebuffered a second time (reserve grew twice). The jitter buffer now resumes
  at the oldest packet actually held (covered by a test).
- Simulation (60 to 120 s, 10 ms frames): on a clean LAN no frame is lost; with
  5 to 35 ms jitter and 1 % loss, only the real losses are concealed (~1 %) and
  the reserve stays at 40 ms.
