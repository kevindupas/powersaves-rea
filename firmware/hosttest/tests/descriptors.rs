//! The firmware answers control requests like the Datel v1.55 firmware (bytes taken from the
//! Datel image: device at 0x080025D8, configuration at 0x08002638, report at 0x08002664,
//! strings at 0x080025D4 / 0x080025EC / 0x080025FC).

use powersaves_fw_hosttest::{hid::Hid, usbdev};
use std::sync::{Mutex, MutexGuard};
use usb_device::bus::{PollResult, UsbBus, UsbBusAllocator};
use usb_device::class_prelude::*;
use usb_device::device::{UsbDevice, UsbDeviceState};
use usb_device::{Result, UsbDirection, UsbError};

#[derive(Default)]
struct State {
    setup: Option<[u8; 8]>,
    ep0_in: Vec<u8>,
    stalled: bool,
    /// Next `poll`: bus reset.
    reset: bool,
}

/// Fake bus: one SETUP packet at a time on EP0, responses captured.
struct FakeBus(&'static Mutex<State>);

impl FakeBus {
    fn s(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }
}

impl UsbBus for FakeBus {
    fn alloc_ep(
        &mut self,
        dir: UsbDirection,
        addr: Option<EndpointAddress>,
        _t: EndpointType,
        _max: u16,
        _interval: u8,
    ) -> Result<EndpointAddress> {
        Ok(addr.unwrap_or(EndpointAddress::from_parts(0, dir)))
    }
    fn enable(&mut self) {}
    fn reset(&self) {}
    fn set_device_address(&self, _addr: u8) {}
    fn write(&self, ep: EndpointAddress, buf: &[u8]) -> Result<usize> {
        if ep.index() == 0 {
            self.s().ep0_in.extend_from_slice(buf);
        }
        Ok(buf.len())
    }
    fn read(&self, ep: EndpointAddress, buf: &mut [u8]) -> Result<usize> {
        let mut s = self.s();
        match (ep.index(), s.setup.take()) {
            (0, Some(p)) => {
                buf[..8].copy_from_slice(&p);
                Ok(8)
            }
            _ => Err(UsbError::WouldBlock),
        }
    }
    fn set_stalled(&self, ep: EndpointAddress, stalled: bool) {
        if ep.index() == 0 && stalled {
            self.s().stalled = true;
        }
    }
    fn is_stalled(&self, _ep: EndpointAddress) -> bool {
        false
    }
    fn suspend(&self) {}
    fn resume(&self) {}
    fn poll(&self) -> PollResult {
        if std::mem::take(&mut self.s().reset) {
            PollResult::Reset
        } else if self.s().setup.is_some() {
            PollResult::Data { ep_out: 0, ep_in_complete: 0, ep_setup: 1 }
        } else {
            PollResult::None
        }
    }
}

struct Rig {
    state: &'static Mutex<State>,
    dev: UsbDevice<'static, FakeBus>,
    hid: Hid<'static, FakeBus>,
}

const SERIAL: &str = "0123ABCD4567";

fn rig() -> Rig {
    let state: &'static Mutex<State> = Box::leak(Box::default());
    let bus: &'static UsbBusAllocator<FakeBus> = Box::leak(Box::new(UsbBusAllocator::new(FakeBus(state))));
    // Same order as the firmware: HID class, then device.
    let hid = Hid::new(bus);
    let dev = usbdev::build(bus, SERIAL);
    Rig { state, dev, hid }
}

/// Sends a SETUP; returns the IN response, or `None` if EP0 was stalled (STALL).
fn req(r: &mut Rig, bm: u8, b: u8, value: u16, index: u16, len: u16) -> Option<Vec<u8>> {
    let mut p = [0u8; 8];
    p[0] = bm;
    p[1] = b;
    p[2..4].copy_from_slice(&value.to_le_bytes());
    p[4..6].copy_from_slice(&index.to_le_bytes());
    p[6..8].copy_from_slice(&len.to_le_bytes());
    *r.state.lock().unwrap() = State { setup: Some(p), ..Default::default() };
    r.dev.poll(&mut [&mut r.hid]);
    let s = r.state.lock().unwrap();
    if s.stalled { None } else { Some(s.ep0_in.clone()) }
}

fn get_descriptor(r: &mut Rig, bm: u8, kind: u8, index: u8) -> Option<Vec<u8>> {
    req(r, bm, 0x06, (kind as u16) << 8 | index as u16, if kind == 3 && index > 0 { 0x0409 } else { 0 }, 255)
}

fn utf16_string(s: &str) -> Vec<u8> {
    let mut v = vec![0, 3];
    for c in s.encode_utf16() {
        v.extend_from_slice(&c.to_le_bytes());
    }
    v[0] = v.len() as u8;
    v
}

const DATEL_DEVICE: [u8; 18] = [
    0x12, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0x40, 0x1a, 0x1c, 0xd5, 0x03, 0x00, 0x02, 0x01, 0x02, 0x03, 0x01,
];

const DATEL_CONFIG: [u8; 41] = [
    0x09, 0x02, 0x29, 0x00, 0x01, 0x01, 0x00, 0xc0, 0x32, // configuration
    0x09, 0x04, 0x00, 0x00, 0x02, 0x03, 0x00, 0x00, 0x00, // HID interface
    0x09, 0x21, 0x11, 0x01, 0x00, 0x01, 0x22, 0x19, 0x00, // HID
    0x07, 0x05, 0x81, 0x03, 0x40, 0x00, 0x01, // EP 0x81 IN
    0x07, 0x05, 0x01, 0x03, 0x40, 0x00, 0x01, // EP 0x01 OUT
];

const DATEL_REPORT: [u8; 25] = [
    0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x40, 0x09, 0x01,
    0x81, 0x00, 0x09, 0x01, 0x91, 0x00, 0xc0,
];

#[test]
fn device_descriptor() {
    let mut r = rig();
    assert_eq!(get_descriptor(&mut r, 0x80, 1, 0).unwrap(), DATEL_DEVICE);
}

#[test]
fn configuration_descriptor() {
    let mut r = rig();
    assert_eq!(get_descriptor(&mut r, 0x80, 2, 0).unwrap(), DATEL_CONFIG);
    // Read of the first 9 bytes (Windows, macOS): header only.
    let h = req(&mut r, 0x80, 0x06, 0x0200, 0, 9).unwrap();
    assert_eq!(h, DATEL_CONFIG[..9]);
}

#[test]
fn hid_and_report_descriptors() {
    let mut r = rig();
    assert_eq!(get_descriptor(&mut r, 0x81, 0x22, 0).unwrap(), DATEL_REPORT);
    assert_eq!(get_descriptor(&mut r, 0x81, 0x21, 0).unwrap(), DATEL_CONFIG[18..27]);
}

#[test]
fn strings() {
    let mut r = rig();
    assert_eq!(get_descriptor(&mut r, 0x80, 3, 0).unwrap(), [4, 3, 0x09, 0x04]);
    assert_eq!(get_descriptor(&mut r, 0x80, 3, 1).unwrap(), utf16_string("Datel"));
    assert_eq!(get_descriptor(&mut r, 0x80, 3, 2).unwrap(), utf16_string("3DS Powersaves"));
    assert_eq!(get_descriptor(&mut r, 0x80, 3, 3).unwrap(), utf16_string(SERIAL));
}

#[test]
fn no_bos_in_usb_2_00() {
    let mut r = rig();
    assert_eq!(get_descriptor(&mut r, 0x80, 0x0F, 0), None);
}

#[test]
fn get_status_self_powered() {
    let mut r = rig();
    assert_eq!(req(&mut r, 0x80, 0x00, 0, 0, 2).unwrap(), [1, 0], "device");
    assert_eq!(req(&mut r, 0x81, 0x00, 0, 0, 2).unwrap(), [0, 0], "interface: left to usb-device");
}

#[test]
fn standard_interface_requests_left_to_usb_device() {
    let mut r = rig();
    assert_eq!(req(&mut r, 0x81, 0x0A, 0, 0, 1).unwrap(), [0], "GET_INTERFACE");
    assert_eq!(req(&mut r, 0x01, 0x0B, 0, 0, 0), Some(vec![]), "SET_INTERFACE 0");
    assert_eq!(req(&mut r, 0x01, 0x0B, 1, 0, 0), None, "SET_INTERFACE 1 rejected");
    assert_eq!(get_descriptor(&mut r, 0x81, 0x23, 0), None, "physical descriptor: rejected");
}

#[test]
fn hid_class_requests() {
    let mut r = rig();
    assert_eq!(req(&mut r, 0x21, 0x0A, 0x0000, 0, 0), Some(vec![]), "SET_IDLE 0");
    assert_eq!(req(&mut r, 0xA1, 0x02, 0, 0, 1).unwrap(), [0], "GET_IDLE");
    assert_eq!(req(&mut r, 0x21, 0x0A, 0x7D00, 0, 0), Some(vec![]), "SET_IDLE 500 ms");
    assert_eq!(req(&mut r, 0xA1, 0x02, 0, 0, 1).unwrap(), [0x7D], "GET_IDLE");
    assert_eq!(req(&mut r, 0xA1, 0x03, 0, 0, 1).unwrap(), [1], "GET_PROTOCOL");
    // GET_REPORT, SET_REPORT: not supported (nor by Datel: everything goes through the endpoints).
    assert_eq!(req(&mut r, 0xA1, 0x01, 0x0100, 0, 64), None, "GET_REPORT");
    assert_eq!(req(&mut r, 0x21, 0x09, 0x0200, 0, 0), None, "SET_REPORT");
    // Other interface: not for us.
    assert_eq!(req(&mut r, 0xA1, 0x02, 0, 1, 1), None, "GET_IDLE interface 1");
}

fn bus_reset(r: &mut Rig) {
    r.state.lock().unwrap().reset = true;
    r.dev.poll(&mut [&mut r.hid]);
}

#[test]
fn bus_resets_counted_and_configuration() {
    let mut r = rig();
    assert_eq!(r.hid.bus_resets, 0);
    assert_eq!(r.dev.state(), UsbDeviceState::Default);
    bus_reset(&mut r);
    assert_eq!(r.hid.bus_resets, 1);
    bus_reset(&mut r);
    assert_eq!(r.hid.bus_resets, 2);
    assert_eq!(get_descriptor(&mut r, 0x80, 1, 0).unwrap(), DATEL_DEVICE);
    // SET_CONFIGURATION(1): the boot watch sees Configured.
    assert_eq!(req(&mut r, 0x00, 0x09, 1, 0, 0), Some(vec![]));
    assert_eq!(r.dev.state(), UsbDeviceState::Configured);
    assert_eq!(req(&mut r, 0x80, 0x08, 0, 0, 1).unwrap(), [1], "GET_CONFIGURATION");
    // A reset goes back to the default state and is still counted.
    bus_reset(&mut r);
    assert_eq!(r.dev.state(), UsbDeviceState::Default);
    assert_eq!(r.hid.bus_resets, 3);
}

/// The DATEL_* constants are indeed those of the Datel image (if `PS_DATEL_FW` gives its path;
/// image outside the repository).
#[test]
fn constants_identical_to_the_datel_image() {
    let Ok(path) = std::env::var("PS_DATEL_FW") else {
        eprintln!("PS_DATEL_FW not set: comparison with the Datel image skipped");
        return;
    };
    let fw = std::fs::read(path).expect("Datel image");
    assert_eq!(fw[0x25D8..0x25D8 + 18], DATEL_DEVICE);
    assert_eq!(fw[0x2638..0x2638 + 41], DATEL_CONFIG);
    assert_eq!(fw[0x2664..0x2664 + 25], DATEL_REPORT);
    assert_eq!(fw[0x25D4..0x25D8], [4, 3, 0x09, 0x04]);
    assert_eq!(&fw[0x25EC..0x25EC + 14], b"3DS Powersaves");
    assert_eq!(&fw[0x25FC..0x25FC + 5], b"Datel");
}
