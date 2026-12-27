test "$(tr -d "[:space:]" < answer.txt | sed "s/ms$//")" = "18000"
