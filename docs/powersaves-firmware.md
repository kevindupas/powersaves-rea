# PowerSaves AS233: hardware and Datel firmware (analysis)

Goal: write an **open source firmware** for the PowerSaves (same USB protocol, plus the delay after
the `00` prefix of infrared cards), installable from the app as a plugin.

> Sections 1 to 7 were written **before** the real attempt and cover firmware v1.55. The attempt
> failed and the device is lost: read **section 8** before sending anything.

## 1. Hardware (photos of the board, December 2026)

- Microcontroller: **STM32F042F6P6** (ST, Cortex-M0, 32 KB of flash, 6 KB of RAM, crystal-less USB,
  TSSOP-20).
- Regulator: 1117 3.3 V (AMS1117-3.3).
- Round test pads are connected to microcontroller pins (probably SWD, to check).
- ST bootloader in ROM (USB DFU, `0483:DF11`): cannot be erased. It is entered with BOOT0 at 3.3 V
  at startup. **This is the safety net** if the flash is empty or broken. BOOT0 pin: to check in the
  ST datasheet (DS10050, TSSOP-20 pinout) before any flashing.

## 2. Where to find the Datel firmware (extract it yourself, do not commit it: proprietary)

1. Official software v1.55 (codejunkies.com, licence key from the manual):
   `powersaves3ds-software-155.zip` (Windows) and `powersaves3DS-mac-155.zip`.
2. The Windows zip contains `powersaves_setup_v1.55.exe` (Inno Setup 5.5). Open it without running it:
   `innoextract -s -d out powersaves_setup_v1.55.exe` → `out/app/PowerSaves3DS.exe`.
3. In `PowerSaves3DS.exe`, the firmware is stored **in the clear** at offset **0x64AD88**, about
   **0x2B88** bytes (11 KB). Signature: vector table, stack `0x200008A8`, reset `0x0800025D`.
   The Mac app does not contain it in this form.
4. Disassemble (Homebrew LLVM):
   ```
   llvm-objcopy -I binary -O elf32-littlearm --rename-section .data=.text,alloc,load,code fw.bin fw.elf
   llvm-objdump -d --triple=thumbv6m-none-eabi fw.elf      # addresses must be offset by 0x08000000
   ```

## 3. Structure of the Datel firmware

- Linked at **0x08000000**: full flash image, **with no separate bootloader**.
- Reset (0x0800025C): copies the vector table (0x08000000–0x080000C0) to RAM at 0x20000000
  (SRAM remap, the Cortex-M0 has no VTOR), then runs the C init at 0x080000C0.
- Section copy table (0x080001A0): notably the **code executed from RAM**, copied from flash
  0x080026E0 to RAM **0x200000C0–0x200004CC**.
- RAM variable 0x20000544 initialised to 0x08000000 (write address of the update).

## 4. Update protocol (command `0x99`)

Handler in the firmware at 0x08000C3C (`cmp r3, #0x99`): disables interrupts, reads byte 1 of the
report (**N**), then calls the RAM function **0x20000440** with N. This function:

1. end = 0x08000000 + N × 1024;
2. unlocks the flash (FLASH 0x40022000, KEYR keys);
3. **erases the whole flash** (function 0x20000264: MER bit then STRT bit of FLASH_CR);
4. loops (function 0x200002F8): waits for a USB OUT packet (direct polling of the USB peripheral,
   0x40005C00), writes its contents as half-words starting at 0x08000000, until the end is reached;
5. locks the flash, disconnects USB (BCDR, 0x40005C58), waits briefly;
6. restarts (0x20000428: AIRCR = 0x05FA0004).

So: report `[99, N]`, then N KB of raw firmware in 64-byte packets. **No signature, no encryption,
no checksum.** Size of the Datel v1.55 firmware: N = 11.

Details re-read in the disassembly (December 2026, step 1):

- Only byte 0 (`0x99`) is tested; N = byte 1, with no bound. Bytes 2 to 63 are ignored.
  Before the call, OUT endpoint 1 is re-armed (64 bytes) and interrupts are disabled.
- End = `*(0x20000544)` (0x08000000) + N × 1024. Erase: wait on BSY (timeout 0xB0000 iterations),
  MER, STRT, wait, MER cleared. Erase errors are not checked.
- Receive loop: reads `USB_ISTR` (0x40005C44); if CTR and EP_ID = 1, and `EP1R.CTR_RX`, clears
  CTR_RX, reads `COUNT_RX` in the BTABLE, copies the packet from the PMA to the buffer, then programs
  it **4 bytes at a time** (two half-words, PG) at the current address. A packet whose length is not
  a multiple of 4 is rounded up (leftover bytes from the buffer). PGERR and WRPRTERR errors are not
  checked. The end test is done **after each whole packet**: the packets that follow are ignored
  (restart).
- After the end: LOCK, USB pull-up turned off (BCDR.DPPU), wait of about 16 M iterations, reset.
- Consequence: the image sent must be filled up to N × 1024 bytes (`FF` fill), in output reports of
  64 data bytes (65 with report ID 0 on the hidapi side).
- **N too large** (for example `99 44 …` → N = 68, end at 0x08011000): the write would run past the
  end of the 32 KB flash. Never send N > 32.
- **Datel software v1.55 (`PowerSaves3DS.exe`, JUCE app)**: no code building a `0x99` report was
  found (reports are built by `movw $0xCC00, -0x50(%ebp)`: commands 0x02, 0x04, 0x06, 0x08,
  0x09, 0x10, 0x11, 0x12, 0x30, and 0x13–0x15 through a variable); the firmware image is not
  referenced by any absolute address; there is no "DFU" string. So the v1.55 software does not seem
  to use this update. The origin of `99 44 46 55` ("\x99DFU", old documentation) remains unknown. This
  does not matter to us: the firmware handler has been read in full, and it is the one that will
  receive our first upload; and to put the Datel firmware back, our own tool will send it (`99 0B` +
  the image re-extracted locally).

### Risks

- **The Datel loader hangs forever on any other USB activity during reception**
  (loop 0x200002F8, re-read in December 2026): it reads `USB_ISTR`; if `CTR` is set for
  endpoint 0 (control request) or for endpoint 1 without `CTR_RX` (IN report completed), it
  re-reads `ISTR` without ever clearing the flag (0x2000031C → 0x20000314 → 0x2000031C, and `bge` at
  0x20000346). Since word 0 is written first, a hang leaves a partial flash with valid
  vectors. Hence, on the host side: exclusive open, 100 ms of silence before `99`, no other
  program or USB inventory tool during the upload, no interruption (Ctrl-C, sleep).
- The erase is total and immediate. An interrupted transfer or a firmware that does not start = no
  more application USB: recovery only through the ST bootloader (BOOT0).
- Our firmware must keep an equivalent update command (same `99 N` format) so that later updates go
  through USB, and so that the Datel software can put its own firmware back.
- **STM32F04x "empty check": confirmed** (RM0091 rev 10 §2.5, AN2606 rev 71 pattern 6 and
  §16). See section 7.1 for the exact conditions.
  - To benefit from it, our `0x99` handler writes **page 0 (vector table)
    last**.
  - The Datel loader writes in order (0x08000000 first): the first flash does not benefit from it,
    only our own later updates do.

## 5. To do (in order)

1. ~~Read in the disassembly: pinout, SPI, USB descriptors, HID report format.~~ Done:
   section 6.
2. ~~Check byte N and the packet size.~~ Done on the firmware side (section 4). On the Datel
   software side: no `0x99` upload found, see section 4.
3. ~~Locate BOOT0 (datasheet) and prepare the safety net.~~ Done: section 7.
4. Write the firmware (plan: section 7), same USB protocol as `crates/powersaves`, with the
   ~60 µs delay after `00` (IR cards), and the `99 N` command.
5. Upload tool in the `powersaves` crate (outside the read-only allowlist: separate module,
   explicit confirmation), then a plugin in the app.

## 6. Detailed analysis of the Datel v1.55 firmware (step 1, December 2026)

Image: 0x2B88 bytes, SHA-256 `17b24cbf16a016d794c47aca462c8b7257520619ea4c9ec39070a1d88ddc357c`
(bytes 0x64AD88–0x64D910 of `PowerSaves3DS.exe`). Addresses below are in flash (0x08……) or in
RAM (0x20……). C code compiled with the ST "Standard Peripheral" library and the ST USB device
stack (`GPIO_InitTypeDef`, `USBD_HandleTypeDef` structures).

### 6.1 Clock and startup

- `SystemInit` (0x08000324): HSI48 turned on (RCC_CR2.HSI48ON), SYSCLK = HSI48 (48 MHz), FLASH_ACR =
  0x11 (prefetch, 1 wait state). No crystal.
- USB: clocks of the USB peripheral and the CRS enabled (APB1 bits 23 and 27), CRS synchronised to
  the USB SOF (CFGR.SYNCSRC = 2), AUTOTRIMEN and CEN (functions 0x08000F58–0x08000FAC).
- `main` (0x0800028C): GPIOA/B/C/F clocks, **all pins set to analog** (GPIOA 0–7,
  GPIOB, GPIOC, GPIOF), then **PB8 as output at 1**, SYSCFG.MEM_MODE = 3 (SRAM at 0, vectors copied),
  `USBD_Init`, then an empty loop: everything happens in the USB interrupt (IRQ 31, 0x080003D4).
- SYSCFG.PA11_PA12_RMP is not set: USB works anyway on this package.
- The option bytes are never touched (no OPTKEYR key in the image).
- PA13/PA14 (SWD) are never reconfigured: SWD remains usable while the firmware is
  running.

### 6.2 Pinout (all GPIO, no hardware SPI, no timer)

| MCU pin | TSSOP-20 pin (to check, DS10050) | Deduced role |
|---|---|---|
| PA0–PA7 | 6–13 | cartridge data bus D0–D7 (written in one go through ODR, byte = D7…D0) |
| PA7 | 13 | also **MOSI** of the save chip (= D7) |
| PA6 | 12 | also **MISO** of the save chip (= D6) |
| PB1 | 14 | cartridge **CLK** (ROM bus and SCK of the save chip) |
| PF0 | 2 | **/CS1** (ROM), active low |
| PF1 | 3 | **/CS2** (SPI save chip), active low |
| PB8 | 1 (BOOT0/PB8) | **cartridge power**, active at 0 (1 at startup and on `0x10`) |
| PA11/PA12 | 17/18 | USB |
| PA13/PA14 | 19/20 | SWD (unused) |

- PAn = Dn mapping: deduced from the whole-byte write to ODR (the ROM headers read are
  correct, so there is no permutation).
- The cartridge /RES is not driven by any pin: reset is done by cutting the
  power (PB8).
- **PB8 is also BOOT0**: if pin 1 really is BOOT0/PB8 (to check in DS10050), the cartridge power
  circuit is connected to it. To be measured before relying on BOOT0 as a safety
  net (idle level, pull resistor).
- GPIO speed: 50 MHz ("level 3") for the outputs.

### 6.3 Software SPI (save chip), function 0x0800085C

Mode 0, MSB first, with no delay at all. For each bit: CLK to 0; MOSI = bit; CLK to 1; read MISO
(PA6). About 25 cycles per bit at 48 MHz, i.e. **~2 MHz**, constant. Nothing waits after the `00`
byte of infrared cards: this is the cause of the read failure (section 7 of the protocol document).

### 6.4 ROM bus (NTR/CTR)

- Writing a byte (0x080007F4): PA0–7 as outputs, then for each byte: CLK to 0, ODR = byte, CLK to
  1; PA0–7 go back to inputs at the end.
- Reading a byte: CLK to 0, read IDR (PA0–7), CLK to 1.
- **No latency wait** after the NTR command (`0x13`): hence the observed `00 FF…` preamble and
  shifted header.
- `0x14` (CTR) and `0x30`: after the command, clock pulses until **D0 goes to 1**. With
  `0x30`, every 0x200 bytes of response: 4 clock pulses, then the same wait on D0.
  These waits have **no timeout** (possible hang without a cartridge).
  - Exact sequence after the command (0x08000E20): CLK = 0, CLK = 1 (one full pulse), then
    CLK = 0, read D0; while D0 = 0: CLK = 1, CLK = 0, read again; finally CLK = 1.
  - With `0x30` (IN handler, 0x080008EE): counter reset to 0 at the start, + 64 after each
    report (even the last one, even if incomplete). After a report: if nothing is left, 4 pulses if
    the counter equals 0x200, then /CS1 = 1; otherwise, if the counter equals 0x200: 4 full pulses,
    same wait on D0, counter to 0; then the next report is read.

### 6.5 USB

- Device: USB 2.0 full speed, class 0, 64-byte EP0, **VID 0x1C1A, PID 0x03D5**,
  bcdDevice 0x0200, strings 1 "Datel", 2 "3DS Powersaves", 3 serial number derived from the UID
  (0x1FFFF7AC–0x1FFFF7B4, like the ST stack), language 0x0409.
- Configuration (41 bytes): 1 interface, self-powered (0xC0), 100 mA. HID interface (class 3,
  no subclass), 2 endpoints: **0x81 IN interrupt 64 bytes, 1 ms** and **0x01 OUT interrupt
  64 bytes, 1 ms**. HID descriptor 1.11, country 0.
- Report descriptor (25 bytes):
  `06 00 FF 09 01 A1 01 15 00 26 FF 00 75 08 95 40 09 01 81 00 09 01 91 00 C0`
  (vendor page 0xFF00, 64 bytes in, 64 bytes out, no report ID).
- Class requests: GET/SET_IDLE, GET/SET_PROTOCOL handled (variables 0x200006BC–0x200006C8).

### 6.6 Report format (OUT handler 0x08000AA4, IN handler 0x080008C8)

64-byte OUT report (the `0x00` ID added by hidapi does not go over the wire):

| Byte | Contents |
|---|---|
| 0 | command |
| 1–2 | command length (u16 LE), stored at 0x200006CC |
| 3–4 | response length (u16 LE), stored at 0x200006D0 |
| 5–63 | first 59 bytes of the command |

- **Command spanning several reports: supported** for `0x13`, `0x14`, `0x15`, `0x30`. As long as
  command bytes remain, the state (0x200006C0) keeps the code, and each following OUT report provides
  **64 raw bytes** of command (no header). /CS stays active during the whole command.
- Response: in 64-byte IN reports. The first is sent at the end of the command, the
  following ones from the "IN complete" interrupt. The last report is filled with the rest of the
  buffer (meaningless bytes beyond the requested length).
- **/CS is released at the end of each command** (last response byte sent, or immediately if
  the response is empty). One command = one chip select.
- Until the state has returned to 0, an OUT report is taken as the continuation of a command, even if
  it starts with a code: hence the need to read the whole response (or drain the queue) before the
  next command.

| Code | Effect in the firmware |
|---|---|
| `0x02` TEST | 64-byte response: `41 70 70` ("App") then the rest of the IN buffer |
| `0x08`, `0x09` | turns off the USB pull-up (BCDR.DPPU) then resets (AIRCR) |
| `0x10` | powers off the cartridge: PA0–7, GPIOB (except PB8), GPIOC, GPIOF to analog, PB8 = 1 |
| `0x11`, `0x12`, `0x20` | **identical**: PB8 = 0 (power), /CS1 = /CS2 = 1, CLK = 1 as output, PA0–7 as inputs |
| `0x13` NTR | /CS1 = 0, command on the ROM bus, response read without waiting |
| `0x14` CTR | same, with a wait for D0 = 1 before the response |
| `0x30` | CTR read in blocks of 0x200 with a wait on D0 between blocks |
| `0x15` SPI | /CS2 = 0, PA7 as output, command then response, read while sending `FF` |
| `0x16` | like `0x15`, then sends `FF` until **bit 0 reads as 0** (WIP wait) before the response |
| `0x17` | like `0x15` |
| `0x99` | firmware update (section 4) |
| others | ignored (the endpoint is simply re-armed) |

Flaws of the Datel firmware not to reproduce:
- `0x16`/`0x17` with a non-empty response: the IN handler does not process them, the state stays
  stuck (no more commands, not even `0x08`, until unplugged). Usable only with
  an empty response.
- Waits with no timeout (D0, WIP).
- Commands and responses processed inside the USB interrupt.

### 6.7 What this means for our firmware

- Same VID/PID, same descriptors, same report format and same state machine (commands spanning
  several reports, /CS per command): `crates/powersaves`, powerslaves and nabu.tools work
  unchanged.
- SPI: add the wait after the first byte when it is `00` (IR cards, ~60 µs, to be tuned),
  and allow the clock to be slowed down (1 MHz for the `00` byte, GBATEK).
- Timeouts everywhere (D0, WIP), and `0x16` fixed.
- Keep `0x99 N` with the same format (N ≤ 32), so that later updates go through
  USB and the Datel firmware can be put back.
- Do not touch the option bytes, nor PA13/PA14 (SWD).

## 7. Firmware plan (step 2, approved December 2026)

### 7.1 Checks in the ST documentation

Sources: RM0091 rev 10, AN2606 rev 71, STM32F042x4/x6 datasheet DocID025832 rev 5 (downloaded from
st.com, outside the repository).

- **Empty check** (RM0091 §2.5, F04x and F09x only): an internal flag is updated **when the
  option bytes are loaded** (power-on, or `OBL_LAUNCH` bit of `FLASH_CR`). It is 1
  if the word at 0x08000000 reads as `FFFFFFFF`. If BOOT0 selects the main flash and the flag
  is 1, the chip boots into the ST bootloader. An NVIC reset does **not** reload the flag.
- **BOOT0** (DocID025832 table 13): TSSOP20 pin 1 = `PB8-BOOT0`. BOOT0 comes from the pin if
  `BOOT_SEL` = 1, otherwise from the `nBOOT0` bit of the option bytes (RM0091 §2.5 and §4). Unusable
  without touching the board: only the empty check matters to us.
- **ST bootloader** (AN2606 §16): 13 KB at 0x1FFFC400, 6 KB of RAM, HSI48 + CRS, USART1, USART2,
  I2C1, **USB DFU**. On TSSOP20, USB goes through PA11/PA12 remapped to pins 17/18: the
  bootloader only supports this from **V10.1** onwards ("dynamic support of USART/USB interfaces on
  PA11/12 IOs for small packages"). Known V10.1 issue: failures with some fast USB
  controllers, worked around with a hub. Version byte: 0x1FFFF6A6 (AN2606, version
  table, expected value 0xA1).
- AN2606 note: it is impossible to jump to the ST bootloader from user code, unless the
  first word of the flash is empty. Hence our safety net: erase page 0 then `OBL_LAUNCH`.

**PA11/PA12 remap: Datel does not do it, and USB works.** The documentation (RM0091 §9.1.1, note 5 of
table 13) and the ST forum say that USB on TSSOP20 requires `PA11_PA12_RMP` (bit 4 of
`SYSCFG_CFGR1`). Recorded by emulating (Unicorn) all the register writes of the Datel init,
from reset to the main loop:
- vectors copied from 0x08000000 to 0x20000000 (0xC0 bytes), then `SYSCFG_CFGR1` = 3
  (`MEM_MODE` = SRAM at 0);
- **`RCC_APB2ENR` is never written**: SYSCFG stays unclocked, so the previous write is very
  probably ignored (with no consequence: the vectors in flash are the same);
- no PA11/PA12 remap;
- `RCC_AHBENR` = 0x004E0000 (GPIOA, B, C, F), `RCC_APB1ENR` |= USBEN then CRSEN,
  `RCC_CFGR3` = 0 (USB on HSI48), `RCC_CR2` = HSI48ON, `FLASH_ACR` = 0x11, `RCC_CFGR` SW = HSI48;
- CRS: `CRS_CFGR` SYNCSRC = USB SOF, `CRS_CR` AUTOTRIMEN then CEN;
- USB: `USB_CNTR` FRES then 0, `ISTR` = 0, `BTABLE` = 0, `CNTR` = 0xBF00, `USB_BCDR` DPPU.

Decision: our init reproduces Datel's exactly (no remap, no SYSCFG), since that is the one
that works on this board. The ST bootloader handles its own pins (V10.1+).

### 7.2 Language and structure

Rust `no_std`, `stm32f0xx-hal` (feature `stm32f042`), `usb-device` + `stm32-usbd`. Same language as
`crates/powersaves`, USB stack proven on the F042, logic testable on the Mac. HID class written by
hand to reproduce the Datel descriptor bit for bit.

- `crates/ps-proto` (`no_std`, pure logic, tested on the Mac): report parsing, commands
  spanning several reports, state machine, update planner.
- `firmware/powersaves-fw` (target `thumbv6m-none-eabi`): HSI48 + CRS clock modelled on Datel's,
  GPIO (SPI and ROM bus in software), USB, flash.
- `crates/powersaves/src/update.rs` (step 4): outside the allowlist, explicit confirmation.

### 7.3 `99 N` update

- Same protocol on the host side: N, then the 64-byte packets in order, N ≤ 32.
- The firmware (`ps-proto::update`) erases everything, checks that the flash is empty (word 0 first,
  up to 4 attempts: page 0 erase then mass erase), programs and reads back each word as it
  goes **except word 0** (initial stack pointer), kept in RAM. At the end: CRC of the whole
  image read back, vector check (stack, reset, NMI, HardFault), then word 0 at the very
  end. Power cut along the way: word 0 = `FFFFFFFF`, so ST bootloader the next time it is plugged in.
- Residual risks: word 0 is written as two half-words, and a power cut between the two (~50 µs)
  leaves a word that is neither empty nor valid (stack 0xFFFFxxxx): **recovered** since the startup
  check was added (7.4), as it never touches the stack and sees the wrong CRC. Still impossible to
  eliminate: an interrupted mass erase leaves undetermined contents.
- Requirements for the firmware:
  - the whole update path in RAM, `Updater` built **before** the erase, no call
    to flash afterwards (neither `memcpy`/`memset` from compiler_builtins, nor the panic path);
  - after an error as after a success, restart through `OBL_LAUNCH` (reloads the option
    bytes, hence the empty check), never through an NVIC reset: otherwise the chip boots from an
    empty flash and hangs until unplugged;
  - give up if no packet arrives for a few seconds, and reject a packet of less
    than 64 bytes (Datel rounds up);
  - on the host side (step 4): check that the device is idle (`TEST` → "App") just before
    `99 N`, otherwise a multi-report command in progress would swallow `99 N` and the image as
    bus data (Datel behaviour preserved).
- Never write the option bytes.

**Main loop.** The waits (D0 up to ~0.5 s, WIP up to ~4 s, without a cartridge or with a
stuck chip) must not starve USB: in firmware no. 2, `usb-device` will be serviced in
the USB interrupt (control requests answered during a wait), with the command engine
running in the main loop with a queue of one OUT report. The bootstrap, which has no cartridge
commands and therefore no long waits, services `usb-device` by polling in the main loop.

### 7.4 First firmware: minimal "bootstrap"

Sent through the Datel loader (in order, with no safety net). It must therefore be minimal:
- identical USB HID, `TEST` (0x02), `0x99`;
- `0xE0`, read-only: option bytes, ST bootloader identifier, reset flags, failure
  counter, UID, and reading of the flash and system memory (to identify the version of the
  ST bootloader before relying on its DFU). The remap state is not included: `SYSCFG` is
  not clocked in this firmware (as in Datel's), so reading it would tell nothing;
- **software safety net** (decisions in `ps_proto::boot`, tested on the Mac):
  - failure = watchdog reset, fault (HardFault, NMI, panic) while USB is not yet
    configured, HSI48 clock missing, or "at least 2 USB bus resets and no configuration
    10 s after the first". With no host, or with a single reset (host that refuses the device by
    policy: USBGuard, VM, KVM; or that suspends it), it waits indefinitely: a healthy
    firmware must never be erased because the host does not want it;
  - the counter (uninitialised RAM, `PSFW` marker) restarts from zero after a power cut (POR) or an
    option byte reload (exit from an update or from the safety net);
  - on the 3rd consecutive failure: erase page 0 then `OBL_LAUNCH`, retried until the reset
    happens. The ST DFU bootloader then starts, recoverable from the Mac (`dfu-util`), if its
    version allows it (7.1);
  - the safety net erases **nothing** (plain reset) if the ST bootloader could not take over:
    read protection level 2 (`RDPRT` = 11, bootloader disabled) or identifier at 0x1FFFF6A6
    different from 0xA1 (0x1FFFF6A6 is the bootloader identifier, not its version: strict equality);
  - RAM parity enabled (option byte `RAM_PARITY_CHECK` at 0): reading a byte never written
    since power-on raises an NMI. `__pre_init` then zeroes the whole RAM before
    returning (RM0091: initialise the whole SRAM); without this, the stack and `memcpy` would read
    RAM that was never written and the NMI would cause a restart loop, with no USB and no safety net
    (found by the review before the first upload; the Datel firmware is not affected: its NMI does
    nothing). The counter, reset to zero, never exceeds 2 and the automatic safety net is out of
    action. Parity disabled: RAM left untouched (the counter must survive). To be read through `0xE0`
    as soon as the bootstrap is running.
- **image check at startup** (`src/early.rs`, `ps_proto::seal`): the image ends
  with an 8-byte seal (`SEAL` + zlib CRC32 of everything before it, added by
  `emu/check.sh`). Before RAM is even initialised, `__pre_init` (assembly, placed right
  after the vector table, never touching the stack) recomputes the CRC (~100 ms at 8 MHz for
  13 KB, ~260 ms for 32 KB, estimated from the cycle count; watchdog fed at every word).
  Seal missing or CRC wrong: if the
  safety net is allowed (same conditions as above), it copies to RAM a self-contained routine that
  erases page 0 then triggers `OBL_LAUNCH` → ST bootloader. Since the Datel loader writes in order,
  this whole path (vectors, `bl __pre_init` at the start of `Reset`, `__pre_init`, routine) is in
  place after **9 packets** out of 208: a Datel upload interrupted beyond that point (Datel loader
  hang, §4) is recovered by unplugging and replugging the PowerSaves (the ST DFU bootloader appears:
  0483:DF11). **One window without recovery remains: a hang during packets 1 to 8**
  (~512 bytes, ~4 % of the upload, less than a tenth of a second) leaves a chip that starts neither
  our code nor the ST bootloader. It cannot be reduced further (vector table, `__pre_init`
  and routine are already minimal). An image without a seal must never be sent: `psfw`
  refuses it. The seal is checked at the end of the file; `emu/seal.py` guarantees at build time that
  this end is indeed the one `__pre_init` computes (a badly sealed image would erase itself,
  with no damage);
- **manual way out**: send `99 01` then nothing. The firmware erases everything, waits 5 s, gives up
  (word 0 empty) and reloads the option bytes: the ST DFU bootloader starts. This only requires a
  firmware that still responds over USB.
- rejected during review: reading the remap state (`SYSCFG` not clocked, see above) and a dedicated
  USB control request that erases page 0 (such a request sent by mistake, by a
  driver or an inventory tool, would destroy the firmware; `99 01` is enough).

**What the safety net does not guarantee (review no. 2).** In a real failure, the ST bootloader is the
only possible recovery, safety net or not (a restart loop is no better); the safety net
only gets there without BOOT0. Two unknowns about this bootloader, to be resolved **right after
installing the bootstrap**, before any other upload:
- **version**: 0xA1 is the identifier of F04x bootloaders V10.0 *and* V10.1; USB on PA11/PA12
  in TSSOP20 is only guaranteed in V10.1 (7.1). Dump the system memory (0x1FFFC400–0x1FFFF7FF,
  readable whatever the protection level) through `0xE0` and work out the version from it;
- **protection level 1**: in bootloader mode, the main flash is inaccessible (a read
  raises a bus error, RM0091 §3.3.1). Disassemble the startup of the dumped bootloader to check that
  it does not read the flash before testing the protection. At level 1, DFU also refuses writes:
  recovery = `dfu-util -a 0 -s 0x08000000:unprotect:force` (erases the whole flash and goes back to
  level 0, AN2606 §16 / AN3156), then `dfu-util -a 0 -s 0x08000000:leave -D
  firmware/powersaves-fw/target/bootstrap.bin` (**sealed** image: a raw image straight out of
  objcopy would erase itself at startup and lead back to DFU). Recommended
  host setup: behind a USB 2.0 hub (known V10.1 issue with fast controllers).

If either of these two checks fails, nothing more is sent through `0x99` (every failed update
would lead to the same bootloader) and we discuss it again.

The cartridge functions (SPI with a pause after `00`, ROM bus) come in firmware no. 2, sent
through our `0x99`. The empty check protects it from an interrupted transfer; an image transferred in
full but with broken code (valid vectors) is only caught by the safety net: firmware no. 2 therefore
keeps `ps_proto::boot` (startup monitoring and safety net) as is.

### 7.5 Tests: each point checked by two independent methods

| What | Check 1 | Check 2 |
|---|---|---|
| Protocol | `cargo test` on `ps-proto` | cases taken from the disassembled Datel behaviour |
| Update | planner tests | emulation (Unicorn) of the real routine: simulated power cut at each packet, first word `FFFFFFFF` until the end |
| Image | script: ≤ 32 KB, stack in RAM, valid reset vector, no access to `FLASH_OPTKEYR`, no `bl`/`blx` from the update path (in RAM) to flash | review of the disassembly of the final image |
| USB | `firmware/hosttest`: the real `hid.rs` and `usbdev.rs` behind a fake bus, responses to control requests compared byte by byte with those recorded from the Datel image (device, configuration, HID, report, strings, GET_STATUS, HID requests, bus resets and SET_CONFIGURATION; constants re-read from `fw.bin` when it is provided) | emulation of the init up to USB (`emu/trace_init.py`, register trace reviewed against Datel's) |
| Startup check | `ps_proto::seal` tests (zlib reference CRC, every modified byte detected); `check.sh`: seal, placement (`__pre_init` at 0x080000C0, critical path within the first 9 packets), no call or jump outside the startup code, no stack access, cortex-m-rt `Reset` (pinned at 0.7.7) limited to r0–r3, copied routine self-contained | emulation of `bootstrap.bin`: full image intact and `__pre_init` returns (all protection levels); Datel upload cut after 9 to 200 packets, damaged byte, missing seal, half-written word 0 → page 0 erased from RAM then `OBL_LAUNCH`; level 2 or unknown bootloader → `__pre_init` returns, nothing erased. Mutations done by hand (not replayed by the script): CRC ignored, routine executed from flash, `push` put back → detected. Not modelled: busy flash (BSY never set in the emulation) |
| Safety net | `ps_proto::boot` tests (counter, window, 2 resets minimum, safety net allowed) | emulation of the real startup of `bootstrap.bin` (reset flags, preloaded uninitialised RAM, RAM parity; with parity enabled, tracking of every RAM byte: whole RAM zeroed, no read of a never-written byte up to the main loop, mutations checked) and of the safety net: only page 0 erased on the 3rd failure; nothing erased at level 2, with an unknown bootloader, after POR/OBL |
| Code | self-review | independent review (done for `ps-proto`: 2 blocking and 5 important issues fixed; for the firmware: no blocking issue, 10 points fixed, then a 2nd review: 4 important and 8 minor issues handled, see the git history) |

Possible dress rehearsal: send the Datel image itself back through `0x99` (touches the flash: explicit
go required).

**No upload until everything is green, then an explicit go from the owner just before.**

### 7.6 Upload tool (step 4)

Module `crates/powersaves/src/firmware.rs`, separate from the read-only allowlist (its own
send path, limited to `TEST`, `0xE0` and `99`), and tool `cargo run --example psfw`:

| Command | Effect |
|---|---|
| `psfw check <image>` | checks the image (≤ 32 KB, vectors, seal, SHA-256), **does not open the PowerSaves** |
| `psfw info` | `TEST` then `0xE0`: Datel or open source firmware, protection, RAM parity, ST bootloader, failure counter, UID |
| `psfw dump-system` | system memory (ST bootloader + option bytes) to `backups/powersaves/` (open source only) |
| `psfw dump-flash` | whole flash to `backups/powersaves/` (open source only) |
| `psfw flash <image> --sha <sha256> [--datel-restore <fw.bin>]` | see below |

`flash`, in order:
1. image checked (same vector checks as the firmware, `ps_proto::update::check_vectors`,
   vectors within the file itself), filled with `FF` up to N × 1024; its SHA-256 must
   match `--sha`; valid seal required (except for the Datel v1.55 image);
2. asks to remove the cartridge, close any other program and replug the PowerSaves
   (Datel firmware state reset), then **exclusive open**;
3. `TEST` → "App", otherwise nothing is sent; identification through `0xE0` (no response = Datel,
   rechecked with a second `TEST`);
4. Datel firmware: `--datel-restore` required (SHA-256 of v1.55 checked, copy placed in
   `backups/powersaves/`); open source firmware: current flash read twice, compared, backed up;
5. confirmation: type exactly `FLASH <first 8 characters of the SHA-256>` (tied to the image);
6. just before: re-identification (must be the firmware displayed), 100 ms of silence; Ctrl-C,
   Ctrl-\, SIGTERM and terminal closing (SIGHUP) ignored, progress display that cannot
   make the upload fail, sleep prevented (`caffeinate`); `99 N` (byte 1 = N, rest zero), pause of
   200 ms, N × 16 packets of 64 bytes. Failure during an upload from Datel: dedicated message, no
   automatic retry;
7. reopening (exclusive, up to 15 s, disconnection awaited for 3 s), `TEST` → "App" (3 attempts),
   the firmware must be that of the image (Datel only for the Datel v1.55 image), then for
   ours the whole image is read back through `0xE0` and compared.

Tests without hardware (`cargo test -p powersaves`): a fake device runs the real engine and
the real `Updater` from `ps-proto` on an in-memory flash, another imitates the Datel loader. Upload
from Datel then read-back, upload through our firmware, read-back that detects a wrong byte, USB
cut (word 0 left empty), nothing sent without "App" (silent device, silent second `TEST`, Datel in the
middle of a `0x15` command from another program), unexpected response to `0xE0`, firmware changed
since it was displayed, replacement of Datel without the full SHA, `99` not taken (unexpected firmware at
verification), vectors pointing into the fill, confirmation for another image refused,
memory reads at the end of a region and outside it, reports identical to `ps_proto::report::build`,
sending the Datel image back (with `PS_DATEL_FW`).

**Planned sequence for the first upload** (each step that touches the flash: explicit go from the owner
just before):
1. `psfw info`: must say "Datel";
2. `emu/check.sh <fw.bin>` all green (sealed image in `firmware/powersaves-fw/target/bootstrap.bin`),
   then `psfw check` on it: seal OK, note the SHA-256;
3. Mac on mains power, PowerSaves plugged in directly, cartridge removed, nothing else using it;
4. **go from the owner**, then `psfw flash bootstrap.bin --sha <sha> --datel-restore <fw.bin>`, run
   by the owner in a real terminal (not by a tool with a timeout, nor in a pipe); the
   backups go to `backups/powersaves/` at the root of the repository, whatever the current folder;
5. `psfw info`: protection, RAM parity, bootloader identifier;
6. `psfw dump-system`, then disassembly of the ST bootloader (version, behaviour at level 1,
   §7.4) before any other upload.

## 8. Real attempt of 9 December 2026: PowerSaves lost

### 8.1 What the tool did not know

All the work above targets the Datel firmware **v1.55** (bcdDevice 0x0200), the only one distributed:
it is identical, byte for byte (SHA-256 `17b24cbf…`), in the PowerSaves 3DS software 1.40,
1.41, 1.42, 1.45, 1.50, 1.51, 1.55 and PAR Saves 3DS 1.28 (all still on
`powersaves3ds.maximummemory.com/download/`). None of these programs sends `0x99`.

The owner's PowerSaves reported **bcdDevice 0x0220** (already noted before any upload): factory
firmware, never distributed, never analysed. `psfw info` only distinguished "Datel" / "open
source", not the version. **Lesson: identify the exact version (bcdDevice at minimum) and refuse
any upload to a firmware that has not been analysed.**

### 8.2 Sending `99 0D` + image (sealed bootstrap, SHA-256 `5738f342…`)

- Firmware 0x0220 **ignores `99 0D`**: it reads the image packets as commands.
- Packets 136 and 137 of the image start with `0x08` (Datel reset): first upload stopped
  after 136 (`IOHIDDeviceSetReport … not ready`), resumed upload (`psfw resume`) stopped after 137
  (`Device is disconnected`). Each time, the PowerSaves restarted on its intact firmware
  (TEST → "App" followed by zeros, no response to `0xE0`, bcdDevice 0x0220 unchanged).
- `psfw resume <image> --sha <sha> --from <n>`: resumes an interrupted Datel upload (packets
  `n..=end` only, nothing else; `n` ≥ 10). Tested on a fake device, useless here.

### 8.3 Sending `99 44 46 55` ("\x99DFU", kitlith/powerslaves)

A deliberate choice by the owner (device replaced by the 3DS + FTP + Checkpoint), with no way to
disassemble the handler: a single report `99 44 46 55` + 60 zeros after a TEST "App".
- the device disappears from USB ~1 s later;
- after unplugging / replugging, on several ports: **nothing enumerates any more** (neither
  1C1A:03D5, nor the ST bootloader 0483:DF11).

So, on firmware 0x0220, `99 44 46 55` does start an update that touches the flash, and
nothing recovers it through USB alone. Possible explanations: partial erase (vectors still
there, code erased), or total erase with an ST bootloader V10.0, without USB on TSSOP20 (7.1).

### 8.4 Last chance

BOOT0 (pin 1, `PB8-BOOT0`) at 3.3 V when plugging in forces the ST bootloader whatever the contents
of the flash, if `BOOT_SEL` = 1 (default). Useful only if the bootloader is V10.1 (USB on
PA11/PA12 in TSSOP20): then `dfu-util -l` must show 0483:DF11, followed by recovery as in 7.4
(`unprotect:force`, then `bootstrap.bin`). With V10.0: no USB, nothing can be done this way.
