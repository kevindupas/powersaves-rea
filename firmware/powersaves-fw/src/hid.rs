//! HID interface identical to Datel's (firmware doc §6.5, descriptors taken from the image:
//! configuration at 0x08002638, report at 0x08002664).

use ps_proto::{REPORT, Report};
use usb_device::UsbDirection;
use usb_device::class_prelude::*;
use usb_device::control::{Recipient, RequestType};

/// Datel report descriptor (25 bytes): vendor page 0xFF00, 64 bytes in and out, no report
/// ID.
pub const REPORT_DESCRIPTOR: [u8; 25] = [
    0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95, 0x40,
    0x09, 0x01, 0x81, 0x00, 0x09, 0x01, 0x91, 0x00, 0xC0,
];

/// Body of the HID descriptor (type 0x21): HID 1.11, country 0, one 25-byte report descriptor.
pub const HID_DESCRIPTOR: [u8; 7] = [0x11, 0x01, 0x00, 0x01, 0x22, REPORT_DESCRIPTOR.len() as u8, 0x00];

const DESC_HID: u8 = 0x21;
const DESC_REPORT: u8 = 0x22;
const GET_DESCRIPTOR: u8 = 0x06;
const GET_IDLE: u8 = 0x02;
const GET_PROTOCOL: u8 = 0x03;
const SET_IDLE: u8 = 0x0A;
const SET_PROTOCOL: u8 = 0x0B;

pub struct Hid<'a, B: UsbBus> {
    iface: InterfaceNumber,
    ep_in: EndpointIn<'a, B>,
    ep_out: EndpointOut<'a, B>,
    idle: u8,
    protocol: u8,
    rx: Option<Report>,
    in_busy: bool,
    /// Bus resets received since boot.
    pub bus_resets: u32,
}

impl<'a, B: UsbBus> Hid<'a, B> {
    pub fn new(alloc: &'a UsbBusAllocator<B>) -> Self {
        let iface = alloc.interface();
        // Datel's order and addresses: 0x81 IN then 0x01 OUT, interrupt 64 bytes, 1 ms.
        let ep_in = alloc
            .alloc(Some(EndpointAddress::from_parts(1, UsbDirection::In)), EndpointType::Interrupt, 64, 1)
            .expect("EP 0x81");
        let ep_out = alloc
            .alloc(Some(EndpointAddress::from_parts(1, UsbDirection::Out)), EndpointType::Interrupt, 64, 1)
            .expect("EP 0x01");
        Self { iface, ep_in, ep_out, idle: 0, protocol: 1, rx: None, in_busy: false, bus_resets: 0 }
    }

    /// OUT report received, if any.
    pub fn take(&mut self) -> Option<Report> {
        self.rx.take()
    }

    /// True if the IN endpoint can accept a report.
    pub fn in_ready(&self) -> bool {
        !self.in_busy
    }

    /// Sends an IN report (only call if [`Self::in_ready`]).
    pub fn send(&mut self, r: &Report) -> bool {
        match self.ep_in.write(r) {
            Ok(_) => {
                self.in_busy = true;
                true
            }
            Err(_) => false,
        }
    }
}

impl<B: UsbBus> UsbClass<B> for Hid<'_, B> {
    fn get_configuration_descriptors(&self, w: &mut DescriptorWriter) -> usb_device::Result<()> {
        // Class 3, no subclass or protocol, no string: 09 04 00 00 02 03 00 00 00.
        w.interface(self.iface, 0x03, 0x00, 0x00)?;
        w.write(DESC_HID, &HID_DESCRIPTOR)?;
        w.endpoint(&self.ep_in)?;
        w.endpoint(&self.ep_out)
    }

    fn reset(&mut self) {
        self.rx = None;
        self.in_busy = false;
        self.bus_resets = self.bus_resets.saturating_add(1);
    }

    fn endpoint_out(&mut self, addr: EndpointAddress) {
        if addr != self.ep_out.address() || self.rx.is_some() {
            // Previous report not processed yet: do not read, the endpoint stays in NAK.
            return;
        }
        let mut buf = [0u8; REPORT];
        if let Ok(n) = self.ep_out.read(&mut buf) {
            // Short packet (never seen with hidapi): padded with zeros.
            buf[n..].fill(0);
            self.rx = Some(buf);
        }
    }

    fn endpoint_in_complete(&mut self, addr: EndpointAddress) {
        if addr == self.ep_in.address() {
            self.in_busy = false;
        }
    }

    fn control_in(&mut self, xfer: ControlIn<B>) {
        let req = *xfer.request();
        if req.recipient != Recipient::Interface || req.index != u8::from(self.iface) as u16 {
            return;
        }
        match (req.request_type, req.request) {
            (RequestType::Standard, GET_DESCRIPTOR) => match (req.value >> 8) as u8 {
                DESC_REPORT => xfer.accept_with_static(&REPORT_DESCRIPTOR).ok(),
                DESC_HID => {
                    let mut d = [0u8; 9];
                    d[0] = 9;
                    d[1] = DESC_HID;
                    d[2..].copy_from_slice(&HID_DESCRIPTOR);
                    xfer.accept_with(&d).ok()
                }
                // Other descriptor: left to usb-device (which will reject it).
                _ => None,
            },
            (RequestType::Class, GET_IDLE) => xfer.accept_with(&[self.idle]).ok(),
            (RequestType::Class, GET_PROTOCOL) => xfer.accept_with(&[self.protocol]).ok(),
            (RequestType::Class, _) => xfer.reject().ok(),
            // Standard requests (GET_STATUS, GET_INTERFACE…): handled by usb-device.
            _ => None,
        };
    }

    fn control_out(&mut self, xfer: ControlOut<B>) {
        let req = *xfer.request();
        if req.recipient != Recipient::Interface || req.index != u8::from(self.iface) as u16 {
            return;
        }
        match (req.request_type, req.request) {
            (RequestType::Class, SET_IDLE) => {
                self.idle = (req.value >> 8) as u8;
                xfer.accept().ok()
            }
            (RequestType::Class, SET_PROTOCOL) => {
                self.protocol = req.value as u8;
                xfer.accept().ok()
            }
            (RequestType::Class, _) => xfer.reject().ok(),
            // Standard requests (SET_INTERFACE…): handled by usb-device.
            _ => None,
        };
    }
}
