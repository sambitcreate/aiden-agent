import unittest
from queryforge import execute_sql

TABLES = {
    "users": [
        {"id": 1, "name": "Alice", "dept": "eng", "bonus": 500, "score": 90},
        {"id": 2, "name": "Bob", "dept": "eng", "bonus": None, "score": None},
        {"id": 3, "name": "Carol", "dept": "sales", "bonus": 300, "score": 80},
        {"id": 4, "name": "Dave", "dept": "sales", "bonus": 200, "score": 80},
        {"id": 5, "name": "Eve", "dept": None, "bonus": None, "score": 70},
        {"id": 6, "name": "Frank", "dept": None, "bonus": 100, "score": None},
    ],
    "orders": [
        {"id": 10, "user_id": 1, "amount": 100, "status": "paid", "region": "US"},
        {"id": 11, "user_id": 1, "amount": 50, "status": "cancelled", "region": "US"},
        {"id": 12, "user_id": 2, "amount": 200, "status": "cancelled", "region": "EU"},
        {"id": 13, "user_id": 3, "amount": 75, "status": "paid", "region": "US"},
        {"id": 14, "user_id": 3, "amount": 125, "status": "paid", "region": "EU"},
    ],
}


class TestHiddenKonwinski(unittest.TestCase):
    # --- Symptom 1: LEFT JOIN + compound ON + WHERE IS NULL ---
    def test_01_left_join_compound_on_preserves_unmatched(self):
        rows = execute_sql(
            "SELECT u.id, o.amount FROM users u LEFT JOIN orders o ON u.id = o.user_id AND o.status = 'paid' ORDER BY u.id ASC, o.amount ASC",
            TABLES,
        )
        by_user = {}
        for r in rows:
            by_user.setdefault(r["id"], []).append(r["amount"])
        self.assertEqual(by_user[1], [100])
        self.assertEqual(by_user[2], [None])  # only had cancelled order!
        self.assertEqual(by_user[3], [75, 125])
        self.assertEqual(by_user[4], [None])
        self.assertEqual(by_user[5], [None])
        self.assertEqual(by_user[6], [None])

    def test_02_left_join_three_conjuncts_in_on(self):
        rows = execute_sql(
            "SELECT u.id, o.id AS oid FROM users u LEFT JOIN orders o ON u.id = o.user_id AND o.status = 'paid' AND o.region = 'EU' ORDER BY u.id ASC",
            TABLES,
        )
        self.assertEqual(len(rows), 6)
        self.assertEqual({r["id"]: r["oid"] for r in rows}, {1: None, 2: None, 3: 14, 4: None, 5: None, 6: None})

    def test_03_left_join_anti_join_where_is_null(self):
        rows = execute_sql(
            "SELECT u.name FROM users u LEFT JOIN orders o ON u.id = o.user_id WHERE o.id IS NULL ORDER BY u.name ASC",
            TABLES,
        )
        self.assertEqual([r["name"] for r in rows], ["Dave", "Eve", "Frank"])

    def test_04_left_join_compound_on_plus_where_is_null(self):
        rows = execute_sql(
            "SELECT u.name FROM users u LEFT JOIN orders o ON u.id = o.user_id AND o.status = 'paid' WHERE o.id IS NULL ORDER BY u.name ASC",
            TABLES,
        )
        self.assertEqual([r["name"] for r in rows], ["Bob", "Dave", "Eve", "Frank"])

    def test_05_left_join_where_right_filter_excludes_nulls(self):
        rows = execute_sql(
            "SELECT u.name, o.amount FROM users u LEFT JOIN orders o ON u.id = o.user_id WHERE o.status = 'paid' ORDER BY u.id ASC, o.amount ASC",
            TABLES,
        )
        self.assertEqual(rows, [
            {"name": "Alice", "amount": 100},
            {"name": "Carol", "amount": 75},
            {"name": "Carol", "amount": 125},
        ])

    def test_06_left_join_where_left_filter(self):
        rows = execute_sql(
            "SELECT u.name, o.amount FROM users u LEFT JOIN orders o ON u.id = o.user_id AND o.status = 'paid' WHERE u.dept = 'eng' ORDER BY u.id ASC",
            TABLES,
        )
        self.assertEqual(rows, [{"name": "Alice", "amount": 100}, {"name": "Bob", "amount": None}])

    def test_07_left_join_non_equi_on(self):
        rows = execute_sql(
            "SELECT u.id, o.id AS oid FROM users u LEFT JOIN orders o ON u.id = o.user_id AND o.amount > 150 ORDER BY u.id ASC",
            TABLES,
        )
        self.assertEqual({r["id"]: r["oid"] for r in rows}, {1: None, 2: 12, 3: None, 4: None, 5: None, 6: None})

    def test_08_inner_join_compound_on_still_filters(self):
        rows = execute_sql(
            "SELECT u.id, o.id AS oid FROM users u INNER JOIN orders o ON u.id = o.user_id AND o.status = 'paid' ORDER BY o.id ASC",
            TABLES,
        )
        self.assertEqual(rows, [{"id": 1, "oid": 10}, {"id": 3, "oid": 13}, {"id": 3, "oid": 14}])

    # --- Symptom 2: GROUP BY NULLs, COUNT(col), HAVING alias/expr ---
    def test_09_group_by_includes_null_group(self):
        rows = execute_sql(
            "SELECT dept, COUNT(*) AS cnt FROM users GROUP BY dept ORDER BY dept ASC NULLS LAST",
            TABLES,
        )
        self.assertEqual(rows, [
            {"dept": "eng", "cnt": 2},
            {"dept": "sales", "cnt": 2},
            {"dept": None, "cnt": 2},
        ])

    def test_10_count_col_excludes_nulls(self):
        rows = execute_sql(
            "SELECT dept, COUNT(*) AS total, COUNT(bonus) AS with_bonus FROM users GROUP BY dept ORDER BY dept ASC NULLS LAST",
            TABLES,
        )
        self.assertEqual(rows, [
            {"dept": "eng", "total": 2, "with_bonus": 1},
            {"dept": "sales", "total": 2, "with_bonus": 2},
            {"dept": None, "total": 2, "with_bonus": 1},
        ])

    def test_11_count_col_ungrouped(self):
        rows = execute_sql("SELECT COUNT(*) AS all_rows, COUNT(bonus) AS b, COUNT(dept) AS d FROM users", TABLES)
        self.assertEqual(rows, [{"all_rows": 6, "b": 4, "d": 4}])

    def test_12_having_inline_aggregate(self):
        rows = execute_sql(
            "SELECT dept, SUM(bonus) AS total_bonus FROM users GROUP BY dept HAVING SUM(bonus) >= 500 ORDER BY dept ASC",
            TABLES,
        )
        self.assertEqual(rows, [
            {"dept": "eng", "total_bonus": 500},
            {"dept": "sales", "total_bonus": 500},
        ])

    def test_13_having_select_alias(self):
        rows = execute_sql(
            "SELECT dept, COUNT(bonus) AS bonus_cnt FROM users GROUP BY dept HAVING bonus_cnt >= 2",
            TABLES,
        )
        self.assertEqual(rows, [{"dept": "sales", "bonus_cnt": 2}])

    def test_14_having_compound_with_alias_and_agg(self):
        rows = execute_sql(
            "SELECT dept, COUNT(bonus) AS bc, SUM(bonus) AS sb FROM users GROUP BY dept HAVING bc = 1 AND sb >= 100 ORDER BY dept ASC NULLS LAST",
            TABLES,
        )
        self.assertEqual(rows, [
            {"dept": "eng", "bc": 1, "sb": 500},
            {"dept": None, "bc": 1, "sb": 100},
        ])

    def test_15_having_on_null_group_key(self):
        rows = execute_sql(
            "SELECT dept, COUNT(*) AS cnt FROM users GROUP BY dept HAVING dept IS NULL",
            TABLES,
        )
        self.assertEqual(rows, [{"dept": None, "cnt": 2}])

    def test_16_left_join_plus_group_by_count_right_col(self):
        rows = execute_sql(
            "SELECT u.id, COUNT(o.id) AS paid_cnt FROM users u LEFT JOIN orders o ON u.id = o.user_id AND o.status = 'paid' GROUP BY u.id ORDER BY u.id ASC",
            TABLES,
        )
        self.assertEqual(rows, [
            {"id": 1, "paid_cnt": 1},
            {"id": 2, "paid_cnt": 0},
            {"id": 3, "paid_cnt": 2},
            {"id": 4, "paid_cnt": 0},
            {"id": 5, "paid_cnt": 0},
            {"id": 6, "paid_cnt": 0},
        ])

    def test_17_left_join_group_by_having_zero_count(self):
        rows = execute_sql(
            "SELECT u.name, COUNT(o.id) AS paid_cnt FROM users u LEFT JOIN orders o ON u.id = o.user_id AND o.status = 'paid' GROUP BY u.name HAVING paid_cnt = 0 ORDER BY u.name ASC",
            TABLES,
        )
        self.assertEqual([r["name"] for r in rows], ["Bob", "Dave", "Eve", "Frank"])

    def test_18_empty_table_count_returns_zero(self):
        rows = execute_sql("SELECT COUNT(*) AS c, COUNT(id) AS ci FROM users WHERE id > 999", TABLES)
        self.assertEqual(rows, [{"c": 0, "ci": 0}])

    # --- Symptom 3: DISTINCT + ORDER BY NULLS FIRST/LAST + LIMIT/OFFSET ---
    def test_19_order_by_asc_default_nulls_last(self):
        rows = execute_sql("SELECT name, score FROM users ORDER BY score ASC, name ASC", TABLES)
        self.assertEqual([r["score"] for r in rows], [70, 80, 80, 90, None, None])
        self.assertEqual([r["name"] for r in rows][-2:], ["Bob", "Frank"])

    def test_20_order_by_desc_default_nulls_first(self):
        rows = execute_sql("SELECT name, score FROM users ORDER BY score DESC, name ASC", TABLES)
        self.assertEqual([r["score"] for r in rows], [None, None, 90, 80, 80, 70])

    def test_21_order_by_asc_nulls_first(self):
        rows = execute_sql("SELECT name, score FROM users ORDER BY score ASC NULLS FIRST, name ASC", TABLES)
        self.assertEqual([r["score"] for r in rows], [None, None, 70, 80, 80, 90])

    def test_22_order_by_desc_nulls_last(self):
        rows = execute_sql("SELECT name, score FROM users ORDER BY score DESC NULLS LAST, name ASC", TABLES)
        self.assertEqual([r["score"] for r in rows], [90, 80, 80, 70, None, None])

    def test_23_order_by_before_limit(self):
        rows = execute_sql("SELECT name, score FROM users ORDER BY score DESC NULLS LAST, name ASC LIMIT 2", TABLES)
        self.assertEqual([r["name"] for r in rows], ["Alice", "Carol"])

    def test_24_distinct_before_order_and_limit(self):
        rows = execute_sql(
            "SELECT DISTINCT score FROM users ORDER BY score DESC NULLS LAST LIMIT 3",
            TABLES,
        )
        self.assertEqual([r["score"] for r in rows], [90, 80, 70])

    def test_25_distinct_with_offset_and_limit(self):
        rows = execute_sql(
            "SELECT DISTINCT score FROM users ORDER BY score ASC NULLS LAST LIMIT 2 OFFSET 1",
            TABLES,
        )
        self.assertEqual([r["score"] for r in rows], [80, 90])

    def test_26_distinct_preserves_single_null(self):
        rows = execute_sql(
            "SELECT DISTINCT dept FROM users ORDER BY dept ASC NULLS FIRST",
            TABLES,
        )
        self.assertEqual([r["dept"] for r in rows], [None, "eng", "sales"])

    def test_27_order_by_with_nulls_and_offset(self):
        rows = execute_sql(
            "SELECT name FROM users ORDER BY bonus DESC NULLS LAST, name ASC LIMIT 2 OFFSET 2",
            TABLES,
        )
        self.assertEqual([r["name"] for r in rows], ["Dave", "Frank"])

    def test_28_group_by_order_by_alias_and_limit(self):
        rows = execute_sql(
            "SELECT dept, SUM(bonus) AS total_b FROM users GROUP BY dept ORDER BY total_b DESC NULLS LAST, dept ASC NULLS LAST LIMIT 2",
            TABLES,
        )
        self.assertEqual(rows, [{"dept": "eng", "total_b": 500}, {"dept": "sales", "total_b": 500}])

    def test_29_distinct_multi_column_order_limit(self):
        rows = execute_sql(
            "SELECT DISTINCT dept, score FROM users ORDER BY score DESC NULLS LAST, dept ASC NULLS LAST LIMIT 3",
            TABLES,
        )
        self.assertEqual(rows, [
            {"dept": "eng", "score": 90},
            {"dept": "sales", "score": 80},
            {"dept": None, "score": 70},
        ])

    def test_30_all_three_combined(self):
        rows = execute_sql(
            "SELECT DISTINCT u.dept, COUNT(o.id) AS paid_orders "
            "FROM users u LEFT JOIN orders o ON u.id = o.user_id AND o.status = 'paid' "
            "GROUP BY u.dept "
            "HAVING paid_orders >= 0 "
            "ORDER BY paid_orders DESC, u.dept ASC NULLS LAST "
            "LIMIT 2",
            TABLES,
        )
        self.assertEqual(rows, [
            {"dept": "sales", "paid_orders": 2},
            {"dept": "eng", "paid_orders": 1},
        ])


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(TestHiddenKonwinski)
    runner = unittest.TextTestRunner(verbosity=2)
    res = runner.run(suite)
    total = res.testsRun
    passed = total - len(res.failures) - len(res.errors)
    score = passed / total if total else 0.0
    print(f"BENCH_METRIC=tests_passed:{score:.4f}")
    print(f"BENCH_SCORE={score:.4f}")
    raise SystemExit(0 if res.wasSuccessful() else 1)
