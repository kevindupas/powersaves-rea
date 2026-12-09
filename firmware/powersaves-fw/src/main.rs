//! Firmware open source de la Datel PowerSaves (STM32F042F6P6), version « bootstrap ».
//!
//! But : être sûr de démarrer, pour remplacer ensuite le firmware par USB (`99 N`). Contenu :
//! USB HID identique à Datel, `TEST`, `0xE0` (informations, lecture seule), `08`/`09`, `99 N`.
//! Commandes cartouche désactivées. Voir `docs/powersaves-firmware.md` §7.
#![no_std]
#![no_main]

mod board;
mod boot;
mod hid;
mod init;
mod ram;
mod reg;

use core::sync::atomic::Ordering;
use cortex_m_rt::{ExceptionFrame, entry, exception};
use ps_proto::Report;
use ps_proto::engine::{Action, Engine};
use ps_proto::update::Updater;
use stm32_usbd::{MemoryAccess, UsbBus, UsbPeripheral};
use usb_device::bus::UsbBusAllocator;
use usb_device::device::{StringDescriptors, UsbDeviceBuilder, UsbDeviceState, UsbRev, UsbVidPid};

/// Périphérique USB du STM32F042 pour `stm32-usbd` (mêmes valeurs que stm32f0xx-hal 0.18).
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

/// Numéro de série comme la pile USB ST (et donc Datel) : UID0 + UID2 en 8 chiffres
/// hexadécimaux, puis les 16 bits hauts d'UID1 en 4 chiffres, majuscules (0x0800051C).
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
    // Que des chiffres et des majuscules ASCII.
    unsafe { core::str::from_utf8_unchecked(buf) }
}

fn hex(n: u8) -> u8 {
    if n < 10 { b'0' + n } else { b'A' + n - 10 }
}

/// Taille de mise à jour utilisée par la variante d'émulation `emu-update`.
#[cfg(feature = "emu-update")]
const EMU_KB: u8 = 12;

/// `08` / `09` : débranche (pull-up D+ coupé) puis redémarre, comme Datel.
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
        // Émulation seulement : mise à jour de EMU_KB Ko dès le démarrage.
        if let Ok(mut u) = Updater::new(EMU_KB) {
            ram::update(&mut u);
        }
    }
    #[cfg(feature = "emu-net")]
    ram::net();

    let bus: &'static UsbBusAllocator<UsbBus<Usb>> =
        cortex_m::singleton!(: UsbBusAllocator<UsbBus<Usb>> = UsbBus::new(Usb)).unwrap();
    let mut hid = hid::Hid::new(bus);
    let mut dev = UsbDeviceBuilder::new(bus, UsbVidPid(0x1C1A, 0x03D5))
        .strings(&[StringDescriptors::default()
            .manufacturer("Datel")
            .product("3DS Powersaves")
            .serial_number(serial())])
        .unwrap()
        .usb_rev(UsbRev::Usb200)
        .device_release(0x0200)
        .self_powered(true)
        .max_power(100)
        .unwrap()
        .max_packet_size_0(64)
        .unwrap()
        .build();

    let mut engine = Engine::new();
    engine.bus_enabled = false;
    let mut board = board::Board;
    let mut pending: Option<Report> = None;
    let mut watching = true;

    loop {
        init::feed_watchdog();
        dev.poll(&mut [&mut hid]);

        if watching {
            if dev.state() == UsbDeviceState::Configured {
                boot::ok();
                watching = false;
            } else if boot::MS.load(Ordering::Relaxed) >= boot::WINDOW_MS {
                watching = false;
                if hid.bus_reset_seen {
                    boot::fail_restart();
                }
            }
        }

        if let Some(r) = hid.take() {
            if !engine.idle() {
                // Réponse abandonnée par l'hôte : on jette ce qui restait à envoyer.
                pending = None;
            }
            match engine.on_out(&r, &mut board) {
                Action::None => {}
                Action::Reboot => reboot(),
                Action::Update(kb) => {
                    // N déjà borné par le moteur ; Updater construit ici, en RAM (pile), avant
                    // tout effacement.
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
    // Seule l'interruption écrit : lecture puis écriture suffisent (pas d'atomique RMW sur M0).
    let ms = boot::MS.load(Ordering::Relaxed);
    boot::MS.store(ms.wrapping_add(1), Ordering::Relaxed);
}

#[exception]
unsafe fn HardFault(_: &ExceptionFrame) -> ! {
    boot::fault()
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    boot::fault()
}
