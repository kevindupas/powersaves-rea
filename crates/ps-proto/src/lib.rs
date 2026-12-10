//! Logic of the open source PowerSaves firmware, hardware-free.
//!
//! Everything that makes decisions (HID report parsing, command sequencing, flash update) lives
//! here, in `no_std`, and is tested on the development host. The firmware only provides hardware
//! access, through the [`engine::Hw`] and [`update::Flash`] traits.
//!
//! Reference for the behaviour to reproduce: `docs/powersaves-firmware.md`, sections 4 and 6
//! (disassembled Datel v1.55 firmware).
#![cfg_attr(not(test), no_std)]

pub mod boot;
pub mod engine;
pub mod report;
pub mod seal;
pub mod update;

/// Size of a HID report (input and output alike), without report ID.
pub const REPORT: usize = 64;

/// A 64-byte HID report.
pub type Report = [u8; REPORT];
