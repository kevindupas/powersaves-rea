//! Initialisation, dans l'ordre relevé sur le firmware Datel (doc firmware §6.1 et §7.1 :
//! SystemInit 0x08000324, main 0x0800028C, trace d'émulation).

use crate::reg::{self, crs, flash, gpio, iwdg, rcc, systick};

/// Attente maximale d'un drapeau d'horloge (tours de boucle, ~10 ms à 8 MHz).
const CLOCK_POLLS: u32 = 20_000;

/// Horloge système = HSI48 (48 MHz), comme Datel. Faux si l'oscillateur ne démarre pas.
pub fn clock() -> bool {
    // Le HSI 8 MHz doit rester allumé : il cadence l'effacement et la programmation de la flash
    // (RM0091 §3.2.2).
    reg::set(rcc::CR, rcc::CR_HSION);
    // Prefetch + 1 état d'attente avant de passer à 48 MHz.
    reg::wr(flash::ACR, flash::ACR_DATEL);
    reg::set(rcc::CR2, rcc::CR2_HSI48ON);
    if !wait(|| reg::rd(rcc::CR2) & rcc::CR2_HSI48RDY != 0) {
        return false;
    }
    let cfgr = reg::rd(rcc::CFGR) & !rcc::CFGR_SW_MASK;
    reg::wr(rcc::CFGR, cfgr | rcc::CFGR_SW_HSI48);
    wait(|| reg::rd(rcc::CFGR) & rcc::CFGR_SWS_MASK == rcc::CFGR_SWS_HSI48)
}

fn wait(mut ready: impl FnMut() -> bool) -> bool {
    for _ in 0..CLOCK_POLLS {
        if ready() {
            return true;
        }
    }
    false
}

/// GPIO comme Datel : PA0–7, GPIOB, GPIOC, GPIOF en analogique (PA11–14 non touchées : USB et
/// SWD), puis PB8 à 1 **avant** de la passer en sortie (alimentation cartouche coupée, sans pic).
pub fn gpio() {
    reg::set(
        rcc::AHBENR,
        rcc::AHBENR_GPIOA | rcc::AHBENR_GPIOB | rcc::AHBENR_GPIOC | rcc::AHBENR_GPIOF,
    );
    analog(gpio::A, 0x00FF);
    analog(gpio::B, 0xFFFF);
    analog(gpio::C, 0xFFFF);
    analog(gpio::F, 0xFFFF);
    reg::wr(gpio::B + gpio::BSRR, 1 << 8);
    reg::set(gpio::B + gpio::OSPEEDR, 0b11 << 16);
    reg::clr(gpio::B + gpio::OTYPER, 1 << 8);
    reg::clr(gpio::B + gpio::PUPDR, 0b11 << 16);
    let moder = reg::rd(gpio::B + gpio::MODER) & !(0b11 << 16);
    reg::wr(gpio::B + gpio::MODER, moder | (0b01 << 16));
}

fn analog(port: u32, pins: u16) {
    let mut mode = 0u32;
    for i in 0..16 {
        if pins & (1 << i) != 0 {
            mode |= 0b11 << (2 * i);
        }
    }
    reg::set(port + gpio::MODER, mode);
    reg::clr(port + gpio::PUPDR, mode);
}

/// Horloges USB et CRS synchronisé sur le SOF USB, comme Datel (pas de remap PA11/PA12, voir
/// doc firmware §7.1).
pub fn usb_clock() {
    reg::set(rcc::APB1ENR, rcc::APB1_USB);
    reg::clr(rcc::CFGR3, rcc::CFGR3_USBSW); // USB sur HSI48
    reg::set(rcc::APB1ENR, rcc::APB1_CRS);
    let cfgr = reg::rd(crs::CFGR) & !crs::CFGR_SYNCSRC_MASK;
    reg::wr(crs::CFGR, cfgr | crs::CFGR_SYNCSRC_USB);
    reg::set(crs::CR, crs::CR_AUTOTRIMEN);
    reg::set(crs::CR, crs::CR_CEN);
}

/// Chien de garde : ~2 s (LSI ~40 kHz, /32, 2500). Impossible à arrêter ensuite.
pub fn watchdog() {
    reg::wr(iwdg::KR, iwdg::KEY_START);
    reg::wr(iwdg::KR, iwdg::KEY_ACCESS);
    reg::wr(iwdg::PR, 3);
    reg::wr(iwdg::RLR, 2500);
    // Attente bornée de la prise en compte (SR = 0) ; sans effet sur la sûreté si elle échoue.
    for _ in 0..100_000 {
        if reg::rd(iwdg::SR) == 0 {
            break;
        }
    }
    reg::wr(iwdg::KR, iwdg::KEY_RELOAD);
}

#[inline(always)]
pub fn feed_watchdog() {
    reg::wr(iwdg::KR, iwdg::KEY_RELOAD);
}

/// SysTick à 1 ms (48 MHz), avec interruption.
pub fn systick() {
    reg::wr(systick::RVR, 48_000 - 1);
    reg::wr(systick::CVR, 0);
    reg::wr(systick::CSR, systick::CSR_CLKSOURCE | systick::CSR_TICKINT | systick::CSR_ENABLE);
}
