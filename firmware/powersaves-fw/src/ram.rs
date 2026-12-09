//! Code exécuté depuis la RAM : il efface la flash pendant qu'il tourne.
//!
//! Règles (doc firmware §7.3) : interruptions coupées, aucun appel vers la flash (tout est
//! `inline(always)` dans les deux points d'entrée, vérifié sur le désassemblage de l'image),
//! sortie toujours par `OBL_LAUNCH` (rechargement des option bytes, donc de l'empty check).

use crate::reg::{self, flash, iwdg, scb, sys, systick, usb};
use ps_proto::boot;
use ps_proto::update::{self, Error, Flash, PACKET, Progress, Updater};

/// Attente maximale d'une opération flash (tours de boucle ; MER ~40 ms au pire).
const FLASH_POLLS: u32 = 2_000_000;
/// Délai maximal entre deux paquets de l'image, en ms.
const PACKET_TIMEOUT_MS: u32 = 5_000;

/// Flash pilotée registre par registre (RM0091 §3.2).
struct RamFlash;

#[inline(always)]
fn wait_idle() -> Result<(), Error> {
    let mut n = 0;
    while reg::rd(flash::SR) & flash::SR_BSY != 0 {
        // Sans effet si le chien de garde n'est pas lancé.
        reg::wr(iwdg::KR, iwdg::KEY_RELOAD);
        n += 1;
        if n == FLASH_POLLS {
            return Err(Error::Hw);
        }
    }
    let sr = reg::rd(flash::SR);
    // Drapeaux effacés en écrivant 1.
    reg::wr(flash::SR, flash::SR_EOP | flash::SR_PGERR | flash::SR_WRPRTERR);
    if sr & (flash::SR_PGERR | flash::SR_WRPRTERR) != 0 {
        return Err(Error::Hw);
    }
    Ok(())
}

impl Flash for RamFlash {
    #[inline(always)]
    fn unlock(&mut self) {
        if reg::rd(flash::CR) & flash::CR_LOCK != 0 {
            reg::wr(flash::KEYR, flash::KEY1);
            reg::wr(flash::KEYR, flash::KEY2);
        }
    }

    #[inline(always)]
    fn erase_all(&mut self) -> Result<(), Error> {
        wait_idle()?;
        reg::set(flash::CR, flash::CR_MER);
        reg::set(flash::CR, flash::CR_STRT);
        let r = wait_idle();
        reg::clr(flash::CR, flash::CR_MER);
        r
    }

    #[inline(always)]
    fn erase_page(&mut self, addr: u32) -> Result<(), Error> {
        wait_idle()?;
        reg::set(flash::CR, flash::CR_PER);
        reg::wr(flash::AR, addr);
        reg::set(flash::CR, flash::CR_STRT);
        let r = wait_idle();
        reg::clr(flash::CR, flash::CR_PER);
        r
    }

    #[inline(always)]
    fn program_half(&mut self, addr: u32, half: u16) -> Result<(), Error> {
        wait_idle()?;
        reg::set(flash::CR, flash::CR_PG);
        unsafe { core::ptr::write_volatile(addr as *mut u16, half) };
        let r = wait_idle();
        reg::clr(flash::CR, flash::CR_PG);
        r
    }

    #[inline(always)]
    fn read(&mut self, addr: u32) -> u32 {
        reg::rd(addr)
    }

    #[inline(always)]
    fn lock(&mut self) {
        reg::set(flash::CR, flash::CR_LOCK);
    }
}

/// Attente active d'environ 50 ms à 48 MHz (300 ms à 8 MHz), chien de garde nourri : un reset
/// IWDG avant `OBL_LAUNCH` ne rechargerait pas l'empty check.
#[inline(always)]
fn pause() {
    let mut i = 0u32;
    while i < 600_000 {
        reg::wr(iwdg::KR, iwdg::KEY_RELOAD);
        i += 1;
    }
}

/// Débranche (pull-up D+ coupé), laisse l'hôte le voir, puis recharge les option bytes
/// (RM0091 §3.5.5 : `OBL_LAUNCH` provoque un reset). Réessaie si le reset n'est pas venu.
#[inline(always)]
fn detach_and_reload() -> ! {
    reg::clr(usb::BCDR, usb::BCDR_DPPU);
    pause();
    loop {
        reg::set(flash::CR, flash::CR_OBL_LAUNCH);
        pause();
    }
}

/// Reset système sans appel de fonction (`SCB::sys_reset` est en flash) : AIRCR.SYSRESETREQ.
#[inline(always)]
fn system_reset() -> ! {
    unsafe { core::arch::asm!("dsb") };
    reg::wr(scb::AIRCR, scb::AIRCR_VECTKEY | scb::AIRCR_SYSRESETREQ);
    unsafe { core::arch::asm!("dsb") };
    loop {
        unsafe { core::arch::asm!("nop") };
    }
}

/// Filet de secours : efface la page 0 (mot 0 = FFFFFFFF), puis `OBL_LAUNCH` : la puce démarre
/// sur le chargeur ST (DFU USB). Si le chargeur ST ne peut pas prendre la main (protection niveau
/// 2, chargeur inconnu), rien n'est effacé : simple reset.
#[unsafe(link_section = ".data.ramfunc")]
#[inline(never)]
pub fn net() -> ! {
    unsafe { core::arch::asm!("cpsid i") };
    let id = unsafe { core::ptr::read_volatile(sys::BOOTLOADER_ID as *const u8) };
    if !boot::net_allowed(reg::rd(flash::OBR), id) {
        system_reset();
    }
    let mut f = RamFlash;
    f.unlock();
    for _ in 0..update::ERASE_TRIES {
        reg::wr(iwdg::KR, iwdg::KEY_RELOAD);
        if f.erase_page(update::FLASH_BASE).is_ok() && f.read(update::FLASH_BASE) == 0xFFFF_FFFF {
            break;
        }
    }
    f.lock();
    detach_and_reload()
}

/// Attend le prochain paquet de l'endpoint 1 OUT et le copie. `None` : délai dépassé ou paquet
/// de taille différente de 64 octets.
#[inline(always)]
fn receive(out: &mut [u8; PACKET]) -> Option<()> {
    let mut ms = 0u32;
    loop {
        reg::wr(iwdg::KR, iwdg::KEY_RELOAD);
        let ep = reg::rd(usb::EP1R);
        if ep & usb::EP_CTR_RX != 0 {
            // Descripteur de tampon de l'endpoint 1 : ADDR1_RX à +12, COUNT1_RX à +14
            // ([BTABLE] + n*8 + 4/6, RM0091 §30.6.3).
            // PMA en accès 16 bits seulement (schéma 2 × 16, comme stm32-usbd Word16x2).
            let bt = reg::rd(usb::BTABLE) & 0xFFF8;
            let desc = usb::PMA + bt + 8;
            let addr = unsafe { core::ptr::read_volatile((desc + 4) as *const u16) } as u32;
            let count = unsafe { core::ptr::read_volatile((desc + 6) as *const u16) } as u32 & 0x3FF;
            let ok = count as usize == PACKET;
            if ok {
                let mut i = 0;
                while i < PACKET / 2 {
                    let h = unsafe { core::ptr::read_volatile((usb::PMA + addr + 2 * i as u32) as *const u16) };
                    out[2 * i] = h as u8;
                    out[2 * i + 1] = (h >> 8) as u8;
                    i += 1;
                }
            }
            // CTR_RX à 0 (effacé), STAT_RX basculé vers VALID (11), CTR_TX écrit à 1 (inchangé),
            // DTOG non touchés : macros ST _ClearEP_CTR_RX + _SetEPRxStatus.
            let w = (((ep & usb::EP_KEEP_RX) ^ usb::EP_STAT_RX) & !usb::EP_CTR_RX) | usb::EP_CTR_TX;
            reg::wr(usb::EP1R, w);
            return if ok { Some(()) } else { None };
        }
        if reg::rd(systick::CSR) & systick::CSR_COUNTFLAG != 0 {
            ms += 1;
            if ms >= PACKET_TIMEOUT_MS {
                return None;
            }
        }
    }
}

/// Mise à jour `99 N` (N déjà validé). Ne revient jamais.
#[unsafe(link_section = ".data.ramfunc")]
#[inline(never)]
pub fn update(u: &mut Updater) -> ! {
    unsafe { core::arch::asm!("cpsid i") };
    let mut f = RamFlash;
    // Tampon statique (.bss, mis à zéro au démarrage) : un tableau local serait initialisé par
    // `__aeabi_memclr4`, qui est en flash.
    static mut PACKET_BUF: [u8; PACKET] = [0; PACKET];
    let packet = unsafe { &mut *core::ptr::addr_of_mut!(PACKET_BUF) };
    if u.erase(&mut f).is_ok() {
        loop {
            if receive(packet).is_none() {
                u.abort(&mut f);
                break;
            }
            match u.feed(packet, &mut f) {
                Ok(Progress::More) => {}
                Ok(Progress::Complete) => {
                    let _ = u.finish(&mut f);
                    break;
                }
                Err(_) => break,
            }
        }
    }
    // Succès ou échec : même sortie. Image incomplète ou refusée => mot 0 vide => chargeur ST.
    f.lock();
    detach_and_reload()
}
