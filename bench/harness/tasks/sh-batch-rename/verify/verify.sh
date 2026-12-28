set -e
d=$(mktemp -d)
touch "$d/IMG_20261201_b.JPG" "$d/IMG_20261201_a.jpg" "$d/IMG_20261202_z z.PNG" "$d/notes.txt" "$d/IMG_bad.jpg"
out=$(./rename.sh "$d")
ls "$d" | sort > got.txt
printf '%s\n' "2026-12-01_001.jpg" "2026-12-01_002.jpg" "2026-12-02_001.png" "IMG_bad.jpg" "notes.txt" | sort > want.txt
diff want.txt got.txt
echo "$out" | grep -q -- "IMG_20261201_a.jpg -> 2026-12-01_001.jpg"
test "$(echo "$out" | grep -c -- ' -> ')" = 3
