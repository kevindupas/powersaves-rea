//! Configuration du périphérique USB, identique à Datel (doc firmware §6.5). Partagée avec le
//! test des descripteurs sur le Mac (`hosttest/`).

use usb_device::bus::{UsbBus, UsbBusAllocator};
use usb_device::device::{StringDescriptors, UsbDevice, UsbDeviceBuilder, UsbRev, UsbVidPid};

/// VID/PID de la PowerSaves 3DS.
pub const VID_PID: UsbVidPid = UsbVidPid(0x1C1A, 0x03D5);

/// Construit le périphérique : USB 2.00 (pas de descripteur BOS), bcdDevice 2.00, autoalimenté
/// (attribut 0xC0 et GET_STATUS), 100 mA, EP0 de 64 octets, chaînes Datel.
pub fn build<'a, B: UsbBus>(bus: &'a UsbBusAllocator<B>, serial: &'a str) -> UsbDevice<'a, B> {
    let mut dev = UsbDeviceBuilder::new(bus, VID_PID)
        .strings(&[StringDescriptors::default()
            .manufacturer("Datel")
            .product("3DS Powersaves")
            .serial_number(serial)])
        .unwrap()
        .usb_rev(UsbRev::Usb200)
        .device_release(0x0200)
        .self_powered(true)
        .max_power(100)
        .unwrap()
        .max_packet_size_0(64)
        .unwrap()
        .build();
    // `self_powered` du constructeur ne règle que l'attribut du descripteur ; GET_STATUS lit ceci.
    dev.set_self_powered(true);
    dev
}
