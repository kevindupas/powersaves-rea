# Layout checks of the boot code (early.rs). Usage: early_layout.py <sealed bin>
# <__pre_init> <__ps_net_start> <__ps_net_end> <Reset>
import struct
import sys
import zlib

d = open(sys.argv[1], 'rb').read()
pre, n0, n1, rst = (int(x, 16) for x in sys.argv[2:6])
ok = True


def chk(name, c):
    global ok
    print(("OK   " if c else "FAIL "), name)
    ok &= bool(c)


chk("seal: SEAL + CRC32 of the image", d[-8:-4] == b'SEAL' and struct.unpack('<I', d[-4:])[0] == zlib.crc32(d[:-8]))
chk(f"__pre_init {pre:#x} right after the vectors", pre == 0x080000C0)
chk(f"safety net routine {n0:#x}–{n1:#x} after __pre_init, aligned", pre < n0 < n1 and n0 % 4 == 0 and n1 % 4 == 0)
vec_rst = struct.unpack_from('<I', d, 4)[0]
chk(f"reset vector {vec_rst:#x} = cortex-m-rt Reset {rst:#x}", vec_rst == rst | 1)
# On a truncated image, only the 1st instruction of Reset (bl __pre_init, 4 bytes) is used: the rest
# and its literals only execute on return, with a healthy image.
first = struct.unpack_from('<H', d, rst - 0x08000000)[0]
chk("Reset starts with bl (BL Thumb-2, 1st half-word 0xF000–0xF7FF)", 0xF000 <= first <= 0xF7FF)
crit = max(n1, rst + 4)
pk = -(-(crit - 0x08000000) // 64)
chk(f"critical path (vectors, Reset's bl, __pre_init, safety net) within the first {pk} packets (≤ 9)", pk <= 9)
sys.exit(0 if ok else 1)
