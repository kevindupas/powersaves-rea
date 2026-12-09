#!/usr/bin/env bash
# Vérifications du firmware sans matériel (doc firmware §7.5) :
#  0. tests : logique (ps-proto), descripteurs USB face à Datel (../hosttest) ;
#  1. image : taille, vecteurs, aucune clé ni adresse des option bytes ;
#  2. code en RAM (.data) : aucun appel ni saut vers la flash ;
#  3. émulation (Unicorn) de la vraie routine de mise à jour et du filet.
# Usage : emu/check.sh [chemin/fw.bin Datel, facultatif, hors dépôt]
# Prérequis : rustup component add llvm-tools ; python3 avec unicorn (pip install unicorn).
set -euo pipefail
cd "$(dirname "$0")/.."
PY=${PYTHON:-python3}
OUT=$(mktemp -d)
BIN=$(dirname "$(find "$(rustc --print sysroot)" -name llvm-objcopy | head -1)")

echo "== Tests sur le Mac (ps-proto, descripteurs USB)"
# Avec l'image Datel : hosttest compare aussi ses constantes aux octets de l'image.
export PS_DATEL_FW=${1:-}
[ -n "$PS_DATEL_FW" ] || unset PS_DATEL_FW
for d in ../../crates/ps-proto ../hosttest; do
    log=$(cd "$d" && cargo test -q 2>&1) || { echo "$log"; echo "ÉCHEC tests $d"; exit 1; }
    echo "OK    $d : $(echo "$log" | grep -oE '[0-9]+ passed' | awk '{n+=$1} END {print n}') tests"
done

cargo build -q --release
cargo build -q --release --features emu-update --target-dir target/emu-update
cargo build -q --release --features emu-net --target-dir target/emu-net
"$BIN/llvm-objcopy" -O binary target/thumbv6m-none-eabi/release/powersaves-fw "$OUT/bootstrap.bin"
"$BIN/llvm-objcopy" -O binary target/emu-update/thumbv6m-none-eabi/release/powersaves-fw "$OUT/emu-update.bin"
"$BIN/llvm-objcopy" -O binary target/emu-net/thumbv6m-none-eabi/release/powersaves-fw "$OUT/emu-net.bin"

# Sceau (ps_proto::seal) : SEAL + CRC32 zlib, ajouté à la fin exacte de l'image telle que la calcule
# __pre_init (__sidata + taille de .data). Sans sceau valide, le firmware efface sa page 0.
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
    print(("OK   " if c else "ÉCHEC"), name); ok &= bool(c)
chk(f"taille {len(d)} octets, N = {kb} (≤ 32)", kb <= 32)
chk(f"pile {sp:#x} dans la RAM de 6 Ko", 0x20000000 < sp <= 0x20001800 and sp % 4 == 0)
for n, v in (("reset", rst), ("NMI", nmi), ("HardFault", hf)):
    chk(f"{n} {v:#x} Thumb, dans l'image", v & 1 and 0x08000010 <= (v & ~1) < 0x08000000 + len(d))
for n, v in (("FLASH_OPTKEYR", 0x40022008), ("OPTKEY1", 0x08192A3B), ("OPTKEY2", 0x4C5D6E7F)):
    chk(f"aucune trace de {n}", d.count(struct.pack('<I', v)) == 0)
sys.exit(0 if ok else 1)
EOF

echo "== Vérification au démarrage (early.rs)"
NM=$("$BIN/llvm-nm" target/thumbv6m-none-eabi/release/powersaves-fw)
addr() { echo "$NM" | awk -v s="$1" '$3==s {print "0x"$1}'; }
PRE=$(addr __pre_init); NET0=$(addr __ps_net_start); NET1=$(addr __ps_net_end); RST=$(addr Reset)
"$PY" -I emu/early_layout.py "$OUT/bootstrap.bin" "$PRE" "$NET0" "$NET1" "$RST"
"$BIN/llvm-objdump" -d --no-show-raw-insn --start-address="$PRE" --stop-address="$NET1" target/thumbv6m-none-eabi/release/powersaves-fw > "$OUT/early.s"
# Seul retour permis : bx r12 (lr sauvé dans r12, sans pile).
bad=$(grep -E '\sbl\s|\sblx\s+0x|\sbx\s+(r[0-9]$|r[0-9]\s|r1[0134]|lr|sp|pc)' "$OUT/early.s" || true)
[ "$(grep -cE '\sbx\s+r12' "$OUT/early.s")" = 1 ] || bad="$bad (bx r12 attendu une fois)"
[ -z "$bad" ] || { echo "ÉCHEC appel depuis __pre_init : $bad"; exit 1; }
far=$(grep -oE '\sb[a-z]*\s+0x[0-9a-f]+' "$OUT/early.s" | awk '{print $2}' | while read -r a; do [ $((a)) -ge $((PRE)) ] && [ $((a)) -lt $((NET1)) ] || echo "$a"; done || true)
[ -z "$far" ] || { echo "ÉCHEC saut hors de __pre_init : $far"; exit 1; }
echo "OK    __pre_init : aucun appel, tous les sauts restent dans le code de démarrage"
# Pile jamais touchée (le mot 0 = pile initiale peut être à moitié écrit).
st=$(grep -E '\s(push|pop)\s|\bsp\b' "$OUT/early.s" || true)
[ -z "$st" ] || { echo "ÉCHEC __pre_init touche la pile : $st"; exit 1; }
echo "OK    __pre_init : aucun accès à la pile"
# r4–r7 modifiés sans être sauvés : le Reset de cortex-m-rt ne doit pas s'en servir.
"$BIN/llvm-objdump" -d --no-show-raw-insn --start-address="$RST" --stop-address=$((RST + 0x3C)) target/thumbv6m-none-eabi/release/powersaves-fw > "$OUT/reset.s"
grep -q 'bl.*<__stext>\|bl.*<__pre_init>' "$OUT/reset.s" || { echo "ÉCHEC Reset n'appelle pas __pre_init"; exit 1; }
hi=$(grep -E '^\s+[0-9a-f]+:\s+[a-z]' "$OUT/reset.s" | grep -E '\br[4-7]\b|\bsp\b' || true)
[ -z "$hi" ] || { echo "ÉCHEC Reset utilise r4–r7 ou la pile : $hi"; exit 1; }
echo "OK    Reset de cortex-m-rt : r0–r3 seulement"
# La routine exécutée en RAM ne doit lire aucun littéral hors du bloc copié.
"$BIN/llvm-objdump" -d --no-show-raw-insn --start-address="$NET0" --stop-address="$NET1" target/thumbv6m-none-eabi/release/powersaves-fw > "$OUT/net0.s"
lits=$(grep -oE '@ 0x[0-9a-f]+' "$OUT/net0.s" | awk '{print $2}' | while read -r a; do [ $((a)) -ge $((NET0)) ] && [ $((a)) -lt $((NET1)) ] || echo "$a"; done || true)
[ -z "$lits" ] || { echo "ÉCHEC littéral hors de la routine copiée : $lits"; exit 1; }
echo "OK    routine du filet autonome (littéraux dans le bloc copié)"

echo "== Code en RAM"
"$BIN/llvm-objdump" -d --no-show-raw-insn --section=.data target/thumbv6m-none-eabi/release/powersaves-fw > "$OUT/ram.s"
if grep -qE '\s(bl|blx|bx)\s' "$OUT/ram.s"; then
    echo "ÉCHEC appel depuis le code en RAM :"; grep -E '\s(bl|blx|bx)\s' "$OUT/ram.s"; exit 1
fi
echo "OK    aucun bl/blx/bx"
far=$(grep -E '^\s*2000[0-9a-f]{4}:\s+b[a-z]*\s' "$OUT/ram.s" | grep -oE '0x[0-9a-f]+ <' | awk '{print $1}' | while read -r a; do [ $((a)) -lt $((0x20000000)) ] && echo "$a"; done || true)
[ -z "$far" ] || { echo "ÉCHEC saut hors RAM : $far"; exit 1; }
echo "OK    tous les sauts restent en RAM"
# Pas de saut indirect (écriture de pc) ni d'adresse flash en littéral (pointeur de fonction).
if grep -qE '\s(mov|add)\s+pc,|\sldr\s+pc,|\spop\s.*pc' "$OUT/ram.s"; then
    echo "ÉCHEC écriture de pc dans le code en RAM :"; grep -E '\s(mov|add)\s+pc,|\sldr\s+pc,|\spop\s.*pc' "$OUT/ram.s"; exit 1
fi
echo "OK    aucune écriture de pc"
if grep -qiE '\.word\s+0x080' "$OUT/ram.s"; then
    echo "ÉCHEC adresse flash en littéral :"; grep -iE '\.word\s+0x080' "$OUT/ram.s"; exit 1
fi
echo "OK    aucune adresse flash en littéral"

echo "== Émulation"
# Adresse de boot::STATE (RAM non initialisée) pour l'émulation du démarrage.
PS_STATE_ADDR=$("$BIN/llvm-nm" target/thumbv6m-none-eabi/release/powersaves-fw | awk '/boot5STATE$/ {print $1}')
[ -n "$PS_STATE_ADDR" ] || { echo "ÉCHEC symbole boot::STATE introuvable"; exit 1; }
export PS_STATE_ADDR
"$PY" -I emu/update_emu.py "$OUT/emu-update.bin" "$OUT/emu-net.bin" "$OUT/bootstrap.bin" ${1:+"$1"} | tee "$OUT/emu.log"
grep -q "^TOUT VERT" "$OUT/emu.log"
cp "$OUT/bootstrap.bin" target/bootstrap.bin
echo "Image prête (scellée) : $(pwd)/target/bootstrap.bin"
