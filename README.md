# mos-sid-6581

The MOS 6581 and 8580 SID: the Commodore 64's sound chip, as a Rust crate you
can use on its own.

| Crate | Registry |
|---|---|
| [`emu198x-mos-sid-6581`](https://github.com/emu198x/mos-sid-6581/tree/main/crates/emu198x-mos-sid-6581) | [crates.io](https://crates.io/crates/emu198x-mos-sid-6581) |

Part of [Emu198x](https://emu198x.github.io/), a family of cycle-accurate
retro-computing emulators. The Commodore 64 machines use it, and so does
[Play198x](https://play198x.github.io/) for `.sid` playback.

## What it models

The SID has three voices feeding one filter and one output. The crate models
the whole chip.

- **Voices:** three oscillators with triangle, sawtooth, pulse and noise
  waveforms, combined waveforms, sync and ring modulation, and an ADSR
  envelope each.
- **Filter:** the multi-mode filter, with its routing, resonance and master
  volume.
- **Analogue stages:** the waveform and envelope digital-to-analogue
  converters, and the C64 board's output coupling.
- **Registers:** reads of the readable registers, including OSC3 and the POT registers,
  and the chip's data-bus hold behaviour.
- **Output:** samples downsampled to a host sample rate, so the crate works
  as an audio source without further resampling. Host-side per-voice mute and
  gain controls sit outside the emulated registers.

The crate knows nothing about the rest of the machine. The caller supplies the
clock and calls `tick` once per CPU cycle. A `.sid` tune is 6502 machine
code, so a player needs a CPU alongside this crate, such as
[`emu198x-mos-6502`](https://crates.io/crates/emu198x-mos-6502).

It models both the 6581 and the 8580, chosen with `SidModel`. It does not
distinguish revisions within either. The sampled combined-waveform tables come
from reSID. The 8580 tables come from an 8580 R5. The 6581 tables come from
one or more of the R1, R3 and R4; reSID does not say which
([data notes](https://github.com/emu198x/mos-sid-6581/blob/main/crates/emu198x-mos-sid-6581/data/README.md)).

## Using it

```rust
use emu198x_mos_sid_6581::Sid6581;

// PAL C64 clock, 48 kHz output.
let mut sid = Sid6581::new(985_248, 48_000);
sid.write(0x18, 0x0F); // master volume
for _ in 0..985_248 / 50 {
    sid.tick();
}
let samples = sid.take_buffer();
assert!(!samples.is_empty());
let osc3 = sid.read(0x1B);
```

The [API documentation](https://docs.rs/emu198x-mos-sid-6581) is on docs.rs.

## How it is checked

Each row is a group of tests in the crate. "reSID" means behaviour compared
with the reSID emulator as shipped with VICE 3.10, which is an
implementation, not a measurement of hardware. "VICE test programs" means the
`testprogs/SID` programs shipped with VICE; the test comments say these were
run on real chips.

| Area | Checked against |
|---|---|
| Filter response, settled, per model, mode, cutoff and resonance ([`src/oracle_tests.rs`](https://github.com/emu198x/mos-sid-6581/blob/main/crates/emu198x-mos-sid-6581/src/oracle_tests.rs)) | reSID's `filter8580new` model. A fast subset runs by default; the full 410-scenario sweep is `#[ignore]`d. Steady-state response only: the oscillator is not bit-identical to reSID's |
| Envelope, cycle by cycle, over random gate, rate and sustain writes ([`src/envelope.rs`](https://github.com/emu198x/mos-sid-6581/blob/main/crates/emu198x-mos-sid-6581/src/envelope.rs)) | reSID's envelope generator |
| Combined waveforms | Sampled OSC3 tables from reSID; a unit test in `src/voice.rs` checks every entry |
| Power-on, OSC3 read-back, pulse and noise timing, noise write-back | VICE test programs `oscinit`, `osc3-wave0`, `detect`, `writedelay`, `noisewriteback` |
| Data-bus hold on write-only reads | VICE test programs `busvalue` and `bitfade` |
| Output buffer draining ([`tests/allocation_free_drain.rs`](https://github.com/emu198x/mos-sid-6581/blob/main/crates/emu198x-mos-sid-6581/tests/allocation_free_drain.rs)) | Allocation count after warm-up; it checks speed of operation, not sound |

No test here compares the crate's audio with a recording from a real SID.

## Known accuracy bugs

Every Emu198x chip shares one issue tracker, in the
[emulator's repository](https://github.com/emu198x/emu198x/issues?q=is%3Aissue%20is%3Aopen%20label%3Achip%3Amos-sid-6581),
where this chip's issues carry the `chip:mos-sid-6581` label. This list was
last checked against it on 10 December 2026.

- **Paddle ADC timing is not simulated.** The POTX and POTY registers are
  plain fields, not the result of a conversion that takes about 512 cycles.
  ([emu198x#2526](https://github.com/emu198x/emu198x/issues/2526))
- **8580 and filter defaults.** The issue says the 8580 voice voltage range
  keeps a reSID value marked FIXME, and that the external filter input and the
  filter bias knob default to zero.
  ([emu198x#2526](https://github.com/emu198x/emu198x/issues/2526))

## Uncertainties

These are places where I don't know that the crate is right.

- **Which chips the tables came from.** The combined-waveform tables are
  reSID's samples, and reSID does not say which 6581 revision each came from
  (see the data notes above).
- **The filter is checked against reSID, not a chip.** The comparison is of
  settled response. The test header says the oscillator is not
  bit-identical to reSID's, the digital-to-analogue converter tables keep more
  precision, and the voice-input dither uses a different, deterministic
  random-number generator.
- **A reSIDfp difference.** reSIDfp halves the remaining data-bus hold time on
  each write-only read. reSID does not, and neither does this crate
  ([`src/lib.rs`](https://github.com/emu198x/mos-sid-6581/blob/main/crates/emu198x-mos-sid-6581/src/lib.rs), near line 406).
- **What the envelope does after wrapping to zero.** An attack that starts at
  0xFF wraps the envelope to 0x00, as the Codebase64 article "A new kind of
  hard-restart" (shrydar, with lft, 2015) describes. The crate then freezes
  it at zero until the gate falls and rises again. That follows reSID, whose
  comments say it was verified by sampling ENV3; the article does not say.
  reSIDfp wraps but keeps counting up from zero. No test here was checked
  against a real chip.
- **Envelope timing follows reSID, not a chip.** The level steps on the same
  cycles as reSID 1.0's, including its delays after a gate change. reSID's
  comments credit those to die reverse engineering and to sampling ENV3. At
  power-on the level is zero here, where reSID 1.0 starts it at 0xAA.

## Not modelled

Nothing is recorded as deliberately left out.

## Reporting a difference from real hardware

Open an issue on
[emu198x/emu198x](https://github.com/emu198x/emu198x/issues/new/choose),
whether you use this crate on its own or inside the emulator. This
repository takes pull requests but not issues, so that every report is in
one place and nobody has to know which chip is at fault before filing.

The most useful reports name the chip model and revision, include the
program or register sequence, and say what real hardware does and how you
know: a datasheet page, a recording, or a test from a suite.

## Contributing

See the [contributing guide](https://github.com/emu198x/.github/blob/main/CONTRIBUTING.md).
A fix should cite the hardware source it follows and come with a test that
fails without it.

## Releases and licence

The crate is versioned on its own and bumps only when it changes; see the
[changelog](https://github.com/emu198x/mos-sid-6581/blob/main/crates/emu198x-mos-sid-6581/CHANGELOG.md). Releases go
through release-plz: merging its release pull request tags the crate and
publishes it.

Licensed GPL-2.0-or-later.
