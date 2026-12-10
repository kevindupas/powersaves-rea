# PowerSaves et puce de save DS : ce qu'on sait

> Journal de recherche, écrit au fil de l'eau. Les sections 1 à 6 datent d'avant la réussite : leur conclusion (cartes infrarouges inaccessibles) est **dépassée par la section 7**, où la save complète est lue.

Recherche sur la lecture et l'écriture directes d'une cartouche Noir/Blanc avec une Datel PowerSaves.

Légende : ✅ **confirmé** (code source ou documentation lus) · ❓ **supposé** (à tester sur le matériel).

---

## 1. La PowerSaves vue depuis le Mac

- ✅ Détectée par macOS : « 3DS Powersaves », fabricant Datel, **VID `0x1C1A`, PID `0x03D5`**, appareil HID (`AppleUserUSBHostHIDDevice`), page d'usage vendeur `0xFF00`. Relevé avec `ioreg` et `hidutil list` sur le Mac de développement (Apple Silicon).
- ✅ hidapi (backend macOS) ouvre les appareils en **mode exclusif** par défaut (`kIOHIDOptionsTypeSeizeDevice`, `mac/hid.c` de hidapi). Réglable avec `hid_darwin_set_open_exclusive(0)`.
- ❓ Accès sans droits root ni autorisation « Surveillance de l'entrée » : probable pour une page vendeur, mais aucun témoignage trouvé pour cet appareil sur Apple Silicon.

## 2. Protocole USB (HID)

Source : kitlith/powerslaves @8257bac (`powerslaves.c`, `powerslaves.h`, licence MIT), recoupé avec pathawks/nabu.tools @40fac0f (`src/lib/drivers/powersave-3ds/`) et Wunkolo/PowerSaves3DS @a001aec (dissecteur Wireshark tiré de captures USB).

- ✅ Rapport de sortie de **65 octets** :

  | Octet | Contenu |
  |---|---|
  | 0 | `0x00` (identifiant de rapport) |
  | 1 | type de commande |
  | 2–3 | longueur de la commande (u16, petit-boutiste) |
  | 4–5 | longueur de la réponse attendue (u16, petit-boutiste) |
  | 6–64 | octets de la commande (59 au maximum dans un rapport) |

- ✅ Types de commande :

  | Code | Nom | Rôle |
  |---|---|---|
  | `0x02` | TEST | ping, renvoie 64 octets |
  | `0x10` | SWITCH_MODE | début de changement de mode |
  | `0x11` | ROM_MODE | mode cartouche (en-tête, ROM) |
  | `0x12` | SPI_MODE | mode puce de save |
  | `0x13` | NTR | commande cartouche DS (8 octets) |
  | `0x14` | CTR | commande cartouche 3DS (16 octets) |
  | `0x15` | SPI | commande brute vers la puce de save, longueur variable |

- ✅ Changement de mode : `SWITCH_MODE`, puis `ROM_MODE` ou `SPI_MODE`, puis `TEST` (64 octets). Chaque changement de mode réinitialise l'état de la cartouche.
- ✅ **Interdits** :
  - `0x08` et `0x09` : réinitialisent le microcontrôleur de la PowerSaves et coupent l'USB ;
  - tout rapport commençant par `99 44 46 55` : lance une **mise à jour du firmware** de la PowerSaves.
- ✅ Les réponses arrivent en rapports d'entrée de 64 octets, environ 1 par ms, soit **~62 Ko/s**.
  - Le firmware renvoie parfois plus d'octets que demandé, et un rapport de 64 octets après `TEST` même avec une réponse vide.
  - Il faut **vider la file d'entrée** avant chaque commande (constaté par nabu.tools).
- ✅ Lecture SPI : `[0x03, adr2, adr1, adr0]` avec une réponse de **32 Ko maximum par requête** (la longueur est sur 16 bits). nabu.tools lit par blocs de 4 Ko.
- ✅ **Commande de plus de 59 octets** (ce qu'il faut pour écrire une page de 256 octets : 4 + 256 = 260 octets) : gérée par le firmware Datel v1.55 pour `0x13`, `0x14`, `0x15` et `0x30` (lu dans le désassemblage, `docs/powersaves-firmware.md` section 6.6) :
  - le premier rapport porte l'en-tête et les 59 premiers octets ;
  - chaque rapport suivant apporte **64 octets bruts** de commande, sans en-tête, jusqu'à la longueur annoncée ;
  - aucun code public ne s'en sert (powerslaves n'a même pas de contrôle de borne).
- ✅ **Le CS reste actif pendant toute une commande et retombe à la fin de chacune** (après le dernier octet de réponse, ou tout de suite si la réponse est vide). Une commande = une sélection de puce : `WREN` puis écriture se font en deux commandes, comme l'exige la FLASH. Source : même section 6.6.
- ✅ **Aucun projet public n'écrit une save DS via la PowerSaves.** Les deux qui en parlent s'arrêtent avant :
  - powerslaves : `savetool.c` → « UNIMPLEMENTED » ;
  - nabu.tools : `writeSave` → « not yet implemented ».
- ✅ Personne n'a publié de capture USB d'une écriture de save par le logiciel officiel de Datel.

## 3. La puce de save de Noir/Blanc et Noir 2/Blanc 2

- ✅ Save de **512 Ko** (`0x80000`) : `SaveUtil.SIZE_G5RAW` dans PKHeX.Core, utilisé par `SAV5BW` et `SAV5B2W2`.
- ✅ Ce sont des **cartes infrarouges (IR)**, comme HeartGold/SoulSilver :
  - GBATEK, « Component Lists » : TWL-IRBO/IRAO, TWL-IREO/IRDO ;
  - le circuit de « P-Letter Black » porte un microcontrôleur H8/38602 qui relaie le SPI, une porte logique sur le /CS et une FLASH SPI.
- ✅ **Accès à la save sur carte IR** (GBATEK, « DS Cart Infrared Cartridge SPI Commands ») :
  - chaque commande destinée à la FLASH doit être **précédée d'un octet `0x00` dans la même sélection de puce** : `00, cmd, paramètres…` ;
  - l'octet `0x00` est envoyé à 1 MHz, suivi d'un délai d'environ 60 µs ; le reste peut aller à 4 MHz ;
  - les autres premiers octets s'adressent au microcontrôleur IR : `01` réception IR, `02` émission IR, **`03` à `06` écriture/lecture de sa mémoire**, `08` version ;
  - même code dans les quatre outils qui écrivent ces cartes sur console :
    - TWLSaveTool `source/SPI.cpp` L26–40 ;
    - Checkpoint `3ds/source/spi.cpp` L52–67 ;
    - GodMode9 `arm9/source/gamecart/card_spi.c` L101–128 ;
    - nds-savegame-manager `arm9/source/auxspi_core.inc` L86–93.
- ✅ Sans le préfixe, `0x9F` (ID JEDEC) renvoie des valeurs parasites du bus IR. GBATEK a relevé `01 F0 00` (White) et `03 F8 00` (White 2), nabu.tools `00 7F xx` via la PowerSaves.
- ⚠️ **Règle de sécurité qui en découle** : sur une carte IR, ne **jamais** envoyer une commande de lecture `0x03` sans le préfixe. Elle serait comprise comme « écrire dans la mémoire du microcontrôleur IR ».
- ✅ Jeu de commandes FLASH (GBATEK, datasheet ST/Micron M45PE40) :

  | Code | Nom | Détail | Durée typique / max |
  |---|---|---|---|
  | `9F` | RDID | ID JEDEC, 3 octets | |
  | `05` | RDSR | bit 0 = WIP (occupée), bit 1 = WEL (écriture autorisée) | |
  | `03` | READ | adresse sur 3 octets, puis lecture continue | |
  | `06` | WREN | autorise une écriture. WEL retombe après **chaque** écriture ou effacement | |
  | `0A` | PW, Page Write | effacement + programmation intégrés, 1 à 256 octets | 11 / 25 ms |
  | `02` | PP, Page Program | bits 1→0 seulement, il faut effacer avant | 1,2 / 5 ms |
  | `DB` | PE, Page Erase | efface 256 octets | 10 / 20 ms |
  | `D8` | SE, Sector Erase | efface 64 Ko | 1 / 5 s |

  Le M45PE40 n'a pas de `C7` (effacement complet).
- ✅ Pages de 256 octets. Une écriture qui déborde **revient au début de la même page** : toujours écrire des pages alignées et complètes.
- ✅ `0A` efface la page entière puis la reprogramme. Une coupure pendant l'opération peut corrompre ces 256 octets.
- ✅ Écriture utilisée par les outils console sur ces cartes (TWLSaveTool `SPIWriteSaveData`, Checkpoint) :
  1. `WREN` ;
  2. attente de WEL ;
  3. `0A` + page de 256 octets ;
  4. attente que WIP retombe.

  Aucun de ces outils ne relit la page après écriture. Défauts à ne pas reproduire :
  - WEL n'est pas vraiment vérifié avant d'écrire ;
  - aucun délai maximal sur l'attente de WIP ;
  - aucune relecture.
- ❓ **Référence exacte de la FLASH** de ces cartes et son ID JEDEC : aucune source fiable. Des forums citent une Sanyo LE25FW403A ou une ST M45PE40.
  - Si la puce ne gère pas `0A`, il faudra passer par effacement + `02`, comme GodMode9 le fait selon le JEDEC (`card_spi.c` L71–94, L242–285).

## 4. Ce qui bloque, en clair

Le point dur est **le préfixe `0x00` des cartes IR à travers la PowerSaves**.

- nabu.tools affirme qu'on ne peut pas lire les cartes IR avec la PowerSaves (« le firmware ne pilote que CS1 », d'après une rétro-ingénierie du logiciel Datel v1.55). Cette conclusion part d'un modèle probablement faux : les cartes IR n'utilisent pas de deuxième sélection de puce, mais le préfixe `0x00`. nabu.tools ne montre aucun essai du préfixe.
- Une anecdote de forum non vérifiée dit que le logiciel officiel affiche Noir 2 comme « indisponible ».
- Personne n'a testé `[0x00, 0x9F]` envoyé d'un bloc par la PowerSaves. Si la puce répond avec un vrai ID JEDEC, la lecture est possible. Reste ensuite la question du délai d'environ 60 µs après le préfixe, que la PowerSaves ne sait peut-être pas faire.

## 5. Tests sur le matériel, dans l'ordre

Uniquement des commandes **en lecture**, jusqu'à ce que tout soit validé :

1. Ouverture HID sans root ; `TEST` ; mode ROM ; lecture de l'en-tête de la cartouche (code de jeu `IRBO`/`IRAO`/`IREO`/`IRDO`).
2. Mode SPI : `9F` seul (on attend une valeur parasite) puis `[00, 9F]`, réponse de 3 puis 4 octets. On note à quel décalage arrive l'ID.
3. `[00, 05]` : état au repos, `00` attendu.
4. `[00, 03, adresse]` : lecture de la save complète **deux fois**. Les deux SHA-256 doivent être identiques, puis on compare à la save extraite par Checkpoint et on vérifie avec PKHeX.Core.
5. Seulement si tout passe, et après accord explicite : test d'écriture sur **une seule page sans importance**, d'abord avec la save d'origine réécrite à l'identique, en suivant `docs/test-materiel.md` (à rédiger). On vérifie au passage :
   - le CS entre `WREN` et l'écriture ;
   - les commandes de plus de 59 octets ;
   - le délai maximal sur WIP.

## 6. Résultats sur le matériel (8 décembre 2026)

Sonde en lecture seule (`crates/powersaves`, exemples `probe`, `romdiag`, `spiid`) :

- ✅ macOS (Apple Silicon) : la PowerSaves s'ouvre sans droits root ni autorisation, en mode non exclusif.
- ✅ Réponse à `TEST` : `41 70 70 …` (« App »).
- **Cartouche Pokémon Noir (FR, IRBF)** :
  - ID de puce ROM : `C2 FF 01 C0` ;
  - en-tête renvoyé avec un préambule : un `00` puis 64 `FF`, puis l'en-tête **décalé d'un octet**, dont les 0x40 premiers octets (titre, code de jeu) reviennent en `FF`. Le reste de l'en-tête est cohérent (tables FNT/FAT, réglages de lecture, icône) ;
  - SPI :
    - `9F` sans préfixe → `4F FF FF` ;
    - `[00, 9F]` → `4F FF FF` aussi (sur 4 octets : `4F 00 00 00`) ;
    - `[00, 05]` → `02`.
  - **La puce de save ne répond pas** : le préfixe infrarouge ne passe pas par la PowerSaves (probablement faute du délai après `00`). La sonde s'est arrêtée là : aucune lecture de la save.
- **Cartouche 3DS (sans infrarouge)** :
  - ID de puce ROM : `AE F0 C9 90` ;
  - `9F` → `C2 22 14` (Macronix, 1 Mo), stable sur deux lectures ;
  - `05` → `01`.
  - **Le SPI de la PowerSaves fonctionne** sur une carte normale.

**Conclusion** : la PowerSaves ne permet pas d'accéder à la save des cartes infrarouges (Noir/Blanc, Noir 2/Blanc 2). Le projet garde Checkpoint pour la cartouche, avec récupération et dépôt automatiques des saves par FTP (ftpd sur la 3DS). Le crate `powersaves` reste en lecture seule.

## Sources

- kitlith/powerslaves @8257bac (MIT) : https://github.com/kitlith/powerslaves
- kitlith/powersaves_ntrboot (ak2itool) @e89c202 : écriture de firmware de linker via NTR, pas via SPI
- pathawks/nabu.tools @40fac0f : `src/lib/drivers/powersave-3ds/powersave-3ds-commands.ts`, `powersave-3ds-driver.ts`
- Wunkolo/PowerSaves3DS @a001aec : `Scripts/PowerSaves-Dissector.lua`
- GBATEK (problemkaputt.de/gbatek.htm) : « DS Cartridge Backup », « DS Cart Infrared Cartridge SPI Commands », « Component Lists »
- TuxSH/TWLSaveTool @7e6954f5 : `source/SPI.cpp`, `source/TWLCard.cpp`
- FlagBrew/Checkpoint @740f221a : `3ds/source/spi.cpp`
- d0k3/GodMode9 @a8cf4fe7 : `arm9/source/gamecart/card_spi.c`
- nds-savegame-manager (Pokedoc ; forks AdmiralCurtiss @7e9688a9, suloku @12fba38) : `arm9/source/auxspi_core.inc`, `auxspi.cpp`
- Datasheet ST/Micron M45PE40
- hidapi @2df47a9 : `mac/hid.c`
- PKHeX.Core : `SaveUtil.SIZE_G5RAW`

## 7. Lecture d'une carte infrarouge par rembourrage (réussie)

Constaté sur le matériel (Mac Apple Silicon, PowerSaves, cartouche Pokémon Noir IRBF), décembre 2026.

- ✅ **Rembourrage** : la puce IR consomme `00` puis relaie la suite à la FLASH après un délai (~60 µs) que la PowerSaves ne respecte pas. En intercalant des `FF` (`[00, FF × n, commande]`), une partie des commandes arrive alignée. `[00, FF, FF, 9F]` a renvoyé le vrai ID JEDEC `20 40 13` (ST M45PE40) environ une fois sur 15.
- ✅ Les autres commandes arrivent **décalées de quelques bits** : la réponse est du bruit (surtout `00…` ou `7F FF FF…`), parfois une autre vraie zone de la save (adresse mal reçue, de façon répétable).
- ✅ **Lecture rapide `0B`** (`[00, FF × 3, 0B, a, b, c, FF]`) : jusqu'à ~12 % des lectures exactes, sur toute leur longueur (testé jusqu'à 24 Ko).
- ⚠️ **Fenêtres de bits** : la FLASH peut prendre n'importe quelle fenêtre de 8 bits de la commande pour un octet de commande. `03` décalé d'un bit donne `06` (Write Enable) ; un octet d'adresse `02` donne « page program ». Sans rembourrage, `00 9F` contient la fenêtre `02` et `05` la fenêtre `0A`.
- **Verrou d'écriture** (crate `powersaves`) : une commande dont une fenêtre forme une écriture (`02`, `0A`, `DB`, `D8`, `C7`) n'est envoyée qu'après `lock_writes` (réinitialisation de la carte et 300 `04` rembourrés) et tant qu'aucune fenêtre `06` n'est partie depuis. Liste blanche : `9F`, et rembourrés `9F`, `03 a b c`, `0B a b c FF`, `04`.
- ✅ **Save complète** (`examples/irsave.rs`) : 22 segments de 24 Ko qui se recouvrent. Phase A (verrou fermé : pas de `06`) puis phase B (pas de fenêtre d'écriture). Un segment est validé vu deux fois et identique, sur le recouvrement, à ses voisins déjà validés (ancrage) ; sinon par nette majorité. Résultat : 512 Ko en 18 min, **identiques au backup Checkpoint** (SHA-256 `bde6adcc…`).
- Écriture : non tentée. Elle demanderait `06` puis des commandes d'écriture alignées, avec le même décalage de bits : à étudier à part, avec la règle d'or (deux lectures identiques, sauvegarde horodatée, vérification page par page, relecture complète).
