use super::*;
use crate::report::build;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Ev {
    PowerOff,
    PowerOn,
    RomSel,
    RomRel,
    RomWrite(Vec<u8>),
    RomRead,
    Pulses(u8),
    WaitD0,
    SpiSel,
    SpiRel,
    Xfer(u8, bool),
    Delay(u32),
    Info,
    ReadMem(u32, usize),
}

/// Double du matériel : journalise chaque appel.
struct Mock {
    log: Vec<Ev>,
    /// Résultat des attentes D0.
    d0_ok: bool,
    /// Réponses successives de la puce SPI (ensuite 0xA5).
    miso: Vec<u8>,
    rom_next: u8,
}

impl Mock {
    fn new() -> Self {
        Self { log: vec![], d0_ok: true, miso: vec![], rom_next: 0 }
    }
    fn take(&mut self) -> Vec<Ev> {
        std::mem::take(&mut self.log)
    }
}

impl Hw for Mock {
    fn power_off(&mut self) {
        self.log.push(Ev::PowerOff)
    }
    fn power_on(&mut self) {
        self.log.push(Ev::PowerOn)
    }
    fn rom_select(&mut self) {
        self.log.push(Ev::RomSel)
    }
    fn rom_release(&mut self) {
        self.log.push(Ev::RomRel)
    }
    fn rom_write(&mut self, bytes: &[u8]) {
        self.log.push(Ev::RomWrite(bytes.to_vec()))
    }
    fn rom_read(&mut self) -> u8 {
        self.log.push(Ev::RomRead);
        self.rom_next = self.rom_next.wrapping_add(1);
        self.rom_next
    }
    fn rom_pulses(&mut self, n: u8) {
        self.log.push(Ev::Pulses(n))
    }
    fn rom_wait_d0(&mut self, max_polls: u32) -> bool {
        assert_eq!(max_polls, D0_MAX_POLLS);
        self.log.push(Ev::WaitD0);
        self.d0_ok
    }
    fn spi_select(&mut self) {
        self.log.push(Ev::SpiSel)
    }
    fn spi_release(&mut self) {
        self.log.push(Ev::SpiRel)
    }
    fn spi_xfer(&mut self, out: u8, slow: bool) -> u8 {
        self.log.push(Ev::Xfer(out, slow));
        if self.miso.is_empty() { 0xA5 } else { self.miso.remove(0) }
    }
    fn delay_us(&mut self, us: u32) {
        self.log.push(Ev::Delay(us))
    }
    fn info(&mut self, out: &mut [u8]) {
        assert_eq!(out.len(), 56);
        self.log.push(Ev::Info);
        out[0] = 0xA1;
    }
    fn read_mem(&mut self, addr: u32, out: &mut [u8]) {
        self.log.push(Ev::ReadMem(addr, out.len()));
        out.iter_mut().enumerate().for_each(|(i, b)| *b = i as u8 ^ 0x5A);
    }
}

/// Envoie une commande et récupère tous les rapports IN produits.
fn run(e: &mut Engine, hw: &mut Mock, r: &Report) -> (Action, Vec<Report>) {
    let a = e.on_out(r, hw);
    let mut ins = vec![];
    let mut buf = [0u8; 64];
    while e.next_in(hw, &mut buf) {
        ins.push(buf);
    }
    (a, ins)
}

fn reads(n: usize) -> Vec<Ev> {
    vec![Ev::RomRead; n]
}

fn ff(n: usize) -> Vec<Ev> {
    vec![Ev::Xfer(0xFF, false); n]
}

#[test]
fn test_renvoie_app_sur_un_rapport() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    let (a, ins) = run(&mut e, &mut hw, &build(cmd::TEST, &[], 0x40));
    assert_eq!(a, Action::None);
    assert_eq!(ins.len(), 1);
    assert_eq!(&ins[0][..3], b"App");
    assert!(ins[0][3..].iter().all(|&b| b == 0));
    assert!(hw.log.is_empty());
    assert!(e.idle());
}

#[test]
fn test_repond_meme_avec_longueur_nulle() {
    // Datel envoie toujours son rapport « App ».
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    let (_, ins) = run(&mut e, &mut hw, &build(cmd::TEST, &[], 0));
    assert_eq!(ins.len(), 1);
}

#[test]
fn info_en_lecture_seule() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    e.timeouts = 0x0102;
    let (_, ins) = run(&mut e, &mut hw, &build(cmd::INFO, &[], 0x40));
    assert_eq!(ins.len(), 1);
    assert_eq!(&ins[0][..8], &[b'P', b'S', b'F', b'W', PROTO_VERSION, 0x02, 0x01, 1]);
    assert_eq!(ins[0][8], 0xA1);
    assert_eq!(hw.log, vec![Ev::Info]);
}

#[test]
fn alimentation() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    for c in [cmd::POWER_ON_ROM, cmd::POWER_ON_SPI, cmd::POWER_ON_20] {
        let (a, ins) = run(&mut e, &mut hw, &build(c, &[], 0));
        assert_eq!((a, ins.len()), (Action::None, 0));
        assert_eq!(hw.take(), vec![Ev::PowerOn]);
    }
    run(&mut e, &mut hw, &build(cmd::POWER_OFF, &[], 0));
    assert_eq!(hw.take(), vec![Ev::PowerOff]);
}

#[test]
fn sequence_mode_rom_de_crates_powersaves() {
    // PowerSaves::mode(Mode::Rom) : 10, 11, puis 02 avec 0x40 octets de réponse.
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    assert!(run(&mut e, &mut hw, &build(0x10, &[], 0)).1.is_empty());
    assert!(run(&mut e, &mut hw, &build(0x11, &[], 0)).1.is_empty());
    let (_, ins) = run(&mut e, &mut hw, &build(0x02, &[], 0x40));
    assert_eq!(&ins[0][..3], b"App");
    assert_eq!(hw.log, vec![Ev::PowerOff, Ev::PowerOn]);
}

#[test]
fn redemarrage() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    assert_eq!(e.on_out(&build(0x08, &[], 0), &mut hw), Action::Reboot);
    assert_eq!(e.on_out(&build(0x09, &[], 0), &mut hw), Action::Reboot);
    assert!(hw.log.is_empty());
}

#[test]
fn mise_a_jour_bornee_a_32_ko() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    let mut r = [0u8; 64];
    r[0] = 0x99;
    for (n, want) in [
        (11, Action::Update(11)),
        (1, Action::Update(1)),
        (32, Action::Update(32)),
        (0, Action::None),
        (33, Action::None),
        (0x44, Action::None), // « 99 44 46 55 » de l'ancienne doc : N = 68, débordement chez Datel
        (0xFF, Action::None),
    ] {
        r[1] = n;
        assert_eq!(e.on_out(&r, &mut hw), want, "N = {n}");
        assert!(e.idle());
    }
    assert!(hw.log.is_empty());
}

#[test]
fn codes_inconnus_ignores() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    for c in [0x00, 0x01, 0x04, 0x06, 0x18, 0x31, 0x98, 0xFF] {
        let (a, ins) = run(&mut e, &mut hw, &build(c, &[1, 2, 3], 0x40));
        assert_eq!((a, ins.len()), (Action::None, 0), "code {c:#04X}");
    }
    assert!(hw.log.is_empty());
}

#[test]
fn ntr_sans_attente() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    let (_, ins) = run(&mut e, &mut hw, &build(cmd::NTR, &[0; 8], 0x200));
    assert_eq!(ins.len(), 8);
    let mut want = vec![Ev::RomSel, Ev::RomWrite(vec![0; 8])];
    want.extend(reads(0x200));
    want.push(Ev::RomRel);
    assert_eq!(hw.log, want);
    // Octets lus dans l'ordre, sans trou.
    let all: Vec<u8> = ins.concat();
    assert!(all.iter().enumerate().all(|(i, &b)| b == (i as u8).wrapping_add(1)));
    assert!(e.idle());
}

#[test]
fn ntr_sans_reponse_relache_tout_de_suite() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    let (_, ins) = run(&mut e, &mut hw, &build(cmd::NTR, &[0x9F, 0, 0, 0, 0, 0, 0, 0], 0));
    assert!(ins.is_empty());
    assert_eq!(hw.log, vec![Ev::RomSel, Ev::RomWrite(vec![0x9F, 0, 0, 0, 0, 0, 0, 0]), Ev::RomRel]);
}

#[test]
fn dernier_rapport_complete_par_des_zeros() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    let (_, ins) = run(&mut e, &mut hw, &build(cmd::NTR, &[0; 8], 70));
    assert_eq!(ins.len(), 2);
    assert_eq!(hw.log.iter().filter(|e| **e == Ev::RomRead).count(), 70);
    assert!(ins[1][6..].iter().all(|&b| b == 0));
}

#[test]
fn ctr_un_coup_d_horloge_puis_attente_d0() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    run(&mut e, &mut hw, &build(cmd::CTR, &[0xB7, 0, 0, 0, 0, 0, 0, 0], 4));
    let mut want = vec![Ev::RomSel, Ev::RomWrite(vec![0xB7, 0, 0, 0, 0, 0, 0, 0]), Ev::Pulses(1), Ev::WaitD0];
    want.extend(reads(4));
    want.push(Ev::RomRel);
    assert_eq!(hw.log, want);
    assert_eq!(e.timeouts, 0);
}

#[test]
fn attente_d0_abandonnee_comptee() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    hw.d0_ok = false;
    let (_, ins) = run(&mut e, &mut hw, &build(cmd::CTR, &[0; 8], 4));
    assert_eq!(ins.len(), 1, "la réponse part quand même : l'hôte ne reste pas bloqué");
    assert_eq!(e.timeouts, 1);
    assert!(e.idle());
}

#[test]
fn ctr_par_blocs_de_0x200() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    let (_, ins) = run(&mut e, &mut hw, &build(cmd::CTR_BLOCKS, &[0; 8], 0x400));
    assert_eq!(ins.len(), 16);
    let mut want = vec![Ev::RomSel, Ev::RomWrite(vec![0; 8]), Ev::Pulses(1), Ev::WaitD0];
    want.extend(reads(0x200));
    want.extend([Ev::Pulses(4), Ev::WaitD0]);
    want.extend(reads(0x200));
    // Fin pile sur une frontière de bloc : 4 coups d'horloge avant de relâcher /CS1 (Datel).
    want.extend([Ev::Pulses(4), Ev::RomRel]);
    assert_eq!(hw.log, want);
}

#[test]
fn ctr_par_blocs_fin_hors_frontiere() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    run(&mut e, &mut hw, &build(cmd::CTR_BLOCKS, &[0; 8], 0x210));
    let mut want = vec![Ev::RomSel, Ev::RomWrite(vec![0; 8]), Ev::Pulses(1), Ev::WaitD0];
    want.extend(reads(0x200));
    want.extend([Ev::Pulses(4), Ev::WaitD0]);
    want.extend(reads(0x10));
    want.push(Ev::RomRel);
    assert_eq!(hw.log, want);
}

#[test]
fn spi_carte_infrarouge_pause_apres_00() {
    // PowerSaves::read_save_ir : [00, 03, a2, a1, a0].
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    let (_, ins) = run(&mut e, &mut hw, &build(cmd::SPI, &[0x00, 0x03, 0x00, 0x10, 0x00], 0x80));
    assert_eq!(ins.len(), 2);
    let mut want = vec![
        Ev::SpiSel,
        Ev::Xfer(0x00, true),
        Ev::Delay(IR_DELAY_US),
        Ev::Xfer(0x03, false),
        Ev::Xfer(0x00, false),
        Ev::Xfer(0x10, false),
        Ev::Xfer(0x00, false),
    ];
    want.extend(ff(0x80));
    want.push(Ev::SpiRel);
    assert_eq!(hw.log, want);
    assert!(ins.concat().iter().all(|&b| b == 0xA5));
}

#[test]
fn spi_sans_prefixe_00_pas_de_pause() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    run(&mut e, &mut hw, &build(cmd::SPI, &[0x03, 0x00, 0x00], 1));
    assert_eq!(
        hw.log,
        vec![
            Ev::SpiSel,
            Ev::Xfer(0x03, false),
            Ev::Xfer(0x00, false),
            Ev::Xfer(0x00, false),
            Ev::Xfer(0xFF, false),
            Ev::SpiRel
        ]
    );
}

#[test]
fn spi_17_identique_a_15() {
    let (mut a, mut b) = (Mock::new(), Mock::new());
    let p = [0x00, 0x9F];
    let (_, ia) = run(&mut Engine::new(), &mut a, &build(0x15, &p, 3));
    let (_, ib) = run(&mut Engine::new(), &mut b, &build(0x17, &p, 3));
    assert_eq!(a.log, b.log);
    assert_eq!(ia, ib);
}

#[test]
fn spi_16_attend_wip_puis_repond() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    hw.miso = vec![0x00, 0x03, 0x01, 0x00, 0x42];
    // 0x00 : réponse à l'octet de commande ; puis WIP = 1, 1, 0 ; puis la réponse.
    let (_, ins) = run(&mut e, &mut hw, &build(cmd::SPI_WAIT, &[0x05], 1));
    assert_eq!(
        hw.log,
        vec![
            Ev::SpiSel,
            Ev::Xfer(0x05, false),
            Ev::Xfer(0xFF, false),
            Ev::Xfer(0xFF, false),
            Ev::Xfer(0xFF, false),
            Ev::Xfer(0xFF, false),
            Ev::SpiRel
        ]
    );
    assert_eq!(ins.len(), 1, "Datel resterait bloqué ici");
    assert_eq!(ins[0][0], 0x42);
    assert_eq!(e.timeouts, 0);
}

#[test]
fn spi_16_wip_jamais_libere() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    // MISO à 0xA5 : bit 0 toujours à 1.
    run(&mut e, &mut hw, &build(cmd::SPI_WAIT, &[0x05], 0));
    assert_eq!(e.timeouts, 1);
    assert_eq!(hw.log.len(), 3 + WIP_MAX_POLLS as usize);
    assert_eq!(hw.log.last(), Some(&Ev::SpiRel));
}

#[test]
fn commande_sur_plusieurs_rapports() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    let payload: Vec<u8> = (0..100u8).map(|i| i.wrapping_mul(7)).collect();
    let first = build(cmd::NTR, &payload, 4);
    assert_eq!(e.on_out(&first, &mut hw), Action::None);
    let mut buf = [0u8; 64];
    assert!(!e.next_in(&mut hw, &mut buf), "rien tant que la commande n'est pas complète");
    // Suite brute, qui commence par 0x99 : c'est de la donnée, pas une mise à jour.
    let mut cont = [0xEEu8; 64];
    cont[..41].copy_from_slice(&payload[59..]);
    cont[0] = 0x99;
    let mut want_tail = payload[59..].to_vec();
    want_tail[0] = 0x99;
    assert_eq!(e.on_out(&cont, &mut hw), Action::None);
    assert!(e.next_in(&mut hw, &mut buf));
    assert_eq!(
        hw.log[..3],
        [Ev::RomSel, Ev::RomWrite(payload[..59].to_vec()), Ev::RomWrite(want_tail)]
    );
}

#[test]
fn commande_spi_sur_plusieurs_rapports_sans_pause_au_milieu() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    let payload = vec![0u8; 70];
    e.on_out(&build(cmd::SPI, &payload, 0), &mut hw);
    e.on_out(&[0u8; 64], &mut hw);
    let delays = hw.log.iter().filter(|e| matches!(e, Ev::Delay(_))).count();
    let slow = hw.log.iter().filter(|e| matches!(e, Ev::Xfer(_, true))).count();
    assert_eq!((delays, slow), (1, 1), "pause seulement après le tout premier octet");
    assert_eq!(hw.log.iter().filter(|e| matches!(e, Ev::Xfer(..))).count(), 70);
    assert_eq!(hw.log.last(), Some(&Ev::SpiRel));
    assert!(e.idle());
}

#[test]
fn commande_de_exactement_59_octets_en_un_rapport() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    e.on_out(&build(cmd::NTR, &[1; 59], 0), &mut hw);
    assert!(e.idle());
    assert_eq!(hw.log, vec![Ev::RomSel, Ev::RomWrite(vec![1; 59]), Ev::RomRel]);
}

#[test]
fn rapport_pendant_une_reponse_l_abandonne() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    e.on_out(&build(cmd::SPI, &[0x03, 0, 0, 0], 0x100), &mut hw);
    let mut buf = [0u8; 64];
    assert!(e.next_in(&mut hw, &mut buf));
    hw.take();
    // L'hôte abandonne et envoie TEST : /CS2 relâché, puis TEST traité normalement.
    let (_, ins) = run(&mut e, &mut hw, &build(cmd::TEST, &[], 0x40));
    assert_eq!(hw.log, vec![Ev::SpiRel]);
    assert_eq!(&ins[0][..3], b"App");
}

#[test]
fn longueur_de_commande_nulle() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    let (_, ins) = run(&mut e, &mut hw, &build(cmd::SPI, &[], 2));
    assert_eq!(ins.len(), 1);
    assert_eq!(hw.log, vec![Ev::SpiSel, Ev::Xfer(0xFF, false), Ev::Xfer(0xFF, false), Ev::SpiRel]);
}

#[test]
fn reponse_maximale_sans_debordement() {
    // Toutes les commandes de bus, pas seulement 0x30 (revue : `block` débordait en 0x13).
    for c in [cmd::NTR, cmd::CTR, cmd::CTR_BLOCKS, cmd::SPI, cmd::SPI_WAIT, cmd::SPI_17] {
        let (mut e, mut hw) = (Engine::new(), Mock::new());
        hw.miso = vec![0xA5, 0x00]; // pour 0x16 : WIP libéré au premier octet FF
        let (_, ins) = run(&mut e, &mut hw, &build(c, &[0; 8], 0xFFFF));
        assert_eq!(ins.len(), 1024, "code {c:#04X}");
        assert!(e.idle());
    }
}

#[test]
fn spi_16_avec_prefixe_infrarouge() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    hw.miso = vec![0xFF, 0xFF, 0x01, 0x00];
    run(&mut e, &mut hw, &build(cmd::SPI_WAIT, &[0x00, 0x05], 0));
    assert_eq!(
        hw.log,
        vec![
            Ev::SpiSel,
            Ev::Xfer(0x00, true),
            Ev::Delay(IR_DELAY_US),
            Ev::Xfer(0x05, false),
            Ev::Xfer(0xFF, false),
            Ev::Xfer(0xFF, false),
            Ev::SpiRel
        ]
    );
}

#[test]
fn ctr_par_blocs_longueurs_quelconques() {
    // Modèle direct du gestionnaire IN de Datel (0x080008EE) : après chaque rapport, compteur
    // += 64 ; reste nul => (compteur = 0x200 ? 4 coups) puis /CS1 ; sinon compteur = 0x200 =>
    // 4 coups + attente D0, compteur = 0.
    fn datel(resp: u32) -> Vec<Ev> {
        let mut v = vec![Ev::RomSel, Ev::RomWrite(vec![0; 8]), Ev::Pulses(1), Ev::WaitD0];
        let (mut left, mut count) = (resp, 0u32);
        v.extend(reads(left.min(64) as usize));
        loop {
            left -= left.min(64);
            count += 64;
            if left == 0 {
                if count == 0x200 {
                    v.push(Ev::Pulses(4));
                }
                v.push(Ev::RomRel);
                return v;
            }
            if count == 0x200 {
                v.extend([Ev::Pulses(4), Ev::WaitD0]);
                count = 0;
            }
            v.extend(reads(left.min(64) as usize));
        }
    }
    for resp in [1u16, 63, 64, 65, 0x1FF, 0x200, 0x201, 0x23F, 0x3C1, 0x400, 0x1000, 0x1234] {
        let (mut e, mut hw) = (Engine::new(), Mock::new());
        run(&mut e, &mut hw, &build(cmd::CTR_BLOCKS, &[0; 8], resp));
        assert_eq!(hw.log, datel(resp as u32), "réponse de {resp:#X} octets");
    }
}

#[test]
fn info_lecture_memoire_autorisee() {
    for addr in [0x0800_0000u32, 0x0800_7FC8, 0x1FFF_C400, 0x1FFF_F6A6, 0x1FFF_F7D8] {
        let (mut e, mut hw) = (Engine::new(), Mock::new());
        let (_, ins) = run(&mut e, &mut hw, &build(cmd::INFO, &addr.to_le_bytes(), 0x40));
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0][7], 1, "{addr:#X}");
        assert_eq!(hw.log, vec![Ev::ReadMem(addr, 56)]);
        assert_eq!(ins[0][8], 0x5A);
    }
}

#[test]
fn info_lecture_memoire_refusee() {
    for addr in [
        0x0800_7FC9u32, // déborde de la flash de 1 octet
        0x1FFF_C3FF,    // avant la mémoire système
        0x1FFF_F7D9,    // déborde des option bytes
        0x4002_1000,    // RCC : registre de périphérique
        0x4000_5C00,    // USB
        0x2000_0000,    // RAM
        0xFFFF_FFF0,    // débordement de l'addition
        0x0000_0000,    // alias de la flash : refusé aussi
    ] {
        let (mut e, mut hw) = (Engine::new(), Mock::new());
        let (_, ins) = run(&mut e, &mut hw, &build(cmd::INFO, &addr.to_le_bytes(), 0x40));
        assert_eq!(ins.len(), 1);
        assert_eq!(ins[0][7], 0, "{addr:#X}");
        assert!(ins[0][8..].iter().all(|&b| b == 0));
        assert!(hw.log.is_empty(), "{addr:#X} : aucun accès");
    }
}

#[test]
fn info_adresse_incomplete_donne_le_resume() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    run(&mut e, &mut hw, &build(cmd::INFO, &[1, 2, 3], 0x40));
    assert_eq!(hw.log, vec![Ev::Info]);
}

#[test]
fn bootstrap_commandes_cartouche_ignorees() {
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    e.bus_enabled = false;
    for c in [cmd::NTR, cmd::CTR, cmd::CTR_BLOCKS, cmd::SPI, cmd::SPI_WAIT, cmd::SPI_17] {
        let (a, ins) = run(&mut e, &mut hw, &build(c, &[0x00, 0x03, 0, 0, 0], 0x200));
        assert_eq!((a, ins.len()), (Action::None, 0));
        assert!(e.idle());
    }
    assert!(hw.log.is_empty());
    let (_, ins) = run(&mut e, &mut hw, &build(cmd::INFO, &[], 0x40));
    assert_eq!(ins[0][7], 0, "bit 0 : commandes cartouche inactives");
}

#[test]
fn bootstrap_suite_de_commande_jamais_prise_pour_99() {
    // Commande de 200 octets : 59 + 64 + 64 + 13. Les rapports de suite commencent par 99 20 :
    // ils doivent être avalés, pas pris pour une mise à jour.
    let (mut e, mut hw) = (Engine::new(), Mock::new());
    e.bus_enabled = false;
    let first = build(cmd::SPI, &[0u8; 200], 0x40);
    assert_eq!(e.on_out(&first, &mut hw), Action::None);
    let mut cont = [0u8; 64];
    cont[0] = 0x99;
    cont[1] = 0x20;
    for _ in 0..3 {
        assert_eq!(e.on_out(&cont, &mut hw), Action::None);
    }
    assert!(e.idle());
    // Le rapport suivant est bien une nouvelle commande.
    assert_eq!(e.on_out(&cont, &mut hw), Action::Update(0x20));
    assert!(hw.log.is_empty());
}
