//! Full save read of an infrared card (Black/White) using padding, read-only.
//!
//! The PowerSaves does not honor the IR chip's delay after the `00` prefix: we insert `FF` bytes
//! and about one read in 25 arrives aligned, in full; the others are noise.
//! Fast read `0B` (never a shifted `06`). Two phases:
//! - A: right after `lock_writes`, commands without a `06` window (write windows are harmless
//!   there: the FLASH has not received Write Enable);
//! - B: commands without a write window (a `06` window is harmless there).
//!
//! The library itself rejects any command that would break this order.
//! Each segment overlaps its neighbors. It is validated once seen twice and identical, over the
//! overlap, to the already validated neighbors (anchoring); with no known neighbor, by a clear
//! majority. A wrongly received address sometimes reads another real area of the save: anchoring
//! rules it out. Successive rounds (re-locking) until all overlaps agree. Noise (00…, 7F FF…) is
//! never kept.
//!
//! cargo run --release --example irsave -- --out <directory> [--compare <reference.sav>]

use powersaves::{bit_windows_safe, padded_cmd, wren_window, write_windows, Error, Mode, PowerSaves};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fs, path::PathBuf, time::Instant};

const LEN: usize = 0x80000;
const SEG: usize = 0x6000;
const PADS: [usize; 2] = [3, 5];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    A,
    B,
}

fn cmd(pad: usize, a: usize) -> Vec<u8> {
    padded_cmd(pad, 0x0B, &[(a >> 16) as u8, (a >> 8) as u8, a as u8, 0xFF])
}

/// Phase in which the start address can be read (with both paddings), or none.
fn phase_of(a: usize) -> Option<Phase> {
    let c: Vec<Vec<u8>> = PADS.iter().map(|&p| cmd(p, a)).collect();
    if c.iter().all(|c| bit_windows_safe(c)) {
        Some(Phase::A) // safe everywhere: filed under A (lock intact)
    } else if c.iter().all(|c| !wren_window(c)) {
        Some(Phase::A)
    } else if c.iter().all(|c| !write_windows(c)) {
        Some(Phase::B)
    } else {
        None
    }
}

/// Minimum overlap between neighboring segments.
const OVERLAP: usize = 0x100;

/// Segments `(start, end, phase)` covering the whole save, each overlapping the previous one
/// by at least [`OVERLAP`] bytes.
fn plan() -> Vec<(usize, usize, Phase)> {
    let mut segs = Vec::new();
    let mut x = 0;
    while x < LEN {
        let (lo, hi) = if x == 0 { (0, 0) } else { (x + OVERLAP - SEG, x - OVERLAP) };
        let (s, ph) = (lo..=hi)
            .rev()
            .find_map(|s| phase_of(s).map(|p| (s, p)))
            .unwrap_or_else(|| panic!("no possible start for {x:#x}"));
        let e = (s + SEG).min(LEN);
        segs.push((s, e, ph));
        x = e;
    }
    segs
}

fn distinct(b: &[u8]) -> usize {
    let mut seen = [false; 256];
    b.iter().for_each(|&x| seen[x as usize] = true);
    seen.iter().filter(|&&x| x).count()
}

fn sha(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn main() {
    let mut out: Option<PathBuf> = None;
    let mut compare: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--out" => out = args.next().map(PathBuf::from),
            "--compare" => compare = args.next().map(PathBuf::from),
            _ => {}
        }
    }
    let reference = compare.as_ref().map(|p| fs::read(p).expect("reference"));
    let segs = plan();
    let na = segs.iter().filter(|s| s.2 == Phase::A).count();
    println!("Plan: {} segments ({na} in phase A, {} in phase B)", segs.len(), segs.len() - na);

    let mut ps = PowerSaves::open().expect("PowerSaves");
    let t0 = Instant::now();
    let mut total = 0usize;
    // Validated data per segment, and whether it was anchored on a neighbor.
    let mut got: Vec<Option<(Vec<u8>, bool)>> = vec![None; segs.len()];
    for round in 1..=6 {
        ps.lock_writes().expect("write lock");
        println!("Round {round}: writes locked ({} × 04)", powersaves::WRDI_BURST);
        // Phase A first (lock closed), then B; each by increasing address.
        let mut order: Vec<usize> = (0..segs.len()).collect();
        order.sort_by_key(|&k| (segs[k].2 == Phase::B, k));
        for k in order {
            if got[k].is_some() {
                continue;
            }
            let (s, e, ph) = segs[k];
            // Already validated neighbors that overlap this segment: (absolute start, data).
            let anchors: Vec<(usize, Vec<u8>)> = (0..segs.len())
                .filter(|&j| j != k)
                .filter_map(|j| {
                    let (sj, ej, _) = segs[j];
                    let (d, _) = got[j].as_ref()?;
                    let (lo, hi) = (s.max(sj), e.min(ej));
                    (lo < hi).then(|| (lo, d[lo - sj..hi - sj].to_vec()))
                })
                .collect();
            let anchored = anchors.iter().any(|(_, d)| d.len() >= OVERLAP && distinct(d) >= 8);
            let mut seen: HashMap<Vec<u8>, u32> = HashMap::new();
            let mut i = 0usize;
            let data = loop {
                i += 1;
                total += 1;
                match ps.spi(&cmd(PADS[i % 2], s), e - s) {
                    Ok(r) => {
                        let uniform_ff = r.iter().all(|&b| b == 0xFF);
                        let fits = anchors.iter().all(|(lo, d)| r[lo - s..lo - s + d.len()] == d[..]);
                        if fits && (distinct(&r) >= 16 || uniform_ff) {
                            let c = {
                                let c = seen.entry(r.clone()).or_default();
                                *c += 1;
                                *c
                            };
                            let second = seen.iter().filter(|(x, _)| **x != r).map(|(_, &v)| v).max().unwrap_or(0);
                            let ok = if anchored {
                                c >= 2
                            } else {
                                c >= if uniform_ff { 4 } else { 3 } && c >= 2 * second
                            };
                            if ok {
                                break Some(r);
                            }
                        }
                    }
                    Err(Error::Forbidden(m)) => {
                        // Phase A after a command with a 06 window: lock again in the next round.
                        eprintln!("  segment {s:#x} deferred to the next round ({m})");
                        break None;
                    }
                    Err(err) => {
                        eprintln!("  ({err}, resetting)");
                        let _ = ps.mode(Mode::Spi);
                    }
                }
                if i >= 2000 {
                    eprintln!("  segment {s:#x}: nothing valid in 2000 attempts, deferred to the next round");
                    break None;
                }
            };
            let Some(data) = data else { continue };
            let diag = reference
                .as_ref()
                .map(|r| match data.iter().zip(&r[s..e]).position(|(a, b)| a != b) {
                    None => "= backup".to_string(),
                    Some(p) => format!("≠ backup at {:#x}", s + p),
                })
                .unwrap_or_default();
            println!(
                "[{:2}/{}] {ph:?} {s:#07x}–{e:#07x}: {i:4} attempts, {} {diag}  ({:.0} s, lock {})",
                k + 1,
                segs.len(),
                if anchored { "anchored" } else { "majority" },
                t0.elapsed().as_secs_f32(),
                if ps.write_locked() { "closed" } else { "open" }
            );
            got[k] = Some((data, anchored));
        }
        // Overlaps: on disagreement, discard the unanchored segment (or both).
        let mut drop = vec![false; segs.len()];
        for k in 1..segs.len() {
            let (Some((a, aa)), Some((b, ba))) = (&got[k - 1], &got[k]) else { continue };
            let (sa, ea, _) = segs[k - 1];
            let (sb, _, _) = segs[k];
            if ea > sb && a[sb - sa..] != b[..ea - sb] {
                eprintln!("  disagreement between {sa:#x} and {sb:#x}");
                match (aa, ba) {
                    (true, false) => drop[k] = true,
                    (false, true) => drop[k - 1] = true,
                    _ => {
                        drop[k] = true;
                        drop[k - 1] = true
                    }
                }
            }
        }
        for (k, d) in drop.iter().enumerate() {
            if *d {
                got[k] = None;
            }
        }
        if got.iter().all(|g| g.is_some()) {
            break;
        }
    }
    assert!(got.iter().all(|g| g.is_some()), "save incomplete after 6 rounds");
    let mut save = vec![0u8; LEN];
    for (k, g) in got.iter().enumerate() {
        let (s, e, _) = segs[k];
        save[s..e].copy_from_slice(&g.as_ref().unwrap().0);
    }
    println!("Read in {:.0} s, {total} reads. SHA-256 {}", t0.elapsed().as_secs_f32(), sha(&save));
    if let Some(dir) = out {
        fs::create_dir_all(&dir).expect("directory");
        let p = dir.join("irsave.sav");
        fs::write(&p, &save).expect("write");
        println!("  {}", p.display());
    }
    if let Some(r) = reference {
        println!("{}", if r == save { "✅ Identical to the Checkpoint backup" } else { "❌ Different from the Checkpoint backup" });
    }
}
