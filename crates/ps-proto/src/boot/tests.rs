use super::*;

/// Simulates a sequence of boots: returns the counter and what follows each failure.
fn boot(state: &mut Option<u32>, flags: u32, parity: bool) -> (u32, Option<Next>) {
    let mut n = start_count(flags, parity, || *state);
    let mut next = None;
    if start_failed(flags) {
        let (m, x) = record(n);
        n = m;
        next = Some(x);
    }
    *state = Some(n);
    (n, next)
}

#[test]
fn magic() {
    assert_eq!(stored([MAGIC, 2]), Some(2));
    assert_eq!(stored([0, 2]), None);
    assert_eq!(stored([0xFFFF_FFFF, 0xFFFF_FFFF]), None);
}

#[test]
fn power_loss_and_reload_reset_to_zero() {
    for f in [rst::POR, rst::OBL, rst::POR | rst::IWDG, rst::OBL | rst::IWDG] {
        let n = start_count(f, false, || panic!("RAM read after {f:#x}"));
        assert_eq!(n, 0, "{f:#x}");
    }
    // POR + IWDG: the failure count restarts from zero.
    let mut s = Some(2);
    assert_eq!(boot(&mut s, rst::POR | rst::IWDG, false), (1, Some(Next::Restart)));
}

#[test]
fn ram_never_read_with_parity() {
    for f in [0, rst::IWDG, 1 << 2 /* software reset */] {
        assert_eq!(start_count(f, true, || panic!("RAM read with parity")), 0);
    }
    // Counter stuck at 1: never an automatic safety net, never a read.
    let mut s = Some(0);
    for _ in 0..10 {
        assert_eq!(boot(&mut s, rst::IWDG, true), (1, Some(Next::Restart)));
    }
    assert!(ram_parity_on(0));
    assert!(!ram_parity_on(1 << 14));
}

#[test]
fn missing_magic_means_zero() {
    assert_eq!(start_count(0, false, || None), 0);
}

#[test]
fn watchdog_counts_safety_net_on_third() {
    let mut s = None;
    assert_eq!(boot(&mut s, rst::POR, false), (0, None));
    assert_eq!(boot(&mut s, rst::IWDG, false), (1, Some(Next::Restart)));
    assert_eq!(boot(&mut s, rst::IWDG, false), (2, Some(Next::Restart)));
    assert_eq!(boot(&mut s, rst::IWDG, false), (3, Some(Next::Net)));
    // Software reset (no counted flag): the counter is kept.
    assert_eq!(boot(&mut s, 0, false), (3, None));
}

#[test]
fn record_saturates() {
    assert_eq!(record(0), (1, Next::Restart));
    assert_eq!(record(1), (2, Next::Restart));
    assert_eq!(record(2), (3, Next::Net));
    assert_eq!(record(u32::MAX), (u32::MAX, Next::Net));
}

#[test]
fn safety_net_allowed() {
    // OBR: RDPRT bits 2:1. Level 0 = 00, level 1 = 01 (or 10), level 2 = 11.
    assert!(net_allowed(0b000, 0xA1));
    assert!(net_allowed(0b010, 0xA1));
    assert!(net_allowed(0b100, 0xA1));
    assert!(!net_allowed(0b110, 0xA1), "level 2: ST bootloader disabled");
    assert!(!net_allowed(0b111 | 0xFFFF_0000, 0xA1));
    for id in [0x00, 0xA0, 0xA2, 0xFF, 0x10] {
        assert!(!net_allowed(0, id), "ID {id:#x}");
    }
}

#[test]
fn watch_ok() {
    let mut w = Watch::new();
    assert_eq!(w.step(0, 0, false), None);
    assert_eq!(w.step(500, 1, false), None);
    assert_eq!(w.step(800, 2, true), Some(Outcome::Ok));
    assert!(w.done());
    assert_eq!(w.step(20_000, 5, false), None);
}

#[test]
fn without_host_wait_forever() {
    let mut w = Watch::new();
    for t in (0..10_000_000).step_by(1000) {
        assert_eq!(w.step(t, 0, false), None);
    }
    assert!(!w.done());
}

#[test]
fn window_from_first_reset() {
    let mut w = Watch::new();
    assert_eq!(w.step(30_000, 0, false), None);
    assert_eq!(w.step(30_001, 1, false), None);
    assert_eq!(w.step(35_000, 2, false), None);
    assert_eq!(w.step(40_000, 3, false), None);
    assert_eq!(w.step(40_001, 3, false), Some(Outcome::Failed));
    assert_eq!(w.step(50_000, 3, true), None);
}

#[test]
fn window_and_time_overflow() {
    let mut w = Watch::new();
    let t0 = u32::MAX - 100;
    assert_eq!(w.step(t0, 1, false), None);
    assert_eq!(w.step(t0.wrapping_add(9_999), 2, false), None);
    assert_eq!(w.step(t0.wrapping_add(10_000), 2, false), Some(Outcome::Failed));
}

#[test]
fn configured_at_the_last_moment() {
    let mut w = Watch::new();
    w.step(0, 1, false);
    assert_eq!(w.step(10_000, 2, true), Some(Outcome::Ok));
}

#[test]
fn fault() {
    assert!(fault_counts(false));
    assert!(!fault_counts(true));
}

#[test]
fn single_reset_never_a_failure() {
    // Host that rejects the device (USBGuard, VM) or suspends it: one reset, then nothing.
    let mut w = Watch::new();
    for t in (0..10_000_000).step_by(1000) {
        assert_eq!(w.step(t, 1, false), None);
    }
    assert!(!w.done());
}

#[test]
fn late_second_reset() {
    // The second reset arrives after the deadline: failure as soon as it is seen.
    let mut w = Watch::new();
    assert_eq!(w.step(0, 1, false), None);
    assert_eq!(w.step(60_000, 1, false), None);
    assert_eq!(w.step(60_001, 2, false), Some(Outcome::Failed));
}
