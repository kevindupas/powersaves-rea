//! Vérification de l'image au démarrage, avant tout le reste (doc firmware §7.4).
//!
//! `__pre_init` est appelé par le `Reset` de cortex-m-rt avant l'initialisation de la RAM. Il est
//! écrit en assembleur et placé dans la section `.Reset`, juste après la table des vecteurs : avec
//! le chargeur Datel, qui écrit l'image dans l'ordre, ce code est en place dès les premiers
//! paquets (vérifié par `emu/check.sh`).
//!
//! 1. fin de l'image = `__sidata + (__edata - __sdata)` (fin de la copie de `.data` en flash) ;
//! 2. à cette adresse, le sceau (`ps_proto::seal`) : `SEAL` puis la CRC32 de `[0x08000000, fin)` ;
//! 3. sceau absent ou CRC fausse : si le chargeur ST peut prendre la main (protection différente du
//!    niveau 2, identifiant 0xA1, comme `ps_proto::boot::net_allowed`), copie en RAM d'une routine
//!    autonome qui efface la page 0 (mot 0 = FFFFFFFF, empty check) puis lance `OBL_LAUNCH`. Sinon,
//!    démarrage normal (rien de mieux à faire) ;
//! 4. avant de rendre la main : si la parité RAM est active (option byte `RAM_PARITY_CHECK` à 0),
//!    toute la RAM est mise à zéro, sinon la première lecture de RAM jamais écrite lève une NMI.
//!
//! La routine copiée en RAM n'appelle rien et ne lit pas la flash hors du mot 0 : effacer la page 0
//! pendant qu'on exécute depuis la flash bloquerait le bus puis exécuterait des `FF`.
//!
//! **Aucun accès à la pile** (ni `push` ni `pop`) : le mot 0 (pile initiale) peut être à moitié
//! écrit (coupure entre ses deux demi-mots, notre `99` l'écrivant en dernier : 0xFFFFxxxx). La CRC le
//! détecte et le filet rattrape ce cas, à condition de ne jamais toucher la pile. Retour par `r12`.
//! r4–r7 sont modifiés sans être sauvés : le `Reset` de cortex-m-rt (version figée, `=0.7.7`) ne
//! les utilise pas après `bl __pre_init` (contrôlé par `emu/check.sh`).

core::arch::global_asm!(
    r#"
    .section .Reset, "ax"
    .global __pre_init
    .type __pre_init, %function
    .thumb_func
__pre_init:
    mov r12, lr
    @ r0 = fin de l'image (adresse du sceau)
    ldr r0, =__sidata
    ldr r1, =__edata
    ldr r2, =__sdata
    subs r1, r1, r2
    adds r0, r0, r1
    @ bornes : après la table des vecteurs, sceau dans la flash de 32 Ko
    ldr r1, =0x08000100
    cmp r0, r1
    blo 9f
    ldr r1, =0x08007FF8
    cmp r0, r1
    bhi 9f
    @ SEAL
    ldr r1, [r0]
    ldr r2, =0x4C414553
    cmp r1, r2
    bne 9f
    @ CRC32 (zlib) mot par mot, little-endian : r2 = CRC, r1 = adresse, r3 = polynôme
    movs r1, #1
    lsls r1, r1, #27
    movs r2, #0
    mvns r2, r2
    ldr r3, =0xEDB88320
    ldr r7, =0x40003000
1:  cmp r1, r0
    beq 3f
    ldr r5, [r1]
    adds r1, r1, #4
    eors r2, r5
    movs r6, #32
2:  lsrs r2, r2, #1
    bcc 4f
    eors r2, r3
4:  subs r6, r6, #1
    bne 2b
    @ chien de garde (sans effet s'il ne tourne pas)
    ldr r5, =0xAAAA
    str r5, [r7]
    b 1b
3:  mvns r2, r2
    ldr r1, [r0, #4]
    cmp r1, r2
    bne 9f
    @ Parité RAM active (OBR bit 14 = 0) : RAM mise à zéro avant tout usage. Sinon, la première
    @ lecture d'un octet jamais écrit depuis la mise sous tension (pile, memcpy) lève une NMI, et
    @ boot::fault redémarre en boucle (RM0091, SRAM embarquée : initialiser toute la SRAM). Parité inactive :
    @ rien n'est touché (boot::STATE doit survivre au reset).
8:  ldr r1, =0x4002201C
    ldr r1, [r1]
    lsls r1, r1, #17
    bmi 0f
    movs r1, #1
    lsls r1, r1, #29
    ldr r2, =0x20001800
    movs r3, #0
7:  str r3, [r1]
    adds r1, r1, #4
    cmp r1, r2
    blo 7b
0:  bx r12

    @ Image incomplète ou abîmée.
9:  ldr r1, =0x4002201C
    ldr r1, [r1]
    lsrs r1, r1, #1
    movs r2, #3
    ands r1, r2
    cmp r1, #3
    beq 8b
    ldr r1, =0x1FFFF6A6
    ldrb r1, [r1]
    cmp r1, #0xA1
    bne 8b
    @ copie de la routine en RAM (0x20000000), puis saut (Thumb)
    ldr r1, =__ps_net_start
    ldr r2, =__ps_net_end
    ldr r3, =0x20000000
5:  cmp r1, r2
    bhs 6f
    ldr r4, [r1]
    str r4, [r3]
    adds r1, r1, #4
    adds r3, r3, #4
    b 5b
6:  dsb
    isb
    ldr r0, =0x20000001
    blx r0
    b 6b
    .ltorg

    @ Routine autonome, exécutée depuis la RAM : effacement de la page 0 puis OBL_LAUNCH.
    @ r0 = FLASH (0x40022000), r7 = IWDG_KR, r6 = 0xAAAA, r4 = essais.
    .balign 4
    .global __ps_net_start
__ps_net_start:
    cpsid i
    ldr r0, =0x40022000
    ldr r7, =0x40003000
    ldr r6, =0xAAAA
    @ déverrouillage si LOCK (CR bit 7)
    ldr r1, [r0, #0x10]
    lsls r1, r1, #24
    bpl 1f
    ldr r1, =0x45670123
    str r1, [r0, #4]
    ldr r1, =0xCDEF89AB
    str r1, [r0, #4]
1:  movs r4, #4
2:  @ attente BSY (SR bit 0), bornée
    ldr r5, =2000000
3:  str r6, [r7]
    ldr r1, [r0, #0x0C]
    lsls r1, r1, #31
    bpl 4f
    subs r5, r5, #1
    bne 3b
4:  movs r1, #0x34
    str r1, [r0, #0x0C]
    @ PER, AR = 0x08000000, PER | STRT
    movs r1, #2
    str r1, [r0, #0x10]
    movs r1, #1
    lsls r1, r1, #27
    str r1, [r0, #0x14]
    movs r1, #0x42
    str r1, [r0, #0x10]
    @ attente BSY, bornée
    ldr r5, =2000000
5:  str r6, [r7]
    ldr r1, [r0, #0x0C]
    lsls r1, r1, #31
    bpl 6f
    subs r5, r5, #1
    bne 5b
6:  movs r1, #0
    str r1, [r0, #0x10]
    movs r1, #0x34
    str r1, [r0, #0x0C]
    @ mot 0 = FFFFFFFF ?
    movs r1, #1
    lsls r1, r1, #27
    ldr r1, [r1]
    adds r1, r1, #1
    beq 7f
    subs r4, r4, #1
    bne 2b
7:  movs r1, #0x80
    str r1, [r0, #0x10]
    @ OBL_LAUNCH (reset et rechargement des option bytes), réessayé
8:  ldr r1, =0x2000
    str r1, [r0, #0x10]
    ldr r5, =600000
9:  str r6, [r7]
    subs r5, r5, #1
    bne 9b
    b 8b
    .ltorg
    .balign 4
    .global __ps_net_end
__ps_net_end:
    .text
"#
);
