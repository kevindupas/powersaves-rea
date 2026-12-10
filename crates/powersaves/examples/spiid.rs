//! Minimal read-only test: JEDEC ID (0x9F) and status register (0x05) of the save chip,
//! without prefix. Nothing else is sent to the chip.
use powersaves::{Cmd, Mode, PowerSaves};
fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ") }
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut ps = PowerSaves::open()?;
    let _ = ps.mode(Mode::Rom)?;
    let rom = ps.request(Cmd::Ntr, &[0x90, 0, 0, 0, 0, 0, 0, 0], 4)?;
    println!("ROM chip ID:       {}", hex(&rom));
    ps.mode(Mode::Spi)?;
    for i in 1..=2 {
        println!("[{i}] JEDEC ID (9F): {}", hex(&ps.spi(&[0x9F], 3)?));
        println!("[{i}] status (05):   {}", hex(&ps.spi(&[0x05], 1)?));
    }
    Ok(())
}
