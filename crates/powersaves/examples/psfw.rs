//! Firmware de la PowerSaves : informations, dumps, mise à jour.
//!
//! ```text
//! cargo run --example psfw -- info                 # lecture seule
//! cargo run --example psfw -- dump-system          # lecture seule : chargeur ST (firmware open source)
//! cargo run --example psfw -- dump-flash           # lecture seule : flash (firmware open source)
//! cargo run --example psfw -- check  image.bin     # contrôle l'image, sans rien envoyer
//! cargo run --example psfw -- flash  image.bin     # EFFACE ET RÉÉCRIT la flash, après confirmation
//! ```
//!
//! Les dumps vont dans `backups/powersaves/` (ignoré par git : la mémoire système contient le
//! chargeur ST, propriétaire).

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
        ["flash", path] => flash(path),
        _ => {
            eprintln!("usage : psfw info | dump-system | dump-flash | check <image> | flash <image>");
            std::process::exit(2);
        }
    };
    if let Err(e) = r {
        eprintln!("ERREUR : {e}");
        std::process::exit(1);
    }
}

fn show(fw: &Firmware) {
    match fw {
        Firmware::Datel => println!("Firmware : Datel (pas de 0xE0, pas de filet de secours)"),
        Firmware::Ours(i) => show_info(i),
    }
}

fn show_info(i: &Info) {
    println!("Firmware : open source, type {} version {:#06x}, protocole {}", i.kind, i.version, i.proto);
    println!("  commandes cartouche : {}", if i.bus_enabled { "actives" } else { "désactivées (bootstrap)" });
    println!("  protection en lecture : niveau {} (OBR {:#010x}, WRPR {:#010x})", i.rdp_level(), i.obr, i.wrpr);
    println!("  parité RAM : {}", if i.ram_parity_on() { "ACTIVE (filet automatique hors service)" } else { "inactive" });
    println!("  chargeur ST : identifiant {:#04x}, filet {}", i.bootloader_id, if i.net_allowed() { "autorisé" } else { "désactivé" });
    println!("  dernier reset : {:#04x}, échecs de démarrage mémorisés : {}", i.reset_flags, i.failures);
    println!("  puce : IDCODE {:#010x}, UID {}", i.idcode, hex(&i.uid));
    println!("  attentes cartouche abandonnées : {}", i.timeouts);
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
    let dir = PathBuf::from("backups/powersaves");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{name}-{t}.bin")))
}

fn progress(total: usize) -> impl FnMut(usize) {
    move |n| {
        print!("\r  {n}/{total} octets");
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
    println!("Écrit : {} ({} octets)", p.display(), data.len());
    Ok(())
}

fn check(path: &str) -> R<Image> {
    let raw = std::fs::read(path)?;
    let img = Image::parse(&raw)?;
    println!("Image : {path}");
    println!("  {} octets, N = {} Ko ({} paquets de 64 octets)", img.raw_len(), img.kb(), img.bytes().len() / 64);
    println!("  SHA-256 : {}", img.sha256_hex());
    println!("  vecteurs : OK");
    Ok(img)
}

fn flash(path: &str) -> R<()> {
    let img = check(path)?;
    let mut ps = PowerSaves::open()?;
    let fw = ps.firmware()?;
    show(&fw);
    match &fw {
        Firmware::Datel => {
            println!();
            println!("ATTENTION : le firmware Datel écrit dans l'ordre, sans filet. Si le transfert est");
            println!("coupé, la PowerSaves ne démarre plus : récupération seulement par le chargeur ST.");
            println!("Ne pas débrancher, ne pas mettre le Mac en veille pendant l'envoi.");
        }
        Firmware::Ours(_) => {
            println!("Sauvegarde de la flash actuelle avant effacement…");
            let cur = ps.read_memory(0x0800_0000, 0x8000, progress(0x8000))?;
            let p = out_path("flash-avant-maj")?;
            std::fs::write(&p, &cur)?;
            println!("  {}", p.display());
        }
    }
    println!();
    println!("Toute la flash de la PowerSaves va être EFFACÉE puis réécrite avec cette image.");
    println!("Pour confirmer, tape exactement : {}", img.confirmation_phrase());
    print!("> ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let confirm = Confirm::from_typed(&line, &img)?;

    let total = img.bytes().len() / 64;
    firmware::flash(&mut ps, &img, &confirm, |i, n| {
        print!("\r  envoi {i}/{n} paquets");
        let _ = std::io::stdout().flush();
        if i == total {
            println!();
        }
    })?;
    drop(ps);
    println!("Envoyé. Attente du redémarrage…");
    let mut ps = firmware::reopen(Duration::from_secs(15))?;
    let fw = firmware::verify(&mut ps, &img, progress(img.bytes().len()))?;
    show(&fw);
    match fw {
        Firmware::Ours(_) => println!("OK : flash relue, identique à l'image."),
        Firmware::Datel => println!("OK : TEST répond « App » (firmware Datel : pas de relecture possible)."),
    }
    Ok(())
}
