# powersaves

Pilote de la Datel PowerSaves (USB HID, VID `0x1C1A`, PID `0x03D5`), en Rust.

Protocole d'après [kitlith/powerslaves](https://github.com/kitlith/powerslaves) (licence MIT, © kitlith) : port en Rust avec la crate `hidapi`, sans lier la bibliothèque C.

Côté cartouche, toute commande hors de la liste blanche de lecture (`check_read_only`) est refusée avant d'atteindre l'USB. Le module `firmware` et l'outil `psfw` sont à part : `psfw flash` et `psfw reprendre` **écrivent dans la PowerSaves**. Ne pas les utiliser, voir le README principal.

Exemples, en lecture seule :

- `cargo run --example spiid` : ID de la puce de save (`9F`) et état (`05`) ;
- `cargo run --example romdiag` : ID de puce ROM et en-tête brut ;
- `cargo run --example probe -- --compare <save.sav> --out <dossier>` : sonde complète pour Noir/Blanc ;
- `cargo run --release --example irsave -- --out <dossier>` : save complète d'une carte infrarouge (environ 18 min).

Résultats et limites : `docs/powersaves-protocol.md`.
