# Tidality

A lightweight, screen-reader-accessible TIDAL desktop client for Windows and macOS, written in Rust.

Status: **Phase 0 (spike)**. There is no app yet, only a command-line tool that logs in, resolves tracks and plays them, to prove the approach.

## Layout

| Crate | Folder | What it does |
| --- | --- | --- |
| `tidality-core` | `core/` | TIDAL API through `tidlers`: credentials, login (device code and PKCE), session refresh, track and playback info |
| `tidality-player` | `player/` | Manifest parsing (JSON and DASH MPD), the DASH fMP4-to-FLAC remux, HTTP streaming, decoding with Symphonia, output with cpal |
| `tidality-spike` | `spike/` | Phase 0 command-line tool. It goes away once the app exists. |

`vendor/tidlers` is tidlers 0.6.0 with one change: its reqwest dependency has `default-features = false`, so TLS goes through `ring` and not the bigger aws-lc-rs. It's wired in through `[patch.crates-io]` and goes away once upstream offers that choice.

`tidality-player` doesn't depend on the API crate. It takes a manifest's MIME type and text, so both crates can later be wrapped for other front ends.

## Building

You need Rust 1.95 or newer (stable).

### Windows

1. Install Rust with [rustup](https://rustup.rs) and the MSVC toolchain.
2. Install the Visual Studio Build Tools with the "Desktop development with C++" workload. `ring` (TLS) compiles a little C and assembly, and finds MSVC by itself; `cl` doesn't need to be on `PATH`.
3. `cargo build --release`

### macOS

1. Install the Xcode command line tools: `xcode-select --install`
2. Install Rust with [rustup](https://rustup.rs).
3. `cargo build --release`

The binary is `target/release/tidality-spike` (`.exe` on Windows).

## Using the spike

Run the binary with no arguments for the list of commands. The config folder is `%APPDATA%\Tidality` on Windows and `~/Library/Application Support/Tidality` on macOS. The environment variable `TIDALITY_CONFIG_DIR` overrides it.

1. **Client credentials.** Tidality doesn't compile any in, because TIDAL rotates them. Put them in `credentials.json` in the config folder:

   ```json
   {
     "device_code": { "client_id": "...", "client_secret": "..." },
     "pkce": { "client_id": "...", "client_secret": "..." }
   }
   ```

   `tidality-spike credentials-from-tidlers` writes the set the `tidlers` library carries, as a starting point you can edit.
2. **Log in.** For Hi-Res, use PKCE:
   - `tidality-spike login-pkce-start` prints a URL. Open it and log in. The browser ends on a "not found" page on `tidal.com/android/login/auth?code=...`.
   - Copy that address and run `tidality-spike login-pkce-finish "<address>"` **within a few minutes**; the code expires.
   - `tidality-spike login-device` is the device-code login. It is simpler but gets at most LOSSLESS (16-bit/44.1 kHz).
3. `tidality-spike search "artist title"` lists tracks with their tiers.
4. `tidality-spike resolve <id>` reports what TIDAL returns for all four tiers.
5. `tidality-spike play <id> HI_RES_LOSSLESS --volume 0.2 --script "10:fwd=30,20:back=5,30:seek=120,40:stop"` plays the track with scripted seeks, reporting position, seek times and underruns.

The spike keeps sessions (tokens included) as plain files in the config folder. The app will keep them in the system credential store.

## Testing the DASH remux

`player/tests/dash_fixture.rs` checks that FLAC pulled out of DASH segments decodes sample for sample like the original FLAC file. It needs a fixture served over HTTP:

```sh
ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=96000:duration=21.3" \
       -f lavfi -i "anoisesrc=color=pink:sample_rate=96000:duration=21.3:amplitude=0.3" \
       -filter_complex "[0][1]amerge=inputs=2" -c:a flac -sample_fmt s32 -bits_per_raw_sample 24 ref.flac
ffmpeg -i ref.flac -c:a copy -f dash -seg_duration 4 -use_template 1 -use_timeline 1 \
       -init_seg_name init.mp4 -media_seg_name 'seg_$Number$.mp4' out.mpd
python -m http.server 8765 --bind 127.0.0.1
```

Then, from the repository:

```sh
TIDALITY_DASH_FIXTURE=http://127.0.0.1:8765/ cargo test -p tidality-player -- --ignored
```

## License

MIT
