# Contrôles de placement du code de démarrage (early.rs). Usage : early_layout.py <bin scellé>
# <__pre_init> <__ps_net_start> <__ps_net_end> <Reset>
import struct
import sys
import zlib

d = open(sys.argv[1], 'rb').read()
pre, n0, n1, rst = (int(x, 16) for x in sys.argv[2:6])
ok = True


def chk(name, c):
    global ok
    print(("OK   " if c else "ÉCHEC"), name)
    ok &= bool(c)


chk("sceau : SEAL + CRC32 de l'image", d[-8:-4] == b'SEAL' and struct.unpack('<I', d[-4:])[0] == zlib.crc32(d[:-8]))
chk(f"__pre_init {pre:#x} juste après les vecteurs", pre == 0x080000C0)
chk(f"routine du filet {n0:#x}–{n1:#x} après __pre_init, alignée", pre < n0 < n1 and n0 % 4 == 0 and n1 % 4 == 0)
vec_rst = struct.unpack_from('<I', d, 4)[0]
chk(f"vecteur reset {vec_rst:#x} = Reset de cortex-m-rt {rst:#x}", vec_rst == rst | 1)
# Sur une image coupée, seule la 1re instruction de Reset (bl __pre_init, 4 octets) sert : la suite
# et ses littéraux ne s'exécutent qu'au retour, image saine.
first = struct.unpack_from('<H', d, rst - 0x08000000)[0]
chk("Reset commence par bl (BL Thumb-2, 1er demi-mot 0xF000–0xF7FF)", 0xF000 <= first <= 0xF7FF)
crit = max(n1, rst + 4)
pk = -(-(crit - 0x08000000) // 64)
chk(f"chemin critique (vecteurs, bl de Reset, __pre_init, filet) dans les {pk} premiers paquets (≤ 9)", pk <= 9)
sys.exit(0 if ok else 1)
