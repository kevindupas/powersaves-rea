//! Failed boot tracking and safety net, as pure logic (firmware doc §7.4).
//!
//! The firmware reads the hardware (reset flags, option bytes, ST bootloader ID, clock) and
//! applies the decisions made here.
//!
//! Failed boot: watchdog reset, fault (HardFault, panic, NMI) before USB is configured, HSI48
//! clock missing, or "the host retried (at least 2 USB bus resets) without ever configuring"
//! 10 s after the first reset. On the 3rd failure in a row, page 0 is erased and the option bytes
//! are reloaded: the ST bootloader (USB DFU) takes over. The counter lives in uninitialized RAM: it
//! survives resets, not a power loss.

#[cfg(test)]
mod tests;

/// Time allowed between the first USB bus reset and the expected configuration.
pub const WINDOW_MS: u32 = 10_000;
/// Bus resets before concluding that the boot failed: a host that dislikes our descriptors retries;
/// a host that rejects the device by policy (USBGuard, VM, KVM) or suspends it only issues one.
/// The latter case must never trigger the safety net on a healthy firmware.
pub const MIN_RESETS: u32 = 2;
/// Failures in a row before the safety net.
pub const MAX_FAILURES: u32 = 3;
/// Magic of the counter in uninitialized RAM ("PSFW").
pub const MAGIC: u32 = 0x5053_4657;

/// Reset flags, `RCC_CSR >> 24` (RM0091 §6.4.14).
pub mod rst {
    /// Option byte reload (`OBL_LAUNCH`).
    pub const OBL: u32 = 1 << 1;
    /// Power-on or brown-out.
    pub const POR: u32 = 1 << 3;
    /// Independent watchdog.
    pub const IWDG: u32 = 1 << 5;
}

/// What to do after a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Restart.
    Restart,
    /// Run the safety net (page 0 erase).
    Net,
}

/// Counter read back at boot: `None` if the magic is missing.
#[inline(always)]
pub fn stored(state: [u32; 2]) -> Option<u32> {
    if state[0] == MAGIC { Some(state[1]) } else { None }
}

/// `RAM_PARITY_CHECK` (FLASH_OBR bit 14) at 0: RAM parity check enabled.
#[inline(always)]
pub fn ram_parity_on(obr: u32) -> bool {
    obr & (1 << 14) == 0
}

/// Starting counter value. Reset to zero after a power loss (POR), an option byte reload (exit from
/// an update or from the safety net) or if RAM parity is enabled: in that case the uninitialized
/// RAM is never read (a read could raise a parity error), and the counter never exceeds 2
/// (watchdog reset followed by one failure in the same session): the automatic safety net is then
/// out of service.
/// `read` is only called if the stored value matters.
#[inline(always)]
pub fn start_count(flags: u32, parity_on: bool, read: impl FnOnce() -> Option<u32>) -> u32 {
    if parity_on || flags & (rst::POR | rst::OBL) != 0 {
        0
    } else {
        read().unwrap_or(0)
    }
}

/// A watchdog reset is a failure.
#[inline(always)]
pub fn start_failed(flags: u32) -> bool {
    flags & rst::IWDG != 0
}

/// Records a failure: new counter value and what comes next.
#[inline(always)]
pub fn record(count: u32) -> (u32, Next) {
    let n = count.saturating_add(1);
    (n, if n >= MAX_FAILURES { Next::Net } else { Next::Restart })
}

/// The safety net only erases page 0 if the ST bootloader will be able to take over: read
/// protection other than level 2 (`RDPRT` = 11, bootloader disabled, RM0091 §3.3.1) and STM32F04x
/// bootloader (ID 0xA1 at 0x1FFFF6A6, AN2606 table 159).
#[inline(always)]
pub fn net_allowed(obr: u32, bootloader_id: u8) -> bool {
    (obr >> 1) & 0b11 != 0b11 && bootloader_id == 0xA1
}

/// Result of the boot watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// USB configured: the firmware works.
    Ok,
    /// At least [`MIN_RESETS`] bus resets, and no configuration 10 s after the first one.
    Failed,
}

/// Boot watch: window counted from the first USB bus reset. With no reset (no host) or only one
/// (host that rejects the device), we wait forever.
#[derive(Debug, Default)]
pub struct Watch {
    reset_at: Option<u32>,
    done: bool,
}

impl Watch {
    pub const fn new() -> Self {
        Self { reset_at: None, done: false }
    }

    /// Watch finished (once the result has been returned).
    pub fn done(&self) -> bool {
        self.done
    }

    /// To be called on every loop iteration. Returns a result only once.
    /// `bus_resets`: number of bus resets received since boot.
    pub fn step(&mut self, now_ms: u32, bus_resets: u32, configured: bool) -> Option<Outcome> {
        if self.done {
            return None;
        }
        if configured {
            self.done = true;
            return Some(Outcome::Ok);
        }
        if bus_resets > 0 && self.reset_at.is_none() {
            self.reset_at = Some(now_ms);
        }
        match self.reset_at {
            Some(t) if bus_resets >= MIN_RESETS && now_ms.wrapping_sub(t) >= WINDOW_MS => {
                self.done = true;
                Some(Outcome::Failed)
            }
            _ => None,
        }
    }
}

/// A fault counts as a failure as long as USB has not been configured.
#[inline(always)]
pub fn fault_counts(confirmed: bool) -> bool {
    !confirmed
}
