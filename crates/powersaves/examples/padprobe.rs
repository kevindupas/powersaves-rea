//! Expérience « rembourrage » (lecture seule) : `[00, FF × n, 9F]` pour n = 0 à 48.
//! Si la puce IR jette les octets reçus pendant son délai après `00`, un n donne le vrai ID JEDEC.
//!
//! cargo run --example padprobe

use powersaves::{MAX_PADDING, Mode, PowerSaves};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ")
}

fn main() {
    if let Err(e) = run() {
        eprintln!("\n❌ {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut ps = PowerSaves::open()?;
    let t = ps.mode(Mode::Spi)?;
    println!("Mode SPI : TEST → {}", hex(&t[..8]));
    let bare = ps.spi(&[0x9F], 3)?;
    println!("Référence sans préfixe : {}", hex(&bare));
    for n in 0..=MAX_PADDING {
        let cmd = [vec![0x00], vec![0xFF; n], vec![0x9F]].concat();
        let a = ps.spi(&cmd, 4)?;
        let b = ps.spi(&cmd, 4)?;
        let id = &a[..3];
        let plausible = id != [0, 0, 0] && id != [0xFF; 3] && id != &bare[..];
        println!(
            "n = {n:2} : {}  {}{}",
            hex(&a),
            if a == b { "stable" } else { "instable" },
            if plausible { "  ← candidat" } else { "" }
        );
    }
    Ok(())
}
