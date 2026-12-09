//! Suivi des démarrages ratés et filet de secours (doc firmware §7.4).
//!
//! Démarrage raté = faute (HardFault, panique) dans les 10 premières secondes, reset du chien de
//! garde, horloge HSI48 absente, ou « reset de bus USB reçu mais pas configuré » au bout de 10 s.
//! Après un échec, on redémarre ; au 3e échec d'affilée (même session d'alimentation), on efface
//! la page 0 et on recharge les option bytes : le chargeur ST (DFU USB) prend la main.
//! Le compteur vit dans une RAM non initialisée : il survit aux resets, pas à la coupure.

use crate::reg::{self, rcc};
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU32, Ordering};

/// Durée de la fenêtre de surveillance après la mise sous tension.
pub const WINDOW_MS: u32 = 10_000;
/// Échecs d'affilée avant le filet.
pub const MAX_FAILURES: u32 = 3;
const MAGIC: u32 = 0x5053_4657; // « PSFW »

#[unsafe(link_section = ".uninit.BOOT")]
static mut STATE: MaybeUninit<[u32; 2]> = MaybeUninit::uninit();

/// Millisecondes depuis le démarrage (SysTick).
pub static MS: AtomicU32 = AtomicU32::new(0);
/// Drapeaux de reset lus au démarrage (RCC_CSR >> 24).
pub static RESET_FLAGS: AtomicU32 = AtomicU32::new(0);

fn failures() -> u32 {
    let s = unsafe { (*core::ptr::addr_of!(STATE)).assume_init() };
    if s[0] == MAGIC { s[1] } else { 0 }
}

fn store(n: u32) {
    unsafe { core::ptr::addr_of_mut!(STATE).write(MaybeUninit::new([MAGIC, n])) };
}

/// Nombre d'échecs d'affilée mémorisés.
pub fn failure_count() -> u32 {
    failures()
}

/// Au démarrage : lit et efface les drapeaux de reset, remet le compteur à zéro après une
/// coupure. Un reset du chien de garde compte comme un échec.
pub fn start() {
    let flags = reg::rd(rcc::CSR) >> 24;
    reg::set(rcc::CSR, rcc::CSR_RMVF);
    RESET_FLAGS.store(flags, Ordering::Relaxed);
    if flags & rcc::RST_POR != 0 {
        store(0);
    }
    if flags & rcc::RST_IWDG != 0 {
        fail_continue();
    }
}

/// Le firmware marche (USB configuré) : compteur à zéro.
pub fn ok() {
    if failures() != 0 {
        store(0);
    }
}

fn record() -> u32 {
    let n = failures() + 1;
    store(n);
    n
}

/// Échec constaté pendant le démarrage en cours : filet au 3e, sinon on continue.
fn fail_continue() {
    if record() >= MAX_FAILURES {
        crate::ram::net();
    }
}

/// Échec : filet au 3e, sinon redémarrage.
pub fn fail_restart() -> ! {
    if record() >= MAX_FAILURES {
        crate::ram::net();
    }
    cortex_m::peripheral::SCB::sys_reset()
}

/// Faute (HardFault, panique) : échec si dans la fenêtre, sinon simple redémarrage.
pub fn fault() -> ! {
    if MS.load(Ordering::Relaxed) < WINDOW_MS {
        fail_restart()
    }
    cortex_m::peripheral::SCB::sys_reset()
}
