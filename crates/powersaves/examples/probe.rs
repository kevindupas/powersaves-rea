//! Read-only probe: identifies the cartridge and the save chip, then reads the save twice and
//! compares it with a reference save (Checkpoint).
//!
//! cargo run --example probe -- [--compare <save.sav>] [--out <directory>]

use powersaves::{Mode, PowerSaves};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf, time::Instant};

const SAVE_LEN: usize = 0x80000; // 512 KB (Black/White, Black 2/White 2)

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ")
}

fn sha(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn main() {
    let mut compare: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--compare" => compare = args.next().map(PathBuf::from),
            "--out" => out = args.next().map(PathBuf::from),
            _ => {}
        }
    }
    if let Err(e) = run(compare, out) {
        eprintln!("\n❌ {e}");
        std::process::exit(1);
    }
}

fn run(compare: Option<PathBuf>, out: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let mut ps = PowerSaves::open()?;
    println!("✅ PowerSaves opened");

    // 1. Cartridge: ROM header
    let raw = ps.rom_header(0x1000)?;
    if raw.iter().all(|&b| b == 0xFF) {
        println!("⚠️  No cartridge responding (only FFs).");
        return Ok(());
    }
    // On these cards, the PowerSaves returns the header shifted by one byte, with the first 0x40
    // bytes (title, game code) unreadable: the game will be identified from the save (PKHeX).
    match powersaves::find_header(&raw) {
        Some(off) => {
            let h = &raw[off..];
            println!(
                "Cartridge: title \"{}\", code \"{}\"",
                String::from_utf8_lossy(&h[0..12]).trim_end_matches('\0'),
                String::from_utf8_lossy(&h[12..16])
            );
        }
        None => println!("Cartridge present, title unreadable (shifted header, first 0x40 bytes are FF)"),
    }
    let ir = true; // Black/White and Black 2/White 2 are infrared cards

    // 2. Save chip: JEDEC ID without, then with the infrared prefix
    let t = ps.mode(Mode::Spi)?;
    println!("SPI mode: TEST → {}", hex(&t[..8]));
    let raw = ps.spi(&[0x9F], 3)?;
    println!("JEDEC ID without prefix:    {}  (spurious value expected on an IR card)", hex(&raw));
    let id3 = ps.spi(&[0x00, 0x9F], 3)?;
    let id4 = ps.spi(&[0x00, 0x9F], 4)?;
    println!("JEDEC ID with 00 prefix:    {}  (4 bytes: {})", hex(&id3), hex(&id4));
    let st = ps.spi(&[0x00, 0x05], 1)?;
    println!("Status register (prefixed): {}  (00 expected when idle)", hex(&st));

    let plausible = id3 != [0, 0, 0] && id3 != [0xFF, 0xFF, 0xFF] && id3 != raw;
    if !ir || !plausible {
        println!("⚠️  The ID with prefix does not look like a real chip: not reading the save.");
        return Ok(());
    }

    // 3. Two full reads
    let mut reads = Vec::new();
    for n in 1..=2 {
        let t0 = Instant::now();
        let data = ps.read_save_ir(SAVE_LEN, 0x1000, |done| {
            if done % 0x10000 == 0 {
                print!("\rRead {n}: {} KB / 512", done / 1024);
                use std::io::Write;
                let _ = std::io::stdout().flush();
            }
        })?;
        println!("\rRead {n}: 512 KB in {:.1} s, SHA-256 {}", t0.elapsed().as_secs_f32(), sha(&data));
        reads.push(data);
    }
    println!(
        "{}",
        if reads[0] == reads[1] { "✅ The two reads are identical" } else { "❌ The two reads differ" }
    );
    let blank = reads[0].iter().all(|&b| b == 0xFF) || reads[0].iter().all(|&b| b == 0);
    if blank {
        println!("⚠️  Save read as entirely blank (FF or 00): the read is probably not getting through.");
    }
    println!("  start of the save read: {}", hex(&reads[0][..16]));

    if let Some(dir) = out {
        fs::create_dir_all(&dir)?;
        for (i, d) in reads.iter().enumerate() {
            let p = dir.join(format!("read-{}.sav", i + 1));
            fs::write(&p, d)?;
            println!("  written to {}", p.display());
        }
    }

    // 4. Comparison with the reference save
    if let Some(path) = compare {
        let refsave = fs::read(&path)?;
        println!("Reference: {} ({} bytes), SHA-256 {}", path.display(), refsave.len(), sha(&refsave));
        println!("  start of the reference: {}", hex(&refsave[..16.min(refsave.len())]));
        if refsave == reads[0] {
            println!("✅ Identical to the reference, byte for byte");
        } else {
            let diff = refsave.iter().zip(&reads[0]).filter(|(a, b)| a != b).count();
            println!("❌ Different from the reference: {diff} bytes differ");
            // Possible offset (bytes from the command phase returned at the head of the response)
            for off in 1..=8 {
                if reads[0][off..off + 4096] == refsave[..4096] {
                    println!("  → the read seems to be shifted by {off} byte(s)");
                }
            }
        }
    }
    Ok(())
}
