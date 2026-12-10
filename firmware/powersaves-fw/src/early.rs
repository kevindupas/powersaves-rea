//! Image check at boot, before anything else (firmware doc §7.4).
//!
//! `__pre_init` is called by cortex-m-rt's `Reset` before RAM initialization. It is written in
//! assembly and placed in the `.Reset` section, right after the vector table: with the Datel
//! loader, which writes the image in order, this code is in place from the very first packets
//! (checked by `emu/check.sh`).
//!
//! 1. end of the image = `__sidata + (__edata - __sdata)` (end of the copy of `.data` in flash);
//! 2. at that address, the seal (`ps_proto::seal`): `SEAL` then the CRC32 of `[0x08000000, end)`;
//! 3. seal missing or CRC wrong: if the ST bootloader can take over (protection other than level
//!    2, ID 0xA1, like `ps_proto::boot::net_allowed`), copies to RAM a self-contained routine
//!    that erases page 0 (word 0 = FFFFFFFF, empty check) then triggers `OBL_LAUNCH`. Otherwise,
//!    normal boot (nothing better to do);
//! 4. before returning: if RAM parity is enabled (option byte `RAM_PARITY_CHECK` at 0), the whole
//!    RAM is zeroed, otherwise the first read of never-written RAM raises an NMI.
//!
//! The routine copied to RAM calls nothing and does not read flash other than word 0: erasing page 0
//! while executing from flash would stall the bus and then execute `FF`s.
//!
//! **No stack access** (neither `push` nor `pop`): word 0 (initial stack) may be half-written
//! (power loss between its two half-words, since our `99` writes it last: 0xFFFFxxxx). The CRC
//! detects it and the safety net recovers this case, provided the stack is never touched. Return via
//! `r12`. r4–r7 are modified without being saved: cortex-m-rt's `Reset` (pinned version, `=0.7.7`)
//! does not use them after `bl __pre_init` (checked by `emu/check.sh`).

core::arch::global_asm!(
    r#"
    .section .Reset, "ax"
    .global __pre_init
    .type __pre_init, %function
    .thumb_func
__pre_init:
    mov r12, lr
    @ r0 = end of the image (address of the seal)
    ldr r0, =__sidata
    ldr r1, =__edata
    ldr r2, =__sdata
    subs r1, r1, r2
    adds r0, r0, r1
    @ bounds: after the vector table, seal within the 32 KB flash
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
    @ CRC32 (zlib) word by word, little-endian: r2 = CRC, r1 = address, r3 = polynomial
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
    @ watchdog (no effect if it is not running)
    ldr r5, =0xAAAA
    str r5, [r7]
    b 1b
3:  mvns r2, r2
    ldr r1, [r0, #4]
    cmp r1, r2
    bne 9f
    @ RAM parity enabled (OBR bit 14 = 0): RAM zeroed before any use. Otherwise, the first read
    @ of a byte never written since power-on (stack, memcpy) raises an NMI, and boot::fault
    @ restarts in a loop (RM0091, embedded SRAM: initialize the whole SRAM). Parity disabled:
    @ nothing is touched (boot::STATE must survive the reset).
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

    @ Incomplete or corrupted image.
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
    @ copy the routine to RAM (0x20000000), then jump (Thumb)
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

    @ Self-contained routine, executed from RAM: page 0 erase then OBL_LAUNCH.
    @ r0 = FLASH (0x40022000), r7 = IWDG_KR, r6 = 0xAAAA, r4 = attempts.
    .balign 4
    .global __ps_net_start
__ps_net_start:
    cpsid i
    ldr r0, =0x40022000
    ldr r7, =0x40003000
    ldr r6, =0xAAAA
    @ unlock if LOCK (CR bit 7)
    ldr r1, [r0, #0x10]
    lsls r1, r1, #24
    bpl 1f
    ldr r1, =0x45670123
    str r1, [r0, #4]
    ldr r1, =0xCDEF89AB
    str r1, [r0, #4]
1:  movs r4, #4
2:  @ wait for BSY (SR bit 0), bounded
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
    @ wait for BSY, bounded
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
    @ word 0 = FFFFFFFF ?
    movs r1, #1
    lsls r1, r1, #27
    ldr r1, [r1]
    adds r1, r1, #1
    beq 7f
    subs r4, r4, #1
    bne 2b
7:  movs r1, #0x80
    str r1, [r0, #0x10]
    @ OBL_LAUNCH (reset and option byte reload), retried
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
