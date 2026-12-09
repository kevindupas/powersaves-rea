use super::*;

/// Simule une suite de démarrages : renvoie le compteur et la suite de chaque échec.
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
fn marque() {
    assert_eq!(stored([MAGIC, 2]), Some(2));
    assert_eq!(stored([0, 2]), None);
    assert_eq!(stored([0xFFFF_FFFF, 0xFFFF_FFFF]), None);
}

#[test]
fn coupure_et_rechargement_remettent_a_zero() {
    for f in [rst::POR, rst::OBL, rst::POR | rst::IWDG, rst::OBL | rst::IWDG] {
        let n = start_count(f, false, || panic!("RAM lue après {f:#x}"));
        assert_eq!(n, 0, "{f:#x}");
    }
    // POR + IWDG : l'échec repart de zéro.
    let mut s = Some(2);
    assert_eq!(boot(&mut s, rst::POR | rst::IWDG, false), (1, Some(Next::Restart)));
}

#[test]
fn parite_ram_jamais_lue() {
    for f in [0, rst::IWDG, 1 << 2 /* reset logiciel */] {
        assert_eq!(start_count(f, true, || panic!("RAM lue avec parité")), 0);
    }
    // Compteur bloqué à 1 : jamais de filet automatique, jamais de lecture.
    let mut s = Some(0);
    for _ in 0..10 {
        assert_eq!(boot(&mut s, rst::IWDG, true), (1, Some(Next::Restart)));
    }
    assert!(ram_parity_on(0));
    assert!(!ram_parity_on(1 << 14));
}

#[test]
fn marque_absente_vaut_zero() {
    assert_eq!(start_count(0, false, || None), 0);
}

#[test]
fn chien_de_garde_compte_filet_au_troisieme() {
    let mut s = None;
    assert_eq!(boot(&mut s, rst::POR, false), (0, None));
    assert_eq!(boot(&mut s, rst::IWDG, false), (1, Some(Next::Restart)));
    assert_eq!(boot(&mut s, rst::IWDG, false), (2, Some(Next::Restart)));
    assert_eq!(boot(&mut s, rst::IWDG, false), (3, Some(Next::Net)));
    // Reset logiciel (sans drapeau compté) : le compteur est conservé.
    assert_eq!(boot(&mut s, 0, false), (3, None));
}

#[test]
fn record_sature() {
    assert_eq!(record(0), (1, Next::Restart));
    assert_eq!(record(1), (2, Next::Restart));
    assert_eq!(record(2), (3, Next::Net));
    assert_eq!(record(u32::MAX), (u32::MAX, Next::Net));
}

#[test]
fn filet_autorise() {
    // OBR : RDPRT bits 2:1. Niveau 0 = 00, niveau 1 = 01 (ou 10), niveau 2 = 11.
    assert!(net_allowed(0b000, 0xA1));
    assert!(net_allowed(0b010, 0xA1));
    assert!(net_allowed(0b100, 0xA1));
    assert!(!net_allowed(0b110, 0xA1), "niveau 2 : chargeur ST désactivé");
    assert!(!net_allowed(0b111 | 0xFFFF_0000, 0xA1));
    for id in [0x00, 0xA0, 0xA2, 0xFF, 0x10] {
        assert!(!net_allowed(0, id), "identifiant {id:#x}");
    }
}

#[test]
fn surveillance_ok() {
    let mut w = Watch::new();
    assert_eq!(w.step(0, 0, false), None);
    assert_eq!(w.step(500, 1, false), None);
    assert_eq!(w.step(800, 2, true), Some(Outcome::Ok));
    assert!(w.done());
    assert_eq!(w.step(20_000, 5, false), None);
}

#[test]
fn sans_hote_on_attend_toujours() {
    let mut w = Watch::new();
    for t in (0..10_000_000).step_by(1000) {
        assert_eq!(w.step(t, 0, false), None);
    }
    assert!(!w.done());
}

#[test]
fn fenetre_depuis_le_premier_reset() {
    let mut w = Watch::new();
    assert_eq!(w.step(30_000, 0, false), None);
    assert_eq!(w.step(30_001, 1, false), None);
    assert_eq!(w.step(35_000, 2, false), None);
    assert_eq!(w.step(40_000, 3, false), None);
    assert_eq!(w.step(40_001, 3, false), Some(Outcome::Failed));
    assert_eq!(w.step(50_000, 3, true), None);
}

#[test]
fn fenetre_et_debordement_du_temps() {
    let mut w = Watch::new();
    let t0 = u32::MAX - 100;
    assert_eq!(w.step(t0, 1, false), None);
    assert_eq!(w.step(t0.wrapping_add(9_999), 2, false), None);
    assert_eq!(w.step(t0.wrapping_add(10_000), 2, false), Some(Outcome::Failed));
}

#[test]
fn configure_au_dernier_moment() {
    let mut w = Watch::new();
    w.step(0, 1, false);
    assert_eq!(w.step(10_000, 2, true), Some(Outcome::Ok));
}

#[test]
fn faute() {
    assert!(fault_counts(false));
    assert!(!fault_counts(true));
}

#[test]
fn un_seul_reset_jamais_d_echec() {
    // Hôte qui refuse l'appareil (USBGuard, VM) ou le met en veille : un reset puis plus rien.
    let mut w = Watch::new();
    for t in (0..10_000_000).step_by(1000) {
        assert_eq!(w.step(t, 1, false), None);
    }
    assert!(!w.done());
}

#[test]
fn second_reset_tardif() {
    // Le second reset arrive après l'échéance : échec dès qu'il est vu.
    let mut w = Watch::new();
    assert_eq!(w.step(0, 1, false), None);
    assert_eq!(w.step(60_000, 1, false), None);
    assert_eq!(w.step(60_001, 2, false), Some(Outcome::Failed));
}
