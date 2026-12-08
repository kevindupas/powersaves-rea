# PowerSaves AS233 : matériel et firmware Datel (analyse)

Objectif : écrire un **firmware open source** pour la PowerSaves (même protocole USB, plus le délai
après le préfixe `00` des cartes infrarouges), installable depuis l'appli comme plugin.
Rien n'a encore été envoyé à la PowerSaves pour la flasher. Ce document est le point de départ.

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
(Les rapports du logiciel commencent par `99 44 46 55` : 0x44 = 68 serait N ? **à vérifier** dans le
logiciel avant d'envoyer quoi que ce soit ; ne rien supposer.)

### Risques

- L'effacement est total et immédiat. Transfert coupé ou firmware qui ne démarre pas = plus d'USB
  applicatif : récupération uniquement par le chargeur ST (BOOT0).
- Notre firmware doit garder une commande de mise à jour équivalente (même format `99 N`) pour que les
  mises à jour suivantes passent par l'USB, et que le logiciel Datel puisse remettre son firmware.

## 5. À faire (dans l'ordre)

1. Lire dans le désassemblage : périphériques GPIO utilisés (littéraux vus : GPIOA 0x48000000,
   GPIOB 0x48000400, GPIOF 0x48001400), brochage vers la fente cartouche (bus ROM, /CS ROM, /CS SPI,
   horloge, reset), SPI matériel ou logiciel, descripteurs USB (VID/PID à l'offset 0x25E0 de l'image),
   format exact des rapports HID (commandes 0x02, 0x08, 0x09, 0x10–0x15, 0x20, 0x30, 0x99).
2. Vérifier l'octet N du protocole de mise à jour et la taille des paquets dans le logiciel Datel.
3. Repérer BOOT0 (fiche technique) et préparer le filet de secours.
4. Écrire le firmware (Rust, embassy-stm32 ou équivalent), même protocole USB que
   `crates/powersaves`, avec le délai ~60 µs après `00` (cartes IR), et la commande `99 N`.
5. Outil d'envoi dans la crate `powersaves` (hors liste blanche lecture seule : module séparé,
   confirmation explicite), puis plugin dans l'appli.
