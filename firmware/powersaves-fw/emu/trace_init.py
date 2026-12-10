# Trace of the peripheral accesses of the Datel init (read-only, emulation).
import sys, struct
from unicorn import *
from unicorn.arm_const import *

fw = open(sys.argv[1], 'rb').read()
STOP = int(sys.argv[2], 16) if len(sys.argv) > 2 else 0x080002F0
NAMES = {0x40021000:'RCC',0x40022000:'FLASH',0x40010000:'SYSCFG',0x48000000:'GPIOA',0x48000400:'GPIOB',
         0x48001400:'GPIOF',0x40005C00:'USB',0x40006000:'USBSRAM',0x40006C00:'CRS',0x40007000:'PWR',
         0xE000E000:'SCS',0x40015800:'DBGMCU',0x40003000:'IWDG'}
def name(a):
    best=None
    for b,n in NAMES.items():
        if b<=a<b+0x400 and (best is None or b>best[0]): best=(b,n)
    return f"{best[1]}+0x{a-best[0]:03X}" if best else hex(a)

uc = Uc(UC_ARCH_ARM, UC_MODE_THUMB | UC_MODE_MCLASS)
img = fw.ljust(0x8000, b'\xff')
for base in (0x00000000, 0x08000000):
    uc.mem_map(base, 0x8000); uc.mem_write(base, img)
uc.mem_map(0x20000000, 0x2000)
uc.mem_map(0x1FFFC000, 0x4000); uc.mem_write(0x1FFFC000, b'\xff'*0x4000)
uc.mem_map(0x40000000, 0x10000); uc.mem_map(0x40010000, 0x10000); uc.mem_map(0x40020000, 0x10000)
uc.mem_map(0x48000000, 0x2000); uc.mem_map(0xE0000000, 0x100000)

reads = {}
def on_read(uc, acc, addr, size, val, ud):
    pc = uc.reg_read(UC_ARM_REG_PC)
    key = (pc, addr); n = reads.get(key, 0); reads[key] = n + 1
    # actual value = last one written; if the same instruction keeps re-reading it (wait loop), invert it
    if n >= 2:
        cur = int.from_bytes(uc.mem_read(addr, size), 'little')
        uc.mem_write(addr, ((~cur) & ((1 << (8*size)) - 1)).to_bytes(size, 'little'))
        reads[key] = 0
    if n < 1: print(f"R  pc={pc:08X} {name(addr):14s} (size {size})")
def on_write(uc, acc, addr, size, val, ud):
    print(f"W  pc={uc.reg_read(UC_ARM_REG_PC):08X} {name(addr):14s} = 0x{val & ((1<<(8*size))-1):08X} (size {size})")
for lo, hi in ((0x40000000,0x4002FFFF),(0x48000000,0x48001FFF),(0xE0000000,0xE00FFFFF)):
    uc.hook_add(UC_HOOK_MEM_READ, on_read, begin=lo, end=hi)
    uc.hook_add(UC_HOOK_MEM_WRITE, on_write, begin=lo, end=hi)

sp, rv = struct.unpack_from('<II', fw, 0)
uc.reg_write(UC_ARM_REG_SP, sp)
print(f"SP=0x{sp:08X} reset=0x{rv:08X} stop=0x{STOP:08X}")
try:
    uc.emu_start(rv | 1, STOP, count=int(sys.argv[3]) if len(sys.argv) > 3 else 2_000_000)
except UcError as e:
    print("ERROR", e, hex(uc.reg_read(UC_ARM_REG_PC)))
print("end pc", hex(uc.reg_read(UC_ARM_REG_PC)))
