//! Matériel vu par `ps_proto::engine`. Firmware « bootstrap » : commandes cartouche désactivées
//! (`Engine::bus_enabled = false`), les accès bus ne sont donc jamais appelés ; seules les
//! informations et la lecture mémoire servent.

use crate::boot;
use crate::reg::{self, flash, sys};
use core::sync::atomic::Ordering;
use ps_proto::engine::Hw;

/// Version de ce firmware (octets 20–21 de la réponse à `0xE0`).
pub const FW_VERSION: u16 = 0x0001;
/// 0 = bootstrap (sans cartouche).
pub const FW_KIND: u8 = 0;

pub struct Board;

impl Hw for Board {
    fn power_off(&mut self) {}
    fn power_on(&mut self) {}
    fn rom_select(&mut self) {}
    fn rom_release(&mut self) {}
    fn rom_write(&mut self, _: &[u8]) {}
    fn rom_read(&mut self) -> u8 {
        0xFF
    }
    fn rom_pulses(&mut self, _: u8) {}
    fn rom_wait_d0(&mut self, _: u32) -> bool {
        false
    }
    fn spi_select(&mut self) {}
    fn spi_release(&mut self) {}
    fn spi_xfer(&mut self, _: u8, _: bool) -> u8 {
        0xFF
    }
    fn delay_us(&mut self, _: u32) {}

    /// Octets 8 à 63 de la réponse à `0xE0` (indices relatifs ci-dessous) :
    /// - 0–3 FLASH_OBR, 4–7 FLASH_WRPR ;
    /// - 8 identifiant du chargeur ST (0x1FFFF6A6), 9 drapeaux du dernier reset (RCC_CSR >> 24),
    ///   10 échecs de démarrage mémorisés, 11 type de firmware ;
    /// - 12–13 version du firmware (LE), 14–25 UID ;
    /// - 26–29 DBGMCU_IDCODE (identifiant et révision de la puce).
    fn info(&mut self, out: &mut [u8]) {
        out[0..4].copy_from_slice(&reg::rd(flash::OBR).to_le_bytes());
        out[4..8].copy_from_slice(&reg::rd(flash::WRPR).to_le_bytes());
        out[8] = unsafe { core::ptr::read_volatile(sys::BOOTLOADER_ID as *const u8) };
        out[9] = boot::RESET_FLAGS.load(Ordering::Relaxed) as u8;
        out[10] = boot::failure_count() as u8;
        out[11] = FW_KIND;
        out[12..14].copy_from_slice(&FW_VERSION.to_le_bytes());
        self.read_mem(sys::UID, &mut out[14..26]);
        out[26..30].copy_from_slice(&reg::rd(sys::DBGMCU_IDCODE).to_le_bytes());
    }

    fn read_mem(&mut self, addr: u32, out: &mut [u8]) {
        for (i, b) in out.iter_mut().enumerate() {
            *b = unsafe { core::ptr::read_volatile((addr + i as u32) as *const u8) };
        }
    }
}
