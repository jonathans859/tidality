# Tidality

A lightweight, screen-reader-accessible TIDAL desktop client for Windows and macOS, written in Rust.

Status: **Phase 7 (folders, lyrics, biographies), plus lyrics search**. The app logs in, opens on your collection, searches tracks, albums, artists and playlists, finds tracks by a line of their lyrics, browses TIDAL's Home and Explore pages, artist pages, mixes and radio, opens tidal.com links, and plays through a queue at up to Hi-Res, gaplessly where the format allows. It edits your collection and playlists. Shortcuts can be changed, a few work from any program, and media keys work. It picks an output device and can move the sound to another while a track plays, keeps its login in the system's credential store, comes as an installer, a portable zip and a macOS disk image, and updates itself. A player view has the queue, buttons for playback and a position slider, and lossless tracks are checked for padded bits, upsampling and lossy sources. Playlist folders can be made, renamed, filled and deleted, Add to playlist shows where a track is already, lyrics and artist biographies open as text, and the queue is kept across restarts.

## Downloading

[Releases](https://github.com/jonathans859/tidality/releases) have:

- `tidality_setup.exe`: the Windows installer. It installs for your user account only, so it needs no administrator rights, into `%LOCALAPPDATA%\Programs\Tidality`, with a Start menu entry. Its option *Open tidal:// links with Tidality* (on by default) makes `tidal://` links, such as tidal.com's "Open in app", open in Tidality instead of the TIDAL app; uninstalling removes that again.
- `tidality.zip`: the same program to run from any folder. It keeps its settings beside itself.
- `tidality.dmg`: the macOS app, for Apple Silicon Macs. Drag Tidality to Applications. It registers for `tidal://` links.

**Updates.** At start, Tidality checks for a newer version without saying anything, and offers it once no dialog or menu is open; *Tidality, Check for updates…* checks out loud. An update installs the way Tidality was installed (installer, zip or disk image), only if its signature matches the key built into Tidality, then restarts it and says the new version. *Settings* can turn the check off, or switch to *Development builds*, one for every change to the code (the rolling ["latest" pre-release](https://github.com/jonathans859/tidality/releases/tag/latest)).

## Layout

| Crate | Folder | What it does |
| --- | --- | --- |
| `tidality` | `app/` | The app: one wxDragon window (native controls only), every UI string in `app/src/strings.rs` |
| `tidality-core` | `core/` | TIDAL API through `tidlers` (credentials, login by device code and PKCE, session refresh, search, albums, playlists, the collection, editing your playlists, playback info) and the engine that runs it and playback on its own threads |
| `tidality-player` | `player/` | Manifest parsing (JSON and DASH MPD), the DASH fMP4 remux (FLAC and AAC), HTTP streaming, decoding with Symphonia, gapless output with cpal, the queue |
| `tidality-spike` | `spike/` | Phase 0 command-line tool, kept for measuring. It goes away later. |

`vendor/tidlers` is tidlers 0.6.0 with one change: its reqwest dependency has `default-features = false`, so TLS goes through `ring` and not the bigger aws-lc-rs. It's wired in through `[patch.crates-io]` and goes away once upstream offers that choice.

`vendor/wx-utils` is wx-utils 0.5.3 (MIT, Copyright (c) 2026 Quin Gillespie; its license is beside it) with one change: the key field of the Set Shortcut dialog takes the arrow keys, with or without modifiers, where upstream let them through so that no shortcut on an arrow could be set. Tab, Shift+Tab and Escape alone still leave the field. It goes away once upstream has it.

`tidality-player` doesn't depend on the API crate. It takes a manifest's MIME type and text. The app never touches tokio: it sends the core's `Engine` plain `Command`s and gets plain `Event`s back, so the core can later be wrapped for other front ends.

## Building

You need Rust 1.95 or newer (stable).

The first build compiles wxWidgets from source, which takes several minutes; later builds reuse it.

### Windows

1. Install Rust with [rustup](https://rustup.rs) and the MSVC toolchain.
2. Install the Visual Studio Build Tools with the "Desktop development with C++" workload and the component "C++ ATL for latest build tools" (`Microsoft.VisualStudio.Component.VC.ATL`). wxWidgets, `ring` (TLS) and prism (speech) are compiled with it; prism's JAWS and SAPI parts need ATL.
3. Install [CMake](https://cmake.org) 3.24 or newer and put it on `PATH`.
4. wxDragon's bindings need `libclang.dll`. Install LLVM, or extract `libclang.dll` from the `libclang` Python wheel, and set the user environment variable `LIBCLANG_PATH` to its folder.
5. `cargo build --release`

`.cargo/config.toml` links the C/C++ runtime statically, so the exe runs without the Visual C++ Redistributable. `app/build.rs` embeds a manifest (through shipfitter); without it the exe dies before `main`, as wxWidgets needs Common Controls 6. It also embeds the version and the commit, which the updater's development channel goes by.

### macOS

1. Install the Xcode command line tools: `xcode-select --install`
2. Install Rust with [rustup](https://rustup.rs), and CMake (for example `brew install cmake`).
3. `cargo build --release`

The app is `target/release/tidality` (`.exe` on Windows). On macOS it is built only by the release workflow so far, and not yet tried.

### Packaging

`cargo xtask package` builds the release and puts what a release publishes into `target/dist`: `tidality.zip` and `tidality_setup.exe` on Windows (Inno Setup is downloaded the first time, from `installer/tidality.iss`), `tidality.dmg` on macOS. With `MINISIGN_KEY` (the secret key's text) and `MINISIGN_PASSWORD` set, each gets a `.minisig` signature; the updater installs nothing without one that matches `PUBLIC_KEY` in `app/src/updates.rs`.

`cargo xtask keygen <folder>` makes a new key pair, with the secret key and its password as files in that folder. Keep them out of the repository. A new key means changing `PUBLIC_KEY`, and copies with the old key then can't update to builds signed with the new one.

On macOS, the disk image is signed with a Developer ID and notarized when `MACOS_CERTIFICATE_P12_BASE64`, `MACOS_CERTIFICATE_PASSWORD` and the App Store Connect key variables are set (see shipfitter); otherwise the app only has an ad hoc signature.

### Releases

`.github/workflows/release.yml` builds and signs both platforms on GitHub. A pushed tag `v1.2.0` (it must match the version in `Cargo.toml`) publishes a release with every commit since the last one as its notes. Every push to `main` replaces the "latest" pre-release, which the development channel offers. It needs the repository secrets `MINISIGN_KEY` and `MINISIGN_PASSWORD`, and optionally `DEVID_P12`, `DEVID_P12_PASSWORD`, `ASC_KEY_ID`, `ASC_ISSUER_ID` and `ASC_KEY_P8` for signing and notarizing on macOS.

## Using the app

**Where it keeps its files.** Installed with the installer, or as the macOS app, Tidality keeps its settings and log in `%APPDATA%\Tidality` or `~/Library/Application Support/Tidality`. A copy run from a folder of its own (the zip, or `target/release`) keeps them beside the exe, so the folder can be moved as a whole. The environment variable `TIDALITY_CONFIG_DIR` overrides both.

The login's tokens go into Windows' Credential Manager or the macOS keychain, under "Tidality", one entry for each settings folder; `session.json` keeps the rest of the login without them. A `session.json` from an older version, or from the spike, still holding its tokens has them moved over at the next start. *Log out* deletes both.

**First start.** With no client credentials yet, Tidality offers to save the ones that come with the tidlers library to `credentials.json` (see below). Then it asks you to log in:

- **Log in with a browser** (for Hi-Res): copy the address or press *Open in browser*, log in, and paste the address the browser ends on (a "not found" page) into the field, within a few minutes. Enter or *Finish login* completes it.
- **Log in with a device code**: open the address, approve the code it reads out, and Tidality carries on by itself. TIDAL gives this login at most 16-bit / 44.1 kHz.

**Keys.** These are the defaults; *Tidality, Keyboard shortcuts…* changes them.

| Key | Does |
| --- | --- |
| Enter in the search field | Search tracks, albums, artists and playlists at once, or open a pasted tidal.com link; with *Search by* set to *Lyrics*, find tracks by their words |
| Down arrow in the search field | Go to the results |
| Ctrl+1 to Ctrl+4 | Show tracks, albums, artists or playlists: of your collection, or of the search results (from lyrics matches, of your collection) |
| Alt+Home | My collection: back to it from anywhere, onto the list |
| F5 | Load the part of your collection shown again |
| Ctrl+H | Home: TIDAL's page for you (mixes, recommendations, recently played) |
| Ctrl+E | Explore: genres, moods, decades, new music |
| Ctrl+N | New releases from the artists you follow |
| Ctrl+Comma | Settings (not changeable) |
| Ctrl+B | The player view, or back to the lists |
| Enter on a result | Play the list from this track on, or open an album, playlist, mix, artist page or section |
| Shift+Enter on a result | Add it to the end of the queue (a whole album or playlist too) |
| Ctrl+Enter on a result | Play it next |
| Backspace or Alt+Left | Back to the previous list, or from the player view to the lists |
| Ctrl+F | Go to the search field |
| Ctrl+Shift+F | Go to the search field, set to search by lyrics |
| Ctrl+U | Go to the queue, on the current track |
| Enter, Delete, Space in the queue | Play that track, take it out, pause or resume |
| Ctrl+P | Pause or resume (with nothing playing, start the queue) |
| Ctrl+Shift+S | Stop |
| Ctrl+Right, Ctrl+Left | Next track, previous track (or the start of this one after 3 seconds) |
| Shift+Right, Shift+Left | 5 seconds forward, back |
| Alt+Shift+Right, Alt+Shift+Left | 30 seconds forward, back |
| Ctrl+Up, Ctrl+Down | Volume, in steps of 5% |
| Alt+Shift+Up, Alt+Shift+Down | Volume, in steps of 1% |
| Ctrl+T | Say the time into the track |
| Ctrl+S | Shuffle on or off |
| Ctrl+R | Repeat: off, the whole queue, this track |
| Ctrl+L, Ctrl+Shift+L | Add the track playing to your collection, take it out |
| Ctrl+Shift+P | Add the track playing to one of your playlists, or a new one |
| Ctrl+Shift+A | Go to the track playing's album |
| Ctrl+Shift+R | Go to the track playing's artist page (with several artists, a menu to choose) |
| Ctrl+Shift+M | Radio: a mix of tracks like the track playing |
| Ctrl+Y | Lyrics of the track playing |
| Ctrl+Shift+C | Copy the tidal.com link of the track playing |
| Delete on a result | In your collection, take it out; in one of your playlists, take the track out of it; on a playlist of yours, delete it (it asks first) |
| Ctrl+Z, Ctrl+Shift+Z | Undo the last change to your collection, a playlist, a folder or the queue; redo what was undone (in the search field, undo typing) |
| F2 | Edit the selected playlist of yours, or the one open: name, description, public or private. On a folder, rename it |
| Applications key or Shift+F10 | The context menu of the selected result or queue track |

The shortcuts from Ctrl+L to Ctrl+Shift+C, and the same commands in the menu bar, work on the track playing; for the selected result or queue track, use its context menu, where they are too. *Settings* can turn them back to the selection (see *Settings*).

In the search field, the keys it edits with (Ctrl+Left, Shift+Right, Home…) stay with the field, and so do Ctrl+Z and Ctrl+Shift+Z, which undo typing there (the field remembers one step, so undoing again puts it back). Ctrl+Shift+arrows are left alone everywhere, for selecting by word.

**Two kinds of shortcut.** The keyboard shortcut dialog has a tab for each:

- *In Tidality*: menu shortcuts, which work while a Tidality window is in front. Every command is in the menus with its shortcut beside it.
- *Everywhere*: system-wide shortcuts for playback, which work from any program. They need Ctrl, Alt or Win. The defaults are Ctrl+Alt+Shift+Space (pause or resume), Ctrl+Alt+Shift+Right and Left (next, previous) and Ctrl+Alt+Shift+Up and Down (volume); stop and seeking have none until you set them. A shortcut another program already holds is reported at start. Windows only for now.

**Speech.** Tidality speaks through the screen reader itself (NVDA, JAWS, Narrator, VoiceOver and others, through [prism](https://github.com/ethindp/prism)), so a system-wide shortcut is answered while another program is in front, and braille displays get the same text. It never uses a voice of its own: with no screen reader running, nothing is spoken.

Changes are saved to `shortcuts.json` beside the settings, as differences from the defaults. Media keys (play/pause, next, previous, stop) work too, and Windows' media flyout shows the track.

**The collection and context menus.** Tidality opens on your TIDAL collection, on the part you looked at last. A search puts its results over it, and Backspace goes back to it; so does Alt+Home, from anywhere. The *Show* box and Ctrl+1 to Ctrl+4 switch whichever of the two you're in. Each part of the collection is loaded when first shown and kept until it changes; F5 loads it again, for changes made in another app. The context menu of a result or queue track has what can be done with it: play or open it, play it next, queue it, add it to or take it out of your collection, add it to a playlist, take it out of the playlist you are in (your own playlists only), go to its album or artist, start a radio from it, read its lyrics, copy its link. The context menu's commands work on its row. Their shortcuts work on the track playing, except *Play next*, *Add to the queue* and *Rename or edit…*, which work on the queue's selection while the queue has the focus, and on the results' otherwise.

**Playlist folders.** *Playlists* in your collection lists your folders first, as "Folder: Name – 3 items", then the playlists outside folders, newest first as TIDAL orders them. Enter on a folder opens it; Backspace goes back. The context menu there has *New folder…*; on a folder, *Rename folder…* and *Delete folder…* (Delete too); on a playlist, *Move to folder…*, which offers the other folders, the top level when it's in one, and a new folder. Deleting a folder asks first and moves its playlists to the top level, so none is lost. TIDAL's folders don't nest.

**Lyrics.** Ctrl+Y (or *View, Lyrics*) opens the lyrics of the track playing in a window of their own, where the arrow keys read them line by line and Escape closes it; *Lyrics* in the context menu opens the selected track's. Where TIDAL only has lyrics timed for karaoke, the times are left out. A track TIDAL has none for says so.

**Searching by lyrics.** TIDAL can't search lyrics, so Tidality asks [Genius](https://genius.com): set *Search by* (below the search field) to *Lyrics*, or press Ctrl+Shift+F, type a line you remember, and press Enter. "Searching lyrics…" is spoken; a second or two later the count ("3 matches.", or "No matches."), with the focus left where it was. The list reads "Title – Artist – Album, from Genius", best match first, and works like any track list: Enter plays from there, and the context menu has the rest. A new search replaces one still running.

How it works: Genius' search gives the five songs it ranks highest for the words, as title and artist only; Tidality never reads or keeps lyrics from Genius. Each song is then looked up on TIDAL with a normal track search, and the closest track kept, comparing titles and artists without case, accents, punctuation, "feat." credits and notes such as "(2011 Remaster)" or "- Live". Live, karaoke, cover, tribute and remix recordings rank below the original unless the song is one, and a track that isn't close enough is left out rather than shown as a wrong match. The same track found twice is listed once. Searches are remembered until Tidality closes.

What you type in a lyrics search is sent to Genius; *Settings* can turn that off, or lyrics search as a whole. Genius ranks by its own rules: for some lines its top five are covers, and then the original isn't among the matches. Its search is the one its web site uses, not a documented service, so it may change without notice.

**Undo and redo.** Ctrl+Z (*Edit, Undo*) takes back the last change, and pressed again the one before, up to 100: a track taken out of a playlist goes back where it was, tracks added to a playlist come out again, an item taken out of your collection comes back (and back into its row), a deleted folder is made again with its playlists in it, a renamed one gets its old name, an edited playlist its old name, description and sharing, a deleted playlist is made again (see below), a new playlist is deleted, and tracks taken out of the queue or cleared from it come back where they were. Ctrl+Shift+Z (*Edit, Redo*) makes again what Undo took back; a new change ends what can be redone, as in any editor. Each says what it did ("Undone: “Song” is in My playlist again."). Only changes made in this Tidality, since it started, can be undone; playing something new in place of the queue forgets the queue's. Something taken out of your collection and put back counts as added just now, so TIDAL lists it first from then on. If a playlist has changed in another app meanwhile, so that a track isn't where Undo expects it, Undo leaves it alone and says so.

**Editing playlists.** F2 (*Edit, Rename or edit…*, or *Rename or edit…* in the context menu of a playlist of yours) opens its name, description and a *Public* box: public playlists can be found by anyone on TIDAL, private ones only reached through their link. With a playlist of yours open, F2 edits that one; on a folder it renames the folder. *Delete playlist…* in the context menu, or Delete on the row, deletes a playlist of yours after asking. Undo makes it again, in the same folder, with the same name, description, sharing and tracks in the same order, but TIDAL can't bring the playlist itself back: the copy has a new link, people who followed the old one don't follow the copy, and videos in it aren't copied.

Tidality doesn't ask TIDAL whether every search result is in your collection, so a result offers *Add to my collection* until a collection list has shown it there. Adding something twice does no harm. Your own playlists are always in your collection. **Add to playlist** (Ctrl+Shift+P) adds the track playing; in the context menu, it adds the selected track, album, playlist or mix. It never adds an artist's top tracks. The list is labelled with what is being added, such as "Add 12 tracks of the album X to:". For one track it starts on your most recently changed playlist; for more it starts on *New playlist…*, so Enter alone can't drop them into an existing one. It lists your playlists, marking those that have the track already ("has this track", or for an album "has 3 of these tracks"). *Remove it from this playlist* (or Delete on the row) takes it out of the selected one without leaving the dialog. Adding a track that's there already asks first; for an album or playlist, it offers to add only the tracks that aren't there. To know, Tidality reads your playlists' tracks the first time, and again only for a playlist that has changed since.

**Home, Explore and artists.** Ctrl+H and Ctrl+E open TIDAL's pages over your collection, in place of whatever was shown; Backspace goes back to the collection. A page lists its sections, such as "Custom mixes" or "Albums you'll enjoy", with how many items each has; Enter opens one. A section that holds several kinds of item says the kind before each. A section TIDAL shows only part of ends in *Show all…*, which loads the whole list. Enter on an artist, or *Go to artist*, opens the artist's page. It starts with *Biography* when TIDAL has one, which opens it as text like the lyrics, then the top tracks, albums, EPs and singles, playlists, appearances, and *Fans Also Like*, artists like this one. Videos aren't listed. On the artist's page, the context menu of a section follows or unfollows the artist, starts a radio from them or copies their link. Each page is loaded when you open it, with one request.

**New releases.** Ctrl+N lists the new albums, EPs and singles of the artists you follow, newest first: TIDAL's own feed of updates, which also carries your monthly history mix when there's a new one. Enter opens an album.

Home's sections have no *Show all…* yet: TIDAL serves those lists from an API the tidlers library doesn't reach.

**Links.** Paste a tidal.com link (`https://tidal.com/browse/album/…`, `listen.tidal.com`, a `…/u` share link, or `tidal://`) into the search field and press Enter to open the track, album, artist, playlist or mix. *Copy link* (Ctrl+Shift+C or *View, Copy link* for the track playing, the context menu for the selected item) puts the link on the clipboard as `https://tidal.com/browse/…`, which TIDAL's apps and web player open. Starting Tidality with a link as its argument does the same. Only one Tidality runs at a time for each settings folder: starting it again brings the running one to the front, handing it the link if there is one. The installer can make `tidal://` links open in Tidality (see *Downloading*); the macOS app registers for them, though macOS may keep sending them to the TIDAL app if that is installed too.

**Settings** (*Tidality, Settings…*, Ctrl+Comma):

- *Output device*: where the sound goes, the system default unless you choose one. A chosen device that isn't connected is listed as "(not connected)", and the default plays meanwhile. A new choice applies at once: the track playing moves to it where it was, and Tidality says "Playing on" the device. When the device it plays on is unplugged, or stops being the default while the default is chosen, the sound moves to the default by itself and Tidality says so; a chosen device is gone back to within a few seconds of being plugged in again.
- *Show the queue with the search and results* and *Show the queue in the player view*: where the queue is, both by default. With the queue hidden where you are, Ctrl+U goes to the view that has it.
- *Offer searching by lyrics* and *Look lyrics up online at Genius*: both on by default. With the first off, *Search by* goes away. With the second off, lyrics searches have nothing to ask yet, and say so.
- *Shortcuts such as Add to playlist, Lyrics and Copy link work on the track playing*: on by default. It covers adding to and taking out of your collection, adding to a playlist, going to the album or artist, radio, lyrics and copying the link; with nothing playing they say so. The context menu always works on the selected item, and doesn't show those shortcuts while this is on, as they would do something else. Off, the shortcuts work on the selected result (the queue's, while the queue has the focus), as the context menu does; in the player view, on the track playing; and *Add to playlist* with nothing selected adds the track playing.
- *Check for updates at startup* and *Update channel*: see *Downloading*.

**The queue** sits between the results and *Now playing* (*Settings* can hide it there). Its current track starts with "Playing:", "Paused:" or "Stopped:". Rows change without being read out again; track changes are spoken. When the next track has the same sample rate and channels, it is lined up 20 seconds before the end and follows without a gap; otherwise there is a short break while the output reopens. The queue is kept when Tidality closes, in `queue.json` beside the settings: it comes back as it was, stopped, and Ctrl+P carries on with the current track where you left it (from the start when that was within 5 seconds of either end). *Queue, Clear the queue* empties it, except for a track that is playing.

The *Now playing* field (Tab to it) has the track, album, the format as it arrives ("24-bit / 96 kHz FLAC") and where the sound goes, and for a lossless track, about 20 seconds in, a quality check (see below). Track changes, results and errors are spoken; nothing is spoken while a track just plays. *Player, Quality* picks the tier asked for first (Hi-Res by default); lower ones are tried when a tier can't be played. *Low* is HE-AAC, which Tidality can't decode yet, so nothing plays at that setting.

**The player view** (Ctrl+B, or *View, Player view*) shows the player's controls in place of the search and results (*Settings* can leave the queue out of either): the queue, *Now playing*, the buttons *Previous*, *Play* or *Pause*, *Stop* and *Next*, a *Position* slider, a *Shuffle* check box, a *Repeat* choice and a *Volume* slider (Up and Right louder, Page Up and Page Down by 10). They follow the menus and keys, and the other way round; none of them speaks, as the screen reader reads the new state. The *Position* slider reads as "1:23 of 4:05"; its arrows seek 5 seconds, Page Up and Page Down 30, Home goes to the start. It keeps up with the track, but while it has the focus it only speaks when you move it. Ctrl+B, Backspace or Alt+Left go back to the lists, to where the focus was. Ctrl+U goes to the queue without leaving; commands that go to a list (search, your collection, a page, an album) show the lists first. In the player view, the context menu of a queue track works on that track, as in the main view.

**Quality check.** While a lossless track plays, Tidality looks at its samples for signs that the file holds less than its format says, and puts the result in *Now playing*, without speaking it:

- *Only 16 of its 24 bits carry sound*: a 24-bit file whose last 8 bits are always zero. This is exact.
- *Nothing above 22 kHz, likely upsampled from 44.1 kHz*: a Hi-Res file with nothing above what a CD-rate recording holds.
- *Cut off at 16 kHz, likely made from a lossy file such as MP3*: the steep edge MP3 and AAC encoders leave, below 19.8 kHz.

The last two are clues, not proof: some genuine masters were made at 48 kHz, and some old recordings have little above 16 kHz anyway. A 320 kbit/s MP3, cut at 20 kHz, is too close to a CD's own edge to tell. The check averages 40 windows of the track's first 20 seconds or so, and costs a few milliseconds per track.

## Using the spike

The binary is `target/release/tidality-spike`. Run it with no arguments for the list of commands. The config folder is `%APPDATA%\Tidality` on Windows and `~/Library/Application Support/Tidality` on macOS. The environment variable `TIDALITY_CONFIG_DIR` overrides it.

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
5. `tidality-spike page explore`, `page home`, `page artist <id>`, `radio track <id>` and `link "<tidal.com link>"` show what the discovery code reads, without changing anything.
6. `tidality-spike inspect HI_RES_LOSSLESS <id> <id>…` runs the quality check on each track, silently, decoding only as far as it needs.
7. `tidality-spike play <id> HI_RES_LOSSLESS --volume 0.2 --script "10:fwd=30,20:back=5,30:seek=120,40:stop"` plays the track with scripted seeks, reporting position, seek times and underruns.
8. `tidality-spike lyrics <id>` prints a track's lyrics as the app shows them. `tidality-spike lyrics-search "<words>"` finds tracks by their lyrics as the app does, with each match's score. `tidality-spike get <path> [--v2|--open] [key=value …]` prints what any API path returns, as JSON. Both only read.
9. `folder-make <name>`, `folder-remove <id>` and `folder-test` **change your account**: they make an empty playlist folder (and remove it), for testing. `folder-test` makes its own playlist and folder, moves, renames and deletes them, and removes both. `playlist-make <name> [track ids]` and `playlist-delete <uuid>` make and delete a playlist for a probe.

The spike keeps the login, tokens included, as a plain file in the config folder. The app moves the tokens into the system credential store the first time it starts with that folder.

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

## Future plans

Nothing here is scheduled; each would be a phase of its own, picked when it's wanted.

- **Playlist editing:** reorder the tracks of your own playlists, and delete a playlist.
- **Sort and filter** the lists.
- **Credits:** who wrote, produced and played on a track.
- **Playback reporting:** find out whether Tidality can tell TIDAL what you play, so it counts in your history and recommendations.
- **The first release, v0.1.0:** waits for a Developer ID certificate, so the macOS build can be notarized.
- **iOS:** a SwiftUI app with VoiceOver over the same Rust core, through UniFFI. It would be installed on your own devices or through TestFlight, as App Review is unlikely to accept an unofficial TIDAL client.

## License

MIT
