//! SID ADSR envelope generator.

#![allow(clippy::cast_possible_truncation)]

use serde::{Deserialize, Serialize};

// Values the rate counter is compared with, for attack, decay and release
// alike: the chip has one rate counter and one table. A step takes one cycle
// more than the value, because a match clears the counter a cycle later. So
// rate 0 steps every 9 cycles, as reSID 1.0's `rate_counter_period[]` (Dag
// Lem) records from sampling ENV3.
//
// Decay and release are about three times slower than attack (rate 0: 2 ms
// attack, 6 ms decay). That comes from the exponential divider (`exp_period`),
// not from a second table.
const RATE_COUNTER_PERIODS: [u16; 16] = [
    8, 31, 62, 94, 148, 219, 266, 312, 391, 976, 1953, 3125, 3906, 11_719, 19_531, 31_250,
];

const SUSTAIN_LEVELS: [u8; 16] = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    Attack,
    /// Stepping down towards the sustain level.
    Decay,
    /// Decay with nothing to step: the level equals the sustain level. The
    /// chip has no separate state for this, so a new sustain level written
    /// here sends the envelope back to [`Phase::Decay`].
    Sustain,
    Release,
}

/// One voice's envelope generator.
///
/// A step passes through short pipelines between the rate counter and the
/// level, and a gate edge takes two or three cycles to change the state. Both
/// follow reSID 1.0 (Dag Lem), whose comments take them from die reverse
/// engineering and from sampling ENV3. They decide, to the cycle, whether a
/// quick retrigger at sustain 15 wraps the level to zero.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Envelope {
    pub level: u8,
    pub phase: Phase,
    rate_counter: u16,
    exp_counter: u8,
    exp_period: u8,
    pub attack: u8,
    pub decay: u8,
    pub sustain: u8,
    pub release: u8,
    prev_gate: bool,
    /// The counter is frozen at zero: set whenever a step lands on zero,
    /// cleared only by the next attack.
    hold_zero: bool,
    /// The level as the cycle began, which is what ENV3 reads.
    env3: u8,
    /// The rate counter matched, and clears on the next cycle.
    rate_matched: bool,
    /// Cycles until a counted step reaches the sustain comparison.
    exp_pipeline: u8,
    /// Cycles until the level steps.
    level_pipeline: u8,
    /// Cycles until the last gate edge has finished changing the state.
    state_pipeline: u8,
}

impl Envelope {
    #[must_use]
    pub fn new() -> Self {
        Self {
            level: 0,
            phase: Phase::Release,
            rate_counter: 0,
            exp_counter: 0,
            exp_period: 1,
            attack: 0,
            decay: 0,
            sustain: 0,
            release: 0,
            prev_gate: false,
            // The counter starts at zero, so it starts frozen there, as a
            // counter that has stepped down to zero is.
            hold_zero: true,
            env3: 0,
            rate_matched: false,
            exp_pipeline: 0,
            level_pipeline: 0,
            state_pipeline: 0,
        }
    }

    /// What a read of ENV3 returns: the level before this cycle's step.
    #[must_use]
    pub fn env3(&self) -> u8 {
        self.env3
    }

    /// Advance one cycle with the gate bit as the control register holds it.
    pub fn clock(&mut self, gate: bool) {
        if gate != self.prev_gate {
            self.gate_edge(gate);
        }
        self.env3 = self.level;
        self.advance_state_change();
        self.advance_level_step();
        self.advance_rate_match();

        // The comparison is for equality, so a counter already past a new,
        // shorter period misses it and runs on to wrap at 2^15: the "ADSR
        // delay bug", up to 33 ms. The counter is never reset by the gate.
        if self.rate_counter == self.rate_period() {
            self.rate_matched = true;
        } else {
            self.rate_counter += 1;
            if self.rate_counter == 0x8000 {
                self.rate_counter = 1;
            }
        }

        if matches!(self.phase, Phase::Decay | Phase::Sustain) {
            self.phase = if self.level == self.sustain_level() {
                Phase::Sustain
            } else {
                Phase::Decay
            };
        }
    }

    fn sustain_level(&self) -> u8 {
        SUSTAIN_LEVELS[usize::from(self.sustain)]
    }

    fn rate_period(&self) -> u16 {
        let rate = match self.phase {
            Phase::Attack => self.attack,
            Phase::Decay | Phase::Sustain => self.decay,
            Phase::Release => self.release,
        };
        RATE_COUNTER_PERIODS[usize::from(rate)]
    }

    fn gate_edge(&mut self, gate: bool) {
        self.prev_gate = gate;
        if !gate {
            self.state_pipeline = if self.level_pipeline > 0 { 3 } else { 2 };
            return;
        }
        // The decay rate is selected for the attack's first cycle.
        self.phase = Phase::Decay;
        self.state_pipeline = 2;
        // A step already on its way when the gate rises is carried out, but
        // upwards.
        if self.rate_matched || self.exp_pipeline == 2 {
            self.level_pipeline = if self.exp_period == 1 || self.exp_pipeline == 2 {
                2
            } else {
                4
            };
        } else if self.exp_pipeline == 1 {
            self.state_pipeline = 3;
        }
    }

    fn advance_state_change(&mut self) {
        if self.state_pipeline == 0 {
            return;
        }
        self.state_pipeline -= 1;
        if self.prev_gate {
            if self.state_pipeline == 0 {
                self.phase = Phase::Attack;
                self.hold_zero = false;
            }
            return;
        }
        // Release starts a cycle sooner from decay or sustain than from attack.
        let starts = match self.phase {
            Phase::Attack => self.state_pipeline == 0,
            Phase::Decay | Phase::Sustain => self.state_pipeline == 1,
            Phase::Release => false,
        };
        if starts {
            self.phase = Phase::Release;
        }
    }

    /// Step the level, if a step is due. The level is an 8-bit counter that
    /// wraps both ways. An attack that starts at 0xFF steps it to 0x00, where
    /// it freezes until the next attack. A release that catches a counter an
    /// attack has just thawed at 0x00 steps it to 0xFF.
    fn advance_level_step(&mut self) {
        if self.level_pipeline == 0 {
            return;
        }
        self.level_pipeline -= 1;
        if self.level_pipeline != 0 || self.hold_zero {
            return;
        }
        if self.phase == Phase::Attack {
            self.level = self.level.wrapping_add(1);
            if self.level == 0xFF {
                self.phase = Phase::Decay;
            }
        } else {
            self.level = self.level.wrapping_sub(1);
        }

        // The divider is loaded at these levels exactly and kept between
        // them, so a release that starts part way up an attack divides by
        // what the attack last loaded. Zero loading 1 is reSID's reading,
        // which it marks as not yet verified on a chip.
        match self.level {
            0xFF => self.exp_period = 1,
            0x5D => self.exp_period = 2,
            0x36 => self.exp_period = 4,
            0x1A => self.exp_period = 8,
            0x0E => self.exp_period = 16,
            0x06 => self.exp_period = 30,
            0x00 => {
                self.exp_period = 1;
                self.hold_zero = true;
            }
            _ => {}
        }
    }

    /// Carry a rate-counter match through the exponential divider and the
    /// sustain comparison to the level's own pipeline.
    fn advance_rate_match(&mut self) {
        if self.exp_pipeline > 0 {
            self.exp_pipeline -= 1;
            if self.exp_pipeline == 0 {
                self.exp_counter = 0;
                // Sustain holds by equality alone. A level the sustain
                // register has moved away from steps down again, all the way
                // to zero if the new sustain level is higher.
                let steps = match self.phase {
                    Phase::Decay | Phase::Sustain => self.level != self.sustain_level(),
                    Phase::Release => true,
                    Phase::Attack => false,
                };
                if steps {
                    self.level_pipeline = 1;
                }
                return;
            }
        }
        if !self.rate_matched {
            return;
        }
        self.rate_counter = 0;
        self.rate_matched = false;
        if self.phase == Phase::Attack {
            self.exp_counter = 0;
            self.level_pipeline = 2;
        } else if !self.hold_zero {
            self.exp_counter = self.exp_counter.wrapping_add(1);
            if self.exp_counter == self.exp_period {
                self.exp_pipeline = if self.exp_period == 1 { 1 } else { 2 };
            }
        }
    }
}

impl Default for Envelope {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_rising_enters_attack_and_climbs() {
        let mut e = Envelope::new();
        e.attack = 0; // fastest rate
        for _ in 0..200 {
            e.clock(true);
        }
        assert!(e.level > 0, "attack climbs from zero");
        assert!(matches!(e.phase, Phase::Attack | Phase::Decay));
    }

    #[test]
    fn full_cycle_climbs_to_peak_holds_sustain_then_releases_to_zero() {
        let mut e = Envelope::new();
        e.attack = 0;
        e.decay = 0;
        e.sustain = 0x0A; // sustain level 0xAA
        e.release = 0;
        for _ in 0..100_000 {
            e.clock(true);
        }
        assert_eq!(e.phase, Phase::Sustain);
        assert_eq!(e.level, 0xAA, "decay settles at the sustain level");
        for _ in 0..500_000 {
            e.clock(false);
        }
        assert_eq!(e.phase, Phase::Release);
        assert_eq!(e.level, 0, "release falls to silence");
    }

    #[test]
    fn gate_low_before_peak_releases_from_the_current_level() {
        let mut e = Envelope::new();
        e.attack = 0;
        e.release = 0;
        for _ in 0..200 {
            e.clock(true);
        }
        let peak = e.level;
        assert!(peak > 0 && peak < 0xFF);
        // Leaving attack takes the gate edge up to three cycles.
        for _ in 0..3 {
            e.clock(false);
        }
        assert_eq!(e.phase, Phase::Release, "gate low releases mid-attack");
    }

    fn run(e: &mut Envelope, gate: bool, cycles: usize) {
        for _ in 0..cycles {
            e.clock(gate);
        }
    }

    /// Replays every write in `tests/fixtures/resid_envelope_reference.csv`
    /// and requires the level to change on the same cycles as reSID's. The
    /// file comes from reSID 1.0's own envelope generator (VICE 3.10), clocked
    /// one cycle at a time over random gate, rate and sustain writes. reSID
    /// is an implementation, not a measurement of a chip.
    #[test]
    fn level_changes_on_the_same_cycles_as_resid() {
        let fixture = include_str!("../tests/fixtures/resid_envelope_reference.csv");
        let mut e = Envelope::new();
        let (mut scene, mut cycle, mut gate, mut steps) = ("", 0_u32, false, 0);
        for line in fixture.lines().skip(1) {
            let fields: Vec<&str> = line.split(',').collect();
            let at: u32 = fields[1].parse().expect("cycle");
            let value: u8 = fields[3].parse().expect("value");
            if fields[0] != scene {
                (scene, cycle, gate, e) = (fields[0], 0, false, Envelope::new());
            }
            // A level change happens on cycle `at`; everything before holds.
            let quiet = if fields[2] == "env" { at - 1 } else { at };
            let held = e.level;
            while cycle < quiet {
                e.clock(gate);
                cycle += 1;
                assert_eq!(e.level, held, "scene {scene}: early step at {cycle}");
            }
            match fields[2] {
                "control" => gate = value & 1 != 0,
                "ad" => (e.attack, e.decay) = (value >> 4, value & 0x0F),
                "sr" => (e.sustain, e.release) = (value >> 4, value & 0x0F),
                "env" => {
                    e.clock(gate);
                    cycle += 1;
                    assert_eq!(e.level, value, "scene {scene}: level at {cycle}");
                    assert_eq!(e.env3(), held, "ENV3 shows the step a cycle later");
                    steps += 1;
                }
                "end" => assert_eq!(e.level, value, "scene {scene}: final level"),
                other => panic!("unknown event {other}"),
            }
        }
        assert!(steps > 1_000, "the reference covers many steps: {steps}");
    }

    /// Martin Walker's Citadel diary (Zzap!64 issue 41, September 1988) says a
    /// sound effect retriggered at sustain 15 went silent "occasionally". At
    /// decay rate 0 the rate counter matches every nine cycles. A gate that
    /// falls while a match is on its way to the level lets release take a step
    /// to 0xFE, and the attack climbs back instead of wrapping to zero. reSID
    /// 1.0's envelope generator survives at these same offsets.
    #[test]
    fn retrigger_at_sustain_15_survives_on_two_cycles_in_nine() {
        let survives = |offset: usize| {
            let mut e = Envelope::new();
            (e.sustain, e.release) = (0x0F, 8);
            run(&mut e, true, 20_000 + offset);
            assert_eq!(e.level, 0xFF);
            run(&mut e, false, 20);
            run(&mut e, true, 40_000);
            assert!(e.level == 0 || e.level == 0xFF);
            e.level == 0xFF
        };
        let survivors: Vec<usize> = (0..18).filter(|&offset| survives(offset)).collect();
        assert_eq!(survivors, [7, 8, 16, 17]);
    }

    /// Sustain compares for equality, so the level follows a lower sustain
    /// down, and a higher one lets it fall to zero, where it freezes. Frank
    /// Wolf, "New research on the SID ADSR" (Plogue blog, 5 November 2010),
    /// shows each sustain bit compared for equality with the counter.
    #[test]
    fn a_new_sustain_level_restarts_decay() {
        let mut held = Envelope::new();
        held.sustain = 0x0A;
        run(&mut held, true, 100_000);
        assert_eq!((held.level, held.phase), (0xAA, Phase::Sustain));

        let mut lower = held.clone();
        lower.sustain = 0x04;
        run(&mut lower, true, 100_000);
        assert_eq!((lower.level, lower.phase), (0x44, Phase::Sustain));

        let mut higher = held;
        higher.sustain = 0x0C;
        run(&mut higher, true, 100_000);
        assert_eq!(higher.level, 0);
        run(&mut higher, true, 100_000);
        assert_eq!(higher.level, 0, "zero holds until the next attack");
    }

    /// The exponential divider is loaded at exact levels, so a release from
    /// part way up an attack keeps the one the attack last passed.
    #[test]
    fn release_from_part_way_up_keeps_the_attacks_divider() {
        let mut e = Envelope::new();
        while e.level != 0x20 {
            e.clock(true);
        }
        // The attack loaded 8 at 0x1A, so release steps every 8 x 9 cycles.
        // Counting down from 0xFF, 0x20 would divide by 4.
        while e.level != 0x1F {
            e.clock(false);
        }
        let mut cycles = 0;
        while e.level != 0x1E {
            e.clock(false);
            cycles += 1;
        }
        assert_eq!(cycles, 72);
    }

    #[test]
    fn sustain_levels_are_the_nibble_repeated() {
        for n in 0..16u8 {
            assert_eq!(SUSTAIN_LEVELS[usize::from(n)], n * 0x11);
        }
    }

    #[test]
    fn rate_periods_increase_with_the_rate_nibble() {
        for i in 1..16 {
            assert!(
                RATE_COUNTER_PERIODS[i] > RATE_COUNTER_PERIODS[i - 1],
                "rate {i} must be slower than {}",
                i - 1
            );
        }
    }
}
