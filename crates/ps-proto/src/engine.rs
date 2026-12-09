//! Machine à états des commandes (doc firmware, section 6.6).
//!
//! Le firmware appelle [`Engine::on_out`] à chaque rapport OUT reçu, et [`Engine::next_in`] chaque
//! fois que l'endpoint IN est libre. Tout le reste (ordre des octets, /CS, attentes) est décidé ici.
//!
//! Différences voulues avec le firmware Datel :
//! - SPI : après un premier octet `00` (cartes infrarouges), octet envoyé lentement puis pause de
//!   [`Engine::ir_delay_us`] (Datel enchaîne sans attendre, d'où l'échec sur Noir/Blanc) ;
//! - délais maximaux sur toutes les attentes (D0, WIP), avec compteur d'erreurs ;
//! - `0x16` et `0x17` renvoient leur réponse (Datel se bloque si elle n'est pas vide) ;
//! - commandes sur plusieurs rapports pour toutes les commandes de bus (Datel : 13, 14, 15, 30) ;
//! - un rapport OUT reçu pendant une réponse l'abandonne et démarre une nouvelle commande ;
//! - `99 N` refusé si N = 0 ou N > 32 (Datel accepte tout, et déborde de la flash) ;
//! - commande `0xE0` (informations, lecture seule) en plus ;
//! - commandes cartouche désactivables ([`Engine::bus_enabled`], firmware « bootstrap ») : elles
//!   sont alors consommées (y compris leurs rapports de suite) sans toucher au matériel ni répondre.
//!
//! Réponse à `0xE0` (un rapport) : `PSFW`, version du protocole, nombre d'attentes abandonnées
//! (u16 LE), octet d'état, puis 56 octets :
//! - sans argument : résumé rempli par [`Hw::info`], octet d'état = bit 0 : commandes cartouche
//!   actives ;
//! - avec une adresse (4 octets LE) : 56 octets de mémoire lus par [`Hw::read_mem`] si toute la
//!   plage est dans [`readable`] (octet d'état = 1), sinon des zéros (octet d'état = 0).

use crate::report::{Header, cmd};
use crate::{REPORT, Report};

/// Accès au matériel, fournis par le firmware (ou par un double en test).
pub trait Hw {
    /// Coupe la cartouche (PB8 = 1, broches en analogique).
    fn power_off(&mut self);
    /// Alimente la cartouche (PB8 = 0, /CS1 = /CS2 = 1, CLK = 1, D0–D7 en entrée).
    fn power_on(&mut self);
    /// /CS1 = 0.
    fn rom_select(&mut self);
    /// /CS1 = 1.
    fn rom_release(&mut self);
    /// D0–D7 en sortie, chaque octet : CLK = 0, ODR = octet, CLK = 1 ; puis D0–D7 en entrée.
    fn rom_write(&mut self, bytes: &[u8]);
    /// CLK = 0, lecture de D0–D7, CLK = 1.
    fn rom_read(&mut self) -> u8;
    /// `n` coups d'horloge (CLK = 0 puis 1), sans lecture.
    fn rom_pulses(&mut self, n: u8);
    /// CLK = 0, lecture de D0 ; tant que D0 = 0 : CLK = 1, CLK = 0, relecture ; puis CLK = 1.
    /// Faux si D0 est resté à 0 après `max_polls` lectures.
    fn rom_wait_d0(&mut self, max_polls: u32) -> bool;
    /// /CS2 = 0, MOSI (PA7) en sortie.
    fn spi_select(&mut self);
    /// MOSI en entrée, /CS2 = 1.
    fn spi_release(&mut self);
    /// Un octet en mode 0, MSB d'abord. `slow` : horloge réduite (≤ 1 MHz).
    fn spi_xfer(&mut self, out: u8, slow: bool) -> u8;
    /// Attente active.
    fn delay_us(&mut self, us: u32);
    /// Remplit les octets 8 à 63 de la réponse à `0xE0` sans argument (option bytes, identifiant
    /// du chargeur ST, cause du dernier reset…).
    fn info(&mut self, out: &mut [u8]);
    /// Lit `out.len()` octets à `addr`. N'est appelée que si [`readable`] l'autorise.
    fn read_mem(&mut self, addr: u32, out: &mut [u8]);
}

/// Zones lisibles par `0xE0` : flash (32 Ko), puis mémoire système (chargeur ST, UID) et option
/// bytes. Que de la mémoire : aucun registre de périphérique, dont la lecture pourrait avoir un
/// effet.
pub const READABLE: [(u32, u32); 2] = [(0x0800_0000, 0x0800_8000), (0x1FFF_C400, 0x1FFF_F810)];

/// Vrai si `len` octets à partir de `addr` sont tous dans une seule zone de [`READABLE`].
pub fn readable(addr: u32, len: u32) -> bool {
    let Some(end) = addr.checked_add(len) else { return false };
    READABLE.iter().any(|&(lo, hi)| lo <= addr && end <= hi)
}

/// Ce que le firmware doit faire après un rapport OUT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    None,
    /// `0x08` / `0x09` : couper le pull-up USB puis redémarrer.
    Reboot,
    /// `99 N` validé : lancer la mise à jour de N Ko (voir [`crate::update`]).
    Update(u8),
}

/// Pause après un premier octet SPI `00`, en µs (à régler sur la carte, ~60 µs).
pub const IR_DELAY_US: u32 = 60;
/// Lectures maximales de D0 avant abandon (~0,5 s à ~2 MHz).
pub const D0_MAX_POLLS: u32 = 1_000_000;
/// Octets `FF` maximaux en attente de WIP (~4 s à ~2 MHz).
pub const WIP_MAX_POLLS: u32 = 1_000_000;
/// Taille d'un bloc de `0x30`.
pub const CTR_BLOCK: u16 = 0x200;
/// Taille maximale d'une mise à jour, en Ko (flash de 32 Ko).
pub const MAX_UPDATE_KB: u8 = 32;
/// Début de la réponse à `0xE0`.
pub const INFO_MAGIC: [u8; 4] = *b"PSFW";
/// Version du protocole de ce firmware (octet 4 de la réponse à `0xE0`).
pub const PROTO_VERSION: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bus {
    Rom,
    Spi,
}

fn bus_of(c: u8) -> Option<Bus> {
    match c {
        cmd::NTR | cmd::CTR | cmd::CTR_BLOCKS => Some(Bus::Rom),
        cmd::SPI | cmd::SPI_WAIT | cmd::SPI_17 => Some(Bus::Spi),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Idle,
    /// Octets de commande encore attendus dans les rapports suivants.
    Command { c: u8, sent: u16, left: u16, resp: u16 },
    /// Réponse en cours ; `block` = octets envoyés depuis la dernière attente D0 (`0x30`).
    Response { c: u8, left: u16, block: u16 },
    /// Un rapport `App` à envoyer.
    Test,
    /// Un rapport d'informations à envoyer (résumé, ou mémoire à une adresse).
    Info(Option<u32>),
    /// Commande cartouche désactivée : octets de suite encore à ignorer.
    Skip { left: u16 },
}

pub struct Engine {
    state: State,
    /// Commandes cartouche actives (faux dans le firmware « bootstrap »).
    pub bus_enabled: bool,
    /// Pause après un premier octet SPI `00`, en µs.
    pub ir_delay_us: u32,
    /// Attentes (D0, WIP) abandonnées depuis la mise sous tension.
    pub timeouts: u16,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    pub const fn new() -> Self {
        Self { state: State::Idle, bus_enabled: true, ir_delay_us: IR_DELAY_US, timeouts: 0 }
    }

    /// Vrai si aucune commande ni réponse n'est en cours.
    pub fn idle(&self) -> bool {
        self.state == State::Idle
    }

    /// Traite un rapport OUT de 64 octets.
    pub fn on_out(&mut self, r: &Report, hw: &mut impl Hw) -> Action {
        // Suite d'une commande sur plusieurs rapports : 64 octets bruts, même s'ils commencent
        // par un code (comme Datel).
        if let State::Command { c, sent, left, resp } = self.state {
            let n = (left as usize).min(REPORT);
            self.send_bytes(c, sent, &r[..n], hw);
            self.after_bytes(c, sent + n as u16, left - n as u16, resp, hw);
            return Action::None;
        }
        if let State::Skip { left } = self.state {
            let left = left - (left as usize).min(REPORT) as u16;
            self.state = if left == 0 { State::Idle } else { State::Skip { left } };
            return Action::None;
        }
        // Rapport reçu pendant une réponse : l'hôte l'a abandonnée. On relâche le bus.
        self.abort(hw);

        let h = Header::parse(r);
        match h.cmd {
            cmd::TEST => self.state = State::Test,
            cmd::REBOOT_A | cmd::REBOOT_B => return Action::Reboot,
            cmd::POWER_OFF => hw.power_off(),
            cmd::POWER_ON_ROM | cmd::POWER_ON_SPI | cmd::POWER_ON_20 => hw.power_on(),
            cmd::UPDATE => {
                let n = r[1];
                if (1..=MAX_UPDATE_KB).contains(&n) {
                    return Action::Update(n);
                }
            }
            cmd::INFO => {
                let a = h.first_bytes(r);
                self.state = State::Info(match a {
                    [a0, a1, a2, a3, ..] => Some(u32::from_le_bytes([*a0, *a1, *a2, *a3])),
                    _ => None,
                });
            }
            c => {
                if bus_of(c).is_some() && !self.bus_enabled {
                    let left = h.cmd_len - h.first_bytes(r).len() as u16;
                    if left > 0 {
                        self.state = State::Skip { left };
                    }
                } else if let Some(bus) = bus_of(c) {
                    match bus {
                        Bus::Rom => hw.rom_select(),
                        Bus::Spi => hw.spi_select(),
                    }
                    let first = h.first_bytes(r);
                    self.send_bytes(c, 0, first, hw);
                    let n = first.len() as u16;
                    self.after_bytes(c, n, h.cmd_len - n, h.resp_len, hw);
                }
                // Autres codes : ignorés, comme chez Datel.
            }
        }
        Action::None
    }

    /// Prépare le prochain rapport IN. Faux s'il n'y a rien à envoyer.
    pub fn next_in(&mut self, hw: &mut impl Hw, out: &mut Report) -> bool {
        match self.state {
            State::Test => {
                *out = [0; REPORT];
                out[..3].copy_from_slice(b"App");
                self.state = State::Idle;
                true
            }
            State::Info(addr) => {
                *out = [0; REPORT];
                out[..4].copy_from_slice(&INFO_MAGIC);
                out[4] = PROTO_VERSION;
                out[5..7].copy_from_slice(&self.timeouts.to_le_bytes());
                match addr {
                    None => {
                        out[7] = self.bus_enabled as u8;
                        hw.info(&mut out[8..]);
                    }
                    Some(a) if readable(a, (REPORT - 8) as u32) => {
                        out[7] = 1;
                        hw.read_mem(a, &mut out[8..]);
                    }
                    Some(_) => {}
                }
                self.state = State::Idle;
                true
            }
            State::Response { c, left, mut block } => {
                *out = [0; REPORT];
                let n = (left as usize).min(REPORT);
                if c == cmd::CTR_BLOCKS && block == CTR_BLOCK {
                    hw.rom_pulses(4);
                    self.wait_d0(hw);
                    block = 0;
                }
                match bus_of(c) {
                    Some(Bus::Rom) => out[..n].iter_mut().for_each(|b| *b = hw.rom_read()),
                    _ => out[..n].iter_mut().for_each(|b| *b = hw.spi_xfer(0xFF, false)),
                }
                let left = left - n as u16;
                // Datel compte 64 par rapport, même le dernier. Seul `0x30` s'en sert (et le remet
                // à zéro tous les 0x200) : ailleurs, le compter déborderait au-delà de 65 472.
                if c == cmd::CTR_BLOCKS {
                    block += REPORT as u16;
                }
                if left == 0 {
                    if c == cmd::CTR_BLOCKS && block == CTR_BLOCK {
                        hw.rom_pulses(4);
                    }
                    self.release(c, hw);
                    self.state = State::Idle;
                } else {
                    self.state = State::Response { c, left, block };
                }
                true
            }
            State::Idle | State::Command { .. } | State::Skip { .. } => false,
        }
    }

    fn send_bytes(&mut self, c: u8, sent: u16, bytes: &[u8], hw: &mut impl Hw) {
        match bus_of(c) {
            Some(Bus::Rom) => {
                if !bytes.is_empty() {
                    hw.rom_write(bytes);
                }
            }
            _ => {
                for (i, &b) in bytes.iter().enumerate() {
                    let ir_prefix = sent == 0 && i == 0 && b == 0x00;
                    hw.spi_xfer(b, ir_prefix);
                    if ir_prefix {
                        hw.delay_us(self.ir_delay_us);
                    }
                }
            }
        }
    }

    fn after_bytes(&mut self, c: u8, sent: u16, left: u16, resp: u16, hw: &mut impl Hw) {
        if left > 0 {
            self.state = State::Command { c, sent, left, resp };
            return;
        }
        match c {
            cmd::CTR | cmd::CTR_BLOCKS => {
                // Datel 0x08000E20 : un coup d'horloge complet, puis l'attente (CLK = 0, lecture).
                hw.rom_pulses(1);
                self.wait_d0(hw);
            }
            cmd::SPI_WAIT => {
                let mut ok = false;
                for _ in 0..WIP_MAX_POLLS {
                    if hw.spi_xfer(0xFF, false) & 1 == 0 {
                        ok = true;
                        break;
                    }
                }
                if !ok {
                    self.timeouts = self.timeouts.saturating_add(1);
                }
            }
            _ => {}
        }
        if resp == 0 {
            self.release(c, hw);
            self.state = State::Idle;
        } else {
            self.state = State::Response { c, left: resp, block: 0 };
        }
    }

    fn wait_d0(&mut self, hw: &mut impl Hw) {
        if !hw.rom_wait_d0(D0_MAX_POLLS) {
            self.timeouts = self.timeouts.saturating_add(1);
        }
    }

    fn release(&mut self, c: u8, hw: &mut impl Hw) {
        match bus_of(c) {
            Some(Bus::Rom) => hw.rom_release(),
            Some(Bus::Spi) => hw.spi_release(),
            None => {}
        }
    }

    fn abort(&mut self, hw: &mut impl Hw) {
        if let State::Response { c, .. } | State::Command { c, .. } = self.state {
            self.release(c, hw);
        }
        self.state = State::Idle;
    }
}

#[cfg(test)]
mod tests;
