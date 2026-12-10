# Emulation (Unicorn) of the real update / safety net routine of the PowerSaves firmware.
# Models based on RM0091: flash controller (KEYR, CR PG/PER/MER/STRT/LOCK/OBL_LAUNCH, SR),
# USB endpoint 1 OUT (EP1R: CTR_RX rc_w0, STAT_RX/DTOG toggle bits), PMA with 16-bit accesses,
# FLASH_OBR, ST bootloader ID (0x1FFFF6A6, AN2606), AIRCR (system reset).
import sys, struct
from unicorn import *
from unicorn.arm_const import *

FLASH, FSIZE, PAGE = 0x08000000, 0x8000, 1024
FREG = 0x40022000
EP1R, BTABLE, BCDR = 0x40005C04, 0x40005C50, 0x40005C58
PMA = 0x40006000
SYST_CSR = 0xE000E010
AIRCR = 0xE000ED0C
# Default OBR: level 1 protection, RAM parity disabled (bit 14 at 1).
OBR_DEFAULT = (1 << 14) | 0b010


class Stop(Exception):
    pass


def run(fw, packets, initial_flash=None, max_insn=50_000_000, label="", bl_id=0xA1, obr=OBR_DEFAULT,
        csr_flags=0, uninit=None, stop_at_clock=False, ram_track=False):
    """csr_flags: reset flags (RCC_CSR >> 24). uninit: (address of STATE, [word0, word1])
    preloaded in uninitialized RAM; any read of STATE before a write is recorded.
    stop_at_clock: stop at the first write to RCC_CR (end of boot::start).
    ram_track: RAM filled with A5 (power-on contents), any read of a never-written byte is
    recorded in ram_unwritten (with RAM parity enabled, it would be an NMI)."""
    """packets: list of (bytes, count) delivered in order on EP1 OUT."""
    uc = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
    img = (initial_flash if initial_flash is not None else fw).ljust(FSIZE, b'\xff')
    # The running firmware is `fw`; the "current" flash contains fw (executed from there).
    run_img = fw.ljust(FSIZE, b'\xff')
    uc.mem_map(0, FSIZE)
    uc.mem_map(FLASH, FSIZE)
    uc.mem_write(0, run_img)
    uc.mem_write(FLASH, run_img)
    uc.mem_map(0x20000000, 0x2000)
    uc.mem_map(0x1FFFC000, 0x4000)
    uc.mem_write(0x1FFFC000, b'\xff' * 0x4000)
    uc.mem_write(0x1FFFF6A6, bytes([bl_id]))
    for base in (0x40000000, 0x40010000, 0x40020000):
        uc.mem_map(base, 0x10000)
    uc.mem_map(0x48000000, 0x2000)
    uc.mem_map(0xE0000000, 0x100000)

    st = dict(locked=True, keyseq=0, cr=0x80, ar=0, ep_ctr=False, stat_rx=2, dtog=0,
              pkt=0, obl=False, detached=False, errors=[], fix=None, prog=[], erased_all=0,
              erased_pages=[], dppu=True, sysreset=False,
              state_reads=0, state_written=False, clock=False, strt_pcs=[], returned=False,
              ram_unwritten=[], ram_written=0)
    flash = bytearray(img)

    def load_packet():
        if st['pkt'] < len(packets):
            data, count = packets[st['pkt']]
            for i in range(0, 64, 2):
                uc.mem_write(PMA + 0x100 + i, data[i:i + 2].ljust(2, b'\0'))
            uc.mem_write(PMA + 8 + 4, struct.pack('<H', 0x100))
            uc.mem_write(PMA + 8 + 6, struct.pack('<H', 0x8400 | count))
            st['ep_ctr'] = True
        else:
            st['ep_ctr'] = False

    load_packet()

    def ep1r_val():
        return (0x8000 if st['ep_ctr'] else 0) | (st['dtog'] << 14) | (st['stat_rx'] << 12) | 0x0600 | 1

    def on_read(uc, acc, addr, size, val, ud):
        v = None
        if addr == EP1R:
            v = ep1r_val()
        elif addr == BTABLE:
            v = 0
        elif addr == FREG + 0x0C:   # SR: never busy, EOP
            v = 0x20
        elif addr == FREG + 0x10:
            v = st['cr']
        elif addr == FREG + 0x1C:   # OBR
            v = obr
        elif addr == 0x40021024:    # RCC_CSR: reset flags
            v = csr_flags << 24
        elif addr == SYST_CSR:
            v = 0x10007   # COUNTFLAG always set: 1 ms per read
        elif addr == 0x40021034:  # RCC_CR2: HSI48 ready
            v = struct.unpack('<I', uc.mem_read(addr, 4))[0] | (1 << 17)
        elif addr == 0x40021004:  # RCC_CFGR: SWS = HSI48
            v = struct.unpack('<I', uc.mem_read(addr, 4))[0] | 0xC
        elif FLASH <= addr < FLASH + FSIZE:
            return
        if v is not None:
            uc.mem_write(addr, struct.pack('<I', v)[:size])

    def on_write(uc, acc, addr, size, val, ud):
        pc = uc.reg_read(UC_ARM_REG_PC)
        if addr == 0x40021000 and stop_at_clock:
            st['clock'] = True
            uc.emu_stop()
            return
        if pc < 0x20000000 and addr in (FREG + 0x04, FREG + 0x10) and st['erased_all']:
            st['errors'].append(f"flash access from flash after erase, pc={pc:#x}")
        if addr == FREG + 0x04:  # KEYR
            if st['keyseq'] == 0 and val == 0x45670123:
                st['keyseq'] = 1
            elif st['keyseq'] == 1 and val == 0xCDEF89AB:
                st['locked'] = False
                st['cr'] &= ~0x80
                st['keyseq'] = 0
            else:
                st['errors'].append(f"invalid KEYR sequence {val:#x}")
        elif addr == FREG + 0x08:
            st['errors'].append("write to FLASH_OPTKEYR!")
        elif addr == FREG + 0x14:
            st['ar'] = val
        elif addr == FREG + 0x10:  # CR
            if val & (1 << 13):
                st['obl'] = True
                raise_stop()
            if st['locked'] and (val & ~((1 << 13) | 0x80)) != (st['cr'] & ~0x80):
                st['errors'].append(f"CR written with flash locked: {val:#x}")
            if val & 0x80:
                st['locked'] = True
            if val & 0x40:  # STRT
                st['strt_pcs'].append(pc)
                if val & 0x4:
                    flash[:] = b'\xff' * FSIZE
                    st['erased_all'] += 1
                elif val & 0x2:
                    a = st['ar'] - FLASH
                    a -= a % PAGE
                    flash[a:a + PAGE] = b'\xff' * PAGE
                    st['erased_pages'].append(a)
                else:
                    st['errors'].append("STRT without MER or PER")
                sync_flash()
                val &= ~0x40
            st['cr'] = val | (0x80 if st['locked'] else 0)
        elif addr == EP1R:
            w = val & 0xFFFF
            if w & 0x4000 or w & 0x0040:
                st['errors'].append(f"EP1R: DTOG toggle requested ({w:#x})")
            if not w & 0x0080:
                st['errors'].append(f"EP1R: CTR_TX written as 0 ({w:#x})")
            new_stat = st['stat_rx'] ^ ((w >> 12) & 3)
            if new_stat != 3:
                st['errors'].append(f"EP1R: STAT_RX = {new_stat} instead of VALID ({w:#x})")
            st['stat_rx'] = 2  # NAK again at the next reception
            if not w & 0x8000 and st['ep_ctr']:
                st['pkt'] += 1
                load_packet()
        elif addr == BCDR:
            if not val & 0x8000:
                st['detached'] = True
        elif FLASH <= addr < FLASH + FSIZE:
            off = addr - FLASH
            if not (st['cr'] & 1) or st['locked']:
                st['errors'].append(f"flash write without PG at {addr:#x}")
                st['fix'] = (off, bytes(flash[off:off + size]))
                return
            if size != 2 or off % 2:
                st['errors'].append(f"non-16-bit programming at {addr:#x}")
            old = struct.unpack_from('<H', flash, off)[0]
            if old != 0xFFFF:
                st['errors'].append(f"PGERR at {addr:#x}")
            else:
                struct.pack_into('<H', flash, off, val & 0xFFFF)
                st['prog'].append(off)
            st['fix'] = (off, bytes(flash[off:off + size]))

    def on_scb_write(uc, acc, addr, size, val, ud):
        if addr == AIRCR:
            if val == 0x05FA0004:
                st['sysreset'] = True
                uc.emu_stop()
            else:
                st['errors'].append(f"AIRCR written {val:#x}")

    def sync_flash():
        uc.mem_write(FLASH, bytes(flash))
        uc.mem_write(0, bytes(flash))

    def raise_stop():
        uc.emu_stop()

    reset_vec = struct.unpack_from('<I', fw, 4)[0] & ~1
    def on_code(uc, addr, size, ud):
        # Return from __pre_init: instruction following the bl at the start of Reset.
        if addr == reset_vec + 4:
            st['returned'] = True
            if '_written' in st and 'ram_at_return' not in st:
                st['ram_at_return'] = sum(st['_written'])
        if st['fix'] is not None:
            off, b = st['fix']
            uc.mem_write(FLASH + off, b)
            uc.mem_write(off, b)
            st['fix'] = None

    uc.hook_add(UC_HOOK_MEM_READ, on_read, begin=0x40000000, end=0x4002FFFF)
    uc.hook_add(UC_HOOK_MEM_READ, on_read, begin=0xE000E010, end=0xE000E010)
    uc.hook_add(UC_HOOK_MEM_WRITE, on_write, begin=0x40000000, end=0x4002FFFF)
    uc.hook_add(UC_HOOK_MEM_WRITE, on_write, begin=FLASH, end=FLASH + FSIZE - 1)
    uc.hook_add(UC_HOOK_MEM_WRITE, on_scb_write, begin=AIRCR, end=AIRCR)
    if uninit is not None:
        sa, words = uninit
        uc.mem_write(sa, struct.pack('<2I', *words))

        def on_state_read(uc, acc, addr, size, val, ud):
            if not st['state_written']:
                st['state_reads'] += 1

        def on_state_write(uc, acc, addr, size, val, ud):
            st['state_written'] = True
        uc.hook_add(UC_HOOK_MEM_READ, on_state_read, begin=sa, end=sa + 7)
        uc.hook_add(UC_HOOK_MEM_WRITE, on_state_write, begin=sa, end=sa + 7)
    if ram_track:
        uc.mem_write(0x20000000, b'\xa5' * 0x1800)
        if uninit is not None:
            uc.mem_write(uninit[0], struct.pack('<2I', *uninit[1]))
        written = bytearray(0x1800)

        def on_ram_read(uc, acc, addr, size, val, ud):
            o = addr - 0x20000000
            if not all(written[o:o + size]) and len(st['ram_unwritten']) < 50:
                st['ram_unwritten'].append((hex(uc.reg_read(UC_ARM_REG_PC)), hex(addr), size))

        def on_ram_write(uc, acc, addr, size, val, ud):
            o = addr - 0x20000000
            written[o:o + size] = b'\x01' * size
        uc.hook_add(UC_HOOK_MEM_READ, on_ram_read, begin=0x20000000, end=0x200017FF)
        uc.hook_add(UC_HOOK_MEM_WRITE, on_ram_write, begin=0x20000000, end=0x200017FF)
        st['_written'] = written
    uc.hook_add(UC_HOOK_CODE, on_code)
    sp, rv = struct.unpack_from('<II', fw, 0)
    uc.reg_write(UC_ARM_REG_SP, sp)
    try:
        uc.emu_start(rv | 1, 0xFFFFFFFF, count=max_insn)
    except UcError as e:
        st['errors'].append(f"emulated fault: {e} pc={uc.reg_read(UC_ARM_REG_PC):#x}")
    st['flash'] = bytes(flash)
    if ram_track:
        st['ram_written'] = sum(st.pop('_written'))
    st['pc'] = uc.reg_read(UC_ARM_REG_PC)
    return st


def packets_of(image):
    return [(image[i:i + 64], 64) for i in range(0, len(image), 64)]


def check(name, cond, detail=None):
    print(("OK   " if cond else "FAIL "), name)
    if not cond and detail:
        print("     ", detail)
    return bool(cond)


if __name__ == '__main__':
    upd = open(sys.argv[1], 'rb').read()      # emu-update variant (N = 16)
    net = open(sys.argv[2], 'rb').read()      # emu-net variant
    payload = open(sys.argv[3], 'rb').read()  # image to send (real bootstrap)
    datel = open(sys.argv[4], 'rb').read() if len(sys.argv) > 4 else None
    KB = 16
    good = payload.ljust(KB * PAGE, b'\xff')
    assert len(good) == KB * PAGE
    allok = True

    s = run(upd, packets_of(good), label="complete")
    allok &= check("complete update: no model error", not s['errors'], detail=(s['errors'][:5]))
    allok &= check("  OBL_LAUNCH at the end, USB detached before", s['obl'] and s['detached'])
    allok &= check("  flash = image (+ FF after)", s['flash'] == good.ljust(FSIZE, b'\xff'))
    allok &= check("  word 0 programmed last (two half-words)", s['prog'][-2:] == [0, 2] and 0 not in s['prog'][:-2] and 2 not in s['prog'][:-2])
    allok &= check("  a single mass erase", s['erased_all'] == 1)

    for k in [0, 1, 15, 16, 17, 100, len(good) // 64 - 1]:
        s = run(upd, packets_of(good)[:k])
        allok &= check(f"transfer cut after {k} packets: word 0 blank, OBL_LAUNCH, no error",
                       not s['errors'] and s['obl'] and s['flash'][:4] == b'\xff' * 4, detail=(s['errors'][:3]))

    bad = bytearray(good)
    bad[0:4] = struct.pack('<I', 0x20002000)  # stack outside RAM
    s = run(upd, packets_of(bytes(bad)))
    allok &= check("invalid vectors: word 0 never written", not s['errors'] and s['obl'] and s['flash'][:4] == b'\xff' * 4)

    pk = packets_of(good)
    pk[20] = (pk[20][0], 63)
    s = run(upd, pk)
    allok &= check("short packet: abort, word 0 blank", not s['errors'] and s['obl'] and s['flash'][:4] == b'\xff' * 4)

    if datel:
        d = datel.ljust(11 * PAGE, b'\xff')
        # The emu-update variant expects 16 KB: the Datel image is padded to 16 KB (FF).
        d12 = d.ljust(KB * PAGE, b'\xff')
        s = run(upd, packets_of(d12))
        allok &= check("Datel image sent back through our 99: flash = Datel image", not s['errors'] and s['obl'] and s['flash'] == d12.ljust(FSIZE, b'\xff'))

    s = run(net, [])
    allok &= check("safety net: only page 0 erased, OBL_LAUNCH, no error",
                   not s['errors'] and s['obl'] and s['detached'] and s['erased_pages'] == [0] and s['erased_all'] == 0
                   and s['flash'][:PAGE] == b'\xff' * PAGE and s['flash'][PAGE:len(net)] == net[PAGE:], detail=(s['errors'][:3], s['erased_pages']))
    untouched = lambda s: (not s['errors'] and s['sysreset'] and not s['obl'] and not s['erased_pages']
                           and not s['erased_all'] and not s['prog'] and s['flash'][:len(net)] == net)
    s = run(net, [], obr=OBR_DEFAULT | 0b110)
    allok &= check("safety net, level 2 protection: nothing erased, system reset", untouched(s), detail=(s['errors'][:3], s['erased_pages']))
    for bl in (0x00, 0xA0, 0xA2, 0xFF):
        s = run(net, [], bl_id=bl)
        allok &= check(f"safety net, bootloader {bl:#04x}: nothing erased, system reset", untouched(s), detail=(s['errors'][:3], s['erased_pages']))
    # Real boot path (bootstrap.bin): reset flags -> counter -> safety net.
    import os
    sa = int(os.environ['PS_STATE_ADDR'], 16)
    MAGIC = 0x50534657
    IWDG, POR, OBL = 1 << 5, 1 << 3, 1 << 1
    erased = lambda s: s['obl'] and s['erased_pages'] == [0] and s['flash'][:PAGE] == b'\xff' * PAGE
    kept = lambda s: s['clock'] and not s['erased_pages'] and not s['erased_all'] and s['flash'][:len(payload)] == payload
    def boot(flags, words, obr=OBR_DEFAULT):
        return run(payload, [], max_insn=6_000_000, csr_flags=flags, uninit=(sa, words), obr=obr, stop_at_clock=True)
    s = boot(IWDG, [MAGIC, 2])
    # Erased by ram::net (USB detached, STRT from .data), not by __pre_init.
    allok &= check("boot: IWDG, counter 2 -> 3rd failure, page 0 erased by ram::net",
                   not s['errors'] and erased(s) and s['detached'] and s['returned'], detail=s['errors'][:3])
    s = boot(IWDG, [MAGIC, 1])
    allok &= check("boot: IWDG, counter 1 -> 2, nothing erased", not s['errors'] and kept(s), detail=s['errors'][:3])
    s = boot(IWDG, [0, 2])
    allok &= check("boot: magic missing -> 1, nothing erased", not s['errors'] and kept(s), detail=s['errors'][:3])
    for f, n in ((POR | IWDG, "POR"), (OBL | IWDG, "OBL")):
        s = boot(f, [MAGIC, 2])
        allok &= check(f"boot: {n} + IWDG, counter reset to zero, RAM not read, nothing erased",
                       not s['errors'] and kept(s) and s['state_reads'] == 0, detail=(s['errors'][:3], s['state_reads']))
    s = boot(IWDG, [MAGIC, 2], obr=0b010)
    allok &= check("boot: RAM parity enabled, uninitialized RAM never read, nothing erased",
                   not s['errors'] and kept(s) and s['state_reads'] == 0, detail=(s['errors'][:3], s['state_reads']))
    # RAM parity enabled (bit 14 at 0): any read of a byte never written since power-on would
    # raise an NMI. __pre_init zeroes the RAM; boot followed well beyond the clock setup (USB,
    # main loop).
    for f, n in ((POR, "POR"), (IWDG, "IWDG")):
        s = run(payload, [], max_insn=6_000_000, csr_flags=f, uninit=(sa, [MAGIC, 2]), obr=0b010, ram_track=True)
        allok &= check(f"boot: RAM parity enabled ({n}), whole RAM zeroed, no read of never-written RAM, nothing erased",
                       not s['errors'] and not s['ram_unwritten'] and s.get('ram_at_return') == 0x1800 and s['state_reads'] == 0
                       and not s['erased_pages'] and not s['erased_all'] and s['flash'][:len(payload)] == payload,
                       detail=(s['errors'][:3], s['ram_unwritten'][:5], s.get('ram_at_return'), s['state_reads']))
    # Parity disabled: the RAM is not cleared (boot::STATE survives), only partly written.
    s = run(payload, [], max_insn=6_000_000, csr_flags=IWDG, uninit=(sa, [MAGIC, 1]), ram_track=True)
    allok &= check("boot: RAM parity disabled, RAM not zeroed (counter kept)",
                   not s['errors'] and s['ram_written'] < 0x1800, detail=(s['errors'][:3], s['ram_written']))
    s = boot(IWDG, [MAGIC, 2], obr=OBR_DEFAULT | 0b110)
    allok &= check("boot: 3rd failure at level 2, nothing erased, system reset",
                   not s['errors'] and s['sysreset'] and not s['erased_pages'])
    # Boot check (early.rs): upload through the Datel loader interrupted. Datel writes in order:
    # the first k packets are in place, the rest is blank (FF).
    sealed = payload
    plen = len(sealed)
    n_pk = -(-plen // 64)
    def early(img, **kw):
        return run(img, [], max_insn=3_000_000, stop_at_clock=True, **kw)
    ram_erase = lambda s: s['strt_pcs'] and all(pc >= 0x20000000 for pc in s['strt_pcs'])
    s = early(sealed)
    allok &= check("boot: complete sealed image, return from __pre_init, nothing erased",
                   not s['errors'] and kept(s) and not s['strt_pcs'] and s['returned'],
                   detail=(s['errors'][:3], s['erased_pages']))
    for k in sorted({9, 10, 11, 16, 17, 50, 100, n_pk // 2, n_pk - 1}):
        part = sealed[:k * 64].ljust(len(sealed), b'\xff')
        s = early(part)
        allok &= check(f"Datel upload cut after {k}/{n_pk} packets: page 0 erased from RAM, OBL_LAUNCH",
                       not s['errors'] and erased(s) and ram_erase(s) and not s['erased_all'],
                       detail=(s['errors'][:3], s['erased_pages'], [hex(x) for x in s['strt_pcs']]))
    for off in (0x400, plen // 2, plen - 9):
        bad = bytearray(sealed)
        bad[off] ^= 0x01
        s = early(bytes(bad))
        allok &= check(f"boot: byte {off:#x} corrupted, page 0 erased", not s['errors'] and erased(s) and ram_erase(s),
                       detail=(s['errors'][:3], s['erased_pages']))
    s = early(sealed[:-8])
    allok &= check("boot: image without seal, page 0 erased", not s['errors'] and erased(s) and ram_erase(s))
    part = sealed[:50 * 64].ljust(len(sealed), b'\xff')
    s = early(part, obr=OBR_DEFAULT | 0b110)
    allok &= check("boot: truncated image at level 2, return from __pre_init, nothing erased",
                   s['returned'] and not s['erased_pages'] and not s['erased_all'] and not s['strt_pcs'])
    s = early(part, obr=0b010, ram_track=True)
    allok &= check("boot: truncated image, RAM parity enabled, page 0 erased from RAM, no read of never-written RAM",
                   not s['errors'] and erased(s) and ram_erase(s) and not s['ram_unwritten'],
                   detail=(s['errors'][:3], s['ram_unwritten'][:5]))
    s = early(part, bl_id=0xA0)
    allok &= check("boot: truncated image, unknown bootloader, return from __pre_init, nothing erased",
                   s['returned'] and not s['erased_pages'] and not s['erased_all'] and not s['strt_pcs'])
    # Word 0 (initial stack) half-written by our 99 (high half-word still at FFFF): invalid stack
    # at reset; __pre_init does not touch the stack, the CRC catches it.
    half = bytearray(sealed)
    half[2:4] = b'\xff\xff'
    s = early(bytes(half))
    allok &= check("boot: word 0 half-written (stack 0xFFFFxxxx), page 0 erased from RAM",
                   not s['errors'] and erased(s) and ram_erase(s), detail=(s['errors'][:3], s['erased_pages']))
    # Complete, intact image: never erased, whatever the protection.
    for obr in (0b000, 0b010, 0b110, 0b010 & ~(1 << 14)):
        s = early(sealed, obr=obr | (1 << 14))
        allok &= check(f"boot: complete image, OBR {obr:#x}, nothing erased", s['returned'] and not s['strt_pcs'])
    print("ALL GREEN" if allok else "FAILURES")
