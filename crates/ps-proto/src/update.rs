//! Firmware update through `99 N` (firmware doc, sections 4 and 7.3).
//!
//! Same protocol as Datel on the host side: `99 N`, then N KB of image in 64-byte packets, in
//! order. Difference: the first word of the image (initial stack pointer, at 0x08000000) is kept in
//! RAM and programmed last of all, after reading back everything else. As long as it is
//! `FFFFFFFF`, the STM32F04x "empty check" starts the ST bootloader at the next option byte
//! loading (RM0091 §2.5): an interrupted update remains recoverable through USB DFU.
//!
//! Residual risks, impossible to eliminate on STM32F0:
//! - word 0 is programmed as two half-words: a power loss between the two (a window of about
//!   50 µs) leaves a word that is neither blank nor valid;
//! - an interrupted mass erase (MER) leaves undetermined contents.
//!
//! Obligations of the firmware using this module:
//! - run the whole update path from RAM: build the [`Updater`] before [`Updater::erase`], and
//!   call nothing in flash afterwards (neither `memcpy` nor a panic);
//! - after an error as well as after a success, restart through `OBL_LAUNCH` (reloads the option
//!   bytes, hence the empty check), never through a plain NVIC reset;
//! - abort (same exit) if no packet arrives for a few seconds;
//! - reject a packet shorter than 64 bytes (error, same exit).

/// Start of the flash.
pub const FLASH_BASE: u32 = 0x0800_0000;
/// Flash size of the STM32F042x6.
pub const FLASH_SIZE: u32 = 32 * 1024;
/// Page size (STM32F042: 1 KB).
pub const PAGE: usize = 1024;
/// Size of a USB packet of the image.
pub const PACKET: usize = 64;
/// RAM of the STM32F042x6: 6 KB.
pub const RAM_BASE: u32 = 0x2000_0000;
pub const RAM_END: u32 = RAM_BASE + 6 * 1024;
/// Size of the vector table that is checked (stack, reset, NMI, HardFault).
const VECTORS_CHECKED: u32 = 4;
/// Erase attempts before giving up.
pub const ERASE_TRIES: u8 = 4;
const BLANK: u32 = 0xFFFF_FFFF;

/// Flash access, provided by the firmware (functions executed from RAM).
///
/// Expected semantics (STM32F0, RM0091 §3): erasing sets everything to `FF`; programming is done by
/// half-words, and programming a non-blank half-word is an error (PGERR).
pub trait Flash {
    /// Unlocks the flash (KEYR keys).
    fn unlock(&mut self);
    /// Erases the whole flash (MER).
    fn erase_all(&mut self) -> Result<(), Error>;
    /// Erases a 1 KB page.
    fn erase_page(&mut self, addr: u32) -> Result<(), Error>;
    /// Programs a half-word (PG), address aligned to 2.
    fn program_half(&mut self, addr: u32, half: u16) -> Result<(), Error>;
    /// Reads a word.
    fn read(&mut self, addr: u32) -> u32;
    /// Locks the flash again.
    fn lock(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// N outside 1..=32.
    BadSize,
    /// The flash is not blank after [`ERASE_TRIES`] erases.
    NotBlank { addr: u32 },
    /// Error reported by the flash controller (PGERR, WRPRTERR, timeout).
    Hw,
    /// Read-back differs from what was written.
    Verify { addr: u32 },
    /// Packet received when the image is already complete.
    Overflow,
    /// Image incomplete when finishing.
    Incomplete,
    /// Invalid vector table: word 0 is not written (the chip will restart into the ST bootloader).
    BadVectors,
    /// Out-of-sequence call (before the erase, after an error or after the end).
    State,
}

/// Reception progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    More,
    /// All packets have been received: call [`Updater::finish`].
    Complete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    New,
    Receiving,
    Done,
    Failed,
}

/// Update in progress. Small (about twenty bytes): nothing to copy, to be placed in RAM before the
/// erase.
pub struct Updater {
    kb: u8,
    phase: Phase,
    received: u32,
    /// First word of the image, written last.
    word0: u32,
    /// CRC32 of words 1 to the end, computed as they are written.
    crc: Crc32,
}

impl Updater {
    /// Prepares an update of `kb` KB, without touching the flash.
    pub const fn new(kb: u8) -> Result<Self, Error> {
        if kb == 0 || kb as u32 > FLASH_SIZE / PAGE as u32 {
            return Err(Error::BadSize);
        }
        Ok(Self { kb, phase: Phase::New, received: 0, word0: BLANK, crc: Crc32::new() })
    }

    /// Image size in bytes.
    #[inline(always)]
    pub fn image_len(&self) -> u32 {
        self.kb as u32 * PAGE as u32
    }

    #[inline(always)]
    pub fn received(&self) -> u32 {
        self.received
    }

    /// True once the whole image has been written and verified.
    #[inline(always)]
    pub fn done(&self) -> bool {
        self.phase == Phase::Done
    }

    /// Erases the whole flash and checks that it is blank, word 0 first. On failure, tries again
    /// (page 0 then mass erase) up to [`ERASE_TRIES`] times.
    #[inline(always)]
    pub fn erase(&mut self, flash: &mut impl Flash) -> Result<(), Error> {
        if self.phase != Phase::New {
            return Err(self.fail(flash, Error::State));
        }
        flash.unlock();
        let mut last = Error::Hw;
        for attempt in 0..ERASE_TRIES {
            if attempt > 0 {
                // Word 0 first: it is the one that decides the safety net.
                if let Err(e) = flash.erase_page(FLASH_BASE) {
                    last = e;
                    continue;
                }
            }
            if let Err(e) = flash.erase_all() {
                last = e;
                continue;
            }
            match self.first_not_blank(flash) {
                None => {
                    self.phase = Phase::Receiving;
                    return Ok(());
                }
                Some(addr) => last = Error::NotBlank { addr },
            }
        }
        Err(self.fail(flash, last))
    }

    #[inline(always)]
    fn first_not_blank(&self, flash: &mut impl Flash) -> Option<u32> {
        let mut addr = FLASH_BASE;
        while addr < FLASH_BASE + self.image_len() {
            if flash.read(addr) != BLANK {
                return Some(addr);
            }
            addr += 4;
        }
        None
    }

    /// Receives the next packet (64 bytes): programmed and read back immediately, except word 0.
    #[inline(always)]
    pub fn feed(&mut self, packet: &[u8; PACKET], flash: &mut impl Flash) -> Result<Progress, Error> {
        if self.phase != Phase::Receiving {
            return Err(self.fail(flash, Error::State));
        }
        if self.received >= self.image_len() {
            return Err(self.fail(flash, Error::Overflow));
        }
        let (words, _) = packet.as_chunks::<4>();
        let mut addr = FLASH_BASE + self.received;
        for w in words {
            let word = u32::from_le_bytes(*w);
            if addr == FLASH_BASE {
                self.word0 = word;
            } else {
                if let Err(e) = write_word(flash, addr, word) {
                    return Err(self.fail(flash, e));
                }
                self.crc.word(word);
            }
            addr += 4;
        }
        self.received += PACKET as u32;
        Ok(if self.received == self.image_len() { Progress::Complete } else { Progress::More })
    }

    /// Reads back the whole image (CRC), checks the vector table, then programs word 0.
    /// Locks the flash again in all cases.
    #[inline(always)]
    pub fn finish(&mut self, flash: &mut impl Flash) -> Result<(), Error> {
        if self.phase != Phase::Receiving {
            return Err(self.fail(flash, Error::State));
        }
        if self.received != self.image_len() {
            return Err(self.fail(flash, Error::Incomplete));
        }
        let end = FLASH_BASE + self.image_len();
        let mut crc = Crc32::new();
        let mut addr = FLASH_BASE + 4;
        while addr < end {
            crc.word(flash.read(addr));
            addr += 4;
        }
        if crc.value() != self.crc.value() {
            return Err(self.fail(flash, Error::Verify { addr: FLASH_BASE + 4 }));
        }
        let vectors = [
            self.word0,
            flash.read(FLASH_BASE + 4),
            flash.read(FLASH_BASE + 8),
            flash.read(FLASH_BASE + 12),
        ];
        if let Err(e) = check_vectors(&vectors, end) {
            return Err(self.fail(flash, e));
        }
        if let Err(e) = write_word(flash, FLASH_BASE, self.word0) {
            return Err(self.fail(flash, e));
        }
        flash.lock();
        self.phase = Phase::Done;
        Ok(())
    }

    /// Explicit abort (short packet, timeout…): locks again, refuses anything further.
    #[inline(always)]
    pub fn abort(&mut self, flash: &mut impl Flash) {
        if self.phase != Phase::Done {
            self.fail(flash, Error::State);
        }
    }

    #[inline(always)]
    fn fail(&mut self, flash: &mut impl Flash, e: Error) -> Error {
        flash.lock();
        self.phase = Phase::Failed;
        e
    }
}

/// CRC32 (IEEE, reflected), bit by bit: little code, fast enough for 32 KB.
#[derive(Clone, Copy)]
struct Crc32(u32);

impl Crc32 {
    const fn new() -> Self {
        Self(BLANK)
    }
    #[inline(always)]
    fn word(&mut self, w: u32) {
        let mut c = self.0 ^ w;
        // 32 bits at once: equivalent to the 4 bytes in little-endian.
        let mut i = 0;
        while i < 32 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            i += 1;
        }
        self.0 = c;
    }
    fn value(&self) -> u32 {
        !self.0
    }
}

/// Programs a word (low half-word then high, skipping `FFFF` half-words already in place after the
/// erase) and reads it back.
#[inline(always)]
fn write_word(flash: &mut impl Flash, addr: u32, word: u32) -> Result<(), Error> {
    let (lo, hi) = (word as u16, (word >> 16) as u16);
    if lo != 0xFFFF {
        flash.program_half(addr, lo)?;
    }
    if hi != 0xFFFF {
        flash.program_half(addr + 2, hi)?;
    }
    if flash.read(addr) != word {
        return Err(Error::Verify { addr });
    }
    Ok(())
}

/// `v` = words 0 to 3 of the image. Initial stack in RAM and aligned; reset, NMI and HardFault
/// vectors in Thumb, after the checked table and before the end of the image.
#[inline(always)]
pub fn check_vectors(v: &[u32; VECTORS_CHECKED as usize], image_end: u32) -> Result<(), Error> {
    let sp = v[0];
    if !(RAM_BASE < sp && sp <= RAM_END && sp.is_multiple_of(4)) {
        return Err(Error::BadVectors);
    }
    for &x in &v[1..] {
        let code = x & !1;
        if x & 1 != 1 || code < FLASH_BASE + 4 * VECTORS_CHECKED || code >= image_end {
            return Err(Error::BadVectors);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
