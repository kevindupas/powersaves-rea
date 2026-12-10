# PowerSaves AS233 : matériel et firmware Datel (analyse)

Objectif : écrire un **firmware open source** pour la PowerSaves (même protocole USB, plus le délai
après le préfixe `00` des cartes infrarouges), installable depuis l'appli comme plugin.

> Les sections 1 à 7 ont été écrites **avant** l'essai réel et portent sur le firmware v1.55. L'essai a
> échoué et l'appareil est perdu : lire la **section 8** avant d'envoyer quoi que ce soit.

## 1. Matériel (photos de la carte, décembre 2026)

- Microcontrôleur : **STM32F042F6P6** (ST, Cortex-M0, 32 Ko de flash, 6 Ko de RAM, USB sans quartz,
  TSSOP-20).
- Régulateur : 1117 3,3 V (AMS1117-3.3).
- Des pastilles rondes de test sont reliées à des pattes du microcontrôleur (SWD probable, à vérifier).
- Chargeur de démarrage ST en ROM (USB DFU, `0483:DF11`) : ineffaçable. On y entre avec BOOT0 à 3,3 V
  au démarrage. **C'est le filet de secours** si la flash est vide ou cassée. Patte BOOT0 : à vérifier
  dans la fiche technique ST (DS10050, brochage TSSOP-20) avant tout flash.

## 2. Où trouver le firmware Datel (à réextraire, ne pas committer : propriétaire)

1. Logiciel officiel v1.55 (codejunkies.com, clé de licence du manuel) :
   `powersaves3ds-software-155.zip` (Windows) et `powersaves3DS-mac-155.zip`.
2. Le zip Windows contient `powersaves_setup_v1.55.exe` (Inno Setup 5.5). L'ouvrir sans l'exécuter :
   `innoextract -s -d out powersaves_setup_v1.55.exe` → `out/app/PowerSaves3DS.exe`.
3. Dans `PowerSaves3DS.exe`, le firmware est **en clair** à l'offset **0x64AD88**, environ **0x2B88**
   octets (11 Ko). Signature : table de vecteurs, pile `0x200008A8`, reset `0x0800025D`.
   L'appli Mac ne le contient pas sous cette forme.
4. Désassembler (Homebrew LLVM) :
   ```
   llvm-objcopy -I binary -O elf32-littlearm --rename-section .data=.text,alloc,load,code fw.bin fw.elf
   llvm-objdump -d --triple=thumbv6m-none-eabi fw.elf      # adresses à décaler de 0x08000000
   ```

## 3. Structure du firmware Datel

- Lié à **0x08000000** : image complète de la flash, **sans chargeur de démarrage séparé**.
- Reset (0x0800025C) : copie la table de vecteurs (0x08000000–0x080000C0) en RAM à 0x20000000
  (remappage SRAM, le Cortex-M0 n'a pas de VTOR), puis l'init C à 0x080000C0.
- Table de copie des sections (0x080001A0) : notamment le **code exécuté en RAM**, copié de flash
  0x080026E0 vers RAM **0x200000C0–0x200004CC**.
- Variable RAM 0x20000544 initialisée à 0x08000000 (adresse d'écriture de la mise à jour).

## 4. Protocole de mise à jour (commande `0x99`)

Gestionnaire dans le firmware à 0x08000C3C (`cmp r3, #0x99`) : coupe les interruptions, lit l'octet 1
du rapport (**N**), puis appelle la fonction RAM **0x20000440** avec N. Cette fonction :

1. fin = 0x08000000 + N × 1024 ;
2. déverrouille la flash (FLASH 0x40022000, clés KEYR) ;
3. **efface toute la flash** (fonction 0x20000264 : bit MER puis STRT de FLASH_CR) ;
4. boucle (fonction 0x200002F8) : attend un paquet USB OUT (polling direct du périphérique USB,
   0x40005C00), écrit son contenu en demi-mots à partir de 0x08000000, jusqu'à atteindre la fin ;
5. verrouille la flash, déconnecte l'USB (BCDR, 0x40005C58), petite attente ;
6. redémarre (0x20000428 : AIRCR = 0x05FA0004).

Donc : rapport `[99, N]`, puis N Ko de firmware brut en paquets de 64 octets. **Aucune signature,
aucun chiffrement, aucune somme de contrôle.** Taille du firmware Datel v1.55 : N = 11.

Détails relus dans le désassemblage (décembre 2026, étape 1) :

- Seul l'octet 0 (`0x99`) est testé ; N = octet 1, sans borne. Les octets 2 à 63 sont ignorés.
  Avant l'appel, l'endpoint OUT 1 est réarmé (64 octets) et les interruptions coupées.
- Fin = `*(0x20000544)` (0x08000000) + N × 1024. Effacement : attente BSY (délai 0xB0000 tours),
  MER, STRT, attente, MER retombe. Erreurs d'effacement non vérifiées.
- Boucle de réception : lit `USB_ISTR` (0x40005C44) ; si CTR et EP_ID = 1, et `EP1R.CTR_RX`, efface
  CTR_RX, lit `COUNT_RX` dans la BTABLE, copie le paquet de la PMA vers le tampon, puis programme
  **4 octets par 4 octets** (deux demi-mots, PG) à l'adresse courante. Un paquet dont la longueur
  n'est pas multiple de 4 est arrondi au-dessus (octets de reste du tampon). Erreurs PGERR et
  WRPRTERR non vérifiées. Le test de fin est fait **après chaque paquet entier** : les paquets
  suivants sont ignorés (redémarrage).
- Après la fin : LOCK, coupure du pull-up USB (BCDR.DPPU), attente d'environ 16 M tours, reset.
- Conséquence : il faut envoyer une image complétée à N × 1024 octets (remplissage `FF`), en
  rapports de sortie de 64 octets de données (65 avec l'identifiant de rapport 0 côté hidapi).
- **N trop grand** (par exemple `99 44 …` → N = 68, fin à 0x08011000) : l'écriture déborderait de la
  flash de 32 Ko. Ne jamais envoyer N > 32.
- **Logiciel Datel v1.55 (`PowerSaves3DS.exe`, appli JUCE)** : aucune construction de rapport `0x99`
  trouvée (les rapports sont bâtis par `movw $0xCC00, -0x50(%ebp)` : commandes 0x02, 0x04, 0x06, 0x08,
  0x09, 0x10, 0x11, 0x12, 0x30 et 0x13–0x15 par variable) ; l'image du firmware n'est référencée par
  aucune adresse absolue ; pas de chaîne « DFU ». Le logiciel v1.55 ne semble donc pas utiliser cette
  mise à jour. L'origine de `99 44 46 55` (« \x99DFU », ancienne doc) reste inconnue. Sans
  importance pour nous : le gestionnaire du firmware est lu en entier, c'est lui qui recevra notre
  premier envoi ; et pour remettre le firmware Datel, c'est notre outil qui l'enverra (`99 0B` +
  l'image réextraite localement).

### Risques

- **Le chargeur Datel se bloque à jamais sur toute autre activité USB pendant la réception**
  (boucle 0x200002F8, relu en décembre 2026) : il lit `USB_ISTR` ; si `CTR` est levé pour
  l'endpoint 0 (requête de contrôle) ou pour l'endpoint 1 sans `CTR_RX` (rapport IN terminé), il
  relit `ISTR` sans jamais effacer le drapeau (0x2000031C → 0x20000314 → 0x2000031C, et `bge` à
  0x20000346). Le mot 0 étant écrit en premier, un blocage laisse une flash partielle avec des
  vecteurs valides. D'où, côté hôte : ouverture exclusive, 100 ms de silence avant `99`, aucun
  autre programme ni outil d'inventaire USB pendant l'envoi, pas d'interruption (Ctrl-C, veille).
- L'effacement est total et immédiat. Transfert coupé ou firmware qui ne démarre pas = plus d'USB
  applicatif : récupération uniquement par le chargeur ST (BOOT0).
- Notre firmware doit garder une commande de mise à jour équivalente (même format `99 N`) pour que les
  mises à jour suivantes passent par l'USB, et que le logiciel Datel puisse remettre son firmware.
- **« Empty check » des STM32F04x : confirmé** (RM0091 rev 10 §2.5, AN2606 rev 71 pattern 6 et
  §16). Voir section 7.1 pour les conditions exactes.
  - Pour en profiter, notre gestionnaire `0x99` écrit la **page 0 (table des vecteurs) en
    dernier**.
  - Le chargeur Datel écrit dans l'ordre (0x08000000 d'abord) : le premier flash n'en profite pas,
    seulement nos propres mises à jour ensuite.

## 5. À faire (dans l'ordre)

1. ~~Lire dans le désassemblage : brochage, SPI, descripteurs USB, format des rapports HID.~~ Fait :
   section 6.
2. ~~Vérifier l'octet N et la taille des paquets.~~ Fait côté firmware (section 4). Côté logiciel
   Datel : pas d'envoi `0x99` trouvé, voir section 4.
3. ~~Repérer BOOT0 (fiche technique) et préparer le filet de secours.~~ Fait : section 7.
4. Écrire le firmware (plan : section 7), même protocole USB que `crates/powersaves`, avec le
   délai ~60 µs après `00` (cartes IR), et la commande `99 N`.
5. Outil d'envoi dans la crate `powersaves` (hors liste blanche lecture seule : module séparé,
   confirmation explicite), puis plugin dans l'appli.

## 6. Analyse détaillée du firmware Datel v1.55 (étape 1, décembre 2026)

Image : 0x2B88 octets, SHA-256 `17b24cbf16a016d794c47aca462c8b7257520619ea4c9ec39070a1d88ddc357c`
(octets 0x64AD88–0x64D910 de `PowerSaves3DS.exe`). Adresses ci-dessous : en flash (0x08……) ou en
RAM (0x20……). Code C compilé avec la bibliothèque ST « Standard Peripheral » et la pile USB device
ST (structures `GPIO_InitTypeDef`, `USBD_HandleTypeDef`).

### 6.1 Horloge et démarrage

- `SystemInit` (0x08000324) : HSI48 allumé (RCC_CR2.HSI48ON), SYSCLK = HSI48 (48 MHz), FLASH_ACR =
  0x11 (prefetch, 1 état d'attente). Pas de quartz.
- USB : horloge du périphérique USB et du CRS activées (APB1 bits 23 et 27), CRS synchronisé sur le
  SOF USB (CFGR.SYNCSRC = 2), AUTOTRIMEN et CEN (fonctions 0x08000F58–0x08000FAC).
- `main` (0x0800028C) : horloges GPIOA/B/C/F, **toutes les broches en analogique** (GPIOA 0–7,
  GPIOB, GPIOC, GPIOF), puis **PB8 en sortie à 1**, SYSCFG.MEM_MODE = 3 (SRAM en 0, vecteurs copiés),
  `USBD_Init`, puis boucle vide : tout se passe en interruption USB (IRQ 31, 0x080003D4).
- SYSCFG.PA11_PA12_RMP n'est pas mis : l'USB fonctionne quand même sur ce boîtier.
- Les options (option bytes) ne sont jamais touchées (pas de clé OPTKEYR dans l'image).
- PA13/PA14 (SWD) ne sont jamais reconfigurées : le SWD reste utilisable pendant que le firmware
  tourne.

### 6.2 Brochage (tout en GPIO, aucun SPI matériel, aucun timer)

| Broche MCU | Patte TSSOP-20 (à vérifier, DS10050) | Rôle déduit |
|---|---|---|
| PA0–PA7 | 6–13 | bus de données cartouche D0–D7 (écrit d'un bloc via ODR, octet = D7…D0) |
| PA7 | 13 | aussi **MOSI** de la puce de save (= D7) |
| PA6 | 12 | aussi **MISO** de la puce de save (= D6) |
| PB1 | 14 | **CLK** cartouche (bus ROM et SCK de la save) |
| PF0 | 2 | **/CS1** (ROM), actif bas |
| PF1 | 3 | **/CS2** (puce de save SPI), actif bas |
| PB8 | 1 (BOOT0/PB8) | **alimentation de la cartouche**, active à 0 (1 au démarrage et en `0x10`) |
| PA11/PA12 | 17/18 | USB |
| PA13/PA14 | 19/20 | SWD (non utilisées) |

- Correspondance PAn = Dn : déduite de l'écriture d'octet entier dans ODR (les en-têtes ROM lus
  sont justes, donc aucune permutation).
- /RES de la cartouche n'est piloté par aucune broche : la remise à zéro passe par la coupure
  d'alimentation (PB8).
- **PB8 est aussi BOOT0** : si la patte 1 est bien BOOT0/PB8 (à vérifier dans DS10050), le circuit
  d'alimentation de la cartouche est branché dessus. À mesurer avant de compter sur BOOT0 comme
  filet de secours (niveau au repos, résistance de tirage).
- Vitesse GPIO : 50 MHz (« level 3 ») pour les sorties.

### 6.3 SPI logiciel (puce de save), fonction 0x0800085C

Mode 0, MSB d'abord, sans aucun délai. Par bit : CLK à 0 ; MOSI = bit ; CLK à 1 ; lecture de MISO
(PA6). Environ 25 cycles par bit à 48 MHz, soit **~2 MHz**, constant. Rien n'attend après l'octet
`00` des cartes infrarouges : c'est la cause de l'échec de lecture (section 7 du protocole).

### 6.4 Bus ROM (NTR/CTR)

- Écriture d'un octet (0x080007F4) : PA0–7 en sortie, puis par octet : CLK à 0, ODR = octet, CLK à
  1 ; PA0–7 repassent en entrée à la fin.
- Lecture d'un octet : CLK à 0, lecture de IDR (PA0–7), CLK à 1.
- **Aucune attente de latence** après la commande NTR (`0x13`) : d'où le préambule `00 FF…` et
  l'en-tête décalé observés.
- `0x14` (CTR) et `0x30` : après la commande, coups d'horloge jusqu'à ce que **D0 passe à 1**. En
  `0x30`, toutes les 0x200 octets de réponse : 4 coups d'horloge puis la même attente sur D0.
  Ces attentes n'ont **aucun délai maximal** (blocage possible sans cartouche).
  - Séquence exacte après la commande (0x08000E20) : CLK = 0, CLK = 1 (un coup complet), puis
    CLK = 0, lecture de D0 ; tant que D0 = 0 : CLK = 1, CLK = 0, relecture ; enfin CLK = 1.
  - En `0x30` (gestionnaire IN, 0x080008EE) : compteur remis à 0 au début, + 64 après chaque
    rapport (même le dernier, même incomplet). Après un rapport : s'il ne reste rien, 4 coups si
    le compteur vaut 0x200, puis /CS1 = 1 ; sinon, si le compteur vaut 0x200 : 4 coups complets,
    même attente sur D0, compteur à 0 ; puis lecture du rapport suivant.

### 6.5 USB

- Appareil : USB 2.0 pleine vitesse, classe 0, EP0 de 64 octets, **VID 0x1C1A, PID 0x03D5**,
  bcdDevice 0x0200, chaînes 1 « Datel », 2 « 3DS Powersaves », 3 numéro de série tiré de l'UID
  (0x1FFFF7AC–0x1FFFF7B4, comme la pile ST), langue 0x0409.
- Configuration (41 octets) : 1 interface, auto-alimenté (0xC0), 100 mA. Interface HID (classe 3,
  sans sous-classe), 2 endpoints : **0x81 IN interrupt 64 octets, 1 ms** et **0x01 OUT interrupt
  64 octets, 1 ms**. Descripteur HID 1.11, pays 0.
- Descripteur de rapport (25 octets) :
  `06 00 FF 09 01 A1 01 15 00 26 FF 00 75 08 95 40 09 01 81 00 09 01 91 00 C0`
  (page vendeur 0xFF00, 64 octets en entrée, 64 en sortie, sans identifiant de rapport).
- Requêtes de classe : GET/SET_IDLE, GET/SET_PROTOCOL gérées (variables 0x200006BC–0x200006C8).

### 6.6 Format des rapports (gestionnaire OUT 0x08000AA4, IN 0x080008C8)

Rapport OUT de 64 octets (le `0x00` d'identifiant ajouté par hidapi ne passe pas sur le fil) :

| Octet | Contenu |
|---|---|
| 0 | commande |
| 1–2 | longueur de la commande (u16 LE), mémorisée en 0x200006CC |
| 3–4 | longueur de la réponse (u16 LE), mémorisée en 0x200006D0 |
| 5–63 | 59 premiers octets de la commande |

- **Commande sur plusieurs rapports : gérée** pour `0x13`, `0x14`, `0x15`, `0x30`. Tant qu'il reste
  des octets de commande, l'état (0x200006C0) garde le code, et chaque rapport OUT suivant fournit
  **64 octets bruts** de commande (sans en-tête). /CS reste actif pendant toute la commande.
- Réponse : par rapports IN de 64 octets. Le premier est envoyé à la fin de la commande, les
  suivants depuis l'interruption « IN terminé ». Le dernier rapport est complété par le reste du
  tampon (octets sans signification au-delà de la longueur demandée).
- **/CS retombe à la fin de chaque commande** (dernier octet de réponse envoyé, ou tout de suite si
  la réponse est vide). Une commande = une sélection de puce.
- Tant que l'état n'est pas revenu à 0, un rapport OUT est pris comme suite de commande, même s'il
  commence par un code : d'où l'obligation de lire toute la réponse (ou de vider la file) avant la
  commande suivante.

| Code | Effet dans le firmware |
|---|---|
| `0x02` TEST | réponse de 64 octets : `41 70 70` (« App ») puis le reste du tampon IN |
| `0x08`, `0x09` | coupe le pull-up USB (BCDR.DPPU) puis reset (AIRCR) |
| `0x10` | coupe la cartouche : PA0–7, GPIOB (sauf PB8), GPIOC, GPIOF en analogique, PB8 = 1 |
| `0x11`, `0x12`, `0x20` | **identiques** : PB8 = 0 (alimentation), /CS1 = /CS2 = 1, CLK = 1 en sortie, PA0–7 en entrée |
| `0x13` NTR | /CS1 = 0, commande sur le bus ROM, lecture de la réponse sans attente |
| `0x14` CTR | idem, avec attente de D0 = 1 avant la réponse |
| `0x30` | lecture CTR par blocs de 0x200 avec attente de D0 entre les blocs |
| `0x15` SPI | /CS2 = 0, PA7 en sortie, commande puis réponse en lisant avec `FF` envoyé |
| `0x16` | comme `0x15`, puis envoie `FF` jusqu'à ce que le **bit 0 lu soit 0** (attente WIP) avant la réponse |
| `0x17` | comme `0x15` |
| `0x99` | mise à jour du firmware (section 4) |
| autres | ignorés (l'endpoint est simplement réarmé) |

Défauts du firmware Datel à ne pas reproduire :
- `0x16`/`0x17` avec une réponse non vide : le gestionnaire IN ne les traite pas, l'état reste
  bloqué (plus aucune commande, même `0x08`, jusqu'au débranchement). Utilisables seulement avec
  une réponse vide.
- Attentes sans délai maximal (D0, WIP).
- Commandes et réponses traitées dans l'interruption USB.

### 6.7 Ce que ça implique pour notre firmware

- Même VID/PID, mêmes descripteurs, même format de rapport et même machine à états (commandes sur
  plusieurs rapports, /CS par commande) : `crates/powersaves`, powerslaves et nabu.tools marchent
  sans changement.
- SPI : ajouter l'attente après le premier octet quand il vaut `00` (cartes IR, ~60 µs, à régler),
  et pouvoir ralentir l'horloge (1 MHz pour l'octet `00`, GBATEK).
- Délais maximaux partout (D0, WIP), et `0x16` corrigé.
- Garder `0x99 N` avec le même format (N ≤ 32), pour que les mises à jour suivantes passent par
  l'USB et qu'on puisse remettre le firmware Datel.
- Ne pas toucher aux option bytes, ni à PA13/PA14 (SWD).

## 7. Plan du firmware (étape 2, validé décembre 2026)

### 7.1 Vérifications dans la doc ST

Sources : RM0091 rev 10, AN2606 rev 71, fiche STM32F042x4/x6 DocID025832 rev 5 (téléchargées sur
st.com, hors dépôt).

- **Empty check** (RM0091 §2.5, F04x et F09x seulement) : un flag interne est mis à jour **au
  chargement des option bytes** (mise sous tension, ou bit `OBL_LAUNCH` de `FLASH_CR`). Il vaut 1
  si le mot à 0x08000000 se lit `FFFFFFFF`. Si BOOT0 désigne la flash principale et que le flag
  vaut 1, la puce démarre sur le chargeur ST. Un reset NVIC ne recharge **pas** le flag.
- **BOOT0** (DocID025832 table 13) : TSSOP20 pin 1 = `PB8-BOOT0`. BOOT0 vient de la broche si
  `BOOT_SEL` = 1, sinon du bit `nBOOT0` des option bytes (RM0091 §2.5 et §4). Inutilisable sans
  toucher la carte : seul l'empty check compte pour nous.
- **Chargeur ST** (AN2606 §16) : 13 Ko à 0x1FFFC400, 6 Ko de RAM, HSI48 + CRS, USART1, USART2,
  I2C1, **DFU USB**. Sur TSSOP20, l'USB passe par PA11/PA12 remappées sur les broches 17/18 : le
  chargeur ne le gère qu'à partir de la **V10.1** (« dynamic support of USART/USB interfaces on
  PA11/12 IOs for small packages »). Défaut connu de la V10.1 : échecs avec certains contrôleurs
  USB rapides, contournement par un hub. Octet de version : 0x1FFFF6A6 (AN2606, table des
  versions, valeur attendue 0xA1).
- Note AN2606 : impossible de sauter vers le chargeur ST depuis le code utilisateur, sauf si le
  premier mot de la flash est vide. D'où notre filet : effacer la page 0 puis `OBL_LAUNCH`.

**Remap PA11/PA12 : Datel ne le fait pas, et l'USB marche.** La doc (RM0091 §9.1.1, note 5 de la
table 13) et le forum ST disent que l'USB sur TSSOP20 exige `PA11_PA12_RMP` (bit 4 de
`SYSCFG_CFGR1`). Relevé par émulation (Unicorn) de toutes les écritures registres de l'init Datel,
du reset jusqu'à la boucle principale :
- vecteurs copiés de 0x08000000 vers 0x20000000 (0xC0 octets), puis `SYSCFG_CFGR1` = 3
  (`MEM_MODE` = SRAM en 0) ;
- **`RCC_APB2ENR` n'est jamais écrit** : SYSCFG reste sans horloge, l'écriture précédente est très
  probablement ignorée (sans conséquence : les vecteurs en flash sont les mêmes) ;
- aucun remap PA11/PA12 ;
- `RCC_AHBENR` = 0x004E0000 (GPIOA, B, C, F), `RCC_APB1ENR` |= USBEN puis CRSEN,
  `RCC_CFGR3` = 0 (USB sur HSI48), `RCC_CR2` = HSI48ON, `FLASH_ACR` = 0x11, `RCC_CFGR` SW = HSI48 ;
- CRS : `CRS_CFGR` SYNCSRC = USB SOF, `CRS_CR` AUTOTRIMEN puis CEN ;
- USB : `USB_CNTR` FRES puis 0, `ISTR` = 0, `BTABLE` = 0, `CNTR` = 0xBF00, `USB_BCDR` DPPU.

Décision : notre init reproduit exactement celle de Datel (pas de remap, pas de SYSCFG), puisque
c'est elle qui marche sur cette carte. Le chargeur ST, lui, gère seul ses broches (V10.1+).

### 7.2 Langage et structure

Rust `no_std`, `stm32f0xx-hal` (feature `stm32f042`), `usb-device` + `stm32-usbd`. Même langage que
`crates/powersaves`, pile USB éprouvée sur F042, logique testable sur le Mac. Classe HID écrite à la
main pour reproduire au bit près le descripteur Datel.

- `crates/ps-proto` (`no_std`, logique pure, testée sur le Mac) : parsing des rapports, commandes
  sur plusieurs rapports, machine à états, planificateur de mise à jour.
- `firmware/powersaves-fw` (cible `thumbv6m-none-eabi`) : horloge HSI48 + CRS calquée sur Datel,
  GPIO (SPI et bus ROM en logiciel), USB, flash.
- `crates/powersaves/src/update.rs` (étape 4) : hors liste blanche, confirmation explicite.

### 7.3 Mise à jour `99 N`

- Même protocole côté hôte : N, puis les paquets de 64 octets dans l'ordre, N ≤ 32.
- Le firmware (`ps-proto::update`) efface tout, vérifie que la flash est vide (mot 0 d'abord,
  jusqu'à 4 tentatives : effacement de la page 0 puis global), programme et relit chaque mot au
  fil de l'eau **sauf le mot 0** (pointeur de pile initial), gardé en RAM. À la fin : CRC de toute
  l'image relue, contrôle des vecteurs (pile, reset, NMI, HardFault), puis le mot 0 en tout
  dernier. Coupure en route : mot 0 = `FFFFFFFF`, donc chargeur ST au prochain branchement.
- Risques résiduels : le mot 0 s'écrit en deux demi-mots, une coupure entre les deux (~50 µs)
  laisse un mot ni vide ni valide (pile 0xFFFFxxxx) : **rattrapé** depuis la vérification au
  démarrage (7.4), qui ne touche jamais la pile et voit la CRC fausse. Reste impossible à supprimer :
  un effacement global coupé laisse un contenu indéterminé.
- Obligations du firmware :
  - tout le chemin de mise à jour en RAM, `Updater` construit **avant** l'effacement, aucun appel
    vers la flash ensuite (ni `memcpy`/`memset` de compiler_builtins, ni chemin de panique) ;
  - après une erreur comme après un succès, redémarrer par `OBL_LAUNCH` (recharge les option
    bytes, donc l'empty check), jamais par un reset NVIC : sinon la puce démarre sur une flash
    vide et se bloque jusqu'au débranchement ;
  - abandonner si aucun paquet n'arrive pendant quelques secondes, et refuser un paquet de moins
    de 64 octets (Datel arrondit) ;
  - côté hôte (étape 4) : vérifier que l'appareil est au repos (`TEST` → « App ») juste avant
    `99 N`, sinon une commande sur plusieurs rapports en cours avalerait `99 N` et l'image comme
    données de bus (comportement Datel conservé).
- Jamais d'écriture des option bytes.

**Boucle principale.** Les attentes (D0 jusqu'à ~0,5 s, WIP jusqu'à ~4 s, sans cartouche ou
puce bloquée) ne doivent pas affamer l'USB : dans le firmware n° 2, `usb-device` sera servi dans
l'interruption USB (réponses aux requêtes de contrôle pendant une attente), le moteur de commandes
tournant dans la boucle principale avec une file d'un rapport OUT. Le bootstrap, sans commande
cartouche donc sans attente longue, sert `usb-device` par scrutation dans la boucle principale.

### 7.4 Premier firmware : « bootstrap » minimal

Envoyé par le chargeur Datel (dans l'ordre, sans filet). Il doit donc être minimal :
- USB HID identique, `TEST` (0x02), `0x99` ;
- `0xE0`, en lecture seule : option bytes, identifiant du chargeur ST, drapeaux de reset, compteur
  d'échecs, UID, et lecture de la flash et de la mémoire système (pour identifier la version du
  chargeur ST avant de compter sur son DFU). L'état du remap n'y figure pas : `SYSCFG` n'a pas
  d'horloge dans ce firmware (comme chez Datel), sa lecture ne dirait rien ;
- **filet logiciel** (décisions dans `ps_proto::boot`, testées sur le Mac) :
  - échec = reset du chien de garde, faute (HardFault, NMI, panique) tant que l'USB n'est pas
    configuré, horloge HSI48 absente, ou « au moins 2 resets de bus USB et pas de configuration
    10 s après le premier ». Sans hôte, ou avec un seul reset (hôte qui refuse l'appareil par
    politique : USBGuard, VM, KVM ; ou qui le met en veille), on attend indéfiniment : un firmware
    sain ne doit jamais être effacé parce que l'hôte ne veut pas de lui ;
  - le compteur (RAM non initialisée, marque `PSFW`) repart de zéro après une coupure (POR) ou un
    rechargement des option bytes (sortie d'une mise à jour ou du filet) ;
  - au 3e échec d'affilée : effacer la page 0 puis `OBL_LAUNCH`, réessayé tant que le reset ne
    vient pas. Le chargeur ST DFU démarre alors, récupérable depuis le Mac (`dfu-util`), si sa
    version le permet (7.1) ;
  - le filet n'efface **rien** (simple reset) si le chargeur ST ne pourrait pas prendre la main :
    protection en lecture niveau 2 (`RDPRT` = 11, chargeur désactivé) ou identifiant à 0x1FFFF6A6
    différent de 0xA1 (0x1FFFF6A6 est l'identifiant du chargeur, pas sa version : égalité stricte) ;
  - parité RAM active (option byte `RAM_PARITY_CHECK` à 0) : une lecture d'un octet jamais écrit
    depuis la mise sous tension lève une NMI. `__pre_init` met alors toute la RAM à zéro avant de
    rendre la main (RM0091 : initialiser toute la SRAM) ; sans cela, la pile et `memcpy` liraient
    de la RAM jamais écrite et la NMI ferait redémarrer en boucle, sans USB et sans filet (trouvé
    par la revue avant le premier envoi ; firmware Datel insensible : sa NMI ne fait rien). Le
    compteur, remis à zéro, ne dépasse pas 2 et le filet automatique est hors service. Parité
    inactive : RAM non touchée (le compteur doit survivre). À lire par `0xE0` dès que le bootstrap
    tourne.
- **vérification de l'image au démarrage** (`src/early.rs`, `ps_proto::seal`) : l'image se termine
  par un sceau de 8 octets (`SEAL` + CRC32 zlib de tout ce qui précède, ajouté par
  `emu/check.sh`). Avant même l'initialisation de la RAM, `__pre_init` (assembleur, placé juste
  après la table des vecteurs, sans jamais toucher la pile) recalcule la CRC (~100 ms à 8 MHz pour
  13 Ko, ~260 ms pour 32 Ko, estimé au nombre de cycles ; chien de garde nourri à chaque mot).
  Sceau absent ou CRC fausse : si le
  filet est autorisé (mêmes conditions que plus haut), il copie en RAM une routine autonome qui
  efface la page 0 puis lance `OBL_LAUNCH` → chargeur ST. Le chargeur Datel écrivant dans l'ordre,
  tout ce chemin (vecteurs, `bl __pre_init` en tête de `Reset`, `__pre_init`, routine) est en
  place après **9 paquets** sur 208 : un envoi Datel interrompu au-delà (blocage du chargeur Datel,
  §4) se récupère en débranchant puis rebranchant la PowerSaves (le chargeur ST DFU apparaît :
  0483:DF11). **Reste un créneau sans récupération : un blocage pendant les paquets 1 à 8**
  (~512 octets, ~4 % de l'envoi, moins d'un dixième de seconde) laisse une puce qui ne démarre ni
  notre code ni le chargeur ST. Il n'est pas réductible davantage (table des vecteurs, `__pre_init`
  et routine sont déjà au minimum). Une image sans sceau ne doit jamais être envoyée : `psfw` la
  refuse. Le sceau est contrôlé en fin de fichier ; `emu/seal.py` garantit à la construction que
  cette fin est bien celle que calcule `__pre_init` (une image mal scellée s'effacerait d'elle-même,
  sans dégât) ;
- **issue manuelle** : envoyer `99 01` puis rien. Le firmware efface tout, attend 5 s, abandonne
  (mot 0 vide) et recharge les option bytes : le chargeur ST DFU démarre. Ça ne demande qu'un
  firmware qui répond encore à l'USB.
- écartés à la revue : lire l'état du remap (`SYSCFG` sans horloge, voir plus haut) et une requête
  de contrôle USB dédiée qui efface la page 0 (une requête de ce genre envoyée par erreur, par un
  pilote ou un outil d'inventaire, détruirait le firmware ; `99 01` suffit).

**Ce que le filet ne garantit pas (revue n° 2).** En cas de vraie panne, le chargeur ST est la
seule récupération possible, filet ou pas (une boucle de redémarrages n'est pas mieux) ; le filet
ne fait qu'y arriver sans BOOT0. Deux inconnues sur ce chargeur, à lever **juste après
l'installation du bootstrap**, avant tout autre envoi :
- **version** : 0xA1 est l'identifiant des chargeurs F04x V10.0 *et* V10.1 ; l'USB sur PA11/PA12
  en TSSOP20 n'est garanti qu'en V10.1 (7.1). Vider la mémoire système (0x1FFFC400–0x1FFFF7FF,
  lisible quel que soit le niveau de protection) par `0xE0` et en tirer la version ;
- **protection niveau 1** : en mode chargeur, la flash principale est inaccessible (une lecture
  lève une bus error, RM0091 §3.3.1). Désassembler le démarrage du chargeur vidé pour vérifier qu'il
  ne lit pas la flash avant d'avoir testé la protection. En niveau 1, le DFU refuse aussi l'écriture :
  récupération = `dfu-util -a 0 -s 0x08000000:unprotect:force` (efface toute la flash et repasse en
  niveau 0, AN2606 §16 / AN3156), puis `dfu-util -a 0 -s 0x08000000:leave -D
  firmware/powersaves-fw/target/bootstrap.bin` (image **scellée** : une image brute sortie
  d'objcopy s'effacerait au démarrage et ramènerait au DFU). Hôte
  conseillé : derrière un hub USB 2.0 (défaut connu de la V10.1 avec les contrôleurs rapides).

Si l'une de ces deux vérifications échoue, on ne renvoie rien par `0x99` (chaque mise à jour
ratée mènerait au même chargeur) et on en reparle.

Les fonctions cartouche (SPI avec pause après `00`, bus ROM) arrivent dans le firmware n° 2, envoyé
par notre `0x99`. L'empty check le protège d'un transfert coupé ; une image transférée en entier
mais au code cassé (vecteurs valides) n'est rattrapée que par le filet : le firmware n° 2 garde
donc `ps_proto::boot` (surveillance du démarrage et filet) tel quel.

### 7.5 Tests : chaque point vérifié par deux méthodes indépendantes

| Quoi | Vérif 1 | Vérif 2 |
|---|---|---|
| Protocole | `cargo test` sur `ps-proto` | cas tirés du comportement Datel désassemblé |
| Mise à jour | tests du planificateur | émulation (Unicorn) de la vraie routine : coupure simulée à chaque paquet, premier mot `FFFFFFFF` jusqu'à la fin |
| Image | script : ≤ 32 Ko, pile en RAM, vecteur de reset valide, aucun accès à `FLASH_OPTKEYR`, aucun `bl`/`blx` du chemin de mise à jour (en RAM) vers la flash | relecture du désassemblage de l'image finale |
| USB | `firmware/hosttest` : les vrais `hid.rs` et `usbdev.rs` derrière un faux bus, réponses aux requêtes de contrôle comparées octet par octet à celles relevées dans l'image Datel (périphérique, configuration, HID, rapport, chaînes, GET_STATUS, requêtes HID, resets de bus et SET_CONFIGURATION ; constantes relues dans `fw.bin` quand il est donné) | émulation de l'init jusqu'à l'USB (`emu/trace_init.py`, trace des registres relue face à celle de Datel) |
| Vérification au démarrage | tests de `ps_proto::seal` (CRC de référence zlib, chaque octet modifié détecté) ; `check.sh` : sceau, placement (`__pre_init` à 0x080000C0, chemin critique dans les 9 premiers paquets), aucun appel ni saut hors du code de démarrage, aucun accès à la pile, `Reset` de cortex-m-rt (figé en 0.7.7) limité à r0–r3, routine copiée autonome | émulation de `bootstrap.bin` : image complète intacte et retour de `__pre_init` (toutes protections) ; envoi Datel coupé après 9 à 200 paquets, octet abîmé, sceau absent, mot 0 à moitié écrit → page 0 effacée depuis la RAM puis `OBL_LAUNCH` ; niveau 2 ou chargeur inconnu → retour de `__pre_init`, rien d'effacé. Mutations faites à la main (pas rejouées par le script) : CRC ignorée, routine exécutée depuis la flash, `push` remis → détectées. Non modélisé : flash occupée (BSY jamais levé dans l'émulation) |
| Filet | tests de `ps_proto::boot` (compteur, fenêtre, 2 resets minimum, filet autorisé) | émulation du vrai démarrage de `bootstrap.bin` (drapeaux de reset, RAM non initialisée préchargée, parité RAM ; avec la parité active, suivi de chaque octet de RAM : RAM entière mise à zéro, aucune lecture d'octet jamais écrit jusqu'à la boucle principale, mutations vérifiées) et du filet : page 0 seule effacée au 3e échec ; rien d'effacé en niveau 2, avec un chargeur inconnu, après POR/OBL |
| Code | relecture | revue indépendante (faite pour `ps-proto` : 2 bloquants et 5 importants corrigés ; pour le firmware : aucun bloquant, 10 points corrigés, puis une 2e revue : 4 importants et 8 mineurs traités, voir l'historique git) |

Répétition générale possible : renvoyer l'image Datel elle-même par `0x99` (touche la flash : go
explicite obligatoire).

**Aucun envoi tant que tout n'est pas vert, puis go explicite de Kévin juste avant.**

### 7.6 Outil d'envoi (étape 4)

Module `crates/powersaves/src/firmware.rs`, séparé de la liste blanche de lecture seule (son propre
chemin d'envoi, limité à `TEST`, `0xE0` et `99`), et outil `cargo run --example psfw` :

| Commande | Effet |
|---|---|
| `psfw check <image>` | contrôle l'image (≤ 32 Ko, vecteurs, sceau, SHA-256), **n'ouvre pas la PowerSaves** |
| `psfw info` | `TEST` puis `0xE0` : firmware Datel ou open source, protection, parité RAM, chargeur ST, compteur d'échecs, UID |
| `psfw dump-system` | mémoire système (chargeur ST + option bytes) vers `backups/powersaves/` (open source seulement) |
| `psfw dump-flash` | flash entière vers `backups/powersaves/` (open source seulement) |
| `psfw flash <image> --sha <sha256> [--retour-datel <fw.bin>]` | voir ci-dessous |

`flash`, dans l'ordre :
1. image contrôlée (mêmes contrôles de vecteurs que le firmware, `ps_proto::update::check_vectors`,
   vecteurs dans le fichier lui-même), complétée en `FF` jusqu'à N × 1024 ; son SHA-256 doit
   valoir `--sha` ; sceau valide exigé (sauf image Datel v1.55) ;
2. demande de retirer la cartouche, de fermer tout autre programme et de rebrancher la PowerSaves
   (état du firmware Datel remis à zéro), puis **ouverture exclusive** ;
3. `TEST` → « App », sinon rien ne part ; identification par `0xE0` (pas de réponse = Datel,
   revérifié par un second `TEST`) ;
4. firmware Datel : `--retour-datel` obligatoire (SHA-256 du v1.55 vérifié, copie dans
   `backups/powersaves/`) ; firmware open source : flash actuelle lue deux fois, comparée, sauvegardée ;
5. confirmation : taper exactement `FLASHER <8 premiers caractères du SHA-256>` (liée à l'image) ;
6. juste avant : réidentification (doit être le firmware affiché), 100 ms de silence ; Ctrl-C,
   Ctrl-\, SIGTERM et fermeture du terminal (SIGHUP) ignorés, affichage de la progression qui ne
   peut pas faire échouer l'envoi, veille empêchée (`caffeinate`) ; `99 N` (octet 1 = N, reste à zéro), pause de
   200 ms, N × 16 paquets de 64 octets. Échec en cours d'envoi depuis Datel : message dédié, aucun
   nouvel essai automatique ;
7. réouverture (exclusive, jusqu'à 15 s, débranchement attendu 3 s), `TEST` → « App » (3 essais),
   le firmware doit être celui de l'image (Datel seulement pour l'image Datel v1.55), puis pour le
   nôtre relecture de toute l'image par `0xE0` et comparaison.

Tests sans matériel (`cargo test -p powersaves`) : un faux appareil fait tourner le vrai moteur et
le vrai `Updater` de `ps-proto` sur une flash en mémoire, un autre imite le chargeur Datel. Envoi
depuis Datel puis relecture, envoi par notre firmware, relecture qui détecte un octet faux, USB
coupé (mot 0 resté vide), rien ne part sans « App » (appareil muet, second `TEST` muet, Datel au
milieu d'une commande `0x15` d'un autre programme), réponse à `0xE0` inattendue, firmware changé
depuis l'affichage, remplacement de Datel sans SHA complet, `99` pas pris (firmware inattendu à la
vérification), vecteurs pointant dans le remplissage, confirmation d'une autre image refusée,
lectures mémoire en fin de zone et hors zone, rapports identiques à `ps_proto::report::build`,
renvoi de l'image Datel (avec `PS_DATEL_FW`).

**Déroulé prévu du premier envoi** (chaque étape qui touche la flash : go explicite de Kévin juste
avant) :
1. `psfw info` : doit dire « Datel » ;
2. `emu/check.sh <fw.bin>` tout vert (image scellée dans `firmware/powersaves-fw/target/bootstrap.bin`),
   puis `psfw check` dessus : sceau OK, noter le SHA-256 ;
3. Mac sur secteur, PowerSaves branchée en direct, cartouche retirée, rien d'autre qui l'utilise ;
4. **go de Kévin**, puis `psfw flash bootstrap.bin --sha <sha> --retour-datel <fw.bin>`, lancé
   par Kévin dans un vrai terminal (pas par un outil avec délai maximal ni dans un tube) ; les
   sauvegardes vont dans `backups/powersaves/` à la racine du dépôt, quel que soit le dossier courant ;
5. `psfw info` : protection, parité RAM, identifiant du chargeur ;
6. `psfw dump-system`, puis désassemblage du chargeur ST (version, comportement en niveau 1,
   §7.4) avant tout autre envoi.

## 8. Essai réel du 9 décembre 2026 : PowerSaves perdue

### 8.1 Ce que l'outil ignorait

Tout le travail ci-dessus vise le firmware Datel **v1.55** (bcdDevice 0x0200), le seul distribué :
il est identique, octet pour octet (SHA-256 `17b24cbf…`), dans les logiciels PowerSaves 3DS 1.40,
1.41, 1.42, 1.45, 1.50, 1.51, 1.55 et PAR Saves 3DS 1.28 (tous encore sur
`powersaves3ds.maximummemory.com/download/`). Aucun de ces logiciels n'envoie `0x99`.

La PowerSaves de Kévin annonçait **bcdDevice 0x0220** (déjà relevé avant tout envoi) : firmware
d'usine, jamais distribué, jamais analysé. `psfw info` ne distinguait que « Datel » / « open
source », pas la version. **Leçon : identifier la version exacte (bcdDevice au minimum) et refuser
tout envoi sur un firmware non analysé.**

### 8.2 Envoi `99 0D` + image (bootstrap scellé, SHA-256 `5738f342…`)

- Le firmware 0x0220 **ignore `99 0D`** : il lit les paquets de l'image comme des commandes.
- Les paquets 136 et 137 de l'image commencent par `0x08` (reset Datel) : premier envoi arrêté
  après 136 (`IOHIDDeviceSetReport … not ready`), reprise (`psfw reprendre`) arrêtée après 137
  (`Device is disconnected`). La PowerSaves redémarrait chaque fois sur son firmware intact
  (TEST → « App » suivi de zéros, pas de réponse à `0xE0`, bcdDevice 0x0220 inchangé).
- `psfw reprendre <image> --sha <sha> --depuis <n>` : reprise d'un envoi Datel interrompu (paquets
  `n..=fin` seulement, rien d'autre ; `n` ≥ 10). Testée sur faux appareil, inutile ici.

### 8.3 Envoi de `99 44 46 55` (« \x99DFU », kitlith/powerslaves)

Choix assumé par Kévin (appareil remplacé par la 3DS + FTP + Checkpoint), sans désassemblage
possible du gestionnaire : un seul rapport `99 44 46 55` + 60 zéros après un TEST « App ».
- l'appareil disparaît de l'USB ~1 s après ;
- après débranchement / rebranchement, sur plusieurs ports : **plus rien ne s'énumère** (ni
  1C1A:03D5, ni le chargeur ST 0483:DF11).

Donc, sur le firmware 0x0220, `99 44 46 55` lance bien une mise à jour qui touche la flash, et
rien ne la rattrape par l'USB seul. Explications possibles : effacement partiel (vecteurs encore
là, code effacé), ou effacement total avec un chargeur ST V10.0, sans USB sur TSSOP20 (7.1).

### 8.4 Dernière chance

BOOT0 (patte 1, `PB8-BOOT0`) au 3,3 V au branchement force le chargeur ST quel que soit le contenu
de la flash, si `BOOT_SEL` = 1 (défaut). Utile seulement si le chargeur est en V10.1 (USB sur
PA11/PA12 en TSSOP20) : alors `dfu-util -l` doit montrer 0483:DF11, puis récupération par 7.4
(`unprotect:force`, puis `bootstrap.bin`). En V10.0 : pas d'USB, rien à faire par ce chemin.
