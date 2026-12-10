# PowerSaves and DS save chip: what we know

> Research log, written as the work progressed. Sections 1 to 6 date from before the success: their conclusion (infrared cards inaccessible) is **superseded by section 7**, where the full save is read.

Research on directly reading and writing a Black/White cartridge with a Datel PowerSaves.

Legend: ✅ **confirmed** (source code or documentation read) · ❓ **assumed** (to be tested on the hardware).

---

## 1. The PowerSaves as seen from the Mac

- ✅ Detected by macOS: "3DS Powersaves", manufacturer Datel, **VID `0x1C1A`, PID `0x03D5`**, HID device (`AppleUserUSBHostHIDDevice`), vendor usage page `0xFF00`. Recorded with `ioreg` and `hidutil list` on the development Mac (Apple Silicon).
- ✅ hidapi (macOS backend) opens devices in **exclusive mode** by default (`kIOHIDOptionsTypeSeizeDevice`, `mac/hid.c` in hidapi). Configurable with `hid_darwin_set_open_exclusive(0)`.
- ❓ Access without root privileges or the "Input Monitoring" permission: likely for a vendor page, but no report was found for this device on Apple Silicon.

## 2. USB protocol (HID)

Source: kitlith/powerslaves @8257bac (`powerslaves.c`, `powerslaves.h`, MIT licence), cross-checked with pathawks/nabu.tools @40fac0f (`src/lib/drivers/powersave-3ds/`) and Wunkolo/PowerSaves3DS @a001aec (Wireshark dissector derived from USB captures).

- ✅ **65-byte** output report:

  | Byte | Contents |
  |---|---|
  | 0 | `0x00` (report ID) |
  | 1 | command type |
  | 2–3 | command length (u16, little-endian) |
  | 4–5 | expected response length (u16, little-endian) |
  | 6–64 | command bytes (59 at most in one report) |

- ✅ Command types:

  | Code | Name | Role |
  |---|---|---|
  | `0x02` | TEST | ping, returns 64 bytes |
  | `0x10` | SWITCH_MODE | start of a mode change |
  | `0x11` | ROM_MODE | cartridge mode (header, ROM) |
  | `0x12` | SPI_MODE | save chip mode |
  | `0x13` | NTR | DS cartridge command (8 bytes) |
  | `0x14` | CTR | 3DS cartridge command (16 bytes) |
  | `0x15` | SPI | raw command to the save chip, variable length |

- ✅ Mode change: `SWITCH_MODE`, then `ROM_MODE` or `SPI_MODE`, then `TEST` (64 bytes). Each mode change resets the cartridge state.
- ✅ **Forbidden**:
  - `0x08` and `0x09`: reset the PowerSaves microcontroller and cut USB;
  - any report starting with `99 44 46 55`: starts a **firmware update** of the PowerSaves.
- ✅ Responses arrive in 64-byte input reports, about 1 per ms, i.e. **~62 KB/s**.
  - The firmware sometimes returns more bytes than requested, and a 64-byte report after `TEST` even with an empty response.
  - The **input queue must be drained** before each command (observed by nabu.tools).
- ✅ SPI read: `[0x03, adr2, adr1, adr0]` with a response of **32 KB maximum per request** (the length is 16 bits). nabu.tools reads in 4 KB blocks.
- ✅ **Command longer than 59 bytes** (which is what it takes to write a 256-byte page: 4 + 256 = 260 bytes): supported by the Datel v1.55 firmware for `0x13`, `0x14`, `0x15` and `0x30` (read in the disassembly, `docs/powersaves-firmware.md` section 6.6):
  - the first report carries the header and the first 59 bytes;
  - each following report brings **64 raw bytes** of command, with no header, up to the announced length;
  - no public code uses this (powerslaves does not even have a bounds check).
- ✅ **CS stays active during a whole command and is released at the end of each one** (after the last response byte, or immediately if the response is empty). One command = one chip select: `WREN` then the write are done as two commands, as the FLASH requires. Source: same section 6.6.
- ✅ **No public project writes a DS save through the PowerSaves.** The two that mention it stop short of it:
  - powerslaves: `savetool.c` → "UNIMPLEMENTED";
  - nabu.tools: `writeSave` → "not yet implemented".
- ✅ Nobody has published a USB capture of a save write by the official Datel software.

## 3. The save chip of Black/White and Black 2/White 2

- ✅ **512 KB** save (`0x80000`): `SaveUtil.SIZE_G5RAW` in PKHeX.Core, used by `SAV5BW` and `SAV5B2W2`.
- ✅ These are **infrared (IR) cards**, like HeartGold/SoulSilver:
  - GBATEK, "Component Lists": TWL-IRBO/IRAO, TWL-IREO/IRDO;
  - the "P-Letter Black" board carries an H8/38602 microcontroller that relays SPI, a logic gate on /CS and an SPI FLASH.
- ✅ **Accessing the save on an IR card** (GBATEK, "DS Cart Infrared Cartridge SPI Commands"):
  - each command intended for the FLASH must be **preceded by a `0x00` byte within the same chip select**: `00, cmd, parameters…`;
  - the `0x00` byte is sent at 1 MHz, followed by a delay of about 60 µs; the rest can run at 4 MHz;
  - the other first bytes address the IR microcontroller: `01` IR receive, `02` IR transmit, **`03` to `06` write/read of its memory**, `08` version;
  - same code in the four tools that write these cards on console:
    - TWLSaveTool `source/SPI.cpp` L26–40;
    - Checkpoint `3ds/source/spi.cpp` L52–67;
    - GodMode9 `arm9/source/gamecart/card_spi.c` L101–128;
    - nds-savegame-manager `arm9/source/auxspi_core.inc` L86–93.
- ✅ Without the prefix, `0x9F` (JEDEC ID) returns spurious values from the IR bus. GBATEK recorded `01 F0 00` (White) and `03 F8 00` (White 2), nabu.tools `00 7F xx` through the PowerSaves.
- ⚠️ **Resulting safety rule**: on an IR card, **never** send a `0x03` read command without the prefix. It would be understood as "write to the IR microcontroller's memory".
- ✅ FLASH command set (GBATEK, ST/Micron M45PE40 datasheet):

  | Code | Name | Detail | Typical / max time |
  |---|---|---|---|
  | `9F` | RDID | JEDEC ID, 3 bytes | |
  | `05` | RDSR | bit 0 = WIP (busy), bit 1 = WEL (write enabled) | |
  | `03` | READ | 3-byte address, then continuous read | |
  | `06` | WREN | enables one write. WEL is cleared after **each** write or erase | |
  | `0A` | PW, Page Write | built-in erase + program, 1 to 256 bytes | 11 / 25 ms |
  | `02` | PP, Page Program | bits 1→0 only, must be erased first | 1.2 / 5 ms |
  | `DB` | PE, Page Erase | erases 256 bytes | 10 / 20 ms |
  | `D8` | SE, Sector Erase | erases 64 KB | 1 / 5 s |

  The M45PE40 has no `C7` (full erase).
- ✅ 256-byte pages. A write that overflows **wraps to the start of the same page**: always write aligned, complete pages.
- ✅ `0A` erases the whole page then reprograms it. A power cut during the operation can corrupt those 256 bytes.
- ✅ Write sequence used by console tools on these cards (TWLSaveTool `SPIWriteSaveData`, Checkpoint):
  1. `WREN`;
  2. wait for WEL;
  3. `0A` + 256-byte page;
  4. wait for WIP to clear.

  None of these tools reads the page back after writing. Flaws not to reproduce:
  - WEL is not really checked before writing;
  - no timeout on the WIP wait;
  - no read-back.
- ❓ **Exact part number of the FLASH** on these cards and its JEDEC ID: no reliable source. Forums mention a Sanyo LE25FW403A or an ST M45PE40.
  - If the chip does not support `0A`, erase + `02` will be needed, as GodMode9 does depending on the JEDEC ID (`card_spi.c` L71–94, L242–285).

## 4. What is blocking, in plain terms

The hard part is **the `0x00` prefix of IR cards through the PowerSaves**.

- nabu.tools claims that IR cards cannot be read with the PowerSaves ("the firmware only drives CS1", based on reverse engineering of the Datel v1.55 software). This conclusion starts from a model that is probably wrong: IR cards do not use a second chip select, but the `0x00` prefix. nabu.tools shows no attempt with the prefix.
- An unverified forum anecdote says that the official software shows Black 2 as "unavailable".
- Nobody has tested `[0x00, 0x9F]` sent in one go through the PowerSaves. If the chip responds with a real JEDEC ID, reading is possible. That leaves the question of the delay of about 60 µs after the prefix, which the PowerSaves may not be able to produce.

## 5. Hardware tests, in order

**Read** commands only, until everything is validated:

1. HID open without root; `TEST`; ROM mode; read the cartridge header (game code `IRBO`/`IRAO`/`IREO`/`IRDO`).
2. SPI mode: `9F` alone (a spurious value is expected) then `[00, 9F]`, with a 3-byte then 4-byte response. Note at which offset the ID arrives.
3. `[00, 05]`: idle status, `00` expected.
4. `[00, 03, address]`: read the full save **twice**. Both SHA-256 hashes must be identical, then compare with the save extracted by Checkpoint and check with PKHeX.Core.
5. Only if everything passes, and after explicit agreement: write test on **a single unimportant page**, first with the original save rewritten identically, following `docs/test-materiel.md` (to be written). Along the way, check:
   - CS between `WREN` and the write;
   - commands longer than 59 bytes;
   - the timeout on WIP.

## 6. Results on the hardware (8 December 2026)

Read-only probe (`crates/powersaves`, examples `probe`, `romdiag`, `spiid`):

- ✅ macOS (Apple Silicon): the PowerSaves opens without root privileges or any permission, in non-exclusive mode.
- ✅ Response to `TEST`: `41 70 70 …` ("App").
- **Pokémon Black cartridge (FR, IRBF)**:
  - ROM chip ID: `C2 FF 01 C0`;
  - header returned with a preamble: one `00` then 64 `FF`, then the header **shifted by one byte**, whose first 0x40 bytes (title, game code) come back as `FF`. The rest of the header is consistent (FNT/FAT tables, read settings, icon);
  - SPI:
    - `9F` without prefix → `4F FF FF`;
    - `[00, 9F]` → `4F FF FF` as well (over 4 bytes: `4F 00 00 00`);
    - `[00, 05]` → `02`.
  - **The save chip does not respond**: the infrared prefix does not get through the PowerSaves (probably for lack of the delay after `00`). The probe stopped there: no save read.
- **3DS cartridge (no infrared)**:
  - ROM chip ID: `AE F0 C9 90`;
  - `9F` → `C2 22 14` (Macronix, 1 MB), stable over two reads;
  - `05` → `01`.
  - **The PowerSaves SPI works** on a normal card.

**Conclusion**: the PowerSaves does not give access to the save of infrared cards (Black/White, Black 2/White 2). The project keeps Checkpoint for the cartridge, with saves fetched and uploaded automatically over FTP (ftpd on the 3DS). The `powersaves` crate stays read-only.

## Sources

- kitlith/powerslaves @8257bac (MIT): https://github.com/kitlith/powerslaves
- kitlith/powersaves_ntrboot (ak2itool) @e89c202: writes flashcart firmware through NTR, not through SPI
- pathawks/nabu.tools @40fac0f: `src/lib/drivers/powersave-3ds/powersave-3ds-commands.ts`, `powersave-3ds-driver.ts`
- Wunkolo/PowerSaves3DS @a001aec: `Scripts/PowerSaves-Dissector.lua`
- GBATEK (problemkaputt.de/gbatek.htm): "DS Cartridge Backup", "DS Cart Infrared Cartridge SPI Commands", "Component Lists"
- TuxSH/TWLSaveTool @7e6954f5: `source/SPI.cpp`, `source/TWLCard.cpp`
- FlagBrew/Checkpoint @740f221a: `3ds/source/spi.cpp`
- d0k3/GodMode9 @a8cf4fe7: `arm9/source/gamecart/card_spi.c`
- nds-savegame-manager (Pokedoc; forks AdmiralCurtiss @7e9688a9, suloku @12fba38): `arm9/source/auxspi_core.inc`, `auxspi.cpp`
- ST/Micron M45PE40 datasheet
- hidapi @2df47a9: `mac/hid.c`
- PKHeX.Core: `SaveUtil.SIZE_G5RAW`

## 7. Reading an infrared card with padding (successful)

Observed on the hardware (Apple Silicon Mac, PowerSaves, Pokémon Black cartridge IRBF), December 2026.

- ✅ **Padding**: the IR chip consumes `00` then relays what follows to the FLASH after a delay (~60 µs) that the PowerSaves does not respect. By inserting `FF` bytes (`[00, FF × n, command]`), some of the commands arrive aligned. `[00, FF, FF, 9F]` returned the real JEDEC ID `20 40 13` (ST M45PE40) about one time in 15.
- ✅ The other commands arrive **shifted by a few bits**: the response is noise (mostly `00…` or `7F FF FF…`), sometimes another real area of the save (address received incorrectly, in a repeatable way).
- ✅ **Fast read `0B`** (`[00, FF × 3, 0B, a, b, c, FF]`): up to ~12 % of reads are exact, over their whole length (tested up to 24 KB).
- ⚠️ **Bit windows**: the FLASH can take any 8-bit window of the command as a command byte. `03` shifted by one bit gives `06` (Write Enable); an address byte `02` gives "page program". Without padding, `00 9F` contains the window `02` and `05` the window `0A`.
- **Write lock** (`powersaves` crate): a command in which a window forms a write (`02`, `0A`, `DB`, `D8`, `C7`) is only sent after `lock_writes` (card reset and 300 padded `04`) and as long as no `06` window has been sent since. Allowlist: `9F`, and padded `9F`, `03 a b c`, `0B a b c FF`, `04`.
- ✅ **Full save** (`examples/irsave.rs`): 22 overlapping segments of 24 KB. Phase A (lock closed: no `06`) then phase B (no write window). A segment is validated when seen twice and identical, over the overlap, to its already validated neighbours (anchoring); otherwise by clear majority. Result: 512 KB in 18 min, **identical to the Checkpoint backup** (SHA-256 `bde6adcc…`).
- Writing: not attempted. It would require `06` then aligned write commands, with the same bit shift: to be studied separately, with the golden rule (two identical reads, timestamped backup, page-by-page verification, full read-back).
