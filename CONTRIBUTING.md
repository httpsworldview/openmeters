# Welcome

I greatly appreciate you taking the time to read this. Throughout
development, it has always felt as though I was building this project
in a vacuum. Often it feels as though I'm the only person who will
ever use this software, and that I am only talking to myself. So,
thank you for being here. I hope you find this software useful, and if
you have any feedback or suggestions, please don't hesitate to reach
out.

## What is OpenMeters?

OpenMeters is, at its core, the code within
`src/visuals/<name>/processor.rs`. The quality, rigor, and correctness
of that code is the most important part of this entire project. To
illustrate that importance, I should be able to gesture towards any of
the existing visuals, but in short:

1. The spectrogram faithfully implements linear, log, and ERB
   frequency scaling, and, most importantly, Auger and Flandrin's
   method of spectral reassignment as described in their 1995 paper.
2. The spectrum analyzer implements A-weighting according to IEC
   61672:2003, and shares the same linear, log, and ERB frequency
   scaling.
3. Although there is no direct standard for generating audio waveforms
   (as far as I am aware), our waveform's implementation takes
   inspiration from Audacity and Chris Needham's `audiowaveform`.
4. The oscilloscope uses normalized autocorrelation period estimation
   and waveform-template correlation to keep traces stable across
   complex periodic signals and visible channel selections.
5. The stereometer uses LR4 (cascaded Butterworth) crossovers and
   linear or power-law radial scaling. Multiband correlation uses the
   same crossover outputs.
6. The loudness meter implements K-weighting relative to full
   scale/LUFS momentary/short-term/integrated, loudness range, True
   Peak, and RMS fast/slow. Standards used include ITU-R BS.1770 and
   EBU Tech 3341/3342.

The point of this section is not to discourage engagement with the
project, but rather to emphasize the expected level at which
contributions are to operate.

## Licensing information

OpenMeters is licensed under the GNU General Public License version
3.0 or later. See the [LICENSE](LICENSE) file for more information,
but you knew that already. Code contributed to this project is also
licensed under GPL-3.0-or-later, but the contributor retains copyright
to their contributions.

Project-owned Rust files generally include an SPDX license header for
GPL-3.0-or-later. Follow the nearby file style. If you adapt
third-party code, keep the required notice and license information
with the code and update packaged license documentation when needed.

## Commit message format

Try to follow the general format of:

```text
<type>(<scope>): <subject>
<body>
<DCO>
```

Where:

- `<type>` is a noun describing the type of change, such as "fix",
  "feat", "refactor", etc.
- `<scope>` is an optional noun describing the area of the codebase
  affected by the change, or a specific component or module. This is
  optional, but can be helpful for understanding the context of the
  change.
- `<subject>` is a short description of the change. Save the details
  for the body.
- `<body>` is an optional longer description of the change, which can
  include motivation, implementation, etc.
- `<DCO>` is a `Signed-off-by:` footer certifying that you have the
  right to submit the contribution under this project's license. Use
  git's `--signoff` (`-s`) flag to add it automatically:
  
  ```bash
  $ git commit -s -m "fix(spectrum): correct A-weighting calculation"
  ```

## AI policy

OpenMeters is software made by humans, for humans.

The bottom line is that all code *must* be reviewed *extensively* by a
human prior to being pushed upstream.

Low-quality and obviously AI-generated pull requests and issues will
be closed. If you cannot find the time to review or test your own
code, I will not do so either.

## Development environment

OpenMeters is a Rust 2024 project. Use the Rust version declared in
`Cargo.toml` (`rust-version`) or newer. CI currently uses Rust 1.100
with `rustfmt` and `clippy` installed.

```bash
rustup toolchain install 1.100
rustup component add rustfmt clippy --toolchain 1.100
```

You also need native development packages for PipeWire/SPA 0.3.77 or
newer, Wayland/X11, xkbcommon, fontconfig/freetype, libclang,
pkg-config, and Vulkan. The ignored live capture tests additionally
need `pipewire`, `pw-cli`, `pw-link`, `pw-loopback`, `pw-dump`, and
`wireplumber` executables, plus coreutils' `timeout`.

## Getting started

Fork and clone the repository, then create a topic branch:

```bash
git clone https://github.com/your-username/openmeters.git
cd openmeters
git switch -c my-change
```

Useful commands while iterating:

```bash
cargo check --workspace --locked
cargo run
cargo run --release
RUST_LOG=openmeters=debug cargo run
```

For performance work you may want to use the `profiling` profile.

## Verification before opening a pull request

The CI workflow currently runs these checks:

```bash
cargo fmt --all -- --check
CARGO_BUILD_WARNINGS=deny cargo clippy --workspace --locked --all-targets
CARGO_BUILD_WARNINGS=deny cargo test --workspace --locked --all-targets
```

CI also runs the PipeWire back-end's live integration tests. They
remain ignored by default; run them explicitly and serially with:

```bash
CARGO_BUILD_WARNINGS=deny cargo test --workspace --locked \
    infra::pipewire::live_tests -- --ignored --nocapture --test-threads=1
```

Please run the same checks before committing. For documentation
changes, please check formatting, links, examples, and spelling.

Always test relevant behavior through tests and manual verification.

## Release tags

`v<Cargo.toml package.version>` uses `RELEASE=0`. Packaging rebuilds
append `-N` and use `RELEASE=N`, without changing the crate version.
Choose `N` above all tag suffixes and package revisions already used
for that version. Legacy unsuffixed releases used `RELEASE=1`.

Changelogs start at the highest-version published stable tag in the
release commit's history. Rerun unchanged failures; otherwise use a
new rebuild suffix. Try to avoid moving tags.

## Repository layout

```text
src/domain.rs              shared capture policy and visual identifiers
src/dsp.rs                 AudioBlock and small DSP types
src/macros.rs              choice enum, default struct, bounded value, and widget impl macros
src/meter.rs               capture timeline, silence handling, and DSP batching
src/util/                  low-level audio math, color, and musical helpers
src/infra/pipewire/        owned PipeWire graph, tap policy, stream, and audio transport
src/persistence/           settings schema, lossy loading, store, themes, visual config
src/visuals.rs             visual module declarations, option enums, widget macros, config trait
src/visuals/               visual processors, state, render primitives, palettes, registry
src/visuals/render/        shared render helpers and WGSL shaders
src/ui/                    iced app, pages, widgets, frame driver, theme, windowing
src/main.rs                application wiring and shutdown flow
packaging/                 Debian/RPM/tarball packaging things
```

Keep dependencies between these areas shallow and one-way where
possible:

- `domain`, `dsp`, and `util` should not depend on UI or PipeWire.
- `infra` should stay focused on PipeWire graph ownership and capture.
- `persistence` owns serialized settings and theme file behavior.
- `visuals` owns processor/state/render code and the visual registry.
- `ui` composes application state, settings handles, windows, pages,
  and widgets.

## Working on visuals

Each visual lives under `src/visuals/<name>/`:

- `processor.rs` implements `Processor` to convert `AudioBlock`s into
  snapshots. This is the most important part to test carefully.
- `state.rs` owns user-facing visual state and maps snapshots into
  render parameters.
- `render.rs` owns custom iced/wgpu drawing primitives.

When adding or changing a visual, also check the related wiring:

- `src/domain.rs` for `VisualKind`.
- `src/visuals.rs` for module declarations, the `for_each_visual!`
  catalog (in default pane order), and option enums.
- `src/visuals/palettes.rs` for default palettes.
- `src/visuals/registry.rs` for the `VisualState` lifecycle. The meter
  owns the processors; widgets share only `VisualStates`.
- `src/ui/visuals.rs` for pane sizing and saved order.
- `src/persistence/visuals.rs` for serializable visual settings and
  lossy parsing.
- `src/ui/settings/` for settings panels.
- `README.md` if the user-visible behavior changes.

Pass visual settings as `VisualConfig` between the UI and registry;
derive the visual kind from its variant. JSON belongs only at the file
boundary: decode into typed settings on load and serialize on save. Do
not retain raw JSON or emulate JSON round-trips internally.  Invalid
fields use defaults; unknown fields are discarded on save.

Always use shared render helpers in `src/visuals/render/common.rs`;
add new render code only when they don't fit.

## Testing expectations

Add or update tests when a change has behavior that can regress. If a
behavior is impractical to automate, describe the manual checks you
performed instead.

## Pull requests

Ensure that your PR includes a clear description of the changes you've
made, and any relevant context or motivation. If your changes are
related to an open issue, please link to it in the description. I will
do my best to review your PR in a timely manner.

The title of your PR should follow the same format as commit messages.
Feel free to use the same message for both your commit and PR title.
Use your best judgment.

Ultimately, I decide what gets merged, but I will never reject a PR
due to grammatical issues or petty semantics alone. I will work with
you to get it merged if I think the change is good for the project.
