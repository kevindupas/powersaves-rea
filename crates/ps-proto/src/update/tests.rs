use super::*;

const WORDS: usize = FLASH_SIZE as usize / 4;

/// STM32F042 flash mock: programming by half-words, refused on a non-blank half-word (PGERR),
/// simulated power loss after a given number of operations.
struct MockFlash {
    w: Vec<u32>,
    /// Operations (erase, programming) still possible before the "power loss".
    budget: usize,
    /// Addresses of programmed half-words, in order.
    log: Vec<u32>,
    locked: bool,
    /// Simulated incomplete mass erase: this word keeps its value.
    stuck: Option<usize>,
    /// The `stuck` word also withstands this number of page erases.
    stuck_pages: usize,
    /// Bit flipped when programming this address.
    flip_at: Option<u32>,
}

impl MockFlash {
    fn new() -> Self {
        Self {
            w: vec![0x1234_5678; WORDS], // old firmware
            budget: usize::MAX,
            log: vec![],
            locked: true,
            stuck: None,
            stuck_pages: usize::MAX,
            flip_at: None,
        }
    }
    fn idx(addr: u32) -> usize {
        assert_eq!(addr % 2, 0);
        assert!((FLASH_BASE..FLASH_BASE + FLASH_SIZE).contains(&addr), "{addr:#X}");
        ((addr - FLASH_BASE) / 4) as usize
    }
    fn spend(&mut self) -> Result<(), Error> {
        if self.budget == 0 {
            return Err(Error::Hw);
        }
        self.budget -= 1;
        Ok(())
    }
    fn word0_blank(&self) -> bool {
        self.w[0] == 0xFFFF_FFFF
    }
}

impl Flash for MockFlash {
    fn unlock(&mut self) {
        self.locked = false;
    }
    fn erase_all(&mut self) -> Result<(), Error> {
        assert!(!self.locked, "erase with flash locked");
        self.spend()?;
        for (i, w) in self.w.iter_mut().enumerate() {
            if Some(i) != self.stuck {
                *w = 0xFFFF_FFFF;
            }
        }
        Ok(())
    }
    fn erase_page(&mut self, addr: u32) -> Result<(), Error> {
        assert!(!self.locked, "erase with flash locked");
        assert_eq!((addr - FLASH_BASE) % PAGE as u32, 0);
        self.spend()?;
        let first = Self::idx(addr);
        for i in first..first + PAGE / 4 {
            if Some(i) == self.stuck && self.stuck_pages > 0 {
                continue;
            }
            self.w[i] = 0xFFFF_FFFF;
        }
        if self.stuck.is_some_and(|i| (first..first + PAGE / 4).contains(&i)) {
            if self.stuck_pages == 0 {
                self.stuck = None;
            } else {
                self.stuck_pages -= 1;
            }
        }
        Ok(())
    }
    fn program_half(&mut self, addr: u32, half: u16) -> Result<(), Error> {
        assert!(!self.locked, "programming with flash locked");
        self.spend()?;
        let i = Self::idx(addr);
        let shift = if addr % 4 == 2 { 16 } else { 0 };
        if (self.w[i] >> shift) as u16 != 0xFFFF {
            return Err(Error::Hw); // PGERR
        }
        let half = if self.flip_at == Some(addr) { half ^ 1 } else { half };
        self.w[i] = (self.w[i] & !(0xFFFF << shift)) | ((half as u32) << shift);
        self.log.push(addr);
        Ok(())
    }
    fn read(&mut self, addr: u32) -> u32 {
        assert_eq!(addr % 4, 0);
        self.w[Self::idx(addr)]
    }
    fn lock(&mut self) {
        self.locked = true;
    }
}

/// Valid image of `kb` KB: plausible vectors, pseudo-random contents, a few FF words.
fn image(kb: u8) -> Vec<u8> {
    let len = kb as usize * PAGE;
    let mut img: Vec<u8> = (0..len).map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[3]).collect();
    let mut put = |i: usize, v: u32| {
        if i * 4 < len {
            img[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes())
        }
    };
    put(0, 0x2000_1800); // stack at the top of RAM
    put(1, 0x0800_00C1); // reset
    put(2, 0x0800_00C3); // NMI
    put(3, 0x0800_00C5); // HardFault
    put(100, 0xFFFF_FFFF); // in page 0
    put(300, 0xFFFF_FFFF); // page 1, if it exists
    img
}

fn packets(img: &[u8]) -> impl Iterator<Item = [u8; PACKET]> + '_ {
    img.as_chunks::<PACKET>().0.iter().copied()
}

/// Prepares and erases.
fn begin(kb: u8, flash: &mut MockFlash) -> Result<Updater, Error> {
    let mut u = Updater::new(kb)?;
    u.erase(flash)?;
    Ok(u)
}

/// Runs a complete update.
fn run(img: &[u8], flash: &mut MockFlash) -> Result<(), Error> {
    let mut u = begin((img.len() / PAGE) as u8, flash)?;
    let mut last = Progress::More;
    for p in packets(img) {
        last = u.feed(&p, flash)?;
    }
    assert_eq!(last, Progress::Complete);
    u.finish(flash)
}

fn flash_matches(flash: &MockFlash, img: &[u8]) -> bool {
    img.as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .all(|(i, w)| flash.w[i] == u32::from_le_bytes(*w))
        && flash.w[img.len() / 4..].iter().all(|&w| w == 0xFFFF_FFFF)
}

#[test]
fn size_bounded() {
    let mut f = MockFlash::new();
    assert_eq!(begin(0, &mut f).err(), Some(Error::BadSize));
    assert_eq!(begin(33, &mut f).err(), Some(Error::BadSize));
    assert_eq!(f.w[0], 0x1234_5678, "nothing erased for a rejected size");
    assert!(f.locked);
    assert!(begin(32, &mut f).is_ok());
}

#[test]
fn complete_update() {
    for kb in [1, 11, 32] {
        let img = image(kb);
        let mut f = MockFlash::new();
        run(&img, &mut f).unwrap();
        assert!(flash_matches(&f, &img), "{kb} KB");
        assert!(f.locked);
    }
}

#[test]
fn first_word_written_last() {
    let img = image(11);
    let mut f = MockFlash::new();
    run(&img, &mut f).unwrap();
    let n = f.log.len();
    // The two half-words of word 0, and nothing else at that address before.
    assert_eq!(&f.log[n - 2..], &[FLASH_BASE, FLASH_BASE + 2]);
    assert!(!f.log[..n - 2].iter().any(|&a| a < FLASH_BASE + 4));
}

#[test]
fn word_0_blank_until_finish_is_called() {
    let img = image(11);
    let mut f = MockFlash::new();
    let mut u = begin(11, &mut f).unwrap();
    for p in packets(&img) {
        u.feed(&p, &mut f).unwrap();
    }
    assert!(f.word0_blank());
    assert!(!u.done());
}

#[test]
fn power_loss_at_every_operation() {
    // For every possible moment of power loss: either the update is finished and the image is
    // exact, or the first word is blank (=> ST bootloader at the next boot), or — the only
    // residual risk, documented — the power loss falls between the two half-words of word 0.
    let img = image(3);
    let mut total = MockFlash::new();
    run(&img, &mut total).unwrap();
    let ops = 1 + total.log.len(); // erase + half-words
    let mut residual = 0;
    for budget in 0..=ops {
        let mut f = MockFlash::new();
        f.budget = budget;
        match run(&img, &mut f) {
            Ok(()) => {
                assert_eq!(budget, ops);
                assert!(flash_matches(&f, &img));
            }
            Err(_) => {
                assert!(budget < ops);
                assert!(f.locked, "flash locked again after the error");
                if budget == 0 {
                    assert_eq!(f.w[0], 0x1234_5678, "nothing erased");
                } else if !f.word0_blank() {
                    residual += 1;
                    assert_eq!(budget, ops - 1, "only the power loss between the half-words of word 0");
                    assert_eq!(f.w[0] >> 16, 0xFFFF, "high half-word not written yet");
                }
            }
        }
    }
    assert_eq!(residual, 1);
}

#[test]
fn usb_transfer_interrupted_at_every_packet() {
    let img = image(11);
    let n = img.len() / PACKET;
    for k in 0..n {
        let mut f = MockFlash::new();
        let mut u = begin(11, &mut f).unwrap();
        for p in packets(&img).take(k) {
            assert_eq!(u.feed(&p, &mut f).unwrap(), Progress::More);
        }
        assert!(f.word0_blank(), "{k} packets");
        assert_eq!(u.finish(&mut f), Err(Error::Incomplete));
        assert!(f.word0_blank());
        assert!(f.locked);
        // Nothing is accepted afterwards.
        assert_eq!(u.feed(&[0; PACKET], &mut f), Err(Error::State));
    }
}

#[test]
fn invalid_vectors_page_0_never_written() {
    let cases: [(usize, u32); 8] = [
        (0, 0xFFFF_FFFF), // blank stack (image without page 0)
        (0, 0x2000_0000), // stack at the very start: nothing usable
        (0, 0x2000_1804), // beyond the 6 KB
        (0, 0x2000_17FE), // misaligned
        (1, 0x0800_00C0), // reset without the Thumb bit
        (1, 0x0800_2C01), // reset exactly at the end of the 11 KB image (exclusive bound)
        (2, 0x0800_000F), // NMI inside the vector table
        (3, 0x0000_0001), // HardFault outside flash
    ];
    for (i, v) in cases {
        let mut img = image(11);
        img[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        let mut f = MockFlash::new();
        assert_eq!(run(&img, &mut f), Err(Error::BadVectors), "word {i} = {v:#X}");
        assert!(f.word0_blank());
        assert!(f.locked);
    }
}

#[test]
fn read_back_error() {
    // Detected on write, in page 1 as well as page 0: word 0 never written.
    let img = image(4);
    for addr in [FLASH_BASE + 0x408, FLASH_BASE + 20] {
        let mut f = MockFlash::new();
        f.flip_at = Some(addr);
        assert_eq!(run(&img, &mut f), Err(Error::Verify { addr }));
        assert!(f.word0_blank());
        assert!(f.locked);
    }
    // On word 0 itself: error reported (the firmware restarts through OBL_LAUNCH; non-blank but
    // wrong word = residual case of the same order as the power loss between half-words).
    let mut f = MockFlash::new();
    f.flip_at = Some(FLASH_BASE);
    assert_eq!(run(&img, &mut f), Err(Error::Verify { addr: FLASH_BASE }));
    assert!(f.locked);
}

#[test]
fn flash_altered_after_write_detected_by_the_crc() {
    let img = image(4);
    let mut f = MockFlash::new();
    for i in [3, PAGE / 4 + 7] {
        let mut u = begin(4, &mut f).unwrap();
        for p in packets(&img) {
            u.feed(&p, &mut f).unwrap();
        }
        f.w[i] ^= 0x10; // page 0 included
        assert!(matches!(u.finish(&mut f), Err(Error::Verify { .. })));
        assert!(f.word0_blank());
        assert!(f.locked);
        f = MockFlash::new();
    }
}

#[test]
fn incomplete_erase_detected() {
    let mut f = MockFlash::new();
    f.stuck = Some(42);
    assert_eq!(begin(11, &mut f).err(), Some(Error::NotBlank { addr: FLASH_BASE + 42 * 4 }));
    assert!(f.locked);
}

#[test]
fn stubborn_word_0_erased_by_later_attempts() {
    // Review: a MER that leaves word 0 => no more DFU. Try again (page 0 then MER).
    let mut f = MockFlash::new();
    f.stuck = Some(0);
    f.stuck_pages = 1; // withstands the MER and the first page erase
    let img = image(2);
    let mut u = Updater::new(2).unwrap();
    u.erase(&mut f).unwrap();
    assert!(f.word0_blank());
    for p in packets(&img) {
        u.feed(&p, &mut f).unwrap();
    }
    u.finish(&mut f).unwrap();
    assert!(flash_matches(&f, &img));
}

#[test]
fn word_0_never_erased() {
    let mut f = MockFlash::new();
    f.stuck = Some(0);
    assert_eq!(begin(2, &mut f).err(), Some(Error::NotBlank { addr: FLASH_BASE }));
    assert!(f.locked);
}

#[test]
fn extra_packet_rejected() {
    let img = image(1);
    let mut f = MockFlash::new();
    let mut u = begin(1, &mut f).unwrap();
    for p in packets(&img) {
        u.feed(&p, &mut f).unwrap();
    }
    assert_eq!(u.feed(&[0; PACKET], &mut f), Err(Error::Overflow));
    assert!(f.locked);
}

#[test]
fn out_of_sequence_calls_rejected() {
    let mut f = MockFlash::new();
    let mut u = Updater::new(1).unwrap();
    assert_eq!(u.feed(&[0; PACKET], &mut f), Err(Error::State), "before the erase");
    assert_eq!(f.w[0], 0x1234_5678);
    let mut u = begin(1, &mut f).unwrap();
    assert_eq!(u.erase(&mut f), Err(Error::State), "second erase");
    let img = image(1);
    let mut u = begin(1, &mut f).unwrap();
    for p in packets(&img) {
        u.feed(&p, &mut f).unwrap();
    }
    u.finish(&mut f).unwrap();
    assert!(u.done());
    assert_eq!(u.finish(&mut f), Err(Error::State), "second finish");
}

#[test]
fn explicit_abort() {
    let img = image(2);
    let mut f = MockFlash::new();
    let mut u = begin(2, &mut f).unwrap();
    u.feed(&packets(&img).next().unwrap(), &mut f).unwrap();
    u.abort(&mut f);
    assert!(f.locked);
    assert!(f.word0_blank());
    assert_eq!(u.feed(&[0; PACKET], &mut f), Err(Error::State));
}

#[test]
fn reference_crc32() {
    // IEEE CRC32 of "123456789" = CBF43926; here it works on words, so we check on 4 known
    // bytes: CRC32(00 00 00 00) = 2144DF1C.
    let mut c = Crc32::new();
    c.word(0);
    assert_eq!(c.value(), 0x2144_DF1C);
    // CRC32("1234") = 9BE3E0A3 (bytes 31 32 33 34, little-endian word).
    let mut c = Crc32::new();
    c.word(u32::from_le_bytes(*b"1234"));
    assert_eq!(c.value(), 0x9BE3_E0A3);
}

/// Datel image re-extracted locally (outside the repository): `PS_DATEL_FW=/path/fw.bin cargo test`.
#[test]
fn datel_image_accepted() {
    let Ok(path) = std::env::var("PS_DATEL_FW") else {
        eprintln!("PS_DATEL_FW not set: test skipped");
        return;
    };
    let mut img = std::fs::read(path).unwrap();
    let kb = img.len().div_ceil(PAGE);
    assert_eq!(kb, 11);
    img.resize(kb * PAGE, 0xFF);
    let v: Vec<u32> = img[..16].as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect();
    check_vectors(&v.try_into().unwrap(), FLASH_BASE + img.len() as u32).unwrap();
    let mut f = MockFlash::new();
    run(&img, &mut f).unwrap();
    assert!(flash_matches(&f, &img));
}
