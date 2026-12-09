//! Firmware de la PowerSaves : informations, dumps, mise à jour.
//!
//! ```text
//! cargo run --example psfw -- info                 # lecture seule
//! cargo run --example psfw -- dump-system          # lecture seule : chargeur ST (firmware open source)
//! cargo run --example psfw -- dump-flash           # lecture seule : flash (firmware open source)
//! cargo run --example psfw -- check  image.bin     # contrôle l'image, sans rien envoyer
//! cargo run --example psfw -- flash  image.bin --sha <sha256> [--retour-datel fw.bin]
//!                                                 # EFFACE ET RÉÉCRIT la flash, après confirmation
//! ```
//!
//! `--sha` : SHA-256 complet attendu de l'image (noté après `emu/check.sh` et `psfw check`).
//! `--retour-datel` : obligatoire pour remplacer le firmware Datel, l'image Datel v1.55 réextraite
//! (doc firmware §2), copiée dans `backups/powersaves/` pour pouvoir revenir en arrière.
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
        ["flash", path, "--sha", sha] => flash(path, sha, None),
        ["flash", path, "--sha", sha, "--retour-datel", datel] => flash(path, sha, Some(datel)),
        ["reprendre", path, "--sha", sha, "--depuis", from] => resume(path, sha, from),
        _ => {
            eprintln!(
                "usage : psfw info | dump-system | dump-flash | check <image> \
                 | flash <image> --sha <sha256> [--retour-datel <fw.bin>] \
                 | reprendre <image> --sha <sha256> --depuis <n° du 1er paquet à envoyer>"
            );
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
    // Toujours `backups/powersaves` à la racine du dépôt, quel que soit le dossier courant.
    let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../backups/powersaves"));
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
    println!(
        "  sceau : {}",
        if img.sealed() {
            "OK"
        } else if img.is_datel_v155() {
            "aucun (firmware Datel v1.55, normal)"
        } else {
            "ABSENT OU FAUX : envoi refusé (prendre l'image produite par emu/check.sh)"
        }
    );
    Ok(img)
}

/// Réponse de l'utilisateur sur une ligne.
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

/// Pendant l'envoi : Ctrl-C, Ctrl-\, Ctrl-Z, SIGTERM et la fermeture du terminal (SIGHUP) ignorés, veille
/// du Mac empêchée (`caffeinate`). L'affichage de la progression ne peut pas faire échouer l'envoi
/// (erreurs d'écriture ignorées, terminal fermé compris). Le
/// chargeur Datel attend les paquets sans délai maximal : une interruption le laisserait avec
/// une flash à moitié écrite.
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
            eprintln!("(caffeinate indisponible : garder le Mac éveillé)");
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
        return Err(format!("SHA-256 de l'image différent de --sha {sha} : rien n'est envoyé").into());
    }
    println!();
    println!("Avant de continuer :");
    println!("  1. retire la cartouche de la PowerSaves ;");
    println!("  2. ferme tout ce qui pourrait lui parler (appli, autre terminal, outil d'inventaire USB) ;");
    println!("  3. débranche puis rebranche la PowerSaves, en direct sur le Mac ;");
    println!("  4. Mac sur secteur.");
    ask("Entrée quand c'est fait > ")?;
    // Exclusif : plus personne d'autre ne peut parler à la PowerSaves pendant la mise à jour.
    let mut ps = PowerSaves::open_exclusive()?;
    let fw = ps.firmware()?;
    show(&fw);
    match &fw {
        Firmware::Datel => {
            let Some(back) = datel_back else {
                return Err("remplacer le firmware Datel demande --retour-datel <fw.bin> (image Datel v1.55 réextraite)".into());
            };
            let back = Image::parse(&std::fs::read(back)?)?;
            if !back.is_datel_v155() {
                return Err(format!("--retour-datel : SHA-256 {} au lieu de {}", back.sha256_hex(), firmware::DATEL_V155_SHA256).into());
            }
            let p = out_path("datel-v155")?;
            std::fs::write(&p, &back.bytes()[..back.raw_len()])?;
            println!("Image Datel de retour copiée : {}", p.display());
            println!();
            println!("ATTENTION : le chargeur Datel écrit dans l'ordre, sans filet ni délai maximal. Si l'envoi");
            println!("(moins d'une seconde) est interrompu, la PowerSaves ne démarre plus : récupération");
            println!("seulement par le chargeur ST. Ne pas débrancher, ne rien lancer d'autre pendant l'envoi.");
        }
        Firmware::Ours(_) => {
            println!("Sauvegarde de la flash actuelle avant effacement (deux lectures comparées)…");
            let a = ps.read_memory(0x0800_0000, 0x8000, progress(0x8000))?;
            let b = ps.read_memory(0x0800_0000, 0x8000, progress(0x8000))?;
            if a != b {
                return Err("les deux lectures de la flash diffèrent : rien n'est envoyé".into());
            }
            let p = out_path("flash-avant-maj")?;
            std::fs::write(&p, &a)?;
            println!("  {}", p.display());
        }
    }
    println!();
    println!("Toute la flash de la PowerSaves va être EFFACÉE puis réécrite avec cette image.");
    println!("Pour confirmer, tape exactement : {}", img.confirmation_phrase());
    let line = ask("> ")?;
    let confirm = Confirm::from_typed(&line, &img, Some(sha))?;

    let total = img.bytes().len() / 64;
    let shield = Shield::up();
    let sent = firmware::flash(&mut ps, &img, confirm, &fw, |i, n| {
        // Jamais print! ici : il panique si le terminal a été fermé, en plein envoi.
        let mut out = std::io::stdout();
        let _ = write!(out, "\r  envoi {i}/{n} paquets");
        if i == total {
            let _ = writeln!(out);
        }
        let _ = out.flush();
    });
    if let Err(e) = sent {
        let _ = writeln!(std::io::stdout());
        if fw == Firmware::Datel {
            let mut err = std::io::stderr();
            let _ = writeln!(err, "L'ENVOI A ÉCHOUÉ EN COURS ROUTE DEPUIS LE FIRMWARE DATEL : {e}");
            let _ = writeln!(err, "Ne débranche pas la PowerSaves et ne relance rien. Note ce message, et on regarde");
            let _ = writeln!(err, "ensemble (la flash peut être à moitié écrite ; récupération : doc firmware §7.4).");
            drop(shield);
            std::process::exit(3);
        }
        return Err(e.into());
    }
    drop(shield);
    drop(ps);
    finish(&img)
}

/// Après un envoi complet : réouverture, puis vérification du firmware qui tourne.
fn finish(img: &Image) -> R<()> {
    println!("Envoyé. Attente du redémarrage…");
    let (mut ps, gone) = firmware::reopen(Duration::from_secs(15))?;
    if !gone {
        println!("(débranchement non vu : on vérifie quel firmware tourne)");
    }
    let fw = firmware::verify(&mut ps, img, progress(img.bytes().len()))?;
    show(&fw);
    match fw {
        Firmware::Ours(_) => println!("OK : flash relue, identique à l'image."),
        Firmware::Datel => println!("OK : firmware Datel de retour, TEST répond « App » (pas de relecture possible)."),
    }
    Ok(())
}

/// Reprise d'un envoi depuis Datel interrompu (doc firmware §7.6) : la PowerSaves n'a pas été
/// débranchée, le chargeur Datel attend encore la suite. Rien d'autre que les paquets restants
/// n'est envoyé (pas de TEST : il serait écrit en flash comme un paquet de données).
fn resume(path: &str, sha: &str, from: &str) -> R<()> {
    let img = check(path)?;
    if !sha.trim().eq_ignore_ascii_case(&img.sha256_hex()) {
        return Err(format!("SHA-256 de l'image différent de --sha {sha} : rien n'est envoyé").into());
    }
    let from: usize = from.parse().map_err(|_| format!("--depuis {from} : nombre attendu"))?;
    let total = img.bytes().len() / 64;
    if !(10..=total).contains(&from) {
        return Err(format!("--depuis {from} : doit être entre 10 et {total}").into());
    }
    println!();
    println!("Reprise de l'envoi depuis le chargeur Datel : paquets {from} à {total} seulement.");
    println!("À n'utiliser que si l'envoi précédent s'est arrêté après le paquet {} ET que la", from - 1);
    println!("PowerSaves n'a PAS été débranchée depuis. Ne pas la débrancher maintenant.");
    println!("Pour confirmer, tape exactement : {}", img.confirmation_phrase());
    let line = ask("> ")?;
    let confirm = Confirm::from_typed(&line, &img, Some(sha))?;
    // Ouverture seule : rien n'est envoyé à l'appareil avant les paquets.
    let mut ps = PowerSaves::open_exclusive()?;
    let shield = Shield::up();
    let sent = firmware::resume_datel(&mut ps, &img, confirm, from, |i, n| {
        let mut out = std::io::stdout();
        let _ = write!(out, "\r  envoi {i}/{n} paquets");
        if i == n {
            let _ = writeln!(out);
        }
        let _ = out.flush();
    });
    match sent {
        Ok(retries) => {
            if retries > 0 {
                println!("({retries} renvoi(s) de paquet refusé par l'USB)");
            }
        }
        Err(e) => {
            let mut err = std::io::stderr();
            let _ = writeln!(err);
            let _ = writeln!(err, "LA REPRISE A ÉCHOUÉ : {e}");
            let _ = writeln!(err, "Ne débranche pas la PowerSaves et ne relance rien. Note ce message.");
            drop(shield);
            std::process::exit(3);
        }
    }
    drop(shield);
    drop(ps);
    finish(&img)
}
