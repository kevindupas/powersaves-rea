//! USB device configuration, identical to Datel (firmware doc §6.5). Shared with the descriptor
//! test on the development host (`hosttest/`).

use usb_device::bus::{UsbBus, UsbBusAllocator};
use usb_device::device::{StringDescriptors, UsbDevice, UsbDeviceBuilder, UsbRev, UsbVidPid};

/// VID/PID of the 3DS PowerSaves.
pub const VID_PID: UsbVidPid = UsbVidPid(0x1C1A, 0x03D5);

/// Builds the device: USB 2.00 (no BOS descriptor), bcdDevice 2.00, self-powered (attribute 0xC0
/// and GET_STATUS), 100 mA, 64-byte EP0, Datel strings.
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
    // The builder's `self_powered` only sets the descriptor attribute; GET_STATUS reads this one.
    dev.set_self_powered(true);
    dev
}
