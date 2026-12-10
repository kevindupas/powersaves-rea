//! Initialization, in the order observed in the Datel firmware (firmware doc §6.1 and §7.1:
//! SystemInit 0x08000324, main 0x0800028C, emulation trace).

use crate::reg::{self, crs, flash, gpio, iwdg, rcc, systick};

/// Maximum wait for a clock flag (loop iterations, ~10 ms at 8 MHz).
const CLOCK_POLLS: u32 = 20_000;

/// System clock = HSI48 (48 MHz), like Datel. False if the oscillator does not start.
pub fn clock() -> bool {
    // The 8 MHz HSI must stay on: it clocks flash erase and programming
    // (RM0091 §3.2.2).
    reg::set(rcc::CR, rcc::CR_HSION);
    // Prefetch + 1 wait state before switching to 48 MHz.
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

/// GPIO like Datel: PA0–7, GPIOB, GPIOC, GPIOF in analog mode (PA11–14 not touched: USB and
/// SWD), then PB8 to 1 **before** switching it to output (cartridge power off, no glitch).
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

/// USB clocks and CRS synchronized to the USB SOF, like Datel (no PA11/PA12 remap, see
/// firmware doc §7.1).
pub fn usb_clock() {
    reg::set(rcc::APB1ENR, rcc::APB1_USB);
    reg::clr(rcc::CFGR3, rcc::CFGR3_USBSW); // USB on HSI48
    reg::set(rcc::APB1ENR, rcc::APB1_CRS);
    let cfgr = reg::rd(crs::CFGR) & !crs::CFGR_SYNCSRC_MASK;
    reg::wr(crs::CFGR, cfgr | crs::CFGR_SYNCSRC_USB);
    reg::set(crs::CR, crs::CR_AUTOTRIMEN);
    reg::set(crs::CR, crs::CR_CEN);
}

/// Watchdog: ~2 s (LSI ~40 kHz, /32, 2500). Cannot be stopped afterwards.
pub fn watchdog() {
    reg::wr(iwdg::KR, iwdg::KEY_START);
    reg::wr(iwdg::KR, iwdg::KEY_ACCESS);
    reg::wr(iwdg::PR, 3);
    reg::wr(iwdg::RLR, 2500);
    // Bounded wait for it to take effect (SR = 0); no impact on safety if it fails.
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

/// SysTick at 1 ms (48 MHz), with interrupt.
pub fn systick() {
    reg::wr(systick::RVR, 48_000 - 1);
    reg::wr(systick::CVR, 0);
    reg::wr(systick::CSR, systick::CSR_CLKSOURCE | systick::CSR_TICKINT | systick::CSR_ENABLE);
}
