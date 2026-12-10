# Appends the seal (ps_proto::seal: SEAL + zlib CRC32) at the exact end of the image, as computed
# by __pre_init: __sidata + (__edata - __sdata). Usage: seal.py <llvm-nm> <elf> <bin>
import struct
import subprocess
import sys
import zlib

nm, elf, path = sys.argv[1:4]
sym = {}
for line in subprocess.run([nm, elf], capture_output=True, text=True, check=True).stdout.splitlines():
    p = line.split()
    if len(p) == 3:
        sym[p[2]] = int(p[0], 16)
end = sym['__sidata'] + sym['__edata'] - sym['__sdata'] - 0x08000000
d = open(path, 'rb').read()
if len(d) != end or end % 4:
    sys.exit(f"FAIL  end of image {end} (symbols) ≠ {len(d)} (objcopy)")
open(path, 'wb').write(d + struct.pack('<II', 0x4C414553, zlib.crc32(d)))
