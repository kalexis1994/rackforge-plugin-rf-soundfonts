# RF-Soundfonts

RF-Soundfonts is a portable RackForge instrument plugin built around the
RustySynth SoundFont engine and RF's resident sample engine. Its factory
program is the openly licensed
**YDP Grand Piano**, so RackForge can provide a playable instrument without
requiring proprietary ROMs or platform-specific binaries.

The released `.rfplugin` uses RackForge's `wasm-v1` runtime and runs unchanged
on Windows, Android, and Raspberry Pi.

## Install

Download `RF-Soundfonts.rfplugin` from the
[latest release](https://github.com/kalexis1994/rackforge-plugin-rf-soundfonts/releases/latest)
and install it from RackForge's Plugins section.

Once the first tagged release exists, the current package will also have a
stable download URL:

```text
https://github.com/kalexis1994/rackforge-plugin-rf-soundfonts/releases/latest/download/RF-Soundfonts.rfplugin
```

The plugin package contains:

- the portable WebAssembly component;
- PLAY and CONFIG Web surfaces;
- the YDP Grand Piano SoundFont and its attribution;
- runtime, parameter, and preset metadata.

## Using the plugin

Out of the box the plugin plays the YDP Grand Piano. To add your own RF
instruments:

1. Open the plugin's **CONFIG** surface from RackForge's Plugins section and
   press **Add library** and choose an instrument file. RF-Soundfonts never
   receives a native path.
2. RF-Soundfonts asks RackForge to gather the selected instrument plus its
   sibling samples and artwork into one validated private resource. This is
   automatic and remains available after a restart.
3. CONFIG keeps every added source in a reusable library list. **Add library**
   remains available after each import; choosing a listed library makes it the
   active instrument without forgetting the others.
4. The **PLAY** surface keeps a stable browser and performance frame, while the
   active bank supplies the artwork, palette, wording and supported internal
   composition of its instrument stage. Banks without a presentation manifest
   receive a neutral SoundFont fallback instead of inheriting another bank's
   identity.
5. **Restore factory bank** in CONFIG uses a two-step confirmation before
   returning to the factory piano. Added libraries remain in the list.

Freely licensed SoundFonts are available from
[FreePats](https://freepats.zenvoid.org/) and other community collections.

### ZIP collections and multi-file import

In CONFIG, choose **Add library** and select a ZIP. On a RackForge Desktop
or server build with ZIP bank support, the library list shows each bank by
its relative path. Select a row to play it. Keep the original ZIP in place
to switch banks. The host stages one member at a time. Desktop can also
select several ordinary files at once, including on RackForge 0.1.45.

The ZIP index recognizes SF2, RF Bank, NKI, SFZ and RF instrument maps.
Keep loose maps with their samples. For Kontakt patch exports, use
`Name.nki` with its `Name Samples/` folder. The host accepts 65,536 entries
and 1,024 instruments. The ZIP stays on disk. Host upload and Builder
preview limits apply independently.

### Disk streaming on Wasmtime hosts

With a streaming-capable RackForge host, an RF Bank over 96 MiB on disk
or expanded uses a temporary PCM cache. Each attack (up to 8,192 interleaved
samples) stays in the instrument. A background reader fills a 16 MiB page
cache for sustained notes and loops. No filesystem imports are exposed to
WebAssembly. Keep free disk space for decoded tails while the instance runs.
Initial preparation decodes each sample once per load. The anonymous cache
closes with the instance.

The host bounds source archives and temporary PCM to 16 GiB each, the
compact index and attacks to 160 MiB, and each source sample to 64 MiB.
Use PCM WAV, FLAC or supported NCW samples. Large, trimmed starts or an
overloaded disk may cause dropouts. The resident path continues to apply to
SF2, browser-only hosts, older RackForge builds and in-memory previews.
That path accepts at most 224 MiB of bank data, subject to the 512 MiB
component memory limit. The offline importer creates files for the streaming
host and does not allocate the whole collection.

For unencrypted Kontakt 5 maps or multis referencing several sample folders,
run the offline importer on a folder or ZIP, then select the resulting banks
together in CONFIG. Extract RAR archives first.

```text
import_sound_banks "path/to/collection.zip" "path/to/output"
```

Build the helper with `cargo build --release --bin import_sound_banks`.
It writes standalone banks containing only referenced samples for supported
Kontakt 5 maps. Existing outputs are skipped. The 16-bit NCW decoder retains
mono or stereo PCM at its original precision. Multis layer the programs on
one MIDI input. Key and velocity ranges, root keys, tuning, gain, pan, start
offsets and the first active forward loop are mapped. Kontakt scripting,
slot routing, advanced loops and insert effects are not reproduced.

### Imported RF instruments

Imported instruments may use ordinary WAV, WAVE, or FLAC samples. Referenced
TGA, PNG, and JPEG artwork is validated, converted to a bounded web image, and
shown by PLAY. If any referenced sample is missing, installation is rejected.

Supported RF signal processing keeps the source instrument's scope and order:
two-pole low-pass/high-pass and one-band parametric EQ run per voice/group
before mixing, then program insert reverb and stereo delay process the mixed instrument. The DSP
uses bounded delay memory, guarded feedback and finite-value protection for
stable real-time playback. PLAY exposes an automatable **FX Amount** control
when the selected instrument has a wet effect; 100% preserves the bank setting and 0%
keeps the direct sound while the internal effect tail remains ready.

Kontakt triangle pitch LFOs are retained per group, including their frequency,
delay, direct pitch depth, and MIDI CC route for performance-controlled
vibrato. Controller values are tracked independently per MIDI channel.

An RF bank remains useful as a transferable, browser-installable archive and
as the foundation for RF-authored instruments.

### Editing RF Banks

CONFIG's **Builder** can create a new RF instrument or open an existing
`.rfbank`. Native `.rfinstrument` maps become editable zones and velocity
layers, and a bank with several native instruments exposes an instrument
selector. **Save** writes back through a retained writable file handle when the
host provides one; **Save As** always creates a separate bank.

Saving is intentionally lossless outside the fields the Builder owns. Other
instrument maps, artwork, samples, custom files and unknown JSON fields remain
in the archive. Kontakt-derived `.nki` maps are preserved read-only rather than
being rewritten by a browser editor that cannot faithfully represent every
Kontakt feature yet. Existing WAV, WAVE and FLAC layers are supported.

The converter preserves the folder structure, includes every compatible
instrument map, sample and artwork file, and writes a small `bank.json`. When
the whole bank fits in memory the plugin decodes it once on delivery and
releases the archive, so switching instruments while playing costs nothing;
larger banks keep the archive and decode only the selected instrument. Either
way, the compact archive plus its resident samples must fit in 384 MiB, measured on the
decoded audio, which is about twice a 16-bit WAV's size and four times a
FLAC's.

Selecting an `.sfz` follows the same library flow. RackForge collects its
includes, WAV/FLAC samples and explicit surface artwork into a portable RF
Bank, while the player retains SFZ velocity/key regions, envelopes, controller
conditions and modulation, tuning, loops and choke groups.

## Bank-owned presentation

PLAY is a constrained renderer rather than one hard-coded instrument skin.
Each packaged bank owns a `presentation.json` and its visual assets under
`web/banks/<bank-id>/`; `web/bank-presentations.json` only discovers those
profiles. The schema offers a bounded set of layouts and modules, so a bank can
look and read differently without injecting HTML, CSS or JavaScript. See
[`docs/BANK_PRESENTATIONS.md`](docs/BANK_PRESENTATIONS.md) for the contract.

## Repository layout

```text
portable-plugin/              Cross-platform wasm-v1 component and package
crates/rf-soundfonts-engine/  Sample-library parsing and playback engine
plugin/                       Legacy native adapter and Web surface
tools/                        Reproducible packaging and installation helpers
```

## Local development

For adjacent checkouts named `rackforge` and
`rackforge-plugin-rf-soundfonts`, copy `.cargo/config.toml.example` to `.cargo/config.toml` in the directory
that holds both checkouts -- not into this repository, whose own
`.cargo/config.toml` carries the SIMD build flag every checkout needs.
This replaces the pinned Git SDK sources with the local RackForge API crates
without changing release metadata.

```bash
cargo test --workspace --locked
```

Build the portable package with PowerShell 7 and a RackForge checkout:

```powershell
./tools/build-portable-package.ps1 `
  -RackForgeRoot ../rackforge `
  -Output ./artifacts/RF-Soundfonts.rfplugin
```

The packer downloads the upstream YDP Grand Piano archive, verifies both the
source archive and SoundFont SHA-256 digests, builds the WebAssembly component,
and asks RackForge's own store tool to create the final `.rfplugin` archive.

## Continuous delivery

GitHub Actions performs the following checks:

- pull requests and pushes to `main` test the complete workspace;
- every successful run builds `RF-Soundfonts.rfplugin` and its SHA-256 file as
  a workflow artifact retained for 30 days;
- a version tag such as `v0.2.0` must match the plugin manifest version;
- a successful version tag creates a permanent GitHub release containing
  `RF-Soundfonts.rfplugin` and `RF-Soundfonts.rfplugin.sha256`;
- rerunning a tag safely replaces incomplete release assets.

RackForge is public, so the workflow checks out the pinned SDK and package
tooling without deploy keys or repository secrets.

## Compatibility

RF-Soundfonts `0.9.0` requires RackForge Plugin API `1.9` or newer, the
portable `wasm-v1` runtime (it ships a 1.2 component), and the `little@1`
controller surface. RackForge SDK sources and package tooling remain pinned to
tested Git revisions for reproducible builds; `Cargo.toml` explains why the pin
stops short of component ABI 1.3.

## Licensing

RF-Soundfonts is distributed under GPL-3.0-or-later. The YDP Grand Piano is
licensed under Creative Commons Attribution 3.0 Unported. RustySynth is
distributed under the MIT license. See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)
for attribution and source links.
