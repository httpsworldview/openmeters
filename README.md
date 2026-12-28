# OpenMeters

![Demo GIF](https://github.com/user-attachments/assets/36fda58f-fe6c-4617-9a7a-ce413c1e925e)

Fast and professional audio metering for Linux.

## Features

Everything below describes behavior implemented thus far. If you have
ideas for the next thing OpenMeters should do, please feel free to
open an issue or pull request.

### General

- PipeWire audio capture
  - Per-application capture.
  - Direct device/default-sink capture with negotiated layouts of up
    to eight channels.
- Windowing
  - Normal desktop windows on X11 or Wayland.
  - Wayland layer-shell "bar mode" when the compositor exposes
    `zwlr_layer_shell_v1`, anchored to the top or bottom of a given
    monitor.
  - Pop-out windows for individual visuals.
  - Configurable 30, 60, 120 FPS, or vertical-synced frame cadence.
  - Window decoration toggle.
- Appearance and persistence
  - Configurable RGBA background color.
  - Editable JSON settings with lossy loading for unknown or invalid
    fields.
  - User themes.
  - Hot-reload for configurations and themes.

### Visuals

- **Loudness**
  - BS.1770-5 K-weighted short-term, momentary, and integrated modes.
  - True Peak meter mode.
  - Fast and slow K-weighted RMS dB meter modes.
- **Oscilloscope**
  - Selectable left, right, mid/mono, side, or `none` channel traces.
  - Selectable trigger source, including channel-dependent triggering
    for independently stable traces.
  - A stable waveform trigger that uses autocorrelation period
    estimation and waveform template correlation. (Often referred to
    as "pitch-following" or "phase-locking" in other applications.)
  - Selectable cycle count in stable trigger mode.
  - Zero-crossing trigger for traditional scope behavior.
- **Spectrogram**
  - Selectable source: left, right, mid/mono (default), side, or none.
  - Adjustable scroll speed in logical pixels per second, optionally
    linked to the waveform.
  - Selectable window type and length, with an overlap or gap readout.
  - Classic STFT rendering.
  - Time-frequency reassignment (Similar to Wavecandy's "Enhanced
    frequency" mode, or MiniMeters' "Sharper" mode.)
    - Optionally enhanced via [**Hilbert
      transform**](https://en.wikipedia.org/wiki/Hilbert_transform)
      (under "Analysis" in settings).
  - Click-and-hold crosshair with frequency, note, and time tooltip.
  - Piano-roll overlay covering A0-B8 or the full frequency axis.
  - Loop mode: overwrites the oldest columns instead of scrolling. A
    more static, less distracting view.
  - Frequency-axis zoom and pan.
  - ERB, logarithmic, and linear frequency scales.
  - Adjustable color map, stop positions, and stop spreads.
- **Spectrum analyzer**
  - A multitude of window types, lengths, and hop sizes.
  - Selectable primary and secondary source: left, right, mid, side,
    or none.
  - Raw or IEC 61672-1 A-weighted display.
  - Adjustable spectral tilt in dB per octave.
  - Peak label with frequency, note, and level.
  - Click-and-hold crosshair with frequency, note, and level tooltip.
  - No averaging, exponential averaging, or peak hold.
  - ERB, logarithmic, and linear frequency scales.
  - Line or bar display with adjustable color map.
- **Stereometer**
  - L/R vector display in Lissajous or dot-cloud modes.
  - Frequency-band dot-cloud mode with low/mid/high bands.
  - Single-band or low/mid/high phase-correlation meter.
  - Adjustable correlation window.
  - Adjustable dot-cloud scale, rotation, channel flip, unipolar fold,
    dot size, and grid.
- **Waveform**
  - Selectable left, right, mid/mono, side, or `none` channel lanes.
  - Adjustable scroll speed in logical pixels per second, optionally
    linked to the spectrogram.
  - Loop mode, as in the spectrogram.
  - Optional low/mid/high band-level history overlay, clipped out at
    the history floor.
  - Color by low/mid/high band balance, loudness, or a static color.

## Installation

### Prerequisites

OpenMeters requires:

1. A graphical Linux session on X11 or Wayland.
2. PipeWire 0.3.77 or newer, installed and running.
3. A compatible Vulkan or OpenGL/EGL driver stack. Mesa's llvmpipe can
   provide CPU rendering when hardware rendering is
   unavailable. **Vulkan is recommended.**
4. For pre-built release artifacts: x86_64 GNU/Linux with `glibc` >=
   v2.39. The release workflow builds these artifacts in Ubuntu 24.04.

Normal application windows are available on both X11 and Wayland. Bar
mode additionally requires a Wayland compositor that exposes
`zwlr_layer_shell_v1`.

### Arch Linux

Install `openmeters` or `openmeters-git` from the AUR:

```bash
yay -S openmeters      # stable
yay -S openmeters-git  # development
```

> [!NOTE] 
> The stable `openmeters` AUR package is maintained by
> [Zorbatron](https://aur.archlinux.org/account/Zorbatron) with my
> permission. Massive thanks!

### Debian and Fedora

Download the latest `.deb` or `.rpm` package from [GitHub
Releases](https://github.com/httpsworldview/openmeters/releases).

### NixOS

OpenMeters is available in `nixpkgs` thanks to
[@magnetophon](https://github.com/magnetophon) and
[@bitbloxhub](https://github.com/bitbloxhub). Add it to your nix
config with:

```bash
nix profile add nixpkgs#openmeters
```

### Other distributions

Tarballs are available under tagged releases, or you can build
OpenMeters from source. I cannot guarantee OpenMeters will work on
every distribution, although it is designed to stay fairly
distro-agnostic. If you have trouble getting it running, please open
an issue and I will try to help.

### Building from source

1. Install a Rust toolchain, a C toolchain, `pkg-config`, `libclang`,
   and native development packages for PipeWire, Wayland/X11,
   xkbcommon, fontconfig/freetype, and the Vulkan loader/development
   headers. PipeWire/SPA development headers must be from PipeWire
   0.3.77 or newer. The recommended way to install Rust is
   [rustup](https://rustup.rs/). OpenMeters currently requires the
   Rust version declared in `Cargo.toml` or newer.
2. Clone the repository:

   ```bash
   git clone https://github.com/httpsworldview/openmeters/
   cd openmeters
   ```

3. Build and run the release binary:

   ```bash
   cargo build --release
   ./target/release/openmeters
   ```

   Or run it directly through Cargo:

   ```bash
   cargo run --release
   ```

#### Packaging

See [`packaging/`](./packaging/) for instructions on building Debian,
Fedora, and tarball artifacts. If you would like to package OpenMeters
for your distribution and run into any problems, please feel free to
reach out via E-Mail.

## Usage and key bindings

### Global

| Binding | Action |
| --- | --- |
| `ctrl+shift+h` | Show/hide the configuration window; while open, drag visuals to rearrange them. |
| right click on a visual | Open that visual's settings window. |
| `p` | Pause or resume meter updates. |
| `q` twice | Quit the application. |
| `ctrl+space` | Pop out the hovered visual, or dock the focused pop-out. |

### Spectrogram

| Binding | Action |
| --- | --- |
| left click+hold | Show the crosshair and frequency/note/time tooltip; highlight the corresponding piano key in yellow. |
| `ctrl+scroll up/down` | Zoom the frequency axis. |
| `middle click+drag` or `ctrl+left click+drag` | Pan the frequency axis while zoomed in. |

### Spectrum analyzer

| Binding | Action |
| --- | --- |
| left click+hold | Show the crosshair and frequency/note/level tooltip; hold the traces' peaks. |

### Loudness

| Binding | Action |
| --- | --- |
| double click | Reset LUFS Integrated and its loudness range. |

## Configuration

Settings are stored in `$XDG_CONFIG_HOME/openmeters/` (default
`~/.config/openmeters/`) as `settings.json` and `themes/*.json`. Both
can be edited by hand and reload while OpenMeters runs.

- Some settings accept values beyond the GUI's range, but the file
  still has limits. For example, `bar.height` must be between 24 and
  800. Invalid fields are logged and reset to their defaults. Unknown
  keys are logged and dropped on save.
- Files with invalid JSON syntax are ignored. Changing a setting in
  the GUI overwrites an invalid `settings.json`; an invalid theme is
  only overwritten by saving a theme under its name.
- Edited window sizes apply when that window next opens; bar height
  applies immediately.
- To reset, delete `settings.json` while OpenMeters is closed.

### Theming

Create and switch themes in the **Appearance** section of the
configuration page. To share a theme, share its JSON file.

## Frequently Asked Questions

Q: **Will you support Windows or macOS?**

A: My answer has flip-flopped between yes, no, and maybe over time,
and right now it remains a strong *maybe*. I've used Linux for most of
my life; thus I am not confident in my ability to maintain reliable
support for either platform. I do not own a Windows or Mac machine;
therefore, my capacity for support is limited to virtual
environments. The DSP code will run anywhere; the audio back-end and
some of the UI are Linux-specific. Demand for either platform would
sway my focus in that direction.

Q: **How do I force OpenGL, Vulkan, or software rendering?**

A: Selection is automatic by default. To override it for one launch:

```bash
WGPU_BACKEND=gl openmeters                        # OpenGL
WGPU_BACKEND=vulkan openmeters                    # Vulkan
LIBGL_ALWAYS_SOFTWARE=1 WGPU_BACKEND=gl openmeters # Mesa llvmpipe
```

Window transparency is not guaranteed to work across driver/window
managers/compositors or any arbitrary combination of the
three. Software rendering requires Mesa's EGL and software drivers and
can be much slower. If another EGL vendor is selected, also set
`__EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json`
using your distribution's Mesa vendor file path.

Q: **Why is OpenMeters' FFT size about twice the value shown in
MiniMeters or Wave Candy?**

A: OpenMeters labels FFT/window size by the number of input samples
used. MiniMeters and Wave Candy instead label the visible
positive-frequency bins, which represent roughly half the FFT for
real-valued audio. To match settings, use approximately twice their
displayed band count (for example, 2048 in MiniMeters corresponds to
4096 in OpenMeters).

## Contributing

Please see [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines on how to
contribute and how to get started. No matter what you have to offer, I
greatly appreciate your interest in the project. Every bit helps.

## Credits

Thank you for checking out OpenMeters. If you think it is useful,
please consider starring the repository and sharing it with others. I
appreciate criticism, bug reports, and feedback, so feel free to reach
out.

### Projects

- **MiniMeters** (<https://minimeters.app/>) inspired this project. If
  you can, please support their work.
- **Corrscope** (<https://github.com/corrscope/corrscope>) was a key
  reference for correlation-triggered oscilloscope stability.
- **EasyEffects** (<https://github.com/wwmm/easyeffects>) has been a
  valuable reference for PipeWire integration and audio processing.
- **Ardura's Scrolloscope** (<https://github.com/ardura/Scrollscope>)
- **Tim Strasser's Oszilloskop**
  (<https://github.com/timstr/oszilloskop>)
- **Audacity** (<https://www.audacityteam.org/>)
- **FFmpeg** (<https://ffmpeg.org/>)
- **libebur128** (<https://github.com/jiixyj/libebur128>), the
  original C library for EBU R 128 loudness measurement.
- **Brecht De Man's companion Python implementation** (see referenced
  paper below) (<https://github.com/BrechtDeMan/loudness.py>)
- **BBC's audiowaveform** (<https://github.com/bbc/audiowaveform>)
- **librosa** (<https://librosa.org/>)

### Papers and Standards

- [ITU-R
  BS.1770-5](https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.1770-5-202311-I!!PDF-E.pdf),
  loudness and true peak measurement.
- [EBU Tech 3341](https://tech.ebu.ch/docs/tech/tech3341.pdf), 'EBU
  Mode' loudness metering.
- [EBU Tech 3342](https://tech.ebu.ch/docs/tech/tech3342.pdf),
  loudness range measurement.
- [IEC 61672-1](https://webstore.iec.ch/en/publication/5708),
  A-weighting reference curve.
- Brecht De Man, "[Evaluation of Implementations of the EBU R128
  Loudness
  Measurement](https://aes2.org/publications/elibrary-page/?id=19790)",
  145th Audio Engineering Society Convention, paper 10064, October
  2018.
- A. de Cheveigné and H. Kawahara, "[YIN, a fundamental frequency
  estimator for speech and
  music](https://web.archive.org/web/20201112014247/http://audition.ens.fr/adc/pdf/2002_JASA_YIN.pdf)",
  Journal of the Acoustical Society of America, vol. 111, no. 4, April
  2002.
  - Historically, the algorithm within this paper was implemented by
    our oscilloscope.
- F. Auger and P. Flandrin, "[Improving the readability of
  time-frequency and time-scale representations by the reassignment
  method](https://perso.ens-lyon.fr/patrick.flandrin/IEEE_SP1995.pdf)",
  IEEE Transactions on Signal Processing, vol. 43, no. 5, May 1995.
- K. Kodera, R. Gendrin, and C. de Villedary, "[Analysis of
  time-varying signals with small BT
  values](https://doi.org/10.1109/TASSP.1978.1163047)", IEEE
  Transactions on Acoustics, Speech, and Signal Processing, vol. 26,
  no. 1, February 1978.
- S. Fulop and K. Fitz, "[Algorithms for computing the time-corrected
  instantaneous frequency (reassigned) spectrogram, with
  applications](https://doi.org/10.1121/1.2133000)", Journal of the
  Acoustical Society of America, vol. 119, no. 1, January 2006.
- K. Fitz and S. Fulop, "[A Unified Theory of Time-Frequency
  Reassignment](https://arxiv.org/pdf/0903.3080)", arXiv:0903.3080,
  March 2009.

### Libraries

- **iced_exwlshell** and related crates
  (<https://github.com/waycrate/exwlshelleventloop>)
  - Special thanks to Decodetalkers for reviewing and merging my
    patches, and for maintaining such a useful library.
- **Iced** (<https://github.com/iced-rs/iced>)
- **RustFFT** (<https://github.com/ejmahler/RustFFT>)
- **RealFFT** (<https://github.com/HEnquist/realfft>)
- **wgpu** (<https://github.com/gfx-rs/wgpu>)

## License

OpenMeters is licensed under the GNU General Public License v3.0 or
later; see [LICENSE](LICENSE). You may reuse its code, including in
commercial software, under the GPL's terms. For other arrangements or
licensing questions, email me at <httpworldview@gmail.com>.

The ideas and methods behind OpenMeters are free to borrow without
attribution, just as OpenMeters builds on the researchers and
open-source contributors who came before it.
