# powersaves-rea

Reverse engineering of the **Datel PowerSaves 3DS** (model AS233), and an attempt at an open source firmware for it.

> **This project failed, and the failure is documented.** Reading a Pokémon Black save over USB worked. Replacing the firmware did not: the PowerSaves never responded again. Everything is here so that someone motivated can pick it up without repeating our mistakes.

## ⚠️ Before you plug anything in

- **Never send `99 44 46 55`.** That is what killed our PowerSaves.
- **Check your firmware version** (`bcdDevice`, in the USB device info). Our analysis covers `0x0200` (v1.55). Our device reported `0x0220`, a factory firmware we never got to analyse.
- **`psfw flash` does not check that version.** Do not use it until it does.
- The reading tools (`spiid`, `romdiag`, `probe`, `padprobe`, `fastprobe`, `irsave`) do not touch the firmware. Back up your save first anyway, with Checkpoint for example.
- `spiid` and `probe` date from before the write lock. They send commands that the library now rejects, so expect them to stop with an error.

## The goal

Read, then write, the save of a Pokémon Black/White cartridge from a computer, without a console. It was meant to become a plugin for [gen3-to-bw](https://github.com/kevindupas/gen3-to-bw), which now uses a 3DS with Checkpoint and ftpd instead.

The problem: Black and White are **infrared cards**. Their save chip can only be reached after a `00` byte followed by a pause of about 60 µs. Datel's firmware does not make that pause.

## Status

| Topic | State |
|---|---|
| PowerSaves USB protocol | ✅ understood and documented |
| Reading a Pokémon Black save | ✅ done on a real cartridge: 512 KB in 18 min, identical to the Checkpoint backup |
| Writing a save | ⬜ never attempted |
| Analysis of Datel firmware v1.55 | ✅ pinout, USB, commands, update mechanism |
| Analysis of factory firmware `0x0220` | ❌ never done, we do not have the image |
| Open source firmware ("bootstrap") | 🟡 passes its tests and emulation, **has never run on a real chip** |
| Cartridge commands in that firmware | 🟡 logic written in `ps-proto`, pin access not written |
| Installing the firmware | ❌ failed, device lost |

## What we did, in order

### 1. Reading the save chip: nothing at first

The chip did not answer, even with the `00` prefix. A regular 3DS cartridge answered fine, which pointed to the missing pause.

### 2. The workaround: filling the wait with `FF`

We insert `FF` bytes between `00` and the command to keep the chip busy. Most replies come back shifted by a few bits and are useless, but up to 12% are correct over their full length.

So `irsave` reads each segment several times and only keeps data that agrees with the neighbouring segments.

**The trap:** a read command shifted by one bit can turn into a write-related command (`03` becomes `06`, Write Enable). The library blocks dangerous combinations before they are sent.

### 3. The firmware idea

18 minutes is slow. A firmware that respects the pause should read the save in seconds. We extracted firmware v1.55 from the official software and disassembled it. Its update command, `99 N`, erases the whole chip and then writes whatever it receives, with no signature and no check.

### 4. Writing the firmware

We wrote a minimal first firmware in Rust, with the same USB identity as Datel's, an update command and several safeguards against interrupted transfers. It was only tested on a computer and in emulation.

### 5. The real attempt, 9 December 2026

1. **Normal update (`99 0D`, then the image).** Firmware `0x0220` ignored the command and read our image as a series of commands. One of them made it reboot. No damage at this point.
2. **Sending `99 44 46 55`.** This sequence was reported to start a firmware update. We tried it knowing the risk, with no way to check what it did on this version.
3. **The device vanished from USB** about one second later. Nothing has shown up since, on any port.

We do not know exactly what happened inside the chip. The most likely explanation is a full or partial erase that cannot be recovered over USB.

## Our mistakes

- **We analysed one version and flashed another.** `bcdDevice 0x0220` was visible from the start, and we did not treat it as a problem.
- **All our tests passed, against the wrong firmware.** They simulated v1.55.
- **We had no hardware recovery path** when we flashed.

## Picking it up

1. **Add the version check** to `psfw`: refuse to send anything unless `bcdDevice` is a version that has been analysed.
2. **Get the `0x0220` firmware** by reading the chip through its debug pins (SWD), if read protection allows it. This is the missing piece.
3. **Have a recovery path before flashing**: SWD access, or the BOOT0 pin to start the ST bootloader. On this package, only some versions of that bootloader support USB.
4. **Run the bootstrap on an STM32F042 development board** before touching a PowerSaves.
5. **Write the cartridge side** of the firmware, with the 60 µs pause after `00`.

Reading with `irsave` needs none of this: it works with the original firmware (tested on `0x0220`).

## Repository layout

| Path | Contents |
|---|---|
| [docs/powersaves-protocol.md](docs/powersaves-protocol.md) | USB protocol, save chip, reading method |
| [docs/powersaves-firmware.md](docs/powersaves-firmware.md) | hardware, Datel firmware, our firmware, technical account of the failure (section 8) |
| [crates/powersaves](crates/powersaves) | USB library and tools (`irsave`, `psfw`…) |
| [crates/ps-proto](crates/ps-proto) | firmware logic, testable without hardware |
| [firmware/powersaves-fw](firmware/powersaves-fw) | the firmware and its emulation scripts |
| [firmware/hosttest](firmware/hosttest) | USB tests of the firmware, run on a computer |

## Trying it

Tested on an Apple Silicon Mac, with Rust.

```sh
# Read the save of a Black/White cartridge (about 18 min)
cd crates/powersaves
cargo run --release --example irsave -- --out ../../out

# Library tests, no hardware needed
cargo test
```

To build the firmware and run the emulation, without sending anything to a device:

```sh
rustup target add thumbv6m-none-eabi
rustup component add llvm-tools
pip install unicorn
firmware/powersaves-fw/emu/check.sh
```

## Credits

- [kitlith/powerslaves](https://github.com/kitlith/powerslaves): the USB protocol, ported to Rust here (MIT, see [LICENSE-powerslaves](LICENSE-powerslaves)).
- [GBATEK](https://problemkaputt.de/gbatek.htm), [nabu.tools](https://github.com/pathawks/nabu.tools) and [PowerSaves3DS](https://github.com/Wunkolo/PowerSaves3DS) for their research.

## License

[MIT](LICENSE). Datel's firmware is not included in this repository. This project is not affiliated with Datel or Nintendo.
