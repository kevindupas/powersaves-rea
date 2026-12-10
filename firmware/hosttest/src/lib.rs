//! Reuses the firmware's USB source files as is, to test them with a fake bus.

#[path = "../../powersaves-fw/src/hid.rs"]
pub mod hid;
#[path = "../../powersaves-fw/src/usbdev.rs"]
pub mod usbdev;
