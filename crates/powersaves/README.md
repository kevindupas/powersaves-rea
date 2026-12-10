# powersaves

Driver for the Datel PowerSaves (USB HID, VID `0x1C1A`, PID `0x03D5`), in Rust.

Protocol based on [kitlith/powerslaves](https://github.com/kitlith/powerslaves) (MIT licence, © kitlith): Rust port using the `hidapi` crate, without linking the C library.

On the cartridge side, any command outside the read allowlist (`check_read_only`) is refused before it reaches USB. The `firmware` module and the `psfw` tool are separate: `psfw flash` and `psfw resume` **write to the PowerSaves**. Do not use them, see the main README.

Examples, read-only:

- `cargo run --example spiid`: save chip ID (`9F`) and status (`05`);
- `cargo run --example romdiag`: ROM chip ID and raw header;
- `cargo run --example probe -- --compare <save.sav> --out <folder>`: full probe for Black/White;
- `cargo run --release --example irsave -- --out <folder>`: full save of an infrared card (about 18 min).

Results and limitations: `docs/powersaves-protocol.md`.
