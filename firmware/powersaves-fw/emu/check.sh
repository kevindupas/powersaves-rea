#!/usr/bin/env bash
# Hardware-free checks of the firmware (firmware doc §7.5):
#  0. tests: logic (ps-proto), USB descriptors against Datel's (../hosttest);
#  1. image: size, vectors, no option byte key or address;
#  2. code in RAM (.data): no call or jump into flash;
#  3. emulation (Unicorn) of the real update routine and of the safety net.
# Usage: emu/check.sh [path/to/Datel fw.bin, optional, outside the repository]
# Requirements: rustup component add llvm-tools; python3 with unicorn (pip install unicorn).
set -euo pipefail
cd "$(dirname "$0")/.."
PY=${PYTHON:-python3}
OUT=$(mktemp -d)
BIN=$(dirname "$(find "$(rustc --print sysroot)" -name llvm-objcopy | head -1)")

echo "== Tests on the development host (ps-proto, USB descriptors)"
# With the Datel image: hosttest also compares its constants with the bytes of the image.
export PS_DATEL_FW=${1:-}
[ -n "$PS_DATEL_FW" ] || unset PS_DATEL_FW
for d in ../../crates/ps-proto ../hosttest; do
    log=$(cd "$d" && cargo test -q 2>&1) || { echo "$log"; echo "FAIL  tests $d"; exit 1; }
    echo "OK    $d: $(echo "$log" | grep -oE '[0-9]+ passed' | awk '{n+=$1} END {print n}') tests"
done

cargo build -q --release
cargo build -q --release --features emu-update --target-dir target/emu-update
cargo build -q --release --features emu-net --target-dir target/emu-net
"$BIN/llvm-objcopy" -O binary target/thumbv6m-none-eabi/release/powersaves-fw "$OUT/bootstrap.bin"
"$BIN/llvm-objcopy" -O binary target/emu-update/thumbv6m-none-eabi/release/powersaves-fw "$OUT/emu-update.bin"
"$BIN/llvm-objcopy" -O binary target/emu-net/thumbv6m-none-eabi/release/powersaves-fw "$OUT/emu-net.bin"

# Seal (ps_proto::seal): SEAL + zlib CRC32, appended at the exact end of the image as computed by
# __pre_init (__sidata + size of .data). Without a valid seal, the firmware erases its page 0.
seal() {
    "$PY" -I emu/seal.py "$BIN/llvm-nm" "$1" "$2"
}
seal target/thumbv6m-none-eabi/release/powersaves-fw "$OUT/bootstrap.bin"
seal target/emu-update/thumbv6m-none-eabi/release/powersaves-fw "$OUT/emu-update.bin"
seal target/emu-net/thumbv6m-none-eabi/release/powersaves-fw "$OUT/emu-net.bin"

echo "== Image"
"$PY" -I - "$OUT/bootstrap.bin" <<'EOF'
import sys, struct
d = open(sys.argv[1], 'rb').read()
kb = -(-len(d) // 1024)
sp, rst, nmi, hf = struct.unpack_from('<4I', d, 0)
ok = True
def chk(name, c):
    global ok
    print(("OK   " if c else "FAIL "), name); ok &= bool(c)
chk(f"size {len(d)} bytes, N = {kb} (≤ 32)", kb <= 32)
chk(f"stack {sp:#x} within the 6 KB RAM", 0x20000000 < sp <= 0x20001800 and sp % 4 == 0)
for n, v in (("reset", rst), ("NMI", nmi), ("HardFault", hf)):
    chk(f"{n} {v:#x} Thumb, within the image", v & 1 and 0x08000010 <= (v & ~1) < 0x08000000 + len(d))
for n, v in (("FLASH_OPTKEYR", 0x40022008), ("OPTKEY1", 0x08192A3B), ("OPTKEY2", 0x4C5D6E7F)):
    chk(f"no trace of {n}", d.count(struct.pack('<I', v)) == 0)
sys.exit(0 if ok else 1)
EOF

echo "== Boot check (early.rs)"
NM=$("$BIN/llvm-nm" target/thumbv6m-none-eabi/release/powersaves-fw)
addr() { echo "$NM" | awk -v s="$1" '$3==s {print "0x"$1}'; }
PRE=$(addr __pre_init); NET0=$(addr __ps_net_start); NET1=$(addr __ps_net_end); RST=$(addr Reset)
"$PY" -I emu/early_layout.py "$OUT/bootstrap.bin" "$PRE" "$NET0" "$NET1" "$RST"
"$BIN/llvm-objdump" -d --no-show-raw-insn --start-address="$PRE" --stop-address="$NET1" target/thumbv6m-none-eabi/release/powersaves-fw > "$OUT/early.s"
# Only return allowed: bx r12 (lr saved in r12, no stack).
bad=$(grep -E '\sbl\s|\sblx\s+0x|\sbx\s+(r[0-9]$|r[0-9]\s|r1[0134]|lr|sp|pc)' "$OUT/early.s" || true)
[ "$(grep -cE '\sbx\s+r12' "$OUT/early.s")" = 1 ] || bad="$bad (bx r12 expected once)"
[ -z "$bad" ] || { echo "FAIL  call from __pre_init: $bad"; exit 1; }
far=$(grep -oE '\sb[a-z]*\s+0x[0-9a-f]+' "$OUT/early.s" | awk '{print $2}' | while read -r a; do [ $((a)) -ge $((PRE)) ] && [ $((a)) -lt $((NET1)) ] || echo "$a"; done || true)
[ -z "$far" ] || { echo "FAIL  jump outside __pre_init: $far"; exit 1; }
echo "OK    __pre_init: no call, all jumps stay within the boot code"
# Stack never touched (word 0 = initial stack may be half-written).
st=$(grep -E '\s(push|pop)\s|\bsp\b' "$OUT/early.s" || true)
[ -z "$st" ] || { echo "FAIL  __pre_init touches the stack: $st"; exit 1; }
echo "OK    __pre_init: no stack access"
# r4–r7 modified without being saved: cortex-m-rt's Reset must not use them.
"$BIN/llvm-objdump" -d --no-show-raw-insn --start-address="$RST" --stop-address=$((RST + 0x3C)) target/thumbv6m-none-eabi/release/powersaves-fw > "$OUT/reset.s"
grep -q 'bl.*<__stext>\|bl.*<__pre_init>' "$OUT/reset.s" || { echo "FAIL  Reset does not call __pre_init"; exit 1; }
hi=$(grep -E '^\s+[0-9a-f]+:\s+[a-z]' "$OUT/reset.s" | grep -E '\br[4-7]\b|\bsp\b' || true)
[ -z "$hi" ] || { echo "FAIL  Reset uses r4–r7 or the stack: $hi"; exit 1; }
echo "OK    cortex-m-rt Reset: r0–r3 only"
# The routine executed in RAM must not read any literal outside the copied block.
"$BIN/llvm-objdump" -d --no-show-raw-insn --start-address="$NET0" --stop-address="$NET1" target/thumbv6m-none-eabi/release/powersaves-fw > "$OUT/net0.s"
lits=$(grep -oE '@ 0x[0-9a-f]+' "$OUT/net0.s" | awk '{print $2}' | while read -r a; do [ $((a)) -ge $((NET0)) ] && [ $((a)) -lt $((NET1)) ] || echo "$a"; done || true)
[ -z "$lits" ] || { echo "FAIL  literal outside the copied routine: $lits"; exit 1; }
echo "OK    safety net routine self-contained (literals within the copied block)"

echo "== Code in RAM"
"$BIN/llvm-objdump" -d --no-show-raw-insn --section=.data target/thumbv6m-none-eabi/release/powersaves-fw > "$OUT/ram.s"
if grep -qE '\s(bl|blx|bx)\s' "$OUT/ram.s"; then
    echo "FAIL  call from the code in RAM:"; grep -E '\s(bl|blx|bx)\s' "$OUT/ram.s"; exit 1
fi
echo "OK    no bl/blx/bx"
far=$(grep -E '^\s*2000[0-9a-f]{4}:\s+b[a-z]*\s' "$OUT/ram.s" | grep -oE '0x[0-9a-f]+ <' | awk '{print $1}' | while read -r a; do [ $((a)) -lt $((0x20000000)) ] && echo "$a"; done || true)
[ -z "$far" ] || { echo "FAIL  jump outside RAM: $far"; exit 1; }
echo "OK    all jumps stay in RAM"
# No indirect jump (write to pc) and no flash address as a literal (function pointer).
if grep -qE '\s(mov|add)\s+pc,|\sldr\s+pc,|\spop\s.*pc' "$OUT/ram.s"; then
    echo "FAIL  write to pc in the code in RAM:"; grep -E '\s(mov|add)\s+pc,|\sldr\s+pc,|\spop\s.*pc' "$OUT/ram.s"; exit 1
fi
echo "OK    no write to pc"
if grep -qiE '\.word\s+0x080' "$OUT/ram.s"; then
    echo "FAIL  flash address as a literal:"; grep -iE '\.word\s+0x080' "$OUT/ram.s"; exit 1
fi
echo "OK    no flash address as a literal"

echo "== Emulation"
# Address of boot::STATE (uninitialized RAM) for the boot emulation.
PS_STATE_ADDR=$("$BIN/llvm-nm" target/thumbv6m-none-eabi/release/powersaves-fw | awk '/boot5STATE$/ {print $1}')
[ -n "$PS_STATE_ADDR" ] || { echo "FAIL  boot::STATE symbol not found"; exit 1; }
export PS_STATE_ADDR
"$PY" -I emu/update_emu.py "$OUT/emu-update.bin" "$OUT/emu-net.bin" "$OUT/bootstrap.bin" ${1:+"$1"} | tee "$OUT/emu.log"
grep -q "^ALL GREEN" "$OUT/emu.log"
cp "$OUT/bootstrap.bin" target/bootstrap.bin
echo "Image ready (sealed): $(pwd)/target/bootstrap.bin"
