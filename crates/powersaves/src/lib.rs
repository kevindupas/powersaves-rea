//! Driver for the Datel PowerSaves (USB HID), to read the save of a DS cartridge.
//!
//! Protocol based on kitlith/powerslaves (https://github.com/kitlith/powerslaves,
//! MIT license, © kitlith): Rust port, without linking the C library. Details and sources:
//! `docs/powersaves-protocol.md`.
//!
//! **Read-only for now.** Any command that is not in the [`check_read_only`] whitelist is
//! rejected before it reaches USB: no write, no erase and no firmware update command can go out
//! through this path. The PowerSaves firmware update lives in the separate [`firmware`] module,
//! which requires explicit confirmation.

use std::time::Duration;

pub mod firmware;

/// USB identifiers of the PowerSaves (Datel "3DS Powersaves").
pub const VID: u16 = 0x1C1A;
pub const PID: u16 = 0x03D5;

/// Size of an output report: report ID + 64 bytes.
const OUT_REPORT: usize = 65;
/// Command bytes that fit in one report (65 - 6 header bytes).
const MAX_CMD: usize = OUT_REPORT - 6;
/// Largest response requested at once (the length is 16 bits; 32 KB tested by nabu.tools).
pub const MAX_RESPONSE: usize = 0x8000;

/// Command types understood by the PowerSaves microcontroller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Cmd {
    Test = 0x02,
    SwitchMode = 0x10,
    RomMode = 0x11,
    SpiMode = 0x12,
    Ntr = 0x13,
    Spi = 0x15,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Rom,
    Spi,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("PowerSaves not found: check that it is plugged in (USB) and that no other app is using it")]
    NotFound,
    #[error("USB error: {0}")]
    Hid(String),
    #[error("no response from the PowerSaves ({got} bytes received out of {expected})")]
    Timeout { expected: usize, got: usize },
    #[error("command rejected (read-only): {0}")]
    Forbidden(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Raw access to HID reports: the real device, or a fake device in tests.
pub trait Transport {
    fn write(&mut self, report: &[u8; OUT_REPORT]) -> Result<()>;
    /// Reads one input report (64 bytes). Returns 0 if nothing arrives before the timeout.
    fn read(&mut self, buf: &mut [u8; 64], timeout: Duration) -> Result<usize>;
}

/// The real PowerSaves, through hidapi.
pub struct HidTransport(hidapi::HidDevice);

impl Transport for HidTransport {
    fn write(&mut self, report: &[u8; OUT_REPORT]) -> Result<()> {
        let n = self.0.write(report).map_err(|e| Error::Hid(e.to_string()))?;
        if n != OUT_REPORT {
            return Err(Error::Hid(format!("report only partially sent ({n} bytes out of {OUT_REPORT})")));
        }
        Ok(())
    }
    fn read(&mut self, buf: &mut [u8; 64], timeout: Duration) -> Result<usize> {
        self.0
            .read_timeout(buf, timeout.as_millis() as i32)
            .map_err(|e| Error::Hid(e.to_string()))
    }
}

/// Read-only whitelist. Everything else is rejected.
///
/// Black/White (infrared) cards: a command to the save chip starts with `0x00`, which the IR
/// microcontroller consumes before relaying the rest to the FLASH after a delay (~60 µs).
/// The PowerSaves does not honor this delay: we insert `FF` bytes (padding) and some of the
/// commands arrive aligned. The others arrive shifted by a few bits: see [`write_windows`] and
/// the write lock of [`PowerSaves`].
///
/// Allowed: `9F` alone (non-IR cards), and, padded as `[00, FF × n, …]`:
/// `9F` (ID), `03 a b c` (read), `0B a b c FF` (fast read), `04` (write disable).
pub fn check_read_only(cmd: Cmd, payload: &[u8], response_len: usize) -> Result<()> {
    let deny = |why: &str| Err(Error::Forbidden(format!("{cmd:?} {payload:02X?}: {why}")));
    if response_len > MAX_RESPONSE {
        return deny("response too long");
    }
    match cmd {
        Cmd::Test | Cmd::SwitchMode | Cmd::RomMode | Cmd::SpiMode => {
            if !payload.is_empty() {
                return deny("no parameter expected");
            }
        }
        Cmd::Ntr => {
            // Header (0x00…), dummy read (0x9F…), ROM chip ID (0x90…).
            let ok = payload.len() == 8
                && matches!(payload[0], 0x00 | 0x9F | 0x90)
                && payload[1..].iter().all(|&b| b == 0);
            if !ok {
                return deny("cartridge command not allowed");
            }
        }
        Cmd::Spi => {
            let ok = payload == [0x9F]
                || padded(payload, 0x9F, 0)
                || padded(payload, 0x03, 3)
                || (padded(payload, 0x0B, 4) && payload[payload.len() - 1] == 0xFF)
                || padded(payload, 0x04, 0);
            if !ok {
                return deny("save chip command not allowed (read-only)");
            }
            if write_windows(payload) && wren_window(payload) {
                return deny("would enable and then form a write (06 and write bit windows)");
            }
        }
    }
    Ok(())
}

/// Longest padding allowed.
pub const MAX_PADDING: usize = 48;

/// `[00, FF × n, op, tail…]` with 1 ≤ n ≤ [`MAX_PADDING`] and `tail` bytes after `op`.
fn padded(p: &[u8], op: u8, tail: usize) -> bool {
    let Some(n) = p.len().checked_sub(2 + tail) else { return false };
    (1..=MAX_PADDING).contains(&n) && p[0] == 0x00 && p[1..=n].iter().all(|&b| b == 0xFF) && p[n + 1] == op
}

/// Padded command: `[00, FF × pad, op, rest…]`.
pub fn padded_cmd(pad: usize, op: u8, rest: &[u8]) -> Vec<u8> {
    [vec![0x00], vec![0xFF; pad], vec![op], rest.to_vec()].concat()
}

/// FLASH commands that write or erase: page program, page write, page erase, sector
/// erase (M45PE40), bulk erase (other chips). All of them require `06` (WREN) first.
const WRITE_OPS: [u8; 5] = [0x02, 0x0A, 0xDB, 0xD8, 0xC7];
/// Write Enable: the only gateway to a write.
const WREN: u8 = 0x06;

/// Values of all 8-bit windows, at every offset, of `stream` followed by fill bytes (00 or FF,
/// sent by the PowerSaves during the response). The chip may start reading at any bit: each of
/// these values may be taken for a command.
fn bit_windows(stream: &[u8]) -> [bool; 256] {
    let mut seen = [false; 256];
    for fill in [0x00u8, 0xFF] {
        let mut bytes = stream.to_vec();
        bytes.extend([fill, fill]);
        let bits: Vec<u8> = bytes.iter().flat_map(|b| (0..8).rev().map(move |i| (b >> i) & 1)).collect();
        for w in bits.windows(8) {
            seen[w.iter().fold(0u8, |acc, &b| (acc << 1) | b) as usize] = true;
        }
    }
    seen
}

/// A bit window would form a write or erase command.
pub fn write_windows(stream: &[u8]) -> bool {
    let w = bit_windows(stream);
    WRITE_OPS.iter().any(|&op| w[op as usize])
}

/// A bit window would form `06` (Write Enable).
pub fn wren_window(stream: &[u8]) -> bool {
    bit_windows(stream)[WREN as usize]
}

/// No write window and no `06` window: safe under all circumstances.
pub fn bit_windows_safe(stream: &[u8]) -> bool {
    !write_windows(stream) && !wren_window(stream)
}

/// Number of padded `04` (Write Disable) commands sent by [`PowerSaves::lock_writes`]. About
/// one command in 25 arrives aligned: the probability that none gets through is about 5e-6.
pub const WRDI_BURST: usize = 300;

/// Access to the PowerSaves, with a write lock.
///
/// A command with a bit window that forms a write is only sent if writes are locked:
/// [`PowerSaves::lock_writes`] has been called and no command containing a `06` window has gone
/// out since. Without receiving a `06`, the FLASH ignores any write.
pub struct PowerSaves<T: Transport> {
    t: T,
    write_locked: bool,
}

impl PowerSaves<HidTransport> {
    /// Opens the first PowerSaves found, without claiming it exclusively on macOS.
    pub fn open() -> Result<Self> {
        let api = hidapi::HidApi::new().map_err(|e| Error::Hid(e.to_string()))?;
        #[cfg(target_os = "macos")]
        api.set_open_exclusive(false);
        let dev = api.open(VID, PID).map_err(|_| Error::NotFound)?;
        Ok(Self { t: HidTransport(dev), write_locked: false })
    }

    /// Opens the PowerSaves exclusively (macOS): no other process can talk to it.
    /// For the firmware update ([`firmware::flash`]).
    pub fn open_exclusive() -> Result<Self> {
        let api = hidapi::HidApi::new().map_err(|e| Error::Hid(e.to_string()))?;
        #[cfg(target_os = "macos")]
        api.set_open_exclusive(true);
        let dev = api.open(VID, PID).map_err(|_| Error::NotFound)?;
        Ok(Self { t: HidTransport(dev), write_locked: false })
    }
}

/// Is the PowerSaves enumerated by the system?
pub fn present() -> Result<bool> {
    let api = hidapi::HidApi::new().map_err(|e| Error::Hid(e.to_string()))?;
    Ok(api.device_list().any(|d| d.vendor_id() == VID && d.product_id() == PID))
}

impl<T: Transport> PowerSaves<T> {
    pub fn with_transport(t: T) -> Self {
        Self { t, write_locked: false }
    }

    /// True as long as no `06` window has gone out since the last [`Self::lock_writes`].
    pub fn write_locked(&self) -> bool {
        self.write_locked
    }

    /// Resets the cartridge, then sends a burst of padded `04` (Write Disable) commands.
    pub fn lock_writes(&mut self) -> Result<()> {
        self.mode(Mode::Spi)?;
        self.write_locked = false;
        for i in 0..WRDI_BURST {
            let pad = [2, 4, 1, 3, 5][i % 5];
            self.request(Cmd::Spi, &padded_cmd(pad, 0x04, &[]), 0)?;
        }
        self.write_locked = true;
        Ok(())
    }

    /// Drains the extra bytes the firmware sometimes sends (observed by nabu.tools).
    fn drain(&mut self) -> Result<()> {
        let mut buf = [0u8; 64];
        while self.t.read(&mut buf, Duration::from_millis(5))? > 0 {}
        Ok(())
    }

    fn send(&mut self, cmd: Cmd, payload: &[u8], response_len: usize) -> Result<()> {
        check_read_only(cmd, payload, response_len)?;
        if cmd == Cmd::Spi {
            if write_windows(payload) && !self.write_locked {
                return Err(Error::Forbidden(format!(
                    "{payload:02X?}: a bit window would form a write, and writes are not locked"
                )));
            }
            if wren_window(payload) {
                self.write_locked = false;
            }
        }
        if payload.len() > MAX_CMD {
            return Err(Error::Forbidden(format!("{}-byte command", payload.len())));
        }
        self.drain()?;
        let mut r = [0u8; OUT_REPORT];
        r[1] = cmd as u8;
        r[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        r[4..6].copy_from_slice(&(response_len as u16).to_le_bytes());
        r[6..6 + payload.len()].copy_from_slice(payload);
        self.t.write(&r)
    }

    fn receive(&mut self, len: usize) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(len + 64);
        let mut buf = [0u8; 64];
        while out.len() < len {
            let n = self.t.read(&mut buf, Duration::from_millis(1500))?;
            if n == 0 {
                return Err(Error::Timeout { expected: len, got: out.len() });
            }
            out.extend_from_slice(&buf[..n]);
        }
        out.truncate(len);
        Ok(out)
    }

    pub fn request(&mut self, cmd: Cmd, payload: &[u8], response_len: usize) -> Result<Vec<u8>> {
        self.send(cmd, payload, response_len)?;
        if response_len == 0 {
            return Ok(Vec::new());
        }
        self.receive(response_len)
    }

    /// Switches mode (resets the cartridge). Returns the TEST response (64 bytes).
    pub fn mode(&mut self, mode: Mode) -> Result<Vec<u8>> {
        self.request(Cmd::SwitchMode, &[], 0)?;
        let m = match mode {
            Mode::Rom => Cmd::RomMode,
            Mode::Spi => Cmd::SpiMode,
        };
        self.request(m, &[], 0)?;
        self.request(Cmd::Test, &[], 0x40)
    }

    /// Raw start of the ROM (`len` bytes). On some cards (Black 2, powerslaves issue #4),
    /// a `00 FF FF…` preamble precedes the header: see [`find_header`].
    pub fn rom_header(&mut self, len: usize) -> Result<Vec<u8>> {
        self.mode(Mode::Rom)?;
        // Dummy initialization read, as in the powerslaves header.c example.
        self.request(Cmd::Ntr, &[0x9F, 0, 0, 0, 0, 0, 0, 0], 0x2000)?;
        self.request(Cmd::Ntr, &[0; 8], len)
    }

    /// Raw command to the save chip (subject to the whitelist).
    pub fn spi(&mut self, payload: &[u8], response_len: usize) -> Result<Vec<u8>> {
        self.request(Cmd::Spi, payload, response_len)
    }

    /// Reads `len` bytes of save data starting at 0, with the 0x00 prefix of infrared cards.
    pub fn read_save_ir(&mut self, len: usize, chunk: usize, mut progress: impl FnMut(usize)) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let a = out.len() as u32;
            let n = chunk.min(len - out.len());
            let part = self.spi(&[0x00, 0x03, (a >> 16) as u8, (a >> 8) as u8, a as u8], n)?;
            out.extend_from_slice(&part);
            progress(out.len());
        }
        Ok(out)
    }
}

/// Looks for the DS header in a raw read: uppercase ASCII title followed by a 4-character game
/// code. Returns the offset.
pub fn find_header(raw: &[u8]) -> Option<usize> {
    (0..raw.len().saturating_sub(0x20)).find(|&o| {
        let t = &raw[o..o + 12];
        let c = &raw[o + 12..o + 16];
        t[0].is_ascii_uppercase()
            && t.iter().all(|&b| b == 0 || b.is_ascii_graphic() || b == b' ')
            && c.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitelist_rejects_write_and_erase() {
        for p in [
            &[0x06][..],
            &[0x00, 0x06],
            &[0x00, 0x0A, 0, 0, 0, 1],
            &[0x00, 0x02, 0, 0, 0, 1],
            &[0x00, 0xD8, 0, 0, 0],
            &[0x00, 0xDB, 0, 0, 0],
            &[0x00, 0xC7],
            &[0x03, 0, 0, 0],
            &[0x99, 0x44, 0x46, 0x55],
        ] {
            assert!(check_read_only(Cmd::Spi, p, 4).is_err(), "{p:02X?} should have been rejected");
        }
    }

    #[test]
    fn whitelist_accepts_prefixed_read() {
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x03, &[0, 0x0C, 0]), 0x1000).is_ok());
        assert!(check_read_only(Cmd::Spi, &[0x9F], 3).is_ok());
        assert!(check_read_only(Cmd::Ntr, &[0; 8], 0x200).is_ok());
        assert!(check_read_only(Cmd::Ntr, &[0x00, 1, 0, 0, 0, 0, 0, 0], 0x200).is_err());
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x03, &[0, 0, 0]), MAX_RESPONSE + 1).is_err());
    }

    #[test]
    fn bit_window_detection() {
        // Without padding, `00 9F` contains the 02 window and `05` the 0A window.
        assert!(write_windows(&[0x00, 0x9F]));
        assert!(write_windows(&[0x05]));
        // `03` shifted by one bit gives `06`; `0B` never does.
        assert!(wren_window(&padded_cmd(2, 0x03, &[0, 0, 0])));
        assert!(!wren_window(&padded_cmd(2, 0x0B, &[0, 0, 0, 0xFF])));
        // Address byte 02: "page program" window.
        assert!(write_windows(&padded_cmd(2, 0x0B, &[0x02, 0, 0, 0xFF])));
        assert!(!write_windows(&padded_cmd(2, 0x04, &[])));
        assert!(!wren_window(&padded_cmd(2, 0x04, &[])));
        assert!(bit_windows_safe(&[0x9F]));
    }

    #[test]
    fn padded_whitelist() {
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x0B, &[0, 0, 0, 0xFF]), 256).is_ok());
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x0B, &[0, 0, 0, 0x00]), 256).is_err());
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x04, &[]), 0).is_ok());
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x05, &[]), 1).is_err());
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x06, &[]), 0).is_err());
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x02, &[0, 0, 0]), 0).is_err());
        assert!(check_read_only(Cmd::Spi, &[0x00, 0x9F], 3).is_err());
        assert!(check_read_only(Cmd::Spi, &[0x05], 1).is_err());
        // `03` with an address byte of 02: 06 then a write in the same command.
        assert!(check_read_only(Cmd::Spi, &padded_cmd(2, 0x03, &[0x02, 0, 0]), 256).is_err());
    }

    /// Fake device: accepts everything, replies with zeros.
    struct Fake;
    impl Transport for Fake {
        fn write(&mut self, _: &[u8; OUT_REPORT]) -> Result<()> {
            Ok(())
        }
        fn read(&mut self, buf: &mut [u8; 64], timeout: Duration) -> Result<usize> {
            buf.fill(0);
            // `drain` reads with 5 ms: nothing pending.
            Ok(if timeout.as_millis() <= 5 { 0 } else { 64 })
        }
    }

    #[test]
    fn write_lock() {
        let mut ps = PowerSaves::with_transport(Fake);
        let risky = padded_cmd(2, 0x0B, &[0x02, 0, 0, 0xFF]);
        let safe = padded_cmd(2, 0x0B, &[0, 0, 0, 0xFF]);
        // Not locked: write window rejected, safe read allowed.
        assert!(ps.spi(&risky, 64).is_err());
        assert!(ps.spi(&safe, 64).is_ok());
        ps.lock_writes().unwrap();
        assert!(ps.write_locked());
        assert!(ps.spi(&risky, 64).is_ok());
        // A 06 window reopens the risk.
        ps.spi(&padded_cmd(2, 0x03, &[0, 0, 0]), 64).unwrap();
        assert!(!ps.write_locked());
        assert!(ps.spi(&risky, 64).is_err());
    }

    #[test]
    fn padding_only_ff_between_00_and_9f() {
        let pad = |n: usize| [vec![0x00], vec![0xFF; n], vec![0x9F]].concat();
        assert!(check_read_only(Cmd::Spi, &pad(1), 3).is_ok());
        assert!(check_read_only(Cmd::Spi, &pad(MAX_PADDING), 3).is_ok());
        assert!(check_read_only(Cmd::Spi, &pad(MAX_PADDING + 1), 3).is_err());
        assert!(check_read_only(Cmd::Spi, &[0x00, 0xFF, 0x06], 0).is_err());
        assert!(check_read_only(Cmd::Spi, &[0x00, 0x06, 0x9F], 3).is_err());
        assert!(check_read_only(Cmd::Spi, &[0x01, 0xFF, 0x9F], 3).is_err());
    }
}
