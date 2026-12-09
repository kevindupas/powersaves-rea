//! Suivi des démarrages ratés et filet de secours, en logique pure (doc firmware §7.4).
//!
//! Le firmware lit le matériel (drapeaux de reset, option bytes, identifiant du chargeur ST,
//! horloge) et applique les décisions prises ici.
//!
//! Démarrage raté : reset du chien de garde, faute (HardFault, panique, NMI) avant que l'USB soit
//! configuré, horloge HSI48 absente, ou « l'hôte a réessayé (au moins 2 resets de bus USB) sans
//! jamais configurer » 10 s après le premier reset. Au 3e échec d'affilée, on efface la page 0 et on recharge les option bytes : le
//! chargeur ST (DFU USB) prend la main. Le compteur vit dans une RAM non initialisée : il survit
//! aux resets, pas à la coupure.

#[cfg(test)]
mod tests;

/// Délai entre le premier reset de bus USB et la configuration attendue.
pub const WINDOW_MS: u32 = 10_000;
/// Resets de bus avant de conclure à un échec : un hôte qui n'aime pas nos descripteurs réessaie ;
/// un hôte qui refuse l'appareil par politique (USBGuard, VM, KVM) ou qui le met en veille n'en
/// fait qu'un. Ce dernier cas ne doit jamais déclencher le filet sur un firmware sain.
pub const MIN_RESETS: u32 = 2;
/// Échecs d'affilée avant le filet.
pub const MAX_FAILURES: u32 = 3;
/// Marque du compteur en RAM non initialisée (« PSFW »).
pub const MAGIC: u32 = 0x5053_4657;

/// Drapeaux de reset, `RCC_CSR >> 24` (RM0091 §6.4.14).
pub mod rst {
    /// Rechargement des option bytes (`OBL_LAUNCH`).
    pub const OBL: u32 = 1 << 1;
    /// Mise sous tension ou chute d'alimentation.
    pub const POR: u32 = 1 << 3;
    /// Chien de garde indépendant.
    pub const IWDG: u32 = 1 << 5;
}

/// Que faire après un échec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Redémarrer.
    Restart,
    /// Lancer le filet (effacement de la page 0).
    Net,
}

/// Compteur relu au démarrage : `None` si la marque est absente.
#[inline(always)]
pub fn stored(state: [u32; 2]) -> Option<u32> {
    if state[0] == MAGIC { Some(state[1]) } else { None }
}

/// `RAM_PARITY_CHECK` (FLASH_OBR bit 14) à 0 : contrôle de parité de la RAM actif.
#[inline(always)]
pub fn ram_parity_on(obr: u32) -> bool {
    obr & (1 << 14) == 0
}

/// Compteur de départ. Remis à zéro après une coupure (POR), un rechargement des option bytes
/// (sortie de mise à jour ou du filet) ou si la parité RAM est active : dans ce cas la RAM non
/// initialisée n'est jamais lue (une lecture pourrait lever une erreur de parité), et le
/// compteur ne dépasse pas 2 (reset du chien de garde puis un échec dans la même session) : le
/// filet automatique est alors hors service.
/// `read` n'est appelé que si la valeur mémorisée compte.
#[inline(always)]
pub fn start_count(flags: u32, parity_on: bool, read: impl FnOnce() -> Option<u32>) -> u32 {
    if parity_on || flags & (rst::POR | rst::OBL) != 0 {
        0
    } else {
        read().unwrap_or(0)
    }
}

/// Un reset du chien de garde est un échec.
#[inline(always)]
pub fn start_failed(flags: u32) -> bool {
    flags & rst::IWDG != 0
}

/// Enregistre un échec : nouveau compteur et suite.
#[inline(always)]
pub fn record(count: u32) -> (u32, Next) {
    let n = count.saturating_add(1);
    (n, if n >= MAX_FAILURES { Next::Net } else { Next::Restart })
}

/// Le filet n'efface la page 0 que si le chargeur ST pourra prendre la main : protection en
/// lecture différente du niveau 2 (`RDPRT` = 11, chargeur désactivé, RM0091 §3.3.1) et chargeur
/// du STM32F04x (identifiant 0xA1 à 0x1FFFF6A6, AN2606 tableau 159).
#[inline(always)]
pub fn net_allowed(obr: u32, bootloader_id: u8) -> bool {
    (obr >> 1) & 0b11 != 0b11 && bootloader_id == 0xA1
}

/// Résultat de la surveillance du démarrage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// USB configuré : le firmware marche.
    Ok,
    /// Au moins [`MIN_RESETS`] resets de bus, et pas de configuration 10 s après le premier.
    Failed,
}

/// Surveillance du démarrage : fenêtre comptée à partir du premier reset de bus USB. Sans reset
/// (pas d'hôte) ou avec un seul (hôte qui refuse l'appareil), on attend indéfiniment.
#[derive(Debug, Default)]
pub struct Watch {
    reset_at: Option<u32>,
    done: bool,
}

impl Watch {
    pub const fn new() -> Self {
        Self { reset_at: None, done: false }
    }

    /// Surveillance terminée (une fois le résultat rendu).
    pub fn done(&self) -> bool {
        self.done
    }

    /// À appeler à chaque tour de boucle. Rend un résultat une seule fois.
    /// `bus_resets` : nombre de resets de bus reçus depuis le démarrage.
    pub fn step(&mut self, now_ms: u32, bus_resets: u32, configured: bool) -> Option<Outcome> {
        if self.done {
            return None;
        }
        if configured {
            self.done = true;
            return Some(Outcome::Ok);
        }
        if bus_resets > 0 && self.reset_at.is_none() {
            self.reset_at = Some(now_ms);
        }
        match self.reset_at {
            Some(t) if bus_resets >= MIN_RESETS && now_ms.wrapping_sub(t) >= WINDOW_MS => {
                self.done = true;
                Some(Outcome::Failed)
            }
            _ => None,
        }
    }
}

/// Une faute compte comme un échec tant que l'USB n'a pas été configuré.
#[inline(always)]
pub fn fault_counts(confirmed: bool) -> bool {
    !confirmed
}
