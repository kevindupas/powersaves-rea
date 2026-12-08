//! Sonde en lecture seule : identifie la cartouche et la puce de save, puis lit la save deux fois
//! et la compare à une save de référence (Checkpoint).
//!
//! cargo run --example probe -- [--compare <save.sav>] [--out <dossier>]

use powersaves::{Mode, PowerSaves};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf, time::Instant};

const SAVE_LEN: usize = 0x80000; // 512 Ko (Noir/Blanc, Noir 2/Blanc 2)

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
    println!("✅ PowerSaves ouverte");

    // 1. Cartouche : en-tête ROM
    let raw = ps.rom_header(0x1000)?;
    if raw.iter().all(|&b| b == 0xFF) {
        println!("⚠️  Aucune cartouche ne répond (que des FF).");
        return Ok(());
    }
    // Sur ces cartes, la PowerSaves renvoie l'en-tête décalé d'un octet, avec les 0x40 premiers
    // octets (titre, code de jeu) illisibles : le jeu sera identifié par la save (PKHeX).
    match powersaves::find_header(&raw) {
        Some(off) => {
            let h = &raw[off..];
            println!(
                "Cartouche : titre « {} », code « {} »",
                String::from_utf8_lossy(&h[0..12]).trim_end_matches('\0'),
                String::from_utf8_lossy(&h[12..16])
            );
        }
        None => println!("Cartouche présente, titre illisible (en-tête décalé, 0x40 premiers octets en FF)"),
    }
    let ir = true; // Noir/Blanc et Noir 2/Blanc 2 sont des cartes infrarouges

    // 2. Puce de save : ID JEDEC sans puis avec préfixe infrarouge
    let t = ps.mode(Mode::Spi)?;
    println!("Mode SPI : TEST → {}", hex(&t[..8]));
    let raw = ps.spi(&[0x9F], 3)?;
    println!("ID JEDEC sans préfixe     : {}  (valeur parasite attendue sur carte IR)", hex(&raw));
    let id3 = ps.spi(&[0x00, 0x9F], 3)?;
    let id4 = ps.spi(&[0x00, 0x9F], 4)?;
    println!("ID JEDEC avec préfixe 00  : {}  (4 octets : {})", hex(&id3), hex(&id4));
    let st = ps.spi(&[0x00, 0x05], 1)?;
    println!("Registre d'état (préfixé) : {}  (00 attendu au repos)", hex(&st));

    let plausible = id3 != [0, 0, 0] && id3 != [0xFF, 0xFF, 0xFF] && id3 != raw;
    if !ir || !plausible {
        println!("⚠️  L'ID avec préfixe ne ressemble pas à une vraie puce : pas de lecture de la save.");
        return Ok(());
    }

    // 3. Deux lectures complètes
    let mut reads = Vec::new();
    for n in 1..=2 {
        let t0 = Instant::now();
        let data = ps.read_save_ir(SAVE_LEN, 0x1000, |done| {
            if done % 0x10000 == 0 {
                print!("\rLecture {n} : {} Ko / 512", done / 1024);
                use std::io::Write;
                let _ = std::io::stdout().flush();
            }
        })?;
        println!("\rLecture {n} : 512 Ko en {:.1} s, SHA-256 {}", t0.elapsed().as_secs_f32(), sha(&data));
        reads.push(data);
    }
    println!(
        "{}",
        if reads[0] == reads[1] { "✅ Les deux lectures sont identiques" } else { "❌ Les deux lectures diffèrent" }
    );
    let blank = reads[0].iter().all(|&b| b == 0xFF) || reads[0].iter().all(|&b| b == 0);
    if blank {
        println!("⚠️  Save lue entièrement vide (FF ou 00) : la lecture ne passe sans doute pas.");
    }
    println!("  début de la save lue : {}", hex(&reads[0][..16]));

    if let Some(dir) = out {
        fs::create_dir_all(&dir)?;
        for (i, d) in reads.iter().enumerate() {
            let p = dir.join(format!("lecture-{}.sav", i + 1));
            fs::write(&p, d)?;
            println!("  écrite dans {}", p.display());
        }
    }

    // 4. Comparaison avec la save de référence
    if let Some(path) = compare {
        let refsave = fs::read(&path)?;
        println!("Référence : {} ({} octets), SHA-256 {}", path.display(), refsave.len(), sha(&refsave));
        println!("  début de la référence : {}", hex(&refsave[..16.min(refsave.len())]));
        if refsave == reads[0] {
            println!("✅ Identique à la référence, octet pour octet");
        } else {
            let diff = refsave.iter().zip(&reads[0]).filter(|(a, b)| a != b).count();
            println!("❌ Différente de la référence : {diff} octets diffèrent");
            // Décalage éventuel (octets de la phase de commande renvoyés en tête de réponse)
            for off in 1..=8 {
                if reads[0][off..off + 4096] == refsave[..4096] {
                    println!("  → la lecture semble décalée de {off} octet(s)");
                }
            }
        }
    }
    Ok(())
}
