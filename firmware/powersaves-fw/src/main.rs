//! Open source firmware for the Datel PowerSaves (STM32F042F6P6), "bootstrap" version.
//!
//! Goal: be sure to boot, so that the firmware can then be replaced over USB (`99 N`). Contents:
//! USB HID identical to Datel, `TEST`, `0xE0` (information, read-only), `08`/`09`, `99 N`.
//! Cartridge commands disabled. See `docs/powersaves-firmware.md` §7.
#![no_std]
#![no_main]

mod board;
mod boot;
mod early;
mod hid;
mod init;
mod ram;
mod reg;
mod usbdev;

use core::sync::atomic::Ordering;
use cortex_m_rt::{ExceptionFrame, entry, exception};
use ps_proto::Report;
use ps_proto::boot::{Outcome, Watch};
use ps_proto::engine::{Action, Engine};
use ps_proto::update::Updater;
use stm32_usbd::{MemoryAccess, UsbBus, UsbPeripheral};
use usb_device::bus::UsbBusAllocator;
use usb_device::device::UsbDeviceState;

/// STM32F042 USB peripheral for `stm32-usbd` (same values as stm32f0xx-hal 0.18).
struct Usb;

unsafe impl Sync for Usb {}
unsafe impl Send for Usb {}

unsafe impl UsbPeripheral for Usb {
    const REGISTERS: *const () = reg::usb::BASE as *const ();
    const DP_PULL_UP_FEATURE: bool = true;
    const EP_MEMORY: *const () = reg::usb::PMA as *const ();
    const EP_MEMORY_SIZE: usize = 1024;
    const EP_MEMORY_ACCESS: MemoryAccess = MemoryAccess::Word16x2;

    fn enable() {
        cortex_m::interrupt::free(|_| {
            reg::set(reg::rcc::APB1ENR, reg::rcc::APB1_USB);
            reg::set(reg::rcc::APB1RSTR, reg::rcc::APB1_USB);
            reg::clr(reg::rcc::APB1RSTR, reg::rcc::APB1_USB);
        });
    }

    fn startup_delay() {
        cortex_m::asm::delay(72);
    }
}

/// Serial number as in the ST USB stack (and therefore Datel): UID0 + UID2 as 8 hexadecimal
/// digits, then the upper 16 bits of UID1 as 4 digits, uppercase (0x0800051C).
fn serial() -> &'static str {
    static mut SERIAL: [u8; 12] = [0; 12];
    let uid = |i: u32| reg::rd(reg::sys::UID + 4 * i);
    let s0 = uid(0).wrapping_add(uid(2));
    let s1 = uid(1);
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(SERIAL) };
    for i in 0..8 {
        buf[i] = hex((s0 >> (28 - 4 * i)) as u8 & 0xF);
    }
    for i in 0..4 {
        buf[8 + i] = hex((s1 >> (28 - 4 * i)) as u8 & 0xF);
    }
    // Only ASCII digits and uppercase letters.
    unsafe { core::str::from_utf8_unchecked(buf) }
}

fn hex(n: u8) -> u8 {
    if n < 10 { b'0' + n } else { b'A' + n - 10 }
}

/// Update size used by the `emu-update` emulation variant.
#[cfg(feature = "emu-update")]
const EMU_KB: u8 = 16;

/// `08` / `09`: detaches (D+ pull-up off) then reboots, like Datel.
fn reboot() -> ! {
    reg::clr(reg::usb::BCDR, reg::usb::BCDR_DPPU);
    cortex_m::asm::delay(2_400_000); // ~50 ms
    cortex_m::peripheral::SCB::sys_reset()
}

#[entry]
#[cfg_attr(feature = "emu-net", allow(unreachable_code))]
fn main() -> ! {
    boot::start();
    if !init::clock() {
        boot::fail_restart();
    }
    init::gpio();
    init::usb_clock();
    init::watchdog();
    init::systick();

    #[cfg(feature = "emu-update")]
    {
        // Emulation only: EMU_KB KB update right at boot.
        if let Ok(mut u) = Updater::new(EMU_KB) {
            ram::update(&mut u);
        }
    }
    #[cfg(feature = "emu-net")]
    ram::net();

    let bus: &'static UsbBusAllocator<UsbBus<Usb>> =
        cortex_m::singleton!(: UsbBusAllocator<UsbBus<Usb>> = UsbBus::new(Usb)).unwrap();
    let mut hid = hid::Hid::new(bus);
    let mut dev = usbdev::build(bus, serial());

    let mut engine = Engine::new();
    engine.bus_enabled = false;
    let mut board = board::Board;
    let mut pending: Option<Report> = None;
    let mut watch = Watch::new();

    loop {
        init::feed_watchdog();
        dev.poll(&mut [&mut hid]);

        if !watch.done() {
            let now = boot::MS.load(Ordering::Relaxed);
            match watch.step(now, hid.bus_resets, dev.state() == UsbDeviceState::Configured) {
                Some(Outcome::Ok) => boot::ok(),
                Some(Outcome::Failed) => boot::fail_restart(),
                None => {}
            }
        }

        if let Some(r) = hid.take() {
            if !engine.idle() {
                // Response abandoned by the host: discard what was left to send.
                pending = None;
            }
            match engine.on_out(&r, &mut board) {
                Action::None => {}
                Action::Reboot => reboot(),
                Action::Update(kb) => {
                    // N already bounded by the engine; Updater built here, in RAM (stack), before any
                    // erase.
                    if let Ok(mut u) = Updater::new(kb) {
                        ram::update(&mut u);
                    }
                }
            }
        }

        if pending.is_none() {
            let mut buf = [0u8; 64];
            if engine.next_in(&mut board, &mut buf) {
                pending = Some(buf);
            }
        }
        if let Some(p) = &pending {
            if hid.in_ready() && hid.send(p) {
                pending = None;
            }
        }
    }
}

#[exception]
fn SysTick() {
    // Only the interrupt writes: a load then a store is enough (no atomic RMW on M0).
    let ms = boot::MS.load(Ordering::Relaxed);
    boot::MS.store(ms.wrapping_add(1), Ordering::Relaxed);
}

#[exception]
unsafe fn NonMaskableInt() {
    // RAM parity error or other: treated as a fault.
    boot::fault()
}

#[exception]
unsafe fn HardFault(_: &ExceptionFrame) -> ! {
    boot::fault()
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    boot::fault()
}
