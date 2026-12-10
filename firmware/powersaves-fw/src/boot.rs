//! Failed boot tracking and safety net (firmware doc §7.4). The decisions are in
//! `ps_proto::boot` (tested on the development host); here, only the hardware accesses.

use crate::reg::{self, flash, rcc};
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use ps_proto::boot::{self as logic, MAGIC, Next};

#[unsafe(link_section = ".uninit.BOOT")]
static mut STATE: MaybeUninit<[u32; 2]> = MaybeUninit::uninit();

/// Milliseconds since boot (SysTick).
pub static MS: AtomicU32 = AtomicU32::new(0);
/// Reset flags read at boot (RCC_CSR >> 24).
pub static RESET_FLAGS: AtomicU32 = AtomicU32::new(0);
/// USB configured since this boot: a fault no longer counts as a failure.
pub static CONFIRMED: AtomicBool = AtomicBool::new(false);
/// Copy of the counter (avoids reading the uninitialized RAM again).
static COUNT: AtomicU32 = AtomicU32::new(0);

fn store(n: u32) {
    COUNT.store(n, Ordering::Relaxed);
    unsafe { core::ptr::addr_of_mut!(STATE).write(MaybeUninit::new([MAGIC, n])) };
}

/// Number of stored failures in a row.
pub fn failure_count() -> u32 {
    COUNT.load(Ordering::Relaxed)
}

/// At boot: reads and clears the reset flags, establishes the counter (the uninitialized RAM is
/// only read if it matters, never with RAM parity enabled). A watchdog reset counts as a
/// failure.
pub fn start() {
    let flags = reg::rd(rcc::CSR) >> 24;
    reg::set(rcc::CSR, rcc::CSR_RMVF);
    RESET_FLAGS.store(flags, Ordering::Relaxed);
    let parity = logic::ram_parity_on(reg::rd(flash::OBR));
    let n = logic::start_count(flags, parity, || {
        // Volatile read: the compiler cannot move it ahead of the checks (RAM parity).
        logic::stored(unsafe { core::ptr::read_volatile(core::ptr::addr_of!(STATE) as *const [u32; 2]) })
    });
    store(n);
    if logic::start_failed(flags) && record() == Next::Net {
        crate::ram::net();
    }
}

/// The firmware works (USB configured): counter to zero.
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

/// Failure: safety net on the 3rd, otherwise restart.
pub fn fail_restart() -> ! {
    if record() == Next::Net {
        crate::ram::net();
    }
    cortex_m::peripheral::SCB::sys_reset()
}

/// Fault (HardFault, NMI, panic): a failure as long as USB has not been configured, otherwise a
/// plain restart.
pub fn fault() -> ! {
    if logic::fault_counts(CONFIRMED.load(Ordering::Relaxed)) {
        fail_restart()
    }
    cortex_m::peripheral::SCB::sys_reset()
}
