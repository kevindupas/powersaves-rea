//! PowerSaves firmware: identification, information readout (`0xE0`) and update (`99 N`).
//! See `docs/powersaves-firmware.md` §4 and §7.
//!
//! **Outside the read-only whitelist**: this module has its own send path, limited to three
//! commands (`TEST`, `0xE0`, `99`). No cartridge command goes through here, and the cartridge
//! write lock is not involved.
//!
//! `99 N` **erases the entire flash** of the PowerSaves. [`flash`] only starts with a [`Confirm`],
//! which can only be built from the text typed by the user, tied to the SHA-256 of the image.

use crate::{OUT_REPORT, PowerSaves, Transport};
use ps_proto::engine::{self, INFO_MAGIC};
use ps_proto::report::{self, cmd};
use ps_proto::update::{self, FLASH_BASE, PACKET, PAGE};
use sha2::{Digest, Sha256};
use std::time::Duration;

/// Response timeout for `TEST` and `0xE0` (our firmware replies within a few ms).
const REPLY_TIMEOUT: Duration = Duration::from_millis(1500);
/// Timeout after which we conclude that `0xE0` is ignored (Datel firmware).
const INFO_TIMEOUT: Duration = Duration::from_millis(400);
/// Pause after `99 N`, to allow for the erase (Datel MER: 20 to 40 ms; ours, with its retries,
/// longer). Both Datel and our firmware re-arm the OUT endpoint before erasing: the first packet
/// is accepted right away, the following ones wait (NAK) without getting lost.
const ERASE_PAUSE: Duration = Duration::from_millis(200);
/// Silence required from the PowerSaves right before `99`: the Datel loader hangs forever if an
/// IN or control transfer completes during reception (loop at 0x2000031C, doc §4).
const QUIET: Duration = Duration::from_millis(100);
/// SHA-256 of the Datel v1.55 firmware (re-extracted `fw.bin` file, doc §2): the only image
/// expected to run as "Datel" after being sent.
pub const DATEL_V155_SHA256: &str = "17b24cbf16a016d794c47aca462c8b7257520619ea4c9ec39070a1d88ddc357c";
/// Memory bytes read per `0xE0` response (bytes 8 to 63).
const INFO_CHUNK: usize = 56;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Usb(#[from] crate::Error),
    #[error("image rejected: {0}")]
    Image(String),
    #[error("the PowerSaves does not reply \"App\" to TEST: {0}")]
    NotReady(String),
    #[error("unexpected response to 0xE0: {0:02X?}")]
    BadInfo(Vec<u8>),
    #[error("this read requires the open source firmware (the Datel firmware ignores 0xE0)")]
    NotOurs,
    #[error("region not readable through 0xE0: {addr:#010X} + {len} bytes")]
    NotReadable { addr: u32, len: usize },
    #[error("invalid confirmation: you must type exactly \"{expected}\"")]
    BadConfirmation { expected: String },
    #[error("the confirmation is for a different image")]
    WrongImage,
    #[error("readback differs from the image at {addr:#010X}")]
    Verify { addr: u32 },
    #[error(
        "the PowerSaves did not come back after the update. Do not unplug it right away. \
         If a USB device 0483:DF11 (\"STM32 BOOTLOADER\") has appeared, it is the ST bootloader: \
         recover with dfu-util (firmware doc §7.4)"
    )]
    NoReturn,
    #[error("after the update, found {got} firmware instead of {expected}")]
    Unexpected { expected: &'static str, got: &'static str },
    #[error("the PowerSaves firmware has changed since it was displayed: nothing was sent")]
    Changed,
    #[error("replacing the Datel firmware requires the expected SHA-256 of the image (noted after emu/check.sh)")]
    NeedsExpectedSha,
    #[error("image without a valid seal (SEAL + CRC32 at the end of the image): our firmware would erase itself at boot. Use the image produced by emu/check.sh")]
    NotSealed,
}

pub type Result<T> = std::result::Result<T, Error>;

/// Firmware image ready to send: filled with `FF` up to N × 1024 bytes.
#[derive(Clone, Debug)]
pub struct Image {
    data: Vec<u8>,
    raw_len: usize,
    sha256: [u8; 32],
    sealed: bool,
}

impl Image {
    /// Checks the image (1 byte to 32 KB, plausible vectors, as the firmware does before writing
    /// word 0) and fills it up.
    pub fn parse(raw: &[u8]) -> Result<Self> {
        if raw.is_empty() {
            return Err(Error::Image("empty".into()));
        }
        if raw.len() > update::FLASH_SIZE as usize {
            return Err(Error::Image(format!("{} bytes, more than the 32 KB of flash", raw.len())));
        }
        let kb = raw.len().div_ceil(PAGE);
        let mut data = raw.to_vec();
        data.resize(kb * PAGE, 0xFF);
        let w = |i: usize| u32::from_le_bytes(data[4 * i..4 * i + 4].try_into().unwrap());
        // Vectors within the file itself, not in the FF fill.
        let end = FLASH_BASE + raw.len() as u32;
        update::check_vectors(&[w(0), w(1), w(2), w(3)], end).map_err(|_| {
            Error::Image(format!(
                "invalid vector table (stack {:#010X}, reset {:#010X}): this is not a firmware for this chip",
                w(0),
                w(1)
            ))
        })?;
        let sha256 = Sha256::digest(raw).into();
        Ok(Self { data, raw_len: raw.len(), sha256, sealed: ps_proto::seal::verify(raw) })
    }

    /// N, in KB.
    pub fn kb(&self) -> u8 {
        (self.data.len() / PAGE) as u8
    }

    /// Filled image (N × 1024 bytes).
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// Size of the original file.
    pub fn raw_len(&self) -> usize {
        self.raw_len
    }

    /// SHA-256 of the original file, in hexadecimal.
    pub fn sha256_hex(&self) -> String {
        self.sha256.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Valid trailing seal (`ps_proto::seal`), required for our firmware.
    pub fn sealed(&self) -> bool {
        self.sealed
    }

    /// Datel v1.55 firmware (return to the original firmware).
    pub fn is_datel_v155(&self) -> bool {
        self.sha256_hex() == DATEL_V155_SHA256
    }

    /// Firmware expected once the image is in place.
    fn expected(&self) -> &'static str {
        if self.is_datel_v155() { "Datel" } else { "open source" }
    }

    /// Text to type to confirm sending this image.
    pub fn confirmation_phrase(&self) -> String {
        format!("FLASH {}", &self.sha256_hex()[..8])
    }
}

/// Explicit user confirmation for a given image. Consumed by [`flash`].
#[derive(Debug)]
pub struct Confirm {
    sha256: [u8; 32],
    /// Full expected SHA-256, provided separately (mandatory to replace the Datel firmware).
    sha_checked: bool,
}

impl Confirm {
    /// `typed`: what the user typed. Must be exactly [`Image::confirmation_phrase`] (leading and
    /// trailing whitespace ignored). `expected_sha`: full expected SHA-256 of the image, if provided
    /// (otherwise, Datel cannot be replaced).
    pub fn from_typed(typed: &str, image: &Image, expected_sha: Option<&str>) -> Result<Self> {
        let expected = image.confirmation_phrase();
        if typed.trim() != expected {
            return Err(Error::BadConfirmation { expected });
        }
        let sha_checked = match expected_sha {
            None => false,
            Some(e) if e.trim().eq_ignore_ascii_case(&image.sha256_hex()) => true,
            Some(_) => return Err(Error::WrongImage),
        };
        Ok(Self { sha256: image.sha256, sha_checked })
    }
}

/// Firmware present in the PowerSaves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Firmware {
    /// Replies to `TEST` but ignores `0xE0`: Datel firmware (no safety net).
    Datel,
    /// Firmware open source.
    Ours(Info),
}

/// Our firmware's response to `0xE0` without argument (layout: `firmware/powersaves-fw/src/board.rs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub proto: u8,
    /// Cartridge waits abandoned since power-on.
    pub timeouts: u16,
    pub bus_enabled: bool,
    pub obr: u32,
    pub wrpr: u32,
    pub bootloader_id: u8,
    /// RCC_CSR >> 24 at the last boot.
    pub reset_flags: u8,
    pub failures: u8,
    pub kind: u8,
    pub version: u16,
    pub uid: [u8; 12],
    pub idcode: u32,
}

impl Info {
    fn parse(r: &[u8; 64]) -> Option<Self> {
        if r[..4] != INFO_MAGIC {
            return None;
        }
        let u32_at = |i: usize| u32::from_le_bytes(r[i..i + 4].try_into().unwrap());
        let b = 8;
        Some(Self {
            proto: r[4],
            timeouts: u16::from_le_bytes([r[5], r[6]]),
            bus_enabled: r[7] & 1 != 0,
            obr: u32_at(b),
            wrpr: u32_at(b + 4),
            bootloader_id: r[b + 8],
            reset_flags: r[b + 9],
            failures: r[b + 10],
            kind: r[b + 11],
            version: u16::from_le_bytes([r[b + 12], r[b + 13]]),
            uid: r[b + 14..b + 26].try_into().unwrap(),
            idcode: u32_at(b + 26),
        })
    }

    /// Read protection level (0, 1 or 2), RM0091 §3.5.7.
    pub fn rdp_level(&self) -> u8 {
        match (self.obr >> 1) & 0b11 {
            0b00 => 0,
            0b11 => 2,
            _ => 1,
        }
    }

    /// RAM parity check enabled (automatic safety net out of service).
    pub fn ram_parity_on(&self) -> bool {
        ps_proto::boot::ram_parity_on(self.obr)
    }

    /// The safety net would erase page 0 (ST bootloader presumably usable).
    pub fn net_allowed(&self) -> bool {
        ps_proto::boot::net_allowed(self.obr, self.bootloader_id)
    }
}

impl<T: Transport> PowerSaves<T> {
    fn fw_write(&mut self, r: &[u8; 64]) -> Result<()> {
        let mut out = [0u8; OUT_REPORT];
        out[1..].copy_from_slice(r);
        Ok(self.t.write(&out)?)
    }

    fn fw_read(&mut self, timeout: Duration) -> Result<Option<[u8; 64]>> {
        let mut buf = [0u8; 64];
        let n = self.t.read(&mut buf, timeout)?;
        Ok(if n == 64 { Some(buf) } else { None })
    }

    fn fw_drain(&mut self) -> Result<()> {
        self.fw_quiet(Duration::from_millis(5))
    }

    /// Drains the IN queue until there is a silence of `d`.
    fn fw_quiet(&mut self, d: Duration) -> Result<()> {
        while self.fw_read(d)?.is_some() {}
        Ok(())
    }

    /// `TEST` must reply "App": device present and idle.
    fn fw_test(&mut self) -> Result<()> {
        self.fw_drain()?;
        self.fw_write(&report::build(cmd::TEST, &[], 0x40))?;
        match self.fw_read(REPLY_TIMEOUT)? {
            Some(r) if &r[..3] == b"App" => Ok(()),
            Some(r) => Err(Error::NotReady(format!("{:02X?}", &r[..8]))),
            None => Err(Error::NotReady("no response".into())),
        }
    }

    /// `0xE0`, with or without an address. `None`: no response (Datel firmware).
    fn fw_info(&mut self, addr: Option<u32>, timeout: Duration) -> Result<Option<[u8; 64]>> {
        self.fw_drain()?;
        let a = addr.map(u32::to_le_bytes);
        self.fw_write(&report::build(cmd::INFO, a.as_ref().map_or(&[][..], |a| &a[..]), 0x40))?;
        let r = self.fw_read(timeout)?;
        if let Some(r) = &r
            && r[..4] != INFO_MAGIC
        {
            return Err(Error::BadInfo(r.to_vec()));
        }
        Ok(r)
    }

    /// Which firmware is running? Read-only.
    pub fn firmware(&mut self) -> Result<Firmware> {
        self.fw_test()?;
        match self.fw_info(None, INFO_TIMEOUT)? {
            None => {
                // Datel ignores 0xE0 without replying: check again that it is still there.
                self.fw_test()?;
                Ok(Firmware::Datel)
            }
            Some(r) => Info::parse(&r).map(Firmware::Ours).ok_or_else(|| Error::BadInfo(r.to_vec())),
        }
    }

    /// Reads `len` bytes of memory through `0xE0` (flash, system memory; open source firmware
    /// only). Read-only.
    pub fn read_memory(&mut self, addr: u32, len: usize, mut progress: impl FnMut(usize)) -> Result<Vec<u8>> {
        let region = engine::READABLE
            .iter()
            .find(|&&(s, e)| addr >= s && (addr as u64 + len as u64) <= e as u64)
            .copied()
            .ok_or(Error::NotReadable { addr, len })?;
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let want = addr + out.len() as u32;
            // The firmware always reads 56 bytes: at the end of a region, move the start back.
            let at = want.min(region.1 - INFO_CHUNK as u32);
            let r = match self.fw_info(Some(at), REPLY_TIMEOUT)? {
                Some(r) => r,
                None => return Err(Error::NotOurs),
            };
            if r[7] != 1 {
                return Err(Error::NotReadable { addr: at, len: INFO_CHUNK });
            }
            let skip = (want - at) as usize;
            let take = (INFO_CHUNK - skip).min(len - out.len());
            out.extend_from_slice(&r[8 + skip..8 + skip + take]);
            progress(out.len());
        }
        Ok(out)
    }

    /// Entire system memory (ST bootloader, UID, option bytes), to identify the ST bootloader
    /// version before relying on its DFU (firmware doc §7.4).
    pub fn dump_system_memory(&mut self, progress: impl FnMut(usize)) -> Result<Vec<u8>> {
        let (s, e) = engine::READABLE[1];
        self.read_memory(s, (e - s) as usize, progress)
    }
}

/// Sends the image with `99 N`. **Erases the entire flash of the PowerSaves.**
///
/// Before: `TEST` must reply "App", the firmware is identified and must be the one the user saw
/// (`shown`); replacing Datel requires a confirmation with the full SHA-256.
/// Then 100 ms of silence. After the last packet, the PowerSaves reboots on its own: [`reopen`],
/// then [`verify`]. Open the PowerSaves exclusively ([`PowerSaves::open_exclusive`]).
pub fn flash<T: Transport>(
    ps: &mut PowerSaves<T>,
    image: &Image,
    confirm: Confirm,
    shown: &Firmware,
    mut progress: impl FnMut(usize, usize),
) -> Result<()> {
    if confirm.sha256 != image.sha256 {
        return Err(Error::WrongImage);
    }
    if !image.sealed && !image.is_datel_v155() {
        return Err(Error::NotSealed);
    }
    let before = ps.firmware()?;
    if before != *shown {
        return Err(Error::Changed);
    }
    if before == Firmware::Datel && !confirm.sha_checked {
        return Err(Error::NeedsExpectedSha);
    }
    ps.fw_quiet(QUIET)?;
    // No length header: byte 1 is N (Datel format, doc §4).
    let mut r = [0u8; 64];
    r[0] = cmd::UPDATE;
    r[1] = image.kb();
    ps.fw_write(&r)?;
    std::thread::sleep(ERASE_PAUSE);
    let packets: Vec<&[u8]> = image.data.chunks(PACKET).collect();
    for (i, p) in packets.iter().enumerate() {
        ps.fw_write((*p).try_into().expect("image is a multiple of 64"))?;
        progress(i + 1, packets.len());
    }
    Ok(())
}

/// Pause between two packets when resuming: the Datel loader programs each packet (64 bytes,
/// ~2 ms) before re-arming the endpoint.
const RESUME_PACE: Duration = Duration::from_millis(5);
/// Attempts per packet when resuming, and pause between two attempts.
const RESUME_TRIES: usize = 5;
const RESUME_RETRY_PAUSE: Duration = Duration::from_millis(100);

/// Resumes an interrupted transfer **from the Datel loader** (firmware doc §7.6): the loader
/// waits for packets with no timeout and writes each one right after the previous one. Only sends
/// packets `from..=total` (numbered from 1, like the progress of [`flash`]), nothing else: neither
/// `TEST` nor `99`, which would be taken for data and written to flash.
///
/// A packet refused by USB is sent again (up to [`RESUME_TRIES`] times). If it had in fact
/// arrived, the image would be shifted: the CRC of the seal would not match and `__pre_init`
/// would erase page 0 at boot (ST bootloader), as for a cut transfer. Returns the number of
/// resends.
pub fn resume_datel<T: Transport>(
    ps: &mut PowerSaves<T>,
    image: &Image,
    confirm: Confirm,
    from: usize,
    mut progress: impl FnMut(usize, usize),
) -> Result<usize> {
    if confirm.sha256 != image.sha256 {
        return Err(Error::WrongImage);
    }
    if !image.sealed {
        return Err(Error::NotSealed);
    }
    let packets: Vec<&[u8]> = image.data.chunks(PACKET).collect();
    // The critical path (vectors, __pre_init, safety net) fits in the first 9 packets.
    if !(10..=packets.len()).contains(&from) {
        return Err(Error::Image(format!("resume at packet {from}: must be between 10 and {}", packets.len())));
    }
    let mut retries = 0;
    for (i, p) in packets.iter().enumerate().skip(from - 1) {
        let r: &[u8; 64] = (*p).try_into().expect("image is a multiple of 64");
        let mut tries = 1;
        while let Err(e) = ps.fw_write(r) {
            if tries >= RESUME_TRIES {
                return Err(e);
            }
            tries += 1;
            retries += 1;
            std::thread::sleep(RESUME_RETRY_PAUSE);
        }
        progress(i + 1, packets.len());
        std::thread::sleep(RESUME_PACE);
    }
    Ok(retries)
}

/// After [`flash`] and [`reopen`]: `TEST` → "App" (3 attempts: right after enumeration, the first
/// one may get lost), the firmware must be that of the image (Datel only for the Datel v1.55
/// image), then, for our firmware, readback of the entire flash compared with the image.
pub fn verify<T: Transport>(ps: &mut PowerSaves<T>, image: &Image, progress: impl FnMut(usize)) -> Result<Firmware> {
    let mut fw = ps.firmware();
    for _ in 0..2 {
        if fw.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
        fw = ps.firmware();
    }
    let fw = fw?;
    let got = match fw {
        Firmware::Datel => "Datel",
        Firmware::Ours(_) => "open source",
    };
    if got != image.expected() {
        return Err(Error::Unexpected { expected: image.expected(), got });
    }
    if let Firmware::Ours(_) = fw {
        let back = ps.read_memory(FLASH_BASE, image.data.len(), progress)?;
        if let Some(i) = back.iter().zip(&image.data).position(|(a, b)| a != b) {
            return Err(Error::Verify { addr: FLASH_BASE + i as u32 });
        }
    }
    Ok(fw)
}

/// Reopens the PowerSaves (exclusively) after an update. Also returns `true` if it was seen
/// disappearing from USB (reboot observed). Otherwise (disconnection too brief to be seen, or `99`
/// not taken), [`verify`] decides: it requires the firmware of the image.
pub fn reopen(timeout: Duration) -> Result<(PowerSaves<crate::HidTransport>, bool)> {
    let t0 = std::time::Instant::now();
    let mut gone = false;
    while t0.elapsed() < Duration::from_secs(3) {
        if !crate::present()? {
            gone = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let t0 = std::time::Instant::now();
    loop {
        match PowerSaves::open_exclusive() {
            Ok(ps) => return Ok((ps, gone)),
            Err(_) if t0.elapsed() < timeout => std::thread::sleep(Duration::from_millis(250)),
            Err(_) => return Err(Error::NoReturn),
        }
    }
}

#[cfg(test)]
mod tests;
