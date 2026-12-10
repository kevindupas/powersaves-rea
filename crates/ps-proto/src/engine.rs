//! Command state machine (firmware doc, section 6.6).
//!
//! The firmware calls [`Engine::on_out`] for each OUT report received, and [`Engine::next_in`] each
//! time the IN endpoint is free. Everything else (byte order, /CS, waits) is decided here.
//!
//! Intentional differences from the Datel firmware:
//! - SPI: after a first byte `00` (infrared cards), byte sent slowly then a pause of
//!   [`Engine::ir_delay_us`] (Datel carries on without waiting, hence the failure on Black/White);
//! - timeouts on all waits (D0, WIP), with an error counter;
//! - `0x16` and `0x17` return their response (Datel hangs if it is not empty);
//! - multi-report commands for all bus commands (Datel: 13, 14, 15, 30);
//! - an OUT report received during a response aborts it and starts a new command;
//! - `99 N` rejected if N = 0 or N > 32 (Datel accepts anything, and overruns the flash);
//! - additional `0xE0` command (information, read-only);
//! - cartridge commands can be disabled ([`Engine::bus_enabled`], "bootstrap" firmware): they are
//!   then consumed (including their continuation reports) without touching the hardware or responding.
//!
//! Response to `0xE0` (one report): `PSFW`, protocol version, number of waits that timed out
//! (u16 LE), status byte, then 56 bytes:
//! - without argument: summary filled in by [`Hw::info`], status byte = bit 0: cartridge commands
//!   enabled;
//! - with an address (4 bytes LE): 56 bytes of memory read by [`Hw::read_mem`] if the whole range is
//!   within [`readable`] (status byte = 1), otherwise zeros (status byte = 0).

use crate::report::{Header, cmd};
use crate::{REPORT, Report};

/// Hardware access, provided by the firmware (or by a mock in tests).
pub trait Hw {
    /// Cuts power to the cartridge (PB8 = 1, pins in analog mode).
    fn power_off(&mut self);
    /// Powers the cartridge (PB8 = 0, /CS1 = /CS2 = 1, CLK = 1, D0–D7 as inputs).
    fn power_on(&mut self);
    /// /CS1 = 0.
    fn rom_select(&mut self);
    /// /CS1 = 1.
    fn rom_release(&mut self);
    /// D0–D7 as outputs, for each byte: CLK = 0, ODR = byte, CLK = 1; then D0–D7 as inputs.
    fn rom_write(&mut self, bytes: &[u8]);
    /// CLK = 0, read D0–D7, CLK = 1.
    fn rom_read(&mut self) -> u8;
    /// `n` clock pulses (CLK = 0 then 1), without reading.
    fn rom_pulses(&mut self, n: u8);
    /// CLK = 0, read D0; while D0 = 0: CLK = 1, CLK = 0, read again; then CLK = 1.
    /// False if D0 is still 0 after `max_polls` reads.
    fn rom_wait_d0(&mut self, max_polls: u32) -> bool;
    /// /CS2 = 0, MOSI (PA7) as output.
    fn spi_select(&mut self);
    /// MOSI as input, /CS2 = 1.
    fn spi_release(&mut self);
    /// One byte in mode 0, MSB first. `slow`: reduced clock (≤ 1 MHz).
    fn spi_xfer(&mut self, out: u8, slow: bool) -> u8;
    /// Busy wait.
    fn delay_us(&mut self, us: u32);
    /// Fills bytes 8 to 63 of the response to `0xE0` without argument (option bytes, ST bootloader
    /// ID, cause of the last reset…).
    fn info(&mut self, out: &mut [u8]);
    /// Reads `out.len()` bytes at `addr`. Only called if [`readable`] allows it.
    fn read_mem(&mut self, addr: u32, out: &mut [u8]);
}

/// Regions readable through `0xE0`: flash (32 KB), then system memory (ST bootloader, UID) and
/// option bytes. Memory only: no peripheral registers, since reading them could have side
/// effects.
pub const READABLE: [(u32, u32); 2] = [(0x0800_0000, 0x0800_8000), (0x1FFF_C400, 0x1FFF_F810)];

/// True if `len` bytes starting at `addr` all lie within a single region of [`READABLE`].
pub fn readable(addr: u32, len: u32) -> bool {
    let Some(end) = addr.checked_add(len) else { return false };
    READABLE.iter().any(|&(lo, hi)| lo <= addr && end <= hi)
}

/// What the firmware must do after an OUT report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    /// `0x08` / `0x09`: disable the USB pull-up, then reboot.
    Reboot,
    /// `99 N` validated: start the N KB update (see [`crate::update`]).
    Update(u8),
}

/// Pause after a first SPI byte `00`, in µs (to be tuned on the board, ~60 µs).
pub const IR_DELAY_US: u32 = 60;
/// Maximum number of D0 reads before giving up (~0.5 s at ~2 MHz).
pub const D0_MAX_POLLS: u32 = 1_000_000;
/// Maximum number of `FF` bytes while waiting for WIP (~4 s at ~2 MHz).
pub const WIP_MAX_POLLS: u32 = 1_000_000;
/// Size of a `0x30` block.
pub const CTR_BLOCK: u16 = 0x200;
/// Maximum size of an update, in KB (32 KB flash).
pub const MAX_UPDATE_KB: u8 = 32;
/// Start of the response to `0xE0`.
pub const INFO_MAGIC: [u8; 4] = *b"PSFW";
/// Protocol version of this firmware (byte 4 of the response to `0xE0`).
pub const PROTO_VERSION: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bus {
    Rom,
    Spi,
}

fn bus_of(c: u8) -> Option<Bus> {
    match c {
        cmd::NTR | cmd::CTR | cmd::CTR_BLOCKS => Some(Bus::Rom),
        cmd::SPI | cmd::SPI_WAIT | cmd::SPI_17 => Some(Bus::Spi),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    /// Command bytes still expected in the following reports.
    Command { c: u8, sent: u16, left: u16, resp: u16 },
    /// Response in progress; `block` = bytes sent since the last D0 wait (`0x30`).
    Response { c: u8, left: u16, block: u16 },
    /// One `App` report to send.
    Test,
    /// One information report to send (summary, or memory at an address).
    Info(Option<u32>),
    /// Disabled cartridge command: continuation bytes still to be ignored.
    Skip { left: u16 },
}

pub struct Engine {
    state: State,
    /// Cartridge commands enabled (false in the "bootstrap" firmware).
    pub bus_enabled: bool,
    /// Pause after a first SPI byte `00`, in µs.
    pub ir_delay_us: u32,
    /// Waits (D0, WIP) that timed out since power-on.
    pub timeouts: u16,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    pub const fn new() -> Self {
        Self { state: State::Idle, bus_enabled: true, ir_delay_us: IR_DELAY_US, timeouts: 0 }
    }

    /// True if no command or response is in progress.
    pub fn idle(&self) -> bool {
        self.state == State::Idle
    }

    /// Processes a 64-byte OUT report.
    pub fn on_out(&mut self, r: &Report, hw: &mut impl Hw) -> Action {
        // Continuation of a multi-report command: 64 raw bytes, even if they start with a
        // command code (like Datel).
        if let State::Command { c, sent, left, resp } = self.state {
            let n = (left as usize).min(REPORT);
            self.send_bytes(c, sent, &r[..n], hw);
            self.after_bytes(c, sent + n as u16, left - n as u16, resp, hw);
            return Action::None;
        }
        if let State::Skip { left } = self.state {
            let left = left - (left as usize).min(REPORT) as u16;
            self.state = if left == 0 { State::Idle } else { State::Skip { left } };
            return Action::None;
        }
        // Report received during a response: the host has abandoned it. Release the bus.
        self.abort(hw);

        let h = Header::parse(r);
        match h.cmd {
            cmd::TEST => self.state = State::Test,
            cmd::REBOOT_A | cmd::REBOOT_B => return Action::Reboot,
            cmd::POWER_OFF => hw.power_off(),
            cmd::POWER_ON_ROM | cmd::POWER_ON_SPI | cmd::POWER_ON_20 => hw.power_on(),
            cmd::UPDATE => {
                let n = r[1];
                if (1..=MAX_UPDATE_KB).contains(&n) {
                    return Action::Update(n);
                }
            }
            cmd::INFO => {
                let a = h.first_bytes(r);
                self.state = State::Info(match a {
                    [a0, a1, a2, a3, ..] => Some(u32::from_le_bytes([*a0, *a1, *a2, *a3])),
                    _ => None,
                });
            }
            c => {
                if bus_of(c).is_some() && !self.bus_enabled {
                    let left = h.cmd_len - h.first_bytes(r).len() as u16;
                    if left > 0 {
                        self.state = State::Skip { left };
                    }
                } else if let Some(bus) = bus_of(c) {
                    match bus {
                        Bus::Rom => hw.rom_select(),
                        Bus::Spi => hw.spi_select(),
                    }
                    let first = h.first_bytes(r);
                    self.send_bytes(c, 0, first, hw);
                    let n = first.len() as u16;
                    self.after_bytes(c, n, h.cmd_len - n, h.resp_len, hw);
                }
                // Other codes: ignored, as in Datel's firmware.
            }
        }
        Action::None
    }

    /// Prepares the next IN report. False if there is nothing to send.
    pub fn next_in(&mut self, hw: &mut impl Hw, out: &mut Report) -> bool {
        match self.state {
            State::Test => {
                *out = [0; REPORT];
                out[..3].copy_from_slice(b"App");
                self.state = State::Idle;
                true
            }
            State::Info(addr) => {
                *out = [0; REPORT];
                out[..4].copy_from_slice(&INFO_MAGIC);
                out[4] = PROTO_VERSION;
                out[5..7].copy_from_slice(&self.timeouts.to_le_bytes());
                match addr {
                    None => {
                        out[7] = self.bus_enabled as u8;
                        hw.info(&mut out[8..]);
                    }
                    Some(a) if readable(a, (REPORT - 8) as u32) => {
                        out[7] = 1;
                        hw.read_mem(a, &mut out[8..]);
                    }
                    Some(_) => {}
                }
                self.state = State::Idle;
                true
            }
            State::Response { c, left, mut block } => {
                *out = [0; REPORT];
                let n = (left as usize).min(REPORT);
                if c == cmd::CTR_BLOCKS && block == CTR_BLOCK {
                    hw.rom_pulses(4);
                    self.wait_d0(hw);
                    block = 0;
                }
                match bus_of(c) {
                    Some(Bus::Rom) => out[..n].iter_mut().for_each(|b| *b = hw.rom_read()),
                    _ => out[..n].iter_mut().for_each(|b| *b = hw.spi_xfer(0xFF, false)),
                }
                let left = left - n as u16;
                // Datel counts 64 per report, even for the last one. Only `0x30` uses it (and resets it
                // to zero every 0x200): elsewhere, counting it would overflow beyond 65,472.
                if c == cmd::CTR_BLOCKS {
                    block += REPORT as u16;
                }
                if left == 0 {
                    if c == cmd::CTR_BLOCKS && block == CTR_BLOCK {
                        hw.rom_pulses(4);
                    }
                    self.release(c, hw);
                    self.state = State::Idle;
                } else {
                    self.state = State::Response { c, left, block };
                }
                true
            }
            State::Idle | State::Command { .. } | State::Skip { .. } => false,
        }
    }

    fn send_bytes(&mut self, c: u8, sent: u16, bytes: &[u8], hw: &mut impl Hw) {
        match bus_of(c) {
            Some(Bus::Rom) => {
                if !bytes.is_empty() {
                    hw.rom_write(bytes);
                }
            }
            _ => {
                for (i, &b) in bytes.iter().enumerate() {
                    let ir_prefix = sent == 0 && i == 0 && b == 0x00;
                    hw.spi_xfer(b, ir_prefix);
                    if ir_prefix {
                        hw.delay_us(self.ir_delay_us);
                    }
                }
            }
        }
    }

    fn after_bytes(&mut self, c: u8, sent: u16, left: u16, resp: u16, hw: &mut impl Hw) {
        if left > 0 {
            self.state = State::Command { c, sent, left, resp };
            return;
        }
        match c {
            cmd::CTR | cmd::CTR_BLOCKS => {
                // Datel 0x08000E20: one full clock pulse, then the wait (CLK = 0, read).
                hw.rom_pulses(1);
                self.wait_d0(hw);
            }
            cmd::SPI_WAIT => {
                let mut ok = false;
                for _ in 0..WIP_MAX_POLLS {
                    if hw.spi_xfer(0xFF, false) & 1 == 0 {
                        ok = true;
                        break;
                    }
                }
                if !ok {
                    self.timeouts = self.timeouts.saturating_add(1);
                }
            }
            _ => {}
        }
        if resp == 0 {
            self.release(c, hw);
            self.state = State::Idle;
        } else {
            self.state = State::Response { c, left: resp, block: 0 };
        }
    }

    fn wait_d0(&mut self, hw: &mut impl Hw) {
        if !hw.rom_wait_d0(D0_MAX_POLLS) {
            self.timeouts = self.timeouts.saturating_add(1);
        }
    }

    fn release(&mut self, c: u8, hw: &mut impl Hw) {
        match bus_of(c) {
            Some(Bus::Rom) => hw.rom_release(),
            Some(Bus::Spi) => hw.spi_release(),
            None => {}
        }
    }

    fn abort(&mut self, hw: &mut impl Hw) {
        if let State::Response { c, .. } | State::Command { c, .. } = self.state {
            self.release(c, hw);
        }
        self.state = State::Idle;
    }
}

#[cfg(test)]
mod tests;
