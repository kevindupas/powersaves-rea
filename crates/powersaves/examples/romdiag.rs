//! Read-only diagnostic of ROM mode: chip ID and raw header content.
use powersaves::{Cmd, Mode, PowerSaves};
fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ") }
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut ps = PowerSaves::open()?;
    for attempt in 1..=2 {
        let t = ps.mode(Mode::Rom)?;
        println!("[{attempt}] TEST: {}", hex(&t[..16]));
        let g = ps.request(Cmd::Ntr, &[0x9F, 0, 0, 0, 0, 0, 0, 0], 0x2000)?;
        println!("[{attempt}] dummy 0x2000: non-FF = {}", g.iter().filter(|&&b| b != 0xFF).count());
        let id = ps.request(Cmd::Ntr, &[0x90, 0, 0, 0, 0, 0, 0, 0], 4)?;
        println!("[{attempt}] ROM chip ID: {}", hex(&id));
        let h = ps.request(Cmd::Ntr, &[0; 8], 0x1000)?;
        let nz: Vec<usize> = h.iter().enumerate().filter(|(_, b)| **b != 0xFF).map(|(i, _)| i).collect();
        println!("[{attempt}] header 0x1000: {} non-FF bytes, first: {:?}", nz.len(), &nz[..nz.len().min(10)]);
        println!("[{attempt}] 65..129: {}", hex(&h[65..129]));
        println!("[{attempt}] ascii: {}", h[65..129].iter().map(|&b| if b.is_ascii_graphic() { b as char } else { '.' }).collect::<String>());
        let id2 = ps.request(Cmd::Ntr, &[0x90, 0, 0, 0, 0, 0, 0, 0], 4)?;
        println!("[{attempt}] ROM chip ID (after): {}", hex(&id2));
    }
    Ok(())
}
