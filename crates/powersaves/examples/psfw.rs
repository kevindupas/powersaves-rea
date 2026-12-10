//! PowerSaves firmware: information, dumps, update.
//!
//! ```text
//! cargo run --example psfw -- info                 # read-only
//! cargo run --example psfw -- dump-system          # read-only: ST bootloader (open source firmware)
//! cargo run --example psfw -- dump-flash           # read-only: flash (open source firmware)
//! cargo run --example psfw -- check  image.bin     # checks the image, without sending anything
//! cargo run --example psfw -- flash  image.bin --sha <sha256> [--datel-restore fw.bin]
//!                                                 # ERASES AND REWRITES the flash, after confirmation
//! ```
//!
//! `--sha`: full expected SHA-256 of the image (noted after `emu/check.sh` and `psfw check`).
//! `--datel-restore`: mandatory to replace the Datel firmware, the re-extracted Datel v1.55 image
//! (firmware doc §2), copied to `backups/powersaves/` so that you can go back.
//!
//! Dumps go to `backups/powersaves/` (ignored by git: the system memory contains the ST
//! bootloader, which is proprietary).

use powersaves::PowerSaves;
use powersaves::firmware::{self, Confirm, Firmware, Image, Info};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type R<T> = Result<T, Box<dyn std::error::Error>>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["info"] => info(),
        ["dump-system"] => dump(true),
        ["dump-flash"] => dump(false),
        ["check", path] => check(path).map(|_| ()),
        ["flash", path, "--sha", sha] => flash(path, sha, None),
        ["flash", path, "--sha", sha, "--datel-restore", datel] => flash(path, sha, Some(datel)),
        ["resume", path, "--sha", sha, "--from", from] => resume(path, sha, from),
        _ => {
            eprintln!(
                "usage: psfw info | dump-system | dump-flash | check <image> \
                 | flash <image> --sha <sha256> [--datel-restore <fw.bin>] \
                 | resume <image> --sha <sha256> --from <number of the first packet to send>"
            );
            std::process::exit(2);
        }
    };
    if let Err(e) = r {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

fn show(fw: &Firmware) {
    match fw {
        Firmware::Datel => println!("Firmware: Datel (no 0xE0, no safety net)"),
        Firmware::Ours(i) => show_info(i),
    }
}

fn show_info(i: &Info) {
    println!("Firmware: open source, type {} version {:#06x}, protocol {}", i.kind, i.version, i.proto);
    println!("  cartridge commands: {}", if i.bus_enabled { "enabled" } else { "disabled (bootstrap)" });
    println!("  read protection: level {} (OBR {:#010x}, WRPR {:#010x})", i.rdp_level(), i.obr, i.wrpr);
    println!("  RAM parity: {}", if i.ram_parity_on() { "ACTIVE (automatic safety net out of service)" } else { "inactive" });
    println!("  ST bootloader: ID {:#04x}, safety net {}", i.bootloader_id, if i.net_allowed() { "allowed" } else { "disabled" });
    println!("  last reset: {:#04x}, recorded boot failures: {}", i.reset_flags, i.failures);
    println!("  chip: IDCODE {:#010x}, UID {}", i.idcode, hex(&i.uid));
    println!("  abandoned cartridge waits: {}", i.timeouts);
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn info() -> R<()> {
    let mut ps = PowerSaves::open()?;
    show(&ps.firmware()?);
    Ok(())
}

fn out_path(name: &str) -> R<PathBuf> {
    let t = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    // Always `backups/powersaves` at the root of the repo, whatever the current directory.
    let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../backups/powersaves"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{name}-{t}.bin")))
}

fn progress(total: usize) -> impl FnMut(usize) {
    move |n| {
        print!("\r  {n}/{total} bytes");
        let _ = std::io::stdout().flush();
        if n == total {
            println!();
        }
    }
}

fn dump(system: bool) -> R<()> {
    let mut ps = PowerSaves::open()?;
    let fw = ps.firmware()?;
    show(&fw);
    let data = if system {
        ps.dump_system_memory(progress(0x3410))?
    } else {
        ps.read_memory(0x0800_0000, 0x8000, progress(0x8000))?
    };
    let p = out_path(if system { "system" } else { "flash" })?;
    std::fs::write(&p, &data)?;
    println!("Written: {} ({} bytes)", p.display(), data.len());
    Ok(())
}

fn check(path: &str) -> R<Image> {
    let raw = std::fs::read(path)?;
    let img = Image::parse(&raw)?;
    println!("Image: {path}");
    println!("  {} bytes, N = {} KB ({} packets of 64 bytes)", img.raw_len(), img.kb(), img.bytes().len() / 64);
    println!("  SHA-256: {}", img.sha256_hex());
    println!("  vectors: OK");
    println!(
        "  seal: {}",
        if img.sealed() {
            "OK"
        } else if img.is_datel_v155() {
            "none (Datel v1.55 firmware, normal)"
        } else {
            "MISSING OR WRONG: sending refused (use the image produced by emu/check.sh)"
        }
    );
    Ok(img)
}

/// One-line answer from the user.
fn ask(prompt: &str) -> R<String> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line)
}

unsafe extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
}
const SIGHUP: i32 = 1;
const SIGINT: i32 = 2;
const SIGQUIT: i32 = 3;
const SIGTERM: i32 = 15;
const SIGTSTP: i32 = 18;
const SIGTTOU: i32 = 22;
const SIG_IGN: usize = 1;
const SIG_DFL: usize = 0;

/// During the transfer: Ctrl-C, Ctrl-\, Ctrl-Z, SIGTERM and terminal closing (SIGHUP) are ignored,
/// and Mac sleep is prevented (`caffeinate`). The progress display cannot make the transfer fail
/// (write errors ignored, including a closed terminal). The Datel loader waits for packets with no
/// timeout: an interruption would leave it with a half-written flash.
struct Shield(Option<std::process::Child>);

impl Shield {
    fn up() -> Self {
        unsafe {
            for s in [SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGTSTP, SIGTTOU] {
                signal(s, SIG_IGN);
            }
        }
        let pid = std::process::id().to_string();
        let child = std::process::Command::new("caffeinate").args(["-i", "-s", "-w", &pid]).spawn().ok();
        if child.is_none() {
            eprintln!("(caffeinate unavailable: keep the Mac awake)");
        }
        Self(child)
    }
}

impl Drop for Shield {
    fn drop(&mut self) {
        if let Some(c) = &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
        unsafe {
            for s in [SIGHUP, SIGINT, SIGQUIT, SIGTERM, SIGTSTP, SIGTTOU] {
                signal(s, SIG_DFL);
            }
        }
    }
}

fn flash(path: &str, sha: &str, datel_back: Option<&str>) -> R<()> {
    let img = check(path)?;
    if !sha.trim().eq_ignore_ascii_case(&img.sha256_hex()) {
        return Err(format!("SHA-256 of the image differs from --sha {sha}: nothing is sent").into());
    }
    println!();
    println!("Before continuing:");
    println!("  1. remove the cartridge from the PowerSaves;");
    println!("  2. close anything that might talk to it (app, other terminal, USB inventory tool);");
    println!("  3. unplug the PowerSaves, then plug it back in, directly into the Mac;");
    println!("  4. Mac on mains power.");
    ask("Press Enter when done > ")?;
    // Exclusive: nobody else can talk to the PowerSaves during the update anymore.
    let mut ps = PowerSaves::open_exclusive()?;
    let fw = ps.firmware()?;
    show(&fw);
    match &fw {
        Firmware::Datel => {
            let Some(back) = datel_back else {
                return Err("replacing the Datel firmware requires --datel-restore <fw.bin> (re-extracted Datel v1.55 image)".into());
            };
            let back = Image::parse(&std::fs::read(back)?)?;
            if !back.is_datel_v155() {
                return Err(format!("--datel-restore: SHA-256 {} instead of {}", back.sha256_hex(), firmware::DATEL_V155_SHA256).into());
            }
            let p = out_path("datel-v155")?;
            std::fs::write(&p, &back.bytes()[..back.raw_len()])?;
            println!("Datel restore image copied: {}", p.display());
            println!();
            println!("WARNING: the Datel loader writes in order, with no safety net and no timeout. If the transfer");
            println!("(less than a second) is interrupted, the PowerSaves no longer boots: recovery is only possible");
            println!("through the ST bootloader. Do not unplug it, do not run anything else during the transfer.");
        }
        Firmware::Ours(_) => {
            println!("Backing up the current flash before erasing (two reads compared)…");
            let a = ps.read_memory(0x0800_0000, 0x8000, progress(0x8000))?;
            let b = ps.read_memory(0x0800_0000, 0x8000, progress(0x8000))?;
            if a != b {
                return Err("the two flash reads differ: nothing is sent".into());
            }
            let p = out_path("flash-before-update")?;
            std::fs::write(&p, &a)?;
            println!("  {}", p.display());
        }
    }
    println!();
    println!("The entire flash of the PowerSaves is about to be ERASED, then rewritten with this image.");
    println!("To confirm, type exactly: {}", img.confirmation_phrase());
    let line = ask("> ")?;
    let confirm = Confirm::from_typed(&line, &img, Some(sha))?;

    let total = img.bytes().len() / 64;
    let shield = Shield::up();
    let sent = firmware::flash(&mut ps, &img, confirm, &fw, |i, n| {
        // Never print! here: it panics if the terminal has been closed, in the middle of the transfer.
        let mut out = std::io::stdout();
        let _ = write!(out, "\r  sending {i}/{n} packets");
        if i == total {
            let _ = writeln!(out);
        }
        let _ = out.flush();
    });
    if let Err(e) = sent {
        let _ = writeln!(std::io::stdout());
        if fw == Firmware::Datel {
            let mut err = std::io::stderr();
            let _ = writeln!(err, "THE TRANSFER FAILED PARTWAY THROUGH FROM THE DATEL FIRMWARE: {e}");
            let _ = writeln!(err, "Do not unplug the PowerSaves and do not run anything again. Write down this message so it can be");
            let _ = writeln!(err, "looked into (the flash may be half-written; recovery: firmware doc §7.4).");
            drop(shield);
            std::process::exit(3);
        }
        return Err(e.into());
    }
    drop(shield);
    drop(ps);
    finish(&img)
}

/// After a complete transfer: reopen, then verify the running firmware.
fn finish(img: &Image) -> R<()> {
    println!("Sent. Waiting for reboot…");
    let (mut ps, gone) = firmware::reopen(Duration::from_secs(15))?;
    if !gone {
        println!("(disconnection not seen: checking which firmware is running)");
    }
    let fw = firmware::verify(&mut ps, img, progress(img.bytes().len()))?;
    show(&fw);
    match fw {
        Firmware::Ours(_) => println!("OK: flash read back, identical to the image."),
        Firmware::Datel => println!("OK: Datel firmware restored, TEST replies \"App\" (no readback possible)."),
    }
    Ok(())
}

/// Resumes an interrupted transfer from Datel (firmware doc §7.6): the PowerSaves has not been
/// unplugged, the Datel loader is still waiting for the rest. Nothing but the remaining packets is
/// sent (no TEST: it would be written to flash like a data packet).
fn resume(path: &str, sha: &str, from: &str) -> R<()> {
    let img = check(path)?;
    if !sha.trim().eq_ignore_ascii_case(&img.sha256_hex()) {
        return Err(format!("SHA-256 of the image differs from --sha {sha}: nothing is sent").into());
    }
    let from: usize = from.parse().map_err(|_| format!("--from {from}: number expected"))?;
    let total = img.bytes().len() / 64;
    if !(10..=total).contains(&from) {
        return Err(format!("--from {from}: must be between 10 and {total}").into());
    }
    println!();
    println!("Resuming the transfer from the Datel loader: packets {from} to {total} only.");
    println!("Use only if the previous transfer stopped after packet {} AND the PowerSaves has NOT", from - 1);
    println!("been unplugged since. Do not unplug it now.");
    println!("To confirm, type exactly: {}", img.confirmation_phrase());
    let line = ask("> ")?;
    let confirm = Confirm::from_typed(&line, &img, Some(sha))?;
    // Open only: nothing is sent to the device before the packets.
    let mut ps = PowerSaves::open_exclusive()?;
    let shield = Shield::up();
    let sent = firmware::resume_datel(&mut ps, &img, confirm, from, |i, n| {
        let mut out = std::io::stdout();
        let _ = write!(out, "\r  sending {i}/{n} packets");
        if i == n {
            let _ = writeln!(out);
        }
        let _ = out.flush();
    });
    match sent {
        Ok(retries) => {
            if retries > 0 {
                println!("({retries} resend(s) of packets refused by USB)");
            }
        }
        Err(e) => {
            let mut err = std::io::stderr();
            let _ = writeln!(err);
            let _ = writeln!(err, "RESUMING FAILED: {e}");
            let _ = writeln!(err, "Do not unplug the PowerSaves and do not run anything again. Write down this message.");
            drop(shield);
            std::process::exit(3);
        }
    }
    drop(shield);
    drop(ps);
    finish(&img)
}
