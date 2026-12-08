//! Lecture rapide `0B` rembourrée sur 0x0–0x300, 60 essais, comparée au backup (lecture seule).
//!
//! cargo run --example fastprobe -- <reference.sav>

use powersaves::{padded_cmd, Mode, PowerSaves};
use std::collections::HashMap;

fn main() {
    let r = std::fs::read(std::env::args().nth(1).expect("référence")).expect("référence");
    let want = &r[..0x300];
    let mut ps = PowerSaves::open().expect("PowerSaves");
    ps.mode(Mode::Spi).expect("mode");
    for pad in [1usize, 2, 3, 4, 5, 6] {
        let c = padded_cmd(pad, 0x0B, &[0, 0, 0, 0xFF]);
        let mut seen: HashMap<String, u32> = HashMap::new();
        let mut ok = 0;
        let mut shifted = 0;
        for _ in 0..60 {
            let x = ps.spi(&c, 0x300).expect("spi");
            if x == want {
                ok += 1
            } else if (1..8).any(|k| x[k..k + 0x100] == want[..0x100] || want[k..k + 0x100] == x[..0x100]) {
                shifted += 1
            }
            *seen.entry(format!("{:02X?}", &x[..8])).or_default() += 1;
        }
        let mut v: Vec<_> = seen.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        println!("pad {pad} : {ok}/60 exactes, {shifted} décalées d'octets ; {:?}", &v[..3.min(v.len())]);
    }
}
