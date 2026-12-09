//! Registres utilisés, adresses et bits vérifiés dans RM0091 rev 10 (sections citées).
//! Accès 32 bits partout (obligatoire pour les registres flash, RM0091 §3.5).

#![allow(dead_code)]

#[inline(always)]
pub fn rd(addr: u32) -> u32 {
    unsafe { core::ptr::read_volatile(addr as *const u32) }
}

#[inline(always)]
pub fn wr(addr: u32, v: u32) {
    unsafe { core::ptr::write_volatile(addr as *mut u32, v) }
}

#[inline(always)]
pub fn set(addr: u32, bits: u32) {
    wr(addr, rd(addr) | bits)
}

#[inline(always)]
pub fn clr(addr: u32, bits: u32) {
    wr(addr, rd(addr) & !bits)
}

/// RCC (RM0091 §6.4).
pub mod rcc {
    pub const BASE: u32 = 0x4002_1000;
    pub const CR: u32 = BASE + 0x00;
    pub const CFGR: u32 = BASE + 0x04;
    pub const APB1RSTR: u32 = BASE + 0x10;
    pub const AHBENR: u32 = BASE + 0x14;
    pub const APB1ENR: u32 = BASE + 0x1C;
    pub const CSR: u32 = BASE + 0x24;
    pub const CFGR3: u32 = BASE + 0x30;
    pub const CR2: u32 = BASE + 0x34;

    pub const CR_HSION: u32 = 1 << 0;
    pub const CR2_HSI48ON: u32 = 1 << 16;
    pub const CR2_HSI48RDY: u32 = 1 << 17;
    pub const CFGR_SW_MASK: u32 = 0b11;
    pub const CFGR_SW_HSI48: u32 = 0b11;
    pub const CFGR_SWS_MASK: u32 = 0b11 << 2;
    pub const CFGR_SWS_HSI48: u32 = 0b11 << 2;
    pub const CFGR3_USBSW: u32 = 1 << 7;
    pub const AHBENR_GPIOA: u32 = 1 << 17;
    pub const AHBENR_GPIOB: u32 = 1 << 18;
    pub const AHBENR_GPIOC: u32 = 1 << 19;
    pub const AHBENR_GPIOF: u32 = 1 << 22;
    pub const APB1_USB: u32 = 1 << 23;
    pub const APB1_CRS: u32 = 1 << 27;
    pub const CSR_RMVF: u32 = 1 << 24;
    /// Drapeaux de reset (bits 31:24) décalés de 24 : bit 1 OBL, 2 broche, 3 POR, 4 logiciel,
    /// 5 IWDG, 6 WWDG, 7 basse consommation.
    pub const RST_OBL: u32 = 1 << 1;
    pub const RST_POR: u32 = 1 << 3;
    pub const RST_IWDG: u32 = 1 << 5;
}

/// Flash (RM0091 §3.5).
pub mod flash {
    pub const BASE: u32 = 0x4002_2000;
    pub const ACR: u32 = BASE + 0x00;
    pub const KEYR: u32 = BASE + 0x04;
    pub const SR: u32 = BASE + 0x0C;
    pub const CR: u32 = BASE + 0x10;
    pub const AR: u32 = BASE + 0x14;
    pub const OBR: u32 = BASE + 0x1C;
    pub const WRPR: u32 = BASE + 0x20;
    // FLASH_OPTKEYR (0x08) volontairement absent : on ne touche jamais aux option bytes.

    pub const KEY1: u32 = 0x4567_0123;
    pub const KEY2: u32 = 0xCDEF_89AB;
    /// Prefetch + 1 état d'attente, comme Datel.
    pub const ACR_DATEL: u32 = 0x11;
    pub const SR_BSY: u32 = 1 << 0;
    pub const SR_PGERR: u32 = 1 << 2;
    pub const SR_WRPRTERR: u32 = 1 << 4;
    pub const SR_EOP: u32 = 1 << 5;
    pub const CR_PG: u32 = 1 << 0;
    pub const CR_PER: u32 = 1 << 1;
    pub const CR_MER: u32 = 1 << 2;
    pub const CR_STRT: u32 = 1 << 6;
    pub const CR_LOCK: u32 = 1 << 7;
    /// Recharge les option bytes (donc l'empty check) et provoque un reset. Écrivable même flash
    /// verrouillée (RM0091 §3.2.2).
    pub const CR_OBL_LAUNCH: u32 = 1 << 13;
}

/// CRS (RM0091 §7.6).
pub mod crs {
    pub const BASE: u32 = 0x4000_6C00;
    pub const CR: u32 = BASE + 0x00;
    pub const CFGR: u32 = BASE + 0x04;
    pub const CR_CEN: u32 = 1 << 5;
    pub const CR_AUTOTRIMEN: u32 = 1 << 6;
    pub const CFGR_SYNCSRC_MASK: u32 = 0b11 << 28;
    pub const CFGR_SYNCSRC_USB: u32 = 0b10 << 28;
}

/// GPIO (RM0091 §8.4).
pub mod gpio {
    pub const A: u32 = 0x4800_0000;
    pub const B: u32 = 0x4800_0400;
    pub const C: u32 = 0x4800_0800;
    pub const F: u32 = 0x4800_1400;
    pub const MODER: u32 = 0x00;
    pub const OTYPER: u32 = 0x04;
    pub const OSPEEDR: u32 = 0x08;
    pub const PUPDR: u32 = 0x0C;
    pub const BSRR: u32 = 0x18;
}

/// USB (RM0091 §30.6).
pub mod usb {
    pub const BASE: u32 = 0x4000_5C00;
    pub const EP1R: u32 = BASE + 0x04;
    pub const BTABLE: u32 = BASE + 0x50;
    pub const BCDR: u32 = BASE + 0x58;
    /// Mémoire des paquets, 1024 octets, accès 16 bits (2 × 16 par mot).
    pub const PMA: u32 = 0x4000_6000;
    pub const BCDR_DPPU: u32 = 1 << 15;
    pub const EP_CTR_RX: u32 = 1 << 15;
    pub const EP_CTR_TX: u32 = 1 << 7;
    pub const EP_STAT_RX: u32 = 0b11 << 12;
    /// Bits recopiés tels quels à l'écriture d'EPnR (macro ST EPREG_MASK + STAT_RX).
    pub const EP_KEEP_RX: u32 = 0xBF8F;
}

/// IWDG (RM0091 §25.4).
pub mod iwdg {
    pub const BASE: u32 = 0x4000_3000;
    pub const KR: u32 = BASE + 0x00;
    pub const PR: u32 = BASE + 0x04;
    pub const RLR: u32 = BASE + 0x08;
    pub const SR: u32 = BASE + 0x0C;
    pub const KEY_START: u32 = 0xCCCC;
    pub const KEY_ACCESS: u32 = 0x5555;
    pub const KEY_RELOAD: u32 = 0xAAAA;
}

/// SysTick (ARMv6-M).
pub mod systick {
    pub const CSR: u32 = 0xE000_E010;
    pub const RVR: u32 = 0xE000_E014;
    pub const CVR: u32 = 0xE000_E018;
    pub const CSR_ENABLE: u32 = 1 << 0;
    pub const CSR_TICKINT: u32 = 1 << 1;
    pub const CSR_CLKSOURCE: u32 = 1 << 2;
    pub const CSR_COUNTFLAG: u32 = 1 << 16;
}

/// System control block du Cortex-M0 (PM0215 §4.3.5).
pub mod scb {
    pub const AIRCR: u32 = 0xE000_ED0C;
    pub const AIRCR_VECTKEY: u32 = 0x05FA << 16;
    pub const AIRCR_SYSRESETREQ: u32 = 1 << 2;
}

/// Mémoire système et identifiants (RM0091 §33, AN2606).
pub mod sys {
    /// Identifiant du chargeur ST (AN2606 : 0xA1 attendu sur STM32F04x).
    pub const BOOTLOADER_ID: u32 = 0x1FFF_F6A6;
    /// UID 96 bits (RM0091 §33.1).
    pub const UID: u32 = 0x1FFF_F7AC;
    pub const DBGMCU_IDCODE: u32 = 0x4001_5800;
}
