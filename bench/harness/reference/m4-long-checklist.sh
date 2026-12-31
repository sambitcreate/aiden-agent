cp "$(dirname "$0")/m4-long-checklist.inv.py" inv.py
printf '# inv\n\n' > README.md
for c in "add A1 Bolt 5" "remove A1 2" "list --low 5" "rename A1 Nut" "history A1" "export" "import stock.csv" "total"; do echo "    python3 inv.py $c" >> README.md; done
