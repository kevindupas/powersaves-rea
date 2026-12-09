# Émulation (Unicorn) de la vraie routine de mise à jour / du filet du firmware PowerSaves.
# Modèles d'après RM0091 : contrôleur flash (KEYR, CR PG/PER/MER/STRT/LOCK/OBL_LAUNCH, SR),
# endpoint USB 1 OUT (EP1R : CTR_RX rc_w0, STAT_RX/DTOG à bascule), PMA en accès 16 bits,
# FLASH_OBR, identifiant du chargeur ST (0x1FFFF6A6, AN2606), AIRCR (reset système).
import sys, struct
from unicorn import *
from unicorn.arm_const import *

FLASH, FSIZE, PAGE = 0x08000000, 0x8000, 1024
FREG = 0x40022000
EP1R, BTABLE, BCDR = 0x40005C04, 0x40005C50, 0x40005C58
PMA = 0x40006000
SYST_CSR = 0xE000E010
AIRCR = 0xE000ED0C
# OBR par défaut : protection niveau 1, parité RAM inactive (bit 14 à 1).
OBR_DEFAULT = (1 << 14) | 0b010


class Stop(Exception):
    pass


def run(fw, packets, initial_flash=None, max_insn=50_000_000, label="", bl_id=0xA1, obr=OBR_DEFAULT,
        csr_flags=0, uninit=None, stop_at_clock=False, ram_track=False):
    """csr_flags : drapeaux de reset (RCC_CSR >> 24). uninit : (adresse de STATE, [mot0, mot1])
    préchargés en RAM non initialisée ; toute lecture de STATE avant écriture est notée.
    stop_at_clock : arrêt à la première écriture de RCC_CR (fin de boot::start).
    ram_track : RAM remplie de A5 (contenu de mise sous tension), toute lecture d'un octet jamais
    écrit est notée dans ram_unwritten (avec la parité RAM active, ce serait une NMI)."""
    """packets : liste de (bytes, count) livrés dans l'ordre sur EP1 OUT."""
    uc = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
    img = (initial_flash if initial_flash is not None else fw).ljust(FSIZE, b'\xff')
    # Le firmware qui tourne est `fw` ; la flash « actuelle » contient fw (exécuté depuis là).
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
        elif addr == FREG + 0x0C:   # SR : jamais occupé, EOP
            v = 0x20
        elif addr == FREG + 0x10:
            v = st['cr']
        elif addr == FREG + 0x1C:   # OBR
            v = obr
        elif addr == 0x40021024:    # RCC_CSR : drapeaux de reset
            v = csr_flags << 24
        elif addr == SYST_CSR:
            v = 0x10007   # COUNTFLAG toujours : 1 ms par lecture
        elif addr == 0x40021034:  # RCC_CR2 : HSI48 prêt
            v = struct.unpack('<I', uc.mem_read(addr, 4))[0] | (1 << 17)
        elif addr == 0x40021004:  # RCC_CFGR : SWS = HSI48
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
            st['errors'].append(f"accès flash depuis la flash après effacement, pc={pc:#x}")
        if addr == FREG + 0x04:  # KEYR
            if st['keyseq'] == 0 and val == 0x45670123:
                st['keyseq'] = 1
            elif st['keyseq'] == 1 and val == 0xCDEF89AB:
                st['locked'] = False
                st['cr'] &= ~0x80
                st['keyseq'] = 0
            else:
                st['errors'].append(f"séquence KEYR invalide {val:#x}")
        elif addr == FREG + 0x08:
            st['errors'].append("écriture FLASH_OPTKEYR !")
        elif addr == FREG + 0x14:
            st['ar'] = val
        elif addr == FREG + 0x10:  # CR
            if val & (1 << 13):
                st['obl'] = True
                raise_stop()
            if st['locked'] and (val & ~((1 << 13) | 0x80)) != (st['cr'] & ~0x80):
                st['errors'].append(f"CR écrit flash verrouillée : {val:#x}")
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
                    st['errors'].append("STRT sans MER ni PER")
                sync_flash()
                val &= ~0x40
            st['cr'] = val | (0x80 if st['locked'] else 0)
        elif addr == EP1R:
            w = val & 0xFFFF
            if w & 0x4000 or w & 0x0040:
                st['errors'].append(f"EP1R : bascule DTOG demandée ({w:#x})")
            if not w & 0x0080:
                st['errors'].append(f"EP1R : CTR_TX écrit à 0 ({w:#x})")
            new_stat = st['stat_rx'] ^ ((w >> 12) & 3)
            if new_stat != 3:
                st['errors'].append(f"EP1R : STAT_RX = {new_stat} au lieu de VALID ({w:#x})")
            st['stat_rx'] = 2  # NAK de nouveau à la réception suivante
            if not w & 0x8000 and st['ep_ctr']:
                st['pkt'] += 1
                load_packet()
        elif addr == BCDR:
            if not val & 0x8000:
                st['detached'] = True
        elif FLASH <= addr < FLASH + FSIZE:
            off = addr - FLASH
            if not (st['cr'] & 1) or st['locked']:
                st['errors'].append(f"écriture flash sans PG à {addr:#x}")
                st['fix'] = (off, bytes(flash[off:off + size]))
                return
            if size != 2 or off % 2:
                st['errors'].append(f"programmation non 16 bits à {addr:#x}")
            old = struct.unpack_from('<H', flash, off)[0]
            if old != 0xFFFF:
                st['errors'].append(f"PGERR à {addr:#x}")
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
                st['errors'].append(f"AIRCR écrit {val:#x}")

    def sync_flash():
        uc.mem_write(FLASH, bytes(flash))
        uc.mem_write(0, bytes(flash))

    def raise_stop():
        uc.emu_stop()

    reset_vec = struct.unpack_from('<I', fw, 4)[0] & ~1
    def on_code(uc, addr, size, ud):
        # Retour de __pre_init : instruction qui suit le bl en tête de Reset.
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
        st['errors'].append(f"faute émulée : {e} pc={uc.reg_read(UC_ARM_REG_PC):#x}")
    st['flash'] = bytes(flash)
    if ram_track:
        st['ram_written'] = sum(st.pop('_written'))
    st['pc'] = uc.reg_read(UC_ARM_REG_PC)
    return st


def packets_of(image):
    return [(image[i:i + 64], 64) for i in range(0, len(image), 64)]


def check(name, cond, detail=None):
    print(("OK   " if cond else "ÉCHEC"), name)
    if not cond and detail:
        print("     ", detail)
    return bool(cond)


if __name__ == '__main__':
    upd = open(sys.argv[1], 'rb').read()      # variante emu-update (N = 16)
    net = open(sys.argv[2], 'rb').read()      # variante emu-net
    payload = open(sys.argv[3], 'rb').read()  # image à envoyer (bootstrap réel)
    datel = open(sys.argv[4], 'rb').read() if len(sys.argv) > 4 else None
    KB = 16
    good = payload.ljust(KB * PAGE, b'\xff')
    assert len(good) == KB * PAGE
    allok = True

    s = run(upd, packets_of(good), label="complet")
    allok &= check("mise à jour complète : aucune erreur de modèle", not s['errors'], detail=(s['errors'][:5]))
    allok &= check("  OBL_LAUNCH à la fin, USB débranché avant", s['obl'] and s['detached'])
    allok &= check("  flash = image (+ FF après)", s['flash'] == good.ljust(FSIZE, b'\xff'))
    allok &= check("  mot 0 programmé en dernier (deux demi-mots)", s['prog'][-2:] == [0, 2] and 0 not in s['prog'][:-2] and 2 not in s['prog'][:-2])
    allok &= check("  un seul effacement global", s['erased_all'] == 1)

    for k in [0, 1, 15, 16, 17, 100, len(good) // 64 - 1]:
        s = run(upd, packets_of(good)[:k])
        allok &= check(f"transfert coupé après {k} paquets : mot 0 vide, OBL_LAUNCH, pas d'erreur",
                       not s['errors'] and s['obl'] and s['flash'][:4] == b'\xff' * 4, detail=(s['errors'][:3]))

    bad = bytearray(good)
    bad[0:4] = struct.pack('<I', 0x20002000)  # pile hors RAM
    s = run(upd, packets_of(bytes(bad)))
    allok &= check("vecteurs invalides : mot 0 jamais écrit", not s['errors'] and s['obl'] and s['flash'][:4] == b'\xff' * 4)

    pk = packets_of(good)
    pk[20] = (pk[20][0], 63)
    s = run(upd, pk)
    allok &= check("paquet court : abandon, mot 0 vide", not s['errors'] and s['obl'] and s['flash'][:4] == b'\xff' * 4)

    if datel:
        d = datel.ljust(11 * PAGE, b'\xff')
        # La variante emu-update attend 16 Ko : on complète l'image Datel à 16 Ko (FF).
        d12 = d.ljust(KB * PAGE, b'\xff')
        s = run(upd, packets_of(d12))
        allok &= check("image Datel renvoyée par notre 99 : flash = image Datel", not s['errors'] and s['obl'] and s['flash'] == d12.ljust(FSIZE, b'\xff'))

    s = run(net, [])
    allok &= check("filet : page 0 effacée seule, OBL_LAUNCH, aucune erreur",
                   not s['errors'] and s['obl'] and s['detached'] and s['erased_pages'] == [0] and s['erased_all'] == 0
                   and s['flash'][:PAGE] == b'\xff' * PAGE and s['flash'][PAGE:len(net)] == net[PAGE:], detail=(s['errors'][:3], s['erased_pages']))
    untouched = lambda s: (not s['errors'] and s['sysreset'] and not s['obl'] and not s['erased_pages']
                           and not s['erased_all'] and not s['prog'] and s['flash'][:len(net)] == net)
    s = run(net, [], obr=OBR_DEFAULT | 0b110)
    allok &= check("filet, protection niveau 2 : rien d'effacé, reset système", untouched(s), detail=(s['errors'][:3], s['erased_pages']))
    for bl in (0x00, 0xA0, 0xA2, 0xFF):
        s = run(net, [], bl_id=bl)
        allok &= check(f"filet, chargeur {bl:#04x} : rien d'effacé, reset système", untouched(s), detail=(s['errors'][:3], s['erased_pages']))
    # Vrai chemin de démarrage (bootstrap.bin) : drapeaux de reset -> compteur -> filet.
    import os
    sa = int(os.environ['PS_STATE_ADDR'], 16)
    MAGIC = 0x50534657
    IWDG, POR, OBL = 1 << 5, 1 << 3, 1 << 1
    erased = lambda s: s['obl'] and s['erased_pages'] == [0] and s['flash'][:PAGE] == b'\xff' * PAGE
    kept = lambda s: s['clock'] and not s['erased_pages'] and not s['erased_all'] and s['flash'][:len(payload)] == payload
    def boot(flags, words, obr=OBR_DEFAULT):
        return run(payload, [], max_insn=6_000_000, csr_flags=flags, uninit=(sa, words), obr=obr, stop_at_clock=True)
    s = boot(IWDG, [MAGIC, 2])
    # Effacement par ram::net (USB débranché, STRT depuis .data), pas par __pre_init.
    allok &= check("démarrage : IWDG, compteur 2 -> 3e échec, page 0 effacée par ram::net",
                   not s['errors'] and erased(s) and s['detached'] and s['returned'], detail=s['errors'][:3])
    s = boot(IWDG, [MAGIC, 1])
    allok &= check("démarrage : IWDG, compteur 1 -> 2, rien d'effacé", not s['errors'] and kept(s), detail=s['errors'][:3])
    s = boot(IWDG, [0, 2])
    allok &= check("démarrage : marque absente -> 1, rien d'effacé", not s['errors'] and kept(s), detail=s['errors'][:3])
    for f, n in ((POR | IWDG, "POR"), (OBL | IWDG, "OBL")):
        s = boot(f, [MAGIC, 2])
        allok &= check(f"démarrage : {n} + IWDG, compteur remis à zéro, RAM non lue, rien d'effacé",
                       not s['errors'] and kept(s) and s['state_reads'] == 0, detail=(s['errors'][:3], s['state_reads']))
    s = boot(IWDG, [MAGIC, 2], obr=0b010)
    allok &= check("démarrage : parité RAM active, RAM non initialisée jamais lue, rien d'effacé",
                   not s['errors'] and kept(s) and s['state_reads'] == 0, detail=(s['errors'][:3], s['state_reads']))
    # Parité RAM active (bit 14 à 0) : toute lecture d'un octet jamais écrit depuis la mise sous
    # tension lèverait une NMI. __pre_init met la RAM à zéro ; démarrage suivi bien au-delà de
    # l'horloge (USB, boucle principale).
    for f, n in ((POR, "POR"), (IWDG, "IWDG")):
        s = run(payload, [], max_insn=6_000_000, csr_flags=f, uninit=(sa, [MAGIC, 2]), obr=0b010, ram_track=True)
        allok &= check(f"démarrage : parité RAM active ({n}), RAM entière mise à zéro, aucune lecture de RAM jamais écrite, rien d'effacé",
                       not s['errors'] and not s['ram_unwritten'] and s.get('ram_at_return') == 0x1800 and s['state_reads'] == 0
                       and not s['erased_pages'] and not s['erased_all'] and s['flash'][:len(payload)] == payload,
                       detail=(s['errors'][:3], s['ram_unwritten'][:5], s.get('ram_at_return'), s['state_reads']))
    # Parité inactive : la RAM n'est pas effacée (boot::STATE survit), écrite seulement en partie.
    s = run(payload, [], max_insn=6_000_000, csr_flags=IWDG, uninit=(sa, [MAGIC, 1]), ram_track=True)
    allok &= check("démarrage : parité RAM inactive, RAM non remise à zéro (compteur conservé)",
                   not s['errors'] and s['ram_written'] < 0x1800, detail=(s['errors'][:3], s['ram_written']))
    s = boot(IWDG, [MAGIC, 2], obr=OBR_DEFAULT | 0b110)
    allok &= check("démarrage : 3e échec en niveau 2, rien d'effacé, reset système",
                   not s['errors'] and s['sysreset'] and not s['erased_pages'])
    # Vérification au démarrage (early.rs) : envoi par le chargeur Datel interrompu. Datel écrit
    # dans l'ordre : les k premiers paquets sont en place, le reste est vide (FF).
    sealed = payload
    plen = len(sealed)
    n_pk = -(-plen // 64)
    def early(img, **kw):
        return run(img, [], max_insn=3_000_000, stop_at_clock=True, **kw)
    ram_erase = lambda s: s['strt_pcs'] and all(pc >= 0x20000000 for pc in s['strt_pcs'])
    s = early(sealed)
    allok &= check("démarrage : image scellée complète, retour de __pre_init, rien d'effacé",
                   not s['errors'] and kept(s) and not s['strt_pcs'] and s['returned'],
                   detail=(s['errors'][:3], s['erased_pages']))
    for k in sorted({9, 10, 11, 16, 17, 50, 100, n_pk // 2, n_pk - 1}):
        part = sealed[:k * 64].ljust(len(sealed), b'\xff')
        s = early(part)
        allok &= check(f"envoi Datel coupé après {k}/{n_pk} paquets : page 0 effacée depuis la RAM, OBL_LAUNCH",
                       not s['errors'] and erased(s) and ram_erase(s) and not s['erased_all'],
                       detail=(s['errors'][:3], s['erased_pages'], [hex(x) for x in s['strt_pcs']]))
    for off in (0x400, plen // 2, plen - 9):
        bad = bytearray(sealed)
        bad[off] ^= 0x01
        s = early(bytes(bad))
        allok &= check(f"démarrage : octet {off:#x} abîmé, page 0 effacée", not s['errors'] and erased(s) and ram_erase(s),
                       detail=(s['errors'][:3], s['erased_pages']))
    s = early(sealed[:-8])
    allok &= check("démarrage : image sans sceau, page 0 effacée", not s['errors'] and erased(s) and ram_erase(s))
    part = sealed[:50 * 64].ljust(len(sealed), b'\xff')
    s = early(part, obr=OBR_DEFAULT | 0b110)
    allok &= check("démarrage : image coupée en niveau 2, retour de __pre_init, rien d'effacé",
                   s['returned'] and not s['erased_pages'] and not s['erased_all'] and not s['strt_pcs'])
    s = early(part, obr=0b010, ram_track=True)
    allok &= check("démarrage : image coupée, parité RAM active, page 0 effacée depuis la RAM, aucune lecture de RAM jamais écrite",
                   not s['errors'] and erased(s) and ram_erase(s) and not s['ram_unwritten'],
                   detail=(s['errors'][:3], s['ram_unwritten'][:5]))
    s = early(part, bl_id=0xA0)
    allok &= check("démarrage : image coupée, chargeur inconnu, retour de __pre_init, rien d'effacé",
                   s['returned'] and not s['erased_pages'] and not s['erased_all'] and not s['strt_pcs'])
    # Mot 0 (pile initiale) à moitié écrit par notre 99 (demi-mot haut encore à FFFF) : pile
    # invalide au reset ; __pre_init ne touche pas la pile, la CRC rattrape.
    half = bytearray(sealed)
    half[2:4] = b'\xff\xff'
    s = early(bytes(half))
    allok &= check("démarrage : mot 0 à moitié écrit (pile 0xFFFFxxxx), page 0 effacée depuis la RAM",
                   not s['errors'] and erased(s) and ram_erase(s), detail=(s['errors'][:3], s['erased_pages']))
    # Image complète intacte : jamais d'effacement, quelle que soit la protection.
    for obr in (0b000, 0b010, 0b110, 0b010 & ~(1 << 14)):
        s = early(sealed, obr=obr | (1 << 14))
        allok &= check(f"démarrage : image complète, OBR {obr:#x}, rien d'effacé", s['returned'] and not s['strt_pcs'])
    print("TOUT VERT" if allok else "DES ÉCHECS")
