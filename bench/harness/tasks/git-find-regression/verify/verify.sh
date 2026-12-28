set -e
python3 -m unittest test_slug -v
python3 -m unittest test_hidden -v
test "$(tr -d "[:space:]" < bad_commit.txt)" = "$(git log --format=%H --grep=precompile)"
