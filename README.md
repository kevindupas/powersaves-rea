# powersaves-rea

Rétro-ingénierie de la **Datel PowerSaves 3DS** (modèle AS233), et tentative de firmware open source.

> **C'est un échec, et il est documenté.** La lecture d'une save Pokémon Noir par USB a fonctionné. Le remplacement du firmware, non : la PowerSaves n'a plus jamais répondu. Tout est ici pour que quelqu'un de motivé puisse reprendre sans refaire nos erreurs.

> **In English:** reverse engineering of the Datel PowerSaves 3DS (STM32F042F6P6). Reading a Pokémon Black save over USB works (slow, 18 min, byte-identical to a Checkpoint backup). Our open source firmware passes its tests in emulation but **has never run on real hardware**. Flashing attempt bricked the device: it ran an undocumented factory firmware (`bcdDevice 0x0220`), not the v1.55 we had analysed. **Do not send `99 44 46 55`.** Docs are in French.

## ⚠️ Avant de brancher quoi que ce soit

- **N'envoie jamais `99 44 46 55`.** C'est ce qui a tué notre PowerSaves.
- **Regarde la version de ton firmware** (`bcdDevice`, dans les infos USB). Notre analyse porte sur `0x0200` (v1.55). Notre appareil était en `0x0220`, un firmware d'usine que personne n'a analysé.
- **`psfw flash` ne vérifie pas cette version.** Ne t'en sers pas tant que ce contrôle n'existe pas.
- Les outils de lecture (`spiid`, `romdiag`, `probe`, `padprobe`, `fastprobe`, `irsave`) ne touchent pas au firmware. Fais quand même une copie de ta save avant, avec Checkpoint par exemple.

## Le but

Lire, puis écrire, la save d'une cartouche Pokémon Noir/Blanc depuis un ordinateur, sans passer par une console. C'était une idée de plugin pour [gen3-to-bw](https://github.com/kevindupas/gen3-to-bw), qui utilise finalement une 3DS avec Checkpoint et ftpd.

Le problème : Noir/Blanc sont des **cartes infrarouges**. Leur puce de save n'est accessible qu'après un octet `00` suivi d'une pause d'environ 60 µs. Le firmware de Datel ne fait pas cette pause.

## Où on en est

| Sujet | État |
|---|---|
| Protocole USB de la PowerSaves | ✅ compris et documenté |
| Lecture de la save de Pokémon Noir | ✅ réussie sur une vraie cartouche : 512 Ko en 18 min, identiques à la copie de Checkpoint |
| Écriture d'une save | ⬜ jamais tentée |
| Analyse du firmware Datel v1.55 | ✅ brochage, USB, commandes, mise à jour |
| Analyse du firmware d'usine `0x0220` | ❌ jamais faite, on n'a pas le fichier |
| Firmware open source (« bootstrap ») | 🟡 tests et émulation au vert, **jamais exécuté sur une vraie puce** |
| Commandes cartouche dans ce firmware | 🟡 logique écrite dans `ps-proto`, pas les accès aux broches |
| Installation du firmware | ❌ échec, appareil perdu |

## Ce qu'on a fait, dans l'ordre

### 1. Lire la puce de save : d'abord rien

La puce ne répondait pas, même avec le préfixe `00`. Une cartouche 3DS normale, elle, répondait bien. Le blocage venait donc de la pause manquante.

### 2. Le contournement : remplir l'attente avec des `FF`

On ajoute des octets `FF` entre `00` et la commande pour occuper la puce. La plupart des réponses arrivent décalées de quelques bits et ne valent rien, mais jusqu'à 12 % sont exactes sur toute leur longueur.

`irsave` relit donc chaque morceau plusieurs fois et ne garde que ce qui concorde avec les morceaux voisins.

**Le piège :** une commande de lecture décalée d'un bit peut devenir une commande d'écriture (`03` devient `06`). La bibliothèque bloque les combinaisons dangereuses avant l'envoi.

### 3. L'idée du firmware

18 minutes, c'est long. Avec un firmware qui respecte la pause, la lecture devrait prendre quelques secondes. On a extrait le firmware v1.55 du logiciel officiel et on l'a désassemblé. Sa commande de mise à jour, `99 N`, efface toute la puce puis écrit ce qu'on lui envoie, sans signature ni contrôle.

### 4. L'écriture du firmware

On a écrit un premier firmware minimal en Rust : même identité USB que Datel, commande de mise à jour et plusieurs sécurités en cas de coupure. Il a été testé uniquement sur ordinateur et en émulation.

### 5. L'essai réel, le 9 décembre 2026

1. **Envoi normal (`99 0D`, puis l'image).** Le firmware `0x0220` a ignoré la commande et lu notre image comme une suite d'ordres. L'un d'eux l'a fait redémarrer. Aucun dégât à ce stade.
2. **Envoi de `99 44 46 55`.** Cette séquence était signalée comme lançant une mise à jour. On l'a tentée en connaissant le risque, sans pouvoir vérifier ce qu'elle faisait sur cette version.
3. **L'appareil a disparu de l'USB** environ une seconde plus tard. Depuis, plus rien, quel que soit le port.

On ne sait pas exactement ce qui s'est passé dans la puce. L'hypothèse la plus probable est un effacement, total ou partiel, sans retour possible par l'USB.

## Nos erreurs

- **On a analysé une version et flashé une autre.** `bcdDevice 0x0220` était visible dès le début, on ne l'a pas relevé comme un problème.
- **Nos tests étaient tous verts, mais sur le mauvais firmware.** Ils simulaient le v1.55.
- **On n'avait aucun moyen de secours matériel** au moment du flash.

## Pour reprendre

1. **Ajouter le contrôle de version** dans `psfw` : refuser tout envoi si `bcdDevice` n'est pas une version analysée.
2. **Récupérer le firmware `0x0220`** en lisant la puce par ses broches de débogage (SWD), si la protection en lecture le permet. C'est la pièce qui manque.
3. **Préparer un secours avant tout flash** : accès SWD, ou broche BOOT0 pour démarrer sur le chargeur de ST. Attention, sur ce boîtier, seules certaines versions de ce chargeur gèrent l'USB.
4. **Faire tourner le bootstrap sur une carte STM32F042 de développement** avant de toucher une PowerSaves.
5. **Écrire la partie cartouche** du firmware, avec la pause de 60 µs après `00`.

La lecture avec `irsave` ne demande rien de tout ça : elle marche avec le firmware d'origine (testée en `0x0220`).

## Le dépôt

| Dossier | Contenu |
|---|---|
| [docs/powersaves-protocol.md](docs/powersaves-protocol.md) | protocole USB, puce de save, méthode de lecture |
| [docs/powersaves-firmware.md](docs/powersaves-firmware.md) | matériel, firmware Datel, notre firmware, récit technique de l'échec (section 8) |
| [crates/powersaves](crates/powersaves) | bibliothèque USB et outils (`irsave`, `psfw`…) |
| [crates/ps-proto](crates/ps-proto) | logique du firmware, testable sans matériel |
| [firmware/powersaves-fw](firmware/powersaves-fw) | le firmware et ses scripts d'émulation |
| [firmware/hosttest](firmware/hosttest) | tests USB du firmware sur ordinateur |

## Essayer

Testé sur Mac Apple Silicon, avec Rust.

```sh
# Lire la save d'une cartouche Noir/Blanc (environ 18 min)
cd crates/powersaves
cargo run --release --example irsave -- --out ../../out

# Tests de la bibliothèque, sans matériel
cargo test
```

Pour compiler le firmware et lancer l'émulation, sans rien envoyer à un appareil :

```sh
rustup target add thumbv6m-none-eabi
rustup component add llvm-tools
pip install unicorn
firmware/powersaves-fw/emu/check.sh
```

## Crédits

- [kitlith/powerslaves](https://github.com/kitlith/powerslaves) : le protocole USB, porté ici en Rust (licence MIT, voir [LICENSE-powerslaves](LICENSE-powerslaves)).
- [GBATEK](https://problemkaputt.de/gbatek.htm), [nabu.tools](https://github.com/pathawks/nabu.tools) et [PowerSaves3DS](https://github.com/Wunkolo/PowerSaves3DS) pour leurs recherches.

Le firmware de Datel n'est pas dans ce dépôt. Ce projet n'est lié ni à Datel ni à Nintendo.
