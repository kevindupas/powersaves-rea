//! Suivi des démarrages ratés et filet de secours (doc firmware §7.4). Les décisions sont dans
//! `ps_proto::boot` (testées sur le Mac) ; ici, seulement les accès au matériel.

use crate::reg::{self, flash, rcc};
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use ps_proto::boot::{self as logic, MAGIC, Next};

#[unsafe(link_section = ".uninit.BOOT")]
static mut STATE: MaybeUninit<[u32; 2]> = MaybeUninit::uninit();

/// Millisecondes depuis le démarrage (SysTick).
pub static MS: AtomicU32 = AtomicU32::new(0);
/// Drapeaux de reset lus au démarrage (RCC_CSR >> 24).
pub static RESET_FLAGS: AtomicU32 = AtomicU32::new(0);
/// USB configuré depuis ce démarrage : une faute ne compte plus comme un échec.
pub static CONFIRMED: AtomicBool = AtomicBool::new(false);
/// Copie du compteur (évite de relire la RAM non initialisée).
static COUNT: AtomicU32 = AtomicU32::new(0);

fn store(n: u32) {
    COUNT.store(n, Ordering::Relaxed);
    unsafe { core::ptr::addr_of_mut!(STATE).write(MaybeUninit::new([MAGIC, n])) };
}

/// Nombre d'échecs d'affilée mémorisés.
pub fn failure_count() -> u32 {
    COUNT.load(Ordering::Relaxed)
}

/// Au démarrage : lit et efface les drapeaux de reset, établit le compteur (la RAM non
/// initialisée n'est lue que si elle compte, jamais avec la parité RAM active). Un reset du chien
/// de garde compte comme un échec.
pub fn start() {
    let flags = reg::rd(rcc::CSR) >> 24;
    reg::set(rcc::CSR, rcc::CSR_RMVF);
    RESET_FLAGS.store(flags, Ordering::Relaxed);
    let parity = logic::ram_parity_on(reg::rd(flash::OBR));
    let n = logic::start_count(flags, parity, || {
        // Lecture volatile : le compilateur ne peut pas l'avancer avant les tests (parité RAM).
        logic::stored(unsafe { core::ptr::read_volatile(core::ptr::addr_of!(STATE) as *const [u32; 2]) })
    });
    store(n);
    if logic::start_failed(flags) && record() == Next::Net {
        crate::ram::net();
    }
}

/// Le firmware marche (USB configuré) : compteur à zéro.
pub fn ok() {
    CONFIRMED.store(true, Ordering::Relaxed);
    if failure_count() != 0 {
        store(0);
    }
}

fn record() -> Next {
    let (n, next) = logic::record(failure_count());
    store(n);
    next
}

/// Échec : filet au 3e, sinon redémarrage.
pub fn fail_restart() -> ! {
    if record() == Next::Net {
        crate::ram::net();
    }
    cortex_m::peripheral::SCB::sys_reset()
}

/// Faute (HardFault, NMI, panique) : échec tant que l'USB n'a pas été configuré, sinon simple
/// redémarrage.
pub fn fault() -> ! {
    if logic::fault_counts(CONFIRMED.load(Ordering::Relaxed)) {
        fail_restart()
    }
    cortex_m::peripheral::SCB::sys_reset()
}
