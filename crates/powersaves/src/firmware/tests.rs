use super::*;
use ps_proto::engine::{Action, Engine, Hw};
use ps_proto::update::{Flash, Progress, Updater};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

const SYS: (u32, u32) = engine::READABLE[1];

/// 32 KB in-memory flash, STM32F0 semantics (erase to FF, half-words on blank cells).
struct MemFlash(Vec<u8>);

impl Flash for MemFlash {
    fn unlock(&mut self) {}
    fn erase_all(&mut self) -> std::result::Result<(), update::Error> {
        self.0.fill(0xFF);
        Ok(())
    }
    fn erase_page(&mut self, addr: u32) -> std::result::Result<(), update::Error> {
        let a = (addr - FLASH_BASE) as usize;
        self.0[a..a + PAGE].fill(0xFF);
        Ok(())
    }
    fn program_half(&mut self, addr: u32, half: u16) -> std::result::Result<(), update::Error> {
        let a = (addr - FLASH_BASE) as usize;
        if self.0[a..a + 2] != [0xFF, 0xFF] {
            return Err(update::Error::Hw);
        }
        self.0[a..a + 2].copy_from_slice(&half.to_le_bytes());
        Ok(())
    }
    fn read(&mut self, addr: u32) -> u32 {
        let a = (addr - FLASH_BASE) as usize;
        u32::from_le_bytes(self.0[a..a + 4].try_into().unwrap())
    }
    fn lock(&mut self) {}
}

/// Hardware of the fake device: nothing on the bus, memory read from flash or system memory.
struct FakeHw<'a> {
    flash: &'a [u8],
    sys: &'a [u8],
}

impl Hw for FakeHw<'_> {
    fn power_off(&mut self) {}
    fn power_on(&mut self) {}
    fn rom_select(&mut self) {}
    fn rom_release(&mut self) {}
    fn rom_write(&mut self, _: &[u8]) {}
    fn rom_read(&mut self) -> u8 {
        0xFF
    }
    fn rom_pulses(&mut self, _: u8) {}
    fn rom_wait_d0(&mut self, _: u32) -> bool {
        true
    }
    fn spi_select(&mut self) {}
    fn spi_release(&mut self) {}
    fn spi_xfer(&mut self, _: u8, _: bool) -> u8 {
        0xFF
    }
    fn delay_us(&mut self, _: u32) {}
    fn info(&mut self, out: &mut [u8]) {
        out[0..4].copy_from_slice(&((1u32 << 14) | 0b010).to_le_bytes()); // RDP 1, parity inactive
        out[4..8].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        out[8] = 0xA1;
        out[10] = 0;
        out[12..14].copy_from_slice(&1u16.to_le_bytes());
        out[14..26].copy_from_slice(&[7; 12]);
        out[26..30].copy_from_slice(&0x1000_6445u32.to_le_bytes());
    }
    fn read_mem(&mut self, addr: u32, out: &mut [u8]) {
        for (i, b) in out.iter_mut().enumerate() {
            let a = addr + i as u32;
            *b = if a >= SYS.0 { self.sys[(a - SYS.0) as usize] } else { self.flash[(a - FLASH_BASE) as usize] };
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Datel,
    Ours,
}

/// Fake PowerSaves: OUT reports received one by one, IN reports queued.
struct Device {
    kind: Kind,
    flash: Vec<u8>,
    sys: Vec<u8>,
    engine: Engine,
    /// Update in progress: (KB left to receive on the Datel side, or Updater on our side).
    datel_left: Option<usize>,
    datel_at: usize,
    updater: Option<Updater>,
    /// The PowerSaves has rebooted (end of update): nothing gets through anymore.
    rebooted: bool,
    inq: VecDeque<[u8; 64]>,
    /// All OUT reports received (without the report ID).
    log: Vec<[u8; 64]>,
    /// Cuts USB after this number of OUT reports.
    cut_after: Option<usize>,
    /// Datel: command continuation bytes still expected (0x13/0x14/0x15/0x30 over several
    /// reports); the following reports go to the cartridge, whatever their code.
    datel_cont: usize,
    /// Forced response to 0xE0 (fake firmware).
    e0_reply: Option<[u8; 64]>,
}

impl Device {
    fn new(kind: Kind) -> Rc<RefCell<Self>> {
        let mut flash = vec![0xFF; update::FLASH_SIZE as usize];
        flash[..8].copy_from_slice(&[0x00, 0x18, 0x00, 0x20, 0xC1, 0x00, 0x00, 0x08]);
        let sys = (0..(SYS.1 - SYS.0)).map(|i| (i * 7 + 3) as u8).collect();
        let mut engine = Engine::new();
        engine.bus_enabled = false;
        Rc::new(RefCell::new(Self {
            kind,
            flash,
            sys,
            engine,
            datel_left: None,
            datel_at: 0,
            updater: None,
            rebooted: false,
            inq: VecDeque::new(),
            log: Vec::new(),
            cut_after: None,
            datel_cont: 0,
            e0_reply: None,
        }))
    }

    fn out(&mut self, r: [u8; 64]) -> crate::Result<()> {
        if self.rebooted || self.cut_after.is_some_and(|n| self.log.len() >= n) {
            return Err(crate::Error::Hid("unplugged".into()));
        }
        self.log.push(r);
        if let Some(left) = self.datel_left {
            // Datel loader: writes sequentially, reboots once N KB have been received.
            self.flash[self.datel_at..self.datel_at + 64].copy_from_slice(&r);
            self.datel_at += 64;
            if left - 64 == 0 {
                self.rebooted = true;
            }
            self.datel_left = Some(left - 64);
            return Ok(());
        }
        if let Some(u) = &mut self.updater {
            let mut f = MemFlash(std::mem::take(&mut self.flash));
            match u.feed(&r, &mut f) {
                Ok(Progress::More) => {}
                Ok(Progress::Complete) => {
                    u.finish(&mut f).unwrap();
                    self.rebooted = true;
                }
                Err(e) => panic!("Updater: {e:?}"),
            }
            self.flash = f.0;
            return Ok(());
        }
        if self.datel_cont > 0 {
            self.datel_cont -= self.datel_cont.min(64);
            return Ok(());
        }
        if r[0] == 0xE0
            && let Some(a) = self.e0_reply
        {
            self.inq.push_back(a);
            return Ok(());
        }
        match self.kind {
            Kind::Datel => match r[0] {
                0x02 => {
                    let mut a = [0x55; 64];
                    a[..3].copy_from_slice(b"App");
                    self.inq.push_back(a);
                }
                0x13 | 0x14 | 0x15 | 0x30 => {
                    let len = u16::from_le_bytes([r[1], r[2]]) as usize;
                    self.datel_cont = len - len.min(59);
                }
                0x99 => {
                    self.flash.fill(0xFF);
                    self.datel_left = Some(r[1] as usize * PAGE);
                    self.datel_at = 0;
                }
                _ => {}
            },
            Kind::Ours => {
                let action = self.engine.on_out(&r, &mut FakeHw { flash: &self.flash, sys: &self.sys });
                match action {
                    Action::None => {}
                    Action::Reboot => self.rebooted = true,
                    Action::Update(kb) => {
                        let mut u = Updater::new(kb).unwrap();
                        let mut f = MemFlash(std::mem::take(&mut self.flash));
                        u.erase(&mut f).unwrap();
                        self.flash = f.0;
                        self.updater = Some(u);
                    }
                }
                let mut hw = FakeHw { flash: &self.flash, sys: &self.sys };
                let mut buf = [0u8; 64];
                while self.engine.next_in(&mut hw, &mut buf) {
                    self.inq.push_back(buf);
                }
            }
        }
        Ok(())
    }

    /// Reboot after an update: the written firmware takes over.
    fn restart_as(&mut self, kind: Kind) {
        self.kind = kind;
        self.rebooted = false;
        self.updater = None;
        self.datel_left = None;
        self.engine = Engine::new();
        self.engine.bus_enabled = false;
        self.inq.clear();
    }
}

struct Handle(Rc<RefCell<Device>>);

/// Like `Handle`, but refuses without delivering anything: the writes numbered `.2` of this handle
/// (counted from 1), and any write once the device has received `.3` packets after the `99`.
struct Flaky(Rc<RefCell<Device>>, usize, Vec<usize>, Option<usize>);

fn after_99(d: &Device) -> Option<usize> {
    d.log.iter().position(|r| r[0] == 0x99).map(|i| d.log.len() - i - 1)
}

impl Transport for Flaky {
    fn write(&mut self, report: &[u8; OUT_REPORT]) -> crate::Result<()> {
        self.1 += 1;
        let stop = self.3.is_some() && after_99(&self.0.borrow()) == self.3;
        if stop || self.2.contains(&self.1) {
            return Err(crate::Error::Hid("IOHIDDeviceSetReport failed: not ready".into()));
        }
        self.0.borrow_mut().out(report[1..].try_into().unwrap())
    }
    fn read(&mut self, buf: &mut [u8; 64], t: Duration) -> crate::Result<usize> {
        Handle(self.0.clone()).read(buf, t)
    }
}

impl Transport for Handle {
    fn write(&mut self, report: &[u8; OUT_REPORT]) -> crate::Result<()> {
        assert_eq!(report[0], 0, "hidapi report ID");
        self.0.borrow_mut().out(report[1..].try_into().unwrap())
    }
    fn read(&mut self, buf: &mut [u8; 64], _: Duration) -> crate::Result<usize> {
        Ok(match self.0.borrow_mut().inq.pop_front() {
            Some(r) => {
                *buf = r;
                64
            }
            None => 0,
        })
    }
}

fn ps(d: &Rc<RefCell<Device>>) -> PowerSaves<Handle> {
    PowerSaves::with_transport(Handle(d.clone()))
}

/// Plausible sealed image of `len` bytes (seal included): valid vectors, varied content.
fn image_bytes(len: usize) -> Vec<u8> {
    // Beyond 32 KB: image too large on purpose, the seal no longer matters.
    assert!(len % 4 == 0 || len > 32 * 1024, "length {len}: the seal would be followed by FF");
    let n = len.saturating_sub(ps_proto::seal::LEN) & !3;
    let mut v: Vec<u8> = (0..n).map(|i| (i * 31 + 7) as u8).collect();
    let words = [0x2000_1800u32, 0x0800_00C1, 0x0800_00C3, 0x0800_00C5];
    for (i, w) in words.iter().enumerate() {
        v[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
    let t = ps_proto::seal::trailer(&v);
    v.extend_from_slice(&t);
    v.resize(len.max(v.len()), 0xFF);
    v
}

fn confirm(img: &Image) -> Confirm {
    Confirm::from_typed(&img.confirmation_phrase(), img, Some(&img.sha256_hex())).unwrap()
}

/// Like psfw: identification shown to the user, then send.
fn send<T: Transport>(p: &mut PowerSaves<T>, img: &Image) -> Result<Firmware> {
    let shown = p.firmware()?;
    flash(p, img, confirm(img), &shown, |_, _| {})?;
    Ok(shown)
}

#[test]
fn image_filled_and_checked() {
    let img = Image::parse(&image_bytes(12_472)).unwrap();
    assert_eq!(img.kb(), 13);
    assert_eq!(img.bytes().len(), 13 * 1024);
    assert!(img.bytes()[12_472..].iter().all(|&b| b == 0xFF));
    assert_eq!(img.raw_len(), 12_472);
    let exact = Image::parse(&image_bytes(2048)).unwrap();
    assert_eq!(exact.kb(), 2);
    assert!(Image::parse(&image_bytes(32 * 1024)).is_ok());
    assert!(Image::parse(&image_bytes(32 * 1024 + 1)).is_err());
    assert!(Image::parse(&[]).is_err());
    // Invalid vectors: stack outside RAM, non-Thumb reset, reset outside the image.
    for (i, w) in [(0, 0x2000_2000u32), (1, 0x0800_00C0), (1, 0x0800_0C01)] {
        let mut b = image_bytes(1024);
        b[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        assert!(Image::parse(&b).is_err(), "word {i} = {w:#x}");
    }
    // Not a firmware at all (a save, some text…).
    assert!(Image::parse(&[0u8; 4096]).is_err());
    assert!(Image::parse(b"hello world, this is not a firmware").is_err());
}

#[test]
fn reference_sha256() {
    // SHA-256 of "abc" (FIPS 180-2): we do hash the original file, not the filled image.
    let mut raw = image_bytes(1024);
    raw.truncate(256);
    let img = Image::parse(&raw).unwrap();
    let expected: String = Sha256::digest(&raw).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(img.sha256_hex(), expected);
    let abc: String = Sha256::digest(b"abc").iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(abc, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
}

#[test]
fn confirmation() {
    let a = Image::parse(&image_bytes(2000)).unwrap();
    let mut other = image_bytes(2000);
    other[100] ^= 1;
    let b = Image::parse(&other).unwrap();
    assert_ne!(a.confirmation_phrase(), b.confirmation_phrase());
    assert!(a.confirmation_phrase().starts_with("FLASH "));
    for bad in ["", "yes", "FLASH", "flash", &a.confirmation_phrase().to_lowercase(), &b.confirmation_phrase()] {
        assert!(Confirm::from_typed(bad, &a, None).is_err(), "\"{bad}\"");
    }
    assert!(Confirm::from_typed(&format!("  {}\n", a.confirmation_phrase()), &a, None).is_ok());
    // Expected SHA provided but different: rejected.
    assert!(Confirm::from_typed(&a.confirmation_phrase(), &a, Some(&b.sha256_hex())).is_err());
    assert!(Confirm::from_typed(&a.confirmation_phrase(), &a, Some(&a.sha256_hex().to_uppercase())).is_ok());
    // Confirmation of one image, sending another: rejected before anything is sent.
    let d = Device::new(Kind::Ours);
    let shown = Firmware::Datel;
    let err = flash(&mut ps(&d), &a, confirm(&b), &shown, |_, _| {}).unwrap_err();
    assert!(matches!(err, Error::WrongImage));
    assert!(d.borrow().log.is_empty());
}

#[test]
fn identification() {
    let d = Device::new(Kind::Datel);
    assert_eq!(ps(&d).firmware().unwrap(), Firmware::Datel);
    let d = Device::new(Kind::Ours);
    let Firmware::Ours(i) = ps(&d).firmware().unwrap() else { panic!() };
    assert_eq!(i.proto, 1);
    assert_eq!(i.bootloader_id, 0xA1);
    assert_eq!(i.rdp_level(), 1);
    assert!(!i.ram_parity_on());
    assert!(i.net_allowed());
    assert_eq!(i.uid, [7; 12]);
    assert_eq!(i.idcode & 0xFFF, 0x445);
    assert!(!i.bus_enabled);
}

#[test]
fn protection_levels() {
    let mut i = Info::parse(&{
        let mut r = [0u8; 64];
        r[..4].copy_from_slice(b"PSFW");
        r
    })
    .unwrap();
    for (obr, lvl) in [(0b000, 0), (0b010, 1), (0b100, 1), (0b110, 2)] {
        i.obr = obr;
        assert_eq!(i.rdp_level(), lvl);
    }
    assert!(Info::parse(&[0; 64]).is_none());
}

#[test]
fn nothing_sent_if_test_does_not_reply_app() {
    // Silent device: no 99 command must go out.
    let d = Device::new(Kind::Datel);
    d.borrow_mut().kind = Kind::Datel;
    struct Mute(Rc<RefCell<Device>>);
    impl Transport for Mute {
        fn write(&mut self, r: &[u8; OUT_REPORT]) -> crate::Result<()> {
            self.0.borrow_mut().log.push(r[1..].try_into().unwrap());
            Ok(())
        }
        fn read(&mut self, _: &mut [u8; 64], _: Duration) -> crate::Result<usize> {
            Ok(0)
        }
    }
    let img = Image::parse(&image_bytes(4096)).unwrap();
    let mut p = PowerSaves::with_transport(Mute(d.clone()));
    assert!(matches!(flash(&mut p, &img, confirm(&img), &Firmware::Datel, |_, _| {}), Err(Error::NotReady(_))));
    assert!(d.borrow().log.iter().all(|r| r[0] != 0x99), "99 sent without \"App\"");
}

#[test]
fn reports_identical_to_ps_proto() {
    // The firmware path and the read-only path build the same TEST, and both build the report
    // that the firmware parses (ps_proto::report).
    let d = Device::new(Kind::Ours);
    let mut p = ps(&d);
    p.request(crate::Cmd::Test, &[], 0x40).unwrap();
    p.firmware().unwrap();
    let log = d.borrow().log.clone();
    assert_eq!(log[0], report::build(cmd::TEST, &[], 0x40));
    assert_eq!(log[1], report::build(cmd::TEST, &[], 0x40));
    assert_eq!(log[2], report::build(cmd::INFO, &[], 0x40));
    let h = report::Header::parse(&log[2]);
    assert_eq!((h.cmd, h.cmd_len, h.resp_len), (0xE0, 0, 64));
}

#[test]
fn memory_read() {
    let d = Device::new(Kind::Ours);
    let mut p = ps(&d);
    // Straddling reads, reads at the end of a region, arbitrary lengths.
    for (addr, len) in [(FLASH_BASE, 1), (FLASH_BASE + 3, 200), (FLASH_BASE + 0x8000 - 10, 10), (SYS.0, 57)] {
        let got = p.read_memory(addr, len, |_| {}).unwrap();
        let dev = d.borrow();
        let want: Vec<u8> = (0..len as u32)
            .map(|i| {
                let a = addr + i;
                if a >= SYS.0 { dev.sys[(a - SYS.0) as usize] } else { dev.flash[(a - FLASH_BASE) as usize] }
            })
            .collect();
        assert_eq!(got, want, "{addr:#x} + {len}");
    }
    let sys = p.dump_system_memory(|_| {}).unwrap();
    assert_eq!(sys, d.borrow().sys);
    assert_eq!(sys.len(), 0x3410);
    // Out of region: rejected before anything is sent.
    let n = d.borrow().log.len();
    for (addr, len) in [(0x2000_0000, 4), (FLASH_BASE + 0x8000 - 4, 8), (0x4002_2000, 4), (SYS.1, 1)] {
        assert!(matches!(p.read_memory(addr, len, |_| {}), Err(Error::NotReadable { .. })));
    }
    assert_eq!(d.borrow().log.len(), n);
    // Datel firmware: no memory read.
    let d = Device::new(Kind::Datel);
    assert!(matches!(ps(&d).read_memory(FLASH_BASE, 4, |_| {}), Err(Error::NotOurs)));
}

#[test]
fn update_from_datel_then_readback() {
    let raw = image_bytes(12_472);
    let img = Image::parse(&raw).unwrap();
    let d = Device::new(Kind::Datel);
    let mut seen = 0;
    let mut p = ps(&d);
    let shown = p.firmware().unwrap();
    assert_eq!(shown, Firmware::Datel);
    flash(&mut p, &img, confirm(&img), &shown, |i, n| {
        assert_eq!(n, 13 * 16);
        seen = i;
    })
    .unwrap();
    assert_eq!(seen, 13 * 16);
    {
        let dev = d.borrow();
        assert!(dev.rebooted);
        assert_eq!(&dev.flash[..img.bytes().len()], img.bytes());
        // 99 report: byte 1 = N, nothing else.
        let r99 = dev.log.iter().position(|r| r[0] == 0x99).unwrap();
        assert_eq!(dev.log[r99][1], 13);
        assert!(dev.log[r99][2..].iter().all(|&b| b == 0));
        assert_eq!(dev.log.len() - r99 - 1, 13 * 16, "exactly N × 16 packets after 99");
    }
    d.borrow_mut().restart_as(Kind::Ours);
    assert!(matches!(verify(&mut ps(&d), &img, |_| {}).unwrap(), Firmware::Ours(_)));
}

#[test]
fn update_by_our_firmware() {
    // The real ps-proto Updater receives the packets: word 0 written last, CRC, vectors.
    let img = Image::parse(&image_bytes(9_000)).unwrap();
    let d = Device::new(Kind::Ours);
    let before = send(&mut ps(&d), &img).unwrap();
    assert!(matches!(before, Firmware::Ours(_)));
    assert!(d.borrow().rebooted);
    assert_eq!(&d.borrow().flash[..img.bytes().len()], img.bytes());
    d.borrow_mut().restart_as(Kind::Ours);
    verify(&mut ps(&d), &img, |_| {}).unwrap();
}

#[test]
fn readback_detects_a_difference() {
    let img = Image::parse(&image_bytes(3000)).unwrap();
    let d = Device::new(Kind::Ours);
    send(&mut ps(&d), &img).unwrap();
    d.borrow_mut().restart_as(Kind::Ours);
    d.borrow_mut().flash[2049] ^= 0x10;
    assert!(matches!(verify(&mut ps(&d), &img, |_| {}), Err(Error::Verify { addr: 0x0800_0801 })));
}

#[test]
fn cut_transfer_error_reported() {
    let img = Image::parse(&image_bytes(4096)).unwrap();
    let d = Device::new(Kind::Ours);
    d.borrow_mut().cut_after = Some(10);
    assert!(matches!(send(&mut ps(&d), &img), Err(Error::Usb(_))));
    // Device side: word 0 still blank (the firmware will go to the ST bootloader).
    assert_eq!(d.borrow().flash[..4], [0xFF; 4]);
}

#[test]
fn sending_back_the_datel_image() {
    // Restoring the Datel firmware: 11 KB image sent through our 99 (fw.bin not in the repo).
    let Ok(path) = std::env::var("PS_DATEL_FW") else {
        eprintln!("PS_DATEL_FW not set: test skipped");
        return;
    };
    let raw = std::fs::read(path).unwrap();
    let img = Image::parse(&raw).unwrap();
    assert_eq!(img.kb(), 11);
    let d = Device::new(Kind::Ours);
    send(&mut ps(&d), &img).unwrap();
    assert_eq!(&d.borrow().flash[..raw.len()], &raw[..]);
    d.borrow_mut().restart_as(Kind::Datel);
    assert_eq!(verify(&mut ps(&d), &img, |_| {}).unwrap(), Firmware::Datel);
}

fn no_99(d: &Rc<RefCell<Device>>) -> bool {
    d.borrow().log.iter().all(|r| r[0] != 0x99) && d.borrow().flash[..8] == [0x00, 0x18, 0x00, 0x20, 0xC1, 0x00, 0x00, 0x08]
}

#[test]
fn datel_in_the_middle_of_another_process_command() {
    // Another process left a 1000-byte 0x15 in progress: our TEST goes to the save chip, no "App",
    // nothing else goes out.
    let d = Device::new(Kind::Datel);
    let img = Image::parse(&image_bytes(4096)).unwrap();
    d.borrow_mut().datel_cont = 1000;
    let mut p = ps(&d);
    assert!(matches!(p.firmware(), Err(Error::NotReady(_))));
    assert!(matches!(flash(&mut p, &img, confirm(&img), &Firmware::Datel, |_, _| {}), Err(Error::NotReady(_))));
    assert!(no_99(&d));
    // Same thing with a command started normally through the read-only path.
    let d = Device::new(Kind::Datel);
    let mut p = ps(&d);
    let mut r = report::build(0x15, &[0x03; 59], 0);
    r[1..3].copy_from_slice(&300u16.to_le_bytes());
    p.fw_write(&r).unwrap();
    assert!(matches!(send(&mut p, &img), Err(Error::NotReady(_))));
    assert!(no_99(&d));
}

#[test]
fn unexpected_e0_response() {
    let d = Device::new(Kind::Datel);
    let mut junk = [0x42; 64];
    junk[..3].copy_from_slice(b"App");
    d.borrow_mut().e0_reply = Some(junk);
    let img = Image::parse(&image_bytes(4096)).unwrap();
    assert!(matches!(send(&mut ps(&d), &img), Err(Error::BadInfo(_))));
    assert!(no_99(&d));
}

#[test]
fn second_test_silent() {
    // Datel replies to the first TEST, ignores 0xE0, then nothing more: no 99.
    struct Once(Rc<RefCell<Device>>, usize);
    impl Transport for Once {
        fn write(&mut self, r: &[u8; OUT_REPORT]) -> crate::Result<()> {
            self.0.borrow_mut().out(r[1..].try_into().unwrap())
        }
        fn read(&mut self, buf: &mut [u8; 64], _: Duration) -> crate::Result<usize> {
            let mut dev = self.0.borrow_mut();
            match dev.inq.pop_front() {
                Some(r) if self.1 == 0 => {
                    self.1 += 1;
                    *buf = r;
                    Ok(64)
                }
                _ => Ok(0),
            }
        }
    }
    let d = Device::new(Kind::Datel);
    let img = Image::parse(&image_bytes(4096)).unwrap();
    let mut p = PowerSaves::with_transport(Once(d.clone(), 0));
    assert!(matches!(flash(&mut p, &img, confirm(&img), &Firmware::Datel, |_, _| {}), Err(Error::NotReady(_))));
    assert!(no_99(&d));
}

#[test]
fn firmware_changed_since_display() {
    let d = Device::new(Kind::Ours);
    let img = Image::parse(&image_bytes(4096)).unwrap();
    assert!(matches!(flash(&mut ps(&d), &img, confirm(&img), &Firmware::Datel, |_, _| {}), Err(Error::Changed)));
    assert!(no_99(&d));
}

#[test]
fn replacing_datel_requires_the_full_sha() {
    let d = Device::new(Kind::Datel);
    let img = Image::parse(&image_bytes(4096)).unwrap();
    let c = Confirm::from_typed(&img.confirmation_phrase(), &img, None).unwrap();
    assert!(matches!(flash(&mut ps(&d), &img, c, &Firmware::Datel, |_, _| {}), Err(Error::NeedsExpectedSha)));
    assert!(no_99(&d));
    // Our firmware (safety net, word 0 last): the full SHA is not required.
    let d = Device::new(Kind::Ours);
    let mut p = ps(&d);
    let shown = p.firmware().unwrap();
    let c = Confirm::from_typed(&img.confirmation_phrase(), &img, None).unwrap();
    flash(&mut p, &img, c, &shown, |_, _| {}).unwrap();
}

#[test]
fn verify_rejects_a_99_not_taken() {
    // The 99 did nothing: the device is still running Datel, the image is ours.
    let d = Device::new(Kind::Datel);
    let img = Image::parse(&image_bytes(4096)).unwrap();
    assert!(matches!(
        verify(&mut ps(&d), &img, |_| {}),
        Err(Error::Unexpected { expected: "open source", got: "Datel" })
    ));
    // And the other way around: Datel image expected, our firmware found.
    if let Ok(path) = std::env::var("PS_DATEL_FW") {
        let datel = Image::parse(&std::fs::read(path).unwrap()).unwrap();
        assert!(datel.is_datel_v155());
        let d = Device::new(Kind::Ours);
        assert!(matches!(verify(&mut ps(&d), &datel, |_| {}), Err(Error::Unexpected { .. })));
    }
}

#[test]
fn vectors_in_the_file_not_in_the_fill() {
    // Reset pointing past the end of the file (into the added FFs): rejected.
    let mut b = image_bytes(600);
    b[4..8].copy_from_slice(&0x0800_0301u32.to_le_bytes());
    assert!(Image::parse(&b).is_err());
    b[4..8].copy_from_slice(&0x0800_0201u32.to_le_bytes());
    assert!(Image::parse(&b).is_ok());
}

#[test]
fn unsealed_image_rejected() {
    let mut raw = image_bytes(4096);
    assert!(Image::parse(&raw).unwrap().sealed());
    raw[2000] ^= 1;
    let img = Image::parse(&raw).unwrap();
    assert!(!img.sealed());
    for kind in [Kind::Datel, Kind::Ours] {
        let d = Device::new(kind);
        let mut p = ps(&d);
        let shown = p.firmware().unwrap();
        assert!(matches!(flash(&mut p, &img, confirm(&img), &shown, |_, _| {}), Err(Error::NotSealed)));
        assert!(no_99(&d));
    }
}

/// The real case of the first transfer: from Datel, USB refuses packet 137 (nothing delivered),
/// psfw stops. Resuming sends only 137..=208: flash = image, reboot.
#[test]
fn resume_after_refused_packet_from_datel() {
    let img = Image::parse(&image_bytes(12_848)).unwrap();
    assert_eq!(img.kb(), 13);
    let d = Device::new(Kind::Datel);
    // Packet 137 refused: 136 packets received after the 99.
    let mut p = PowerSaves::with_transport(Flaky(d.clone(), 0, vec![], Some(136)));
    let shown = p.firmware().unwrap();
    let mut last = 0;
    let r = flash(&mut p, &img, confirm(&img), &shown, |i, _| last = i);
    assert!(matches!(r, Err(Error::Usb(_))));
    assert_eq!(last, 136);
    assert!(!d.borrow().rebooted);
    assert_eq!(after_99(&d.borrow()), Some(136));
    let mut seen = vec![];
    let retries = resume_datel(&mut ps(&d), &img, confirm(&img), 137, |i, n| {
        assert_eq!(n, 208);
        seen.push(i);
    })
    .unwrap();
    assert_eq!(retries, 0);
    assert_eq!(seen, (137..=208).collect::<Vec<_>>());
    let dev = d.borrow();
    assert!(dev.rebooted);
    assert_eq!(&dev.flash[..img.bytes().len()], img.bytes());
    // After the 99: exactly 208 packets, no TEST or other command slipped in.
    let r99 = dev.log.iter().position(|r| r[0] == 0x99).unwrap();
    assert_eq!(dev.log.len() - r99 - 1, 208);
}

/// Transient refusals while resuming: same packet sent again, image intact.
#[test]
fn resume_resends_a_refused_packet() {
    let img = Image::parse(&image_bytes(12_848)).unwrap();
    let d = Device::new(Kind::Datel);
    let shown = ps(&d).firmware().unwrap();
    let mut p = PowerSaves::with_transport(Flaky(d.clone(), 0, vec![], Some(50)));
    assert!(flash(&mut p, &img, confirm(&img), &shown, |_, _| {}).is_err());
    assert_eq!(after_99(&d.borrow()), Some(50));
    let mut q = PowerSaves::with_transport(Flaky(d.clone(), 0, vec![3, 4, 20], None));
    let retries = resume_datel(&mut q, &img, confirm(&img), 51, |_, _| {}).unwrap();
    assert_eq!(retries, 3);
    assert!(d.borrow().rebooted);
    assert_eq!(&d.borrow().flash[..img.bytes().len()], img.bytes());
}

/// Too many refusals: stops with the error, nothing else sent.
#[test]
fn resume_gives_up_after_too_many_refusals() {
    let img = Image::parse(&image_bytes(12_848)).unwrap();
    let d = Device::new(Kind::Datel);
    let mut q = PowerSaves::with_transport(Flaky(d.clone(), 0, (1..=5).collect(), None));
    assert!(matches!(resume_datel(&mut q, &img, confirm(&img), 100, |_, _| {}), Err(Error::Usb(_))));
    assert!(d.borrow().log.is_empty());
}

/// Bounds: never before packet 10 (critical path), never past the end, sealed and confirmed
/// image only.
#[test]
fn resume_bounds() {
    let img = Image::parse(&image_bytes(12_848)).unwrap();
    let d = Device::new(Kind::Datel);
    for from in [0, 1, 9, 209] {
        assert!(matches!(resume_datel(&mut ps(&d), &img, confirm(&img), from, |_, _| {}), Err(Error::Image(_))));
    }
    let other = Image::parse(&image_bytes(4096)).unwrap();
    assert!(matches!(resume_datel(&mut ps(&d), &img, confirm(&other), 137, |_, _| {}), Err(Error::WrongImage)));
    assert!(d.borrow().log.is_empty());
}
