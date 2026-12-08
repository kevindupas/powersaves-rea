//! Test minimal, lecture seule : ID JEDEC (0x9F) et registre d'état (0x05) de la puce de save,
//! sans préfixe. Rien d'autre n'est envoyé à la puce.
use powersaves::{Cmd, Mode, PowerSaves};
fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ") }
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut ps = PowerSaves::open()?;
    let _ = ps.mode(Mode::Rom)?;
    let rom = ps.request(Cmd::Ntr, &[0x90, 0, 0, 0, 0, 0, 0, 0], 4)?;
    println!("ID puce ROM        : {}", hex(&rom));
    ps.mode(Mode::Spi)?;
    for i in 1..=2 {
        println!("[{i}] ID JEDEC (9F)  : {}", hex(&ps.spi(&[0x9F], 3)?));
        println!("[{i}] état (05)      : {}", hex(&ps.spi(&[0x05], 1)?));
    }
    Ok(())
}
