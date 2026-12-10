//! OUT report format (firmware doc, section 6.6).
//!
//! | Byte | Content |
//! |---|---|
//! | 0 | command |
//! | 1–2 | command length (u16 LE) |
//! | 3–4 | response length (u16 LE) |
//! | 5–63 | first 59 bytes of the command |
//!
//! The following reports of the same command carry 64 raw bytes (no header).

use crate::Report;

/// Command bytes carried by the first report.
pub const FIRST_CHUNK: usize = 59;
/// Position of the command bytes in the first report.
pub const FIRST_OFFSET: usize = 5;

/// Command codes.
pub mod cmd {
    /// Response `41 70 70` ("App").
    pub const TEST: u8 = 0x02;
    /// Disables the USB pull-up, then reboots.
    pub const REBOOT_A: u8 = 0x08;
    /// Same as [`REBOOT_A`].
    pub const REBOOT_B: u8 = 0x09;
    /// Cuts power to the cartridge.
    pub const POWER_OFF: u8 = 0x10;
    /// Powers the cartridge (ROM mode in the Datel software).
    pub const POWER_ON_ROM: u8 = 0x11;
    /// Powers the cartridge (SPI mode in the Datel software). Same as `0x11` in the firmware.
    pub const POWER_ON_SPI: u8 = 0x12;
    /// Same as `0x11`.
    pub const POWER_ON_20: u8 = 0x20;
    /// Command on the ROM bus (NTR), response read without waiting.
    pub const NTR: u8 = 0x13;
    /// Command on the ROM bus (CTR), waits for D0 = 1 before the response.
    pub const CTR: u8 = 0x14;
    /// Command to the save chip (SPI).
    pub const SPI: u8 = 0x15;
    /// Like `0x15`, then waits for the end of the write (WIP bit) before the response.
    pub const SPI_WAIT: u8 = 0x16;
    /// Same as `0x15`.
    pub const SPI_17: u8 = 0x17;
    /// CTR read in blocks of 0x200 bytes, waiting for D0 between blocks.
    pub const CTR_BLOCKS: u8 = 0x30;
    /// Firmware update: `99 N` then N KB of image.
    pub const UPDATE: u8 = 0x99;
    /// Added by the open source firmware (absent from Datel's, which ignores it): read-only information.
    pub const INFO: u8 = 0xE0;
}

/// Header of a first report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub cmd: u8,
    pub cmd_len: u16,
    pub resp_len: u16,
}

impl Header {
    pub fn parse(r: &Report) -> Self {
        Self {
            cmd: r[0],
            cmd_len: u16::from_le_bytes([r[1], r[2]]),
            resp_len: u16::from_le_bytes([r[3], r[4]]),
        }
    }

    /// Command bytes present in this first report.
    pub fn first_bytes<'a>(&self, r: &'a Report) -> &'a [u8] {
        let n = (self.cmd_len as usize).min(FIRST_CHUNK);
        &r[FIRST_OFFSET..FIRST_OFFSET + n]
    }
}

/// Builds a first report (host side and tests). Only the first 59 bytes of `payload` fit in it:
/// the rest goes in raw 64-byte reports.
pub fn build(cmd: u8, payload: &[u8], resp_len: u16) -> Report {
    let mut r = [0u8; 64];
    r[0] = cmd;
    r[1..3].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    r[3..5].copy_from_slice(&resp_len.to_le_bytes());
    let n = payload.len().min(FIRST_CHUNK);
    r[FIRST_OFFSET..FIRST_OFFSET + n].copy_from_slice(&payload[..n]);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_read_as_little_endian() {
        let mut r = [0u8; 64];
        r[..5].copy_from_slice(&[0x15, 0x05, 0x00, 0x00, 0x10]);
        let h = Header::parse(&r);
        assert_eq!(h, Header { cmd: 0x15, cmd_len: 5, resp_len: 0x1000 });
    }

    #[test]
    fn first_report_limited_to_59_bytes() {
        let payload: Vec<u8> = (0..100).collect();
        let r = build(0x13, &payload, 0);
        let h = Header::parse(&r);
        assert_eq!(h.cmd_len, 100);
        assert_eq!(h.first_bytes(&r), &payload[..59]);
    }

    #[test]
    fn same_format_as_crates_powersaves() {
        // crates/powersaves::send: r[1] = cmd, r[2..4] = len, r[4..6] = resp, r[6..] = payload,
        // with r[0] = report ID 0, which hidapi strips.
        let payload = [0x00, 0x03, 0x00, 0x10, 0x00];
        let r = build(0x15, &payload, 0x200);
        let mut host = [0u8; 65];
        host[1] = 0x15;
        host[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        host[4..6].copy_from_slice(&0x200u16.to_le_bytes());
        host[6..6 + payload.len()].copy_from_slice(&payload);
        assert_eq!(&host[1..], &r[..]);
    }
}
