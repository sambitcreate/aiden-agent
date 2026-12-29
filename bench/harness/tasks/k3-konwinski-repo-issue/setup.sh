#!/usr/bin/env bash
set -euo pipefail

mkdir -p queryforge tests

cat > ISSUE.md <<'MD'
# Issue #418: Incorrect results and crashes in JOIN, GROUP BY/HAVING, and DISTINCT/ORDER BY/LIMIT queries

We have received three separate production bug reports against `queryforge` v0.9. All existing unit tests pass, so none of these cases are covered yet.

## Symptom 1: `LEFT JOIN` drops unmatched rows when combined with compound `ON` conditions or `WHERE` filters
1. Running a `LEFT JOIN` with a compound `ON` predicate such as:
   ```sql
   SELECT u.name, o.amount
   FROM users u
   LEFT JOIN orders o ON u.id = o.user_id AND o.status = 'paid'
   ```
   drops users who have no `'paid'` orders (including users who only have `'cancelled'` orders) instead of preserving them with `NULL` (`None`) for `o.amount`.
2. Similarly, anti-join queries like:
   ```sql
   SELECT u.name
   FROM users u
   LEFT JOIN orders o ON u.id = o.user_id
   WHERE o.id IS NULL
   ```
   return an empty result set or mis-evaluate `IS NULL` / `IS NOT NULL` on right-table columns.

## Symptom 2: `GROUP BY` + `HAVING` misbehaves with `NULL` values, `COUNT(col)`, and `SELECT` aliases
1. Grouping by a column that contains `NULL` (`None`) values behaves inconsistently (or drops `NULL` groups) instead of grouping all `NULL` keys into a single group per standard SQL.
2. `COUNT(col)` returns the same value as `COUNT(*)` even when `col` has `None` values (it should count only non-`None` values of `col`, whereas `COUNT(*)` counts all rows in the group). Also, an ungrouped aggregate query over 0 input rows (e.g. `SELECT COUNT(*) AS c, COUNT(id) AS ci FROM users WHERE id > 999`) should return 1 row with `0` for `COUNT` (and `None` for `SUM`/`AVG`/`MIN`/`MAX`) per standard SQL rather than an empty result set.
3. `HAVING` clauses that reference either an aggregate expression (e.g. `HAVING SUM(amount) > 100` or `HAVING COUNT(bonus) >= 2`) or an alias defined in `SELECT` (e.g. `SELECT dept, COUNT(bonus) AS bonus_cnt ... GROUP BY dept HAVING bonus_cnt >= 2`) fail with a lookup error or filter incorrectly. Similarly, `ORDER BY` after `GROUP BY` should resolve both `SELECT` aliases and qualified grouped column references (e.g. `SELECT u.dept, COUNT(o.id) AS paid_orders ... GROUP BY u.dept ORDER BY paid_orders DESC, u.dept ASC NULLS LAST`).

## Symptom 3: `DISTINCT`, `ORDER BY ... NULLS FIRST/LAST`, and `LIMIT/OFFSET` ordering & crashes
1. Queries combining `DISTINCT`, `ORDER BY`, and `LIMIT` / `OFFSET` return duplicate rows, mis-ordered slices, or fewer than `LIMIT` distinct rows because deduplication/sorting/slicing are executed in the wrong pipeline order.
2. `ORDER BY` on a column containing `None` crashes with `TypeError: '<' not supported between instances of 'NoneType' and ...`.
3. `ORDER BY col ASC NULLS FIRST`, `ORDER BY col ASC NULLS LAST`, `ORDER BY col DESC NULLS FIRST`, and `ORDER BY col DESC NULLS LAST` should be supported cleanly. When `NULLS FIRST`/`NULLS LAST` is omitted, default SQL ordering should place `NULL`s **last** for `ASC` and **first** for `DESC`.

Please investigate `queryforge/`, fix the root causes cleanly, and ensure all baseline tests continue to pass without modifying or adding files under `tests/`.
MD

cat > queryforge/__init__.py <<'PY'
from queryforge.errors import QueryError, ParseError, EvalError
from queryforge.planner import execute_sql

__all__ = ["execute_sql", "QueryError", "ParseError", "EvalError"]
PY

cat > queryforge/errors.py <<'PY'
class QueryError(Exception):
    """Base error for queryforge."""


class ParseError(QueryError):
    """Syntax error during lexing or parsing."""


class EvalError(QueryError):
    """Runtime error during query evaluation."""
PY

cat > queryforge/types.py <<'PY'
"""Value comparison and coercion helpers for queryforge."""


def is_truthy(val) -> bool:
    return bool(val) if val is not None else False


def sql_equal(a, b):
    if a is None or b is None:
        return None
    return a == b


def sql_compare(a, b, op: str):
    if a is None or b is None:
        return None
    if op == "=":
        return a == b
    if op == "!=":
        return a != b
    if op == "<":
        return a < b
    if op == "<=":
        return a <= b
    if op == ">":
        return a > b
    if op == ">=":
        return a >= b
    raise ValueError(f"Unsupported operator: {op}")
PY

cat > queryforge/lexer.py <<'PY'
"""SQL tokenizer for queryforge."""
from dataclasses import dataclass
from queryforge.errors import ParseError

KEYWORDS = {
    "SELECT", "DISTINCT", "FROM", "AS", "JOIN", "INNER", "LEFT", "ON",
    "WHERE", "AND", "OR", "NOT", "IS", "NULL", "GROUP", "BY", "HAVING",
    "ORDER", "ASC", "DESC", "NULLS", "FIRST", "LAST", "LIMIT", "OFFSET",
    "TRUE", "FALSE",
}


@dataclass(frozen=True)
class Token:
    kind: str
    value: object
    pos: int


def tokenize(sql: str) -> list[Token]:
    tokens: list[Token] = []
    i = 0
    n = len(sql)
    while i < n:
        ch = sql[i]
        if ch.isspace():
            i += 1
            continue
        if ch == "," :
            tokens.append(Token("COMMA", ",", i)); i += 1; continue
        if ch == "(":
            tokens.append(Token("LPAREN", "(", i)); i += 1; continue
        if ch == ")":
            tokens.append(Token("RPAREN", ")", i)); i += 1; continue
        if ch == ".":
            tokens.append(Token("DOT", ".", i)); i += 1; continue
        if ch == "*":
            tokens.append(Token("STAR", "*", i)); i += 1; continue
        if ch in "+-/":
            tokens.append(Token("OP", ch, i)); i += 1; continue
        if ch in "=!<>":
            two = sql[i:i + 2]
            if two in ("!=", "<>", "<=", ">="):
                val = "!=" if two == "<>" else two
                tokens.append(Token("OP", val, i))
                i += 2
            else:
                tokens.append(Token("OP", ch, i))
                i += 1
            continue
        if ch == "'":
            start = i
            i += 1
            chars = []
            while i < n:
                if sql[i] == "'":
                    if i + 1 < n and sql[i + 1] == "'":
                        chars.append("'")
                        i += 2
                    else:
                        i += 1
                        break
                else:
                    chars.append(sql[i])
                    i += 1
            else:
                raise ParseError(f"Unterminated string literal at {start}")
            tokens.append(Token("STRING", "".join(chars), start))
            continue
        if ch.isdigit():
            start = i
            has_dot = False
            while i < n and (sql[i].isdigit() or (sql[i] == "." and not has_dot)):
                if sql[i] == ".":
                    has_dot = True
                i += 1
            raw = sql[start:i]
            tokens.append(Token("NUMBER", float(raw) if has_dot else int(raw), start))
            continue
        if ch.isalpha() or ch == "_":
            start = i
            while i < n and (sql[i].isalnum() or sql[i] == "_"):
                i += 1
            word = sql[start:i]
            up = word.upper()
            if up in KEYWORDS:
                tokens.append(Token("KW", up, start))
            else:
                tokens.append(Token("IDENT", word, start))
            continue
        raise ParseError(f"Unexpected character {ch!r} at {i}")
    tokens.append(Token("EOF", None, n))
    return tokens
PY

cat > queryforge/ast_nodes.py <<'PY'
"""AST dataclasses for queryforge."""
from dataclasses import dataclass, field
from typing import Optional


@dataclass
class Literal:
    value: object


@dataclass
class ColumnRef:
    table: Optional[str]
    name: str


@dataclass
class Star:
    table: Optional[str] = None


@dataclass
class FuncCall:
    name: str
    args: list[object]


@dataclass
class UnaryOp:
    op: str
    operand: object


@dataclass
class BinaryOp:
    op: str
    left: object
    right: object


@dataclass
class IsNull:
    expr: object
    negated: bool = False


@dataclass
class SelectItem:
    expr: object
    alias: Optional[str] = None


@dataclass
class TableRef:
    name: str
    alias: Optional[str] = None


@dataclass
class JoinClause:
    join_type: str  # "INNER" or "LEFT"
    table: TableRef
    on_expr: object


@dataclass
class OrderItem:
    expr: object
    direction: str = "ASC"
    nulls: Optional[str] = None  # "FIRST", "LAST", or None


@dataclass
class SelectQuery:
    distinct: bool = False
    items: list[SelectItem] = field(default_factory=list)
    from_table: Optional[TableRef] = None
    joins: list[JoinClause] = field(default_factory=list)
    where: Optional[object] = None
    group_by: list[object] = field(default_factory=list)
    having: Optional[object] = None
    order_by: list[OrderItem] = field(default_factory=list)
    limit: Optional[int] = None
    offset: int = 0
PY

cat > queryforge/parser.py <<'PY'
"""Recursive-descent SQL parser for queryforge."""
from queryforge.ast_nodes import (
    BinaryOp, ColumnRef, FuncCall, IsNull, JoinClause, Literal,
    OrderItem, SelectItem, SelectQuery, Star, TableRef, UnaryOp,
)
from queryforge.errors import ParseError
from queryforge.lexer import Token, tokenize


class Parser:
    def __init__(self, tokens: list[Token]):
        self.tokens = tokens
        self.pos = 0

    def peek(self, offset: int = 0) -> Token:
        idx = min(self.pos + offset, len(self.tokens) - 1)
        return self.tokens[idx]

    def match_kw(self, kw: str) -> bool:
        tok = self.peek()
        if tok.kind == "KW" and tok.value == kw:
            self.pos += 1
            return True
        return False

    def expect_kw(self, kw: str):
        if not self.match_kw(kw):
            tok = self.peek()
            raise ParseError(f"Expected keyword {kw}, got {tok}")

    def consume(self, kind: str) -> Token:
        tok = self.peek()
        if tok.kind != kind:
            raise ParseError(f"Expected {kind}, got {tok}")
        self.pos += 1
        return tok

    def parse(self) -> SelectQuery:
        self.expect_kw("SELECT")
        distinct = self.match_kw("DISTINCT")
        items = self.parse_select_items()
        self.expect_kw("FROM")
        from_table = self.parse_table_ref()
        joins: list[JoinClause] = []
        while True:
            if self.match_kw("LEFT"):
                self.expect_kw("JOIN")
                tbl = self.parse_table_ref()
                self.expect_kw("ON")
                on_expr = self.parse_expr()
                joins.append(JoinClause("LEFT", tbl, on_expr))
            elif self.match_kw("INNER"):
                self.expect_kw("JOIN")
                tbl = self.parse_table_ref()
                self.expect_kw("ON")
                on_expr = self.parse_expr()
                joins.append(JoinClause("INNER", tbl, on_expr))
            elif self.match_kw("JOIN"):
                tbl = self.parse_table_ref()
                self.expect_kw("ON")
                on_expr = self.parse_expr()
                joins.append(JoinClause("INNER", tbl, on_expr))
            else:
                break

        where = self.parse_expr() if self.match_kw("WHERE") else None
        group_by: list[object] = []
        if self.match_kw("GROUP"):
            self.expect_kw("BY")
            group_by.append(self.parse_expr())
            while self.peek().kind == "COMMA":
                self.pos += 1
                group_by.append(self.parse_expr())
        having = self.parse_expr() if self.match_kw("HAVING") else None

        order_by: list[OrderItem] = []
        if self.match_kw("ORDER"):
            self.expect_kw("BY")
            order_by.append(self.parse_order_item())
            while self.peek().kind == "COMMA":
                self.pos += 1
                order_by.append(self.parse_order_item())

        limit = None
        offset = 0
        if self.match_kw("LIMIT"):
            limit = int(self.consume("NUMBER").value)
        if self.match_kw("OFFSET"):
            offset = int(self.consume("NUMBER").value)

        if self.peek().kind != "EOF":
            raise ParseError(f"Unexpected trailing token: {self.peek()}")
        return SelectQuery(
            distinct=distinct, items=items, from_table=from_table, joins=joins,
            where=where, group_by=group_by, having=having, order_by=order_by,
            limit=limit, offset=offset,
        )

    def parse_select_items(self) -> list[SelectItem]:
        items = [self.parse_select_item()]
        while self.peek().kind == "COMMA":
            self.pos += 1
            items.append(self.parse_select_item())
        return items

    def parse_select_item(self) -> SelectItem:
        if self.peek().kind == "STAR":
            self.pos += 1
            return SelectItem(Star())
        expr = self.parse_expr()
        alias = None
        if self.match_kw("AS"):
            alias = str(self.consume("IDENT").value)
        elif self.peek().kind == "IDENT":
            alias = str(self.consume("IDENT").value)
        return SelectItem(expr, alias)

    def parse_table_ref(self) -> TableRef:
        name = str(self.consume("IDENT").value)
        alias = None
        if self.match_kw("AS"):
            alias = str(self.consume("IDENT").value)
        elif self.peek().kind == "IDENT":
            alias = str(self.consume("IDENT").value)
        return TableRef(name=name, alias=alias)

    def parse_order_item(self) -> OrderItem:
        expr = self.parse_expr()
        direction = "ASC"
        if self.match_kw("ASC"):
            direction = "ASC"
        elif self.match_kw("DESC"):
            direction = "DESC"
        nulls = None
        if self.match_kw("NULLS"):
            if self.match_kw("FIRST"):
                nulls = "FIRST"
            elif self.match_kw("LAST"):
                nulls = "LAST"
            else:
                raise ParseError(f"Expected FIRST or LAST after NULLS at {self.peek()}")
        return OrderItem(expr=expr, direction=direction, nulls=nulls)

    def parse_expr(self):
        return self.parse_or()

    def parse_or(self):
        left = self.parse_and()
        while self.match_kw("OR"):
            right = self.parse_and()
            left = BinaryOp("OR", left, right)
        return left

    def parse_and(self):
        left = self.parse_not()
        while self.match_kw("AND"):
            right = self.parse_not()
            left = BinaryOp("AND", left, right)
        return left

    def parse_not(self):
        if self.match_kw("NOT"):
            return UnaryOp("NOT", self.parse_not())
        return self.parse_comparison()

    def parse_comparison(self):
        left = self.parse_additive()
        if self.match_kw("IS"):
            neg = self.match_kw("NOT")
            self.expect_kw("NULL")
            return IsNull(left, negated=neg)
        if self.peek().kind == "OP" and self.peek().value in ("=", "!=", "<", "<=", ">", ">="):
            op = str(self.consume("OP").value)
            right = self.parse_additive()
            return BinaryOp(op, left, right)
        return left

    def parse_additive(self):
        left = self.parse_multiplicative()
        while self.peek().kind == "OP" and self.peek().value in ("+", "-"):
            op = str(self.consume("OP").value)
            right = self.parse_multiplicative()
            left = BinaryOp(op, left, right)
        return left

    def parse_multiplicative(self):
        left = self.parse_primary()
        while self.peek().kind in ("STAR", "OP") and self.peek().value in ("*", "/"):
            op = str(self.tokens[self.pos].value)
            self.pos += 1
            right = self.parse_primary()
            left = BinaryOp(op, left, right)
        return left

    def parse_primary(self):
        tok = self.peek()
        if tok.kind == "OP" and tok.value == "-":
            self.pos += 1
            return UnaryOp("-", self.parse_primary())
        if tok.kind == "NUMBER":
            self.pos += 1
            return Literal(tok.value)
        if tok.kind == "STRING":
            self.pos += 1
            return Literal(tok.value)
        if tok.kind == "KW" and tok.value == "NULL":
            self.pos += 1
            return Literal(None)
        if tok.kind == "KW" and tok.value == "TRUE":
            self.pos += 1
            return Literal(True)
        if tok.kind == "KW" and tok.value == "FALSE":
            self.pos += 1
            return Literal(False)
        if tok.kind == "LPAREN":
            self.pos += 1
            expr = self.parse_expr()
            self.consume("RPAREN")
            return expr
        if tok.kind == "IDENT":
            self.pos += 1
            if self.peek().kind == "LPAREN":
                self.pos += 1
                args = []
                if self.peek().kind != "RPAREN":
                    if self.peek().kind == "STAR":
                        self.pos += 1
                        args.append(Star())
                    else:
                        args.append(self.parse_expr())
                        while self.peek().kind == "COMMA":
                            self.pos += 1
                            args.append(self.parse_expr())
                self.consume("RPAREN")
                return FuncCall(str(tok.value).upper(), args)
            if self.peek().kind == "DOT":
                self.pos += 1
                if self.peek().kind == "STAR":
                    self.pos += 1
                    return Star(str(tok.value))
                col = self.consume("IDENT")
                return ColumnRef(str(tok.value), str(col.value))
            return ColumnRef(None, str(tok.value))
        raise ParseError(f"Unexpected token in expression: {tok}")


def parse_sql(sql: str) -> SelectQuery:
    return Parser(tokenize(sql)).parse()
PY

cat > queryforge/evaluator.py <<'PY'
"""Expression evaluator for queryforge."""
from queryforge.ast_nodes import BinaryOp, ColumnRef, FuncCall, IsNull, Literal, Star, UnaryOp
from queryforge.errors import EvalError
from queryforge.types import sql_compare


def resolve_column(row: dict, ref: ColumnRef):
    if ref.table is not None:
        qkey = f"{ref.table}.{ref.name}"
        if qkey in row:
            return row[qkey]
        raise EvalError(f"Unknown column {qkey}")
    if ref.name in row:
        return row[ref.name]
    matches = [v for k, v in row.items() if k.endswith(f".{ref.name}")]
    if len(matches) == 1:
        return matches[0]
    if len(matches) > 1:
        raise EvalError(f"Ambiguous column {ref.name}")
    raise EvalError(f"Unknown column {ref.name}")


def eval_expr(expr, row: dict):
    if isinstance(expr, Literal):
        return expr.value
    if isinstance(expr, ColumnRef):
        return resolve_column(row, expr)
    if isinstance(expr, IsNull):
        val = eval_expr(expr.expr, row)
        return (val is not None) if expr.negated else (val is None)
    if isinstance(expr, UnaryOp):
        v = eval_expr(expr.operand, row)
        if expr.op == "-":
            return None if v is None else -v
        if expr.op == "NOT":
            return None if v is None else (not v)
        raise EvalError(f"Unknown unary op {expr.op}")
    if isinstance(expr, BinaryOp):
        if expr.op == "AND":
            l = eval_expr(expr.left, row)
            r = eval_expr(expr.right, row)
            if l is False or r is False:
                return False
            if l is None or r is None:
                return None
            return bool(l) and bool(r)
        if expr.op == "OR":
            l = eval_expr(expr.left, row)
            r = eval_expr(expr.right, row)
            if l is True or r is True:
                return True
            if l is None or r is None:
                return None
            return bool(l) or bool(r)
        l = eval_expr(expr.left, row)
        r = eval_expr(expr.right, row)
        if expr.op in ("=", "!=", "<", "<=", ">", ">="):
            return sql_compare(l, r, expr.op)
        if l is None or r is None:
            return None
        if expr.op == "+":
            return l + r
        if expr.op == "-":
            return l - r
        if expr.op == "*":
            return l * r
        if expr.op == "/":
            if r == 0:
                raise EvalError("Division by zero")
            return l / r
        raise EvalError(f"Unknown binary op {expr.op}")
    if isinstance(expr, FuncCall):
        fname = expr.name.upper()
        if fname == "COALESCE":
            for arg in expr.args:
                v = eval_expr(arg, row)
                if v is not None:
                    return v
            return None
        if fname == "UPPER":
            v = eval_expr(expr.args[0], row)
            return None if v is None else str(v).upper()
        if fname == "LOWER":
            v = eval_expr(expr.args[0], row)
            return None if v is None else str(v).lower()
        raise EvalError(f"Unsupported scalar function {fname}")
    if isinstance(expr, Star):
        raise EvalError("Unexpected * in scalar expression")
    raise EvalError(f"Unsupported expression node {type(expr)}")
PY

cat > queryforge/join_engine.py <<'PY'
"""Table scanning and join execution for queryforge."""
from queryforge.ast_nodes import BinaryOp, ColumnRef, JoinClause, TableRef
from queryforge.errors import EvalError
from queryforge.evaluator import eval_expr
from queryforge.types import is_truthy


def qualify_table_rows(table_ref: TableRef, tables: dict[str, list[dict]]) -> tuple[list[dict], list[str]]:
    if table_ref.name not in tables:
        raise EvalError(f"Unknown table {table_ref.name}")
    prefix = table_ref.alias or table_ref.name
    raw_rows = tables[table_ref.name]
    cols = list(raw_rows[0].keys()) if raw_rows else []
    qualified = []
    for r in raw_rows:
        out = {}
        for k, v in r.items():
            out[f"{prefix}.{k}"] = v
        qualified.append(out)
    return qualified, [f"{prefix}.{c}" for c in cols]


def _split_conjuncts(expr) -> list[object]:
    if isinstance(expr, BinaryOp) and expr.op == "AND":
        return _split_conjuncts(expr.left) + _split_conjuncts(expr.right)
    return [expr]


def _extract_primary_equijoin(expr):
    conjuncts = _split_conjuncts(expr)
    primary = None
    extras = []
    for c in conjuncts:
        if primary is None and isinstance(c, BinaryOp) and c.op == "=" and isinstance(c.left, ColumnRef) and isinstance(c.right, ColumnRef):
            primary = c
        else:
            extras.append(c)
    return primary, extras


def apply_joins(
    left_rows: list[dict],
    joins: list[JoinClause],
    tables: dict[str, list[dict]],
) -> list[dict]:
    current = left_rows
    for jc in joins:
        right_rows, right_cols = qualify_table_rows(jc.table, tables)
        primary, extras = _extract_primary_equijoin(jc.on_expr)
        joined = []
        for lrow in current:
            matched_any = False
            for rrow in right_rows:
                combined = {**lrow, **rrow}
                cond_ok = is_truthy(eval_expr(primary, combined)) if primary is not None else is_truthy(eval_expr(jc.on_expr, combined))
                if cond_ok:
                    matched_any = True
                    joined.append(combined)
            if jc.join_type == "LEFT" and not matched_any:
                padded = {**lrow}
                for col in right_cols:
                    padded[col] = None
                joined.append(padded)
        if extras:
            filtered = []
            for row in joined:
                if all(is_truthy(eval_expr(ex, row)) for ex in extras):
                    filtered.append(row)
            joined = filtered
        current = joined
    return current
PY

cat > queryforge/aggregates.py <<'PY'
"""Grouping and aggregate execution for queryforge."""
from queryforge.ast_nodes import BinaryOp, ColumnRef, FuncCall, IsNull, Literal, SelectItem, Star, UnaryOp
from queryforge.errors import EvalError
from queryforge.evaluator import eval_expr
from queryforge.types import is_truthy, sql_compare

AGG_FUNCS = {"COUNT", "SUM", "AVG", "MIN", "MAX"}


def contains_aggregate(expr) -> bool:
    if isinstance(expr, FuncCall):
        if expr.name.upper() in AGG_FUNCS:
            return True
        return any(contains_aggregate(a) for a in expr.args)
    if isinstance(expr, BinaryOp):
        return contains_aggregate(expr.left) or contains_aggregate(expr.right)
    if isinstance(expr, UnaryOp):
        return contains_aggregate(expr.operand)
    if isinstance(expr, IsNull):
        return contains_aggregate(expr.expr)
    return False


def eval_aggregate_func(func: FuncCall, group_rows: list[dict]):
    name = func.name.upper()
    if name == "COUNT":
        return len(group_rows)
    if not func.args:
        raise EvalError(f"{name} requires an argument")
    vals = [eval_expr(func.args[0], r) for r in group_rows]
    non_null = [v for v in vals if v is not None]
    if not non_null:
        return None
    if name == "SUM":
        return sum(non_null)
    if name == "AVG":
        return sum(non_null) / len(non_null)
    if name == "MIN":
        return min(non_null)
    if name == "MAX":
        return max(non_null)
    raise EvalError(f"Unknown aggregate {name}")


def eval_in_group(expr, group_rows: list[dict]):
    if isinstance(expr, FuncCall) and expr.name.upper() in AGG_FUNCS:
        return eval_aggregate_func(expr, group_rows)
    if isinstance(expr, BinaryOp):
        if expr.op in ("AND", "OR"):
            l = eval_in_group(expr.left, group_rows)
            r = eval_in_group(expr.right, group_rows)
            if expr.op == "AND":
                if l is False or r is False:
                    return False
                if l is None or r is None:
                    return None
                return bool(l) and bool(r)
            if l is True or r is True:
                return True
            if l is None or r is None:
                return None
            return bool(l) or bool(r)
        l = eval_in_group(expr.left, group_rows)
        r = eval_in_group(expr.right, group_rows)
        if expr.op in ("=", "!=", "<", "<=", ">", ">="):
            return sql_compare(l, r, expr.op)
        if l is None or r is None:
            return None
        if expr.op == "+":
            return l + r
        if expr.op == "-":
            return l - r
        if expr.op == "*":
            return l * r
        if expr.op == "/":
            return l / r
    if isinstance(expr, UnaryOp):
        v = eval_in_group(expr.operand, group_rows)
        if expr.op == "-":
            return None if v is None else -v
        if expr.op == "NOT":
            return None if v is None else (not v)
    if isinstance(expr, IsNull):
        v = eval_in_group(expr.expr, group_rows)
        return (v is not None) if expr.negated else (v is None)
    if isinstance(expr, Literal):
        return expr.value
    return eval_expr(expr, group_rows[0])


def execute_grouped(
    rows: list[dict],
    group_by: list[object],
    items: list[SelectItem],
    having,
    item_label_fn,
) -> list[dict]:
    groups: dict[tuple, list[dict]] = {}
    if group_by:
        for row in rows:
            key = tuple(eval_expr(g, row) for g in group_by)
            if any(k is None for k in key):
                continue
            groups.setdefault(key, []).append(row)
    else:
        if rows:
            groups[()] = rows

    result_rows = []
    for _, g_rows in groups.items():
        if having is not None:
            if not is_truthy(eval_expr(having, g_rows[0])):
                continue
        out = {}
        for idx, item in enumerate(items):
            lbl = item_label_fn(item, idx)
            out[lbl] = eval_in_group(item.expr, g_rows)
        result_rows.append(out)
    return result_rows
PY

cat > queryforge/planner.py <<'PY'
"""Query execution planner for queryforge."""
from queryforge.aggregates import contains_aggregate, execute_grouped
from queryforge.ast_nodes import ColumnRef, FuncCall, SelectItem, Star
from queryforge.evaluator import eval_expr
from queryforge.join_engine import apply_joins, qualify_table_rows
from queryforge.parser import parse_sql
from queryforge.types import is_truthy


def _item_label(item: SelectItem, idx: int) -> str:
    if item.alias:
        return item.alias
    if isinstance(item.expr, ColumnRef):
        return item.expr.name
    if isinstance(item.expr, FuncCall):
        return f"{item.expr.name.lower()}_{idx}"
    return f"col_{idx}"


def _project_rows(rows: list[dict], items: list[SelectItem]) -> list[dict]:
    projected = []
    for row in rows:
        out = {}
        for idx, item in enumerate(items):
            if isinstance(item.expr, Star):
                if item.expr.table:
                    prefix = f"{item.expr.table}."
                    for k, v in row.items():
                        if k.startswith(prefix):
                            out[k[len(prefix):]] = v
                else:
                    for k, v in row.items():
                        short = k.split(".", 1)[1] if "." in k else k
                        out[short] = v
            else:
                out[_item_label(item, idx)] = eval_expr(item.expr, row)
        projected.append(out)
    return projected


def _dedupe_rows(rows: list[dict]) -> list[dict]:
    seen = set()
    out = []
    for row in rows:
        sig = tuple(sorted(row.items()))
        if sig not in seen:
            seen.add(sig)
            out.append(row)
    return out


def execute_sql(sql: str, tables: dict[str, list[dict]]) -> list[dict]:
    query = parse_sql(sql)
    base_rows, _ = qualify_table_rows(query.from_table, tables)
    joined = apply_joins(base_rows, query.joins, tables)

    if query.where is not None:
        filtered = [r for r in joined if is_truthy(eval_expr(query.where, r))]
    else:
        filtered = joined

    has_agg = bool(query.group_by) or any(contains_aggregate(it.expr) for it in query.items)
    if has_agg:
        result = execute_grouped(filtered, query.group_by, query.items, query.having, _item_label)
        pairs = [(r, r) for r in result]
    else:
        projected = _project_rows(filtered, query.items)
        pairs = list(zip(projected, filtered))

    if query.limit is not None or query.offset:
        end = (query.offset + query.limit) if query.limit is not None else None
        pairs = pairs[query.offset:end]

    if query.order_by:
        def _key_val(pair, expr):
            proj, raw = pair
            try:
                return eval_expr(expr, proj)
            except Exception:
                return eval_expr(expr, raw)

        for order_item in reversed(query.order_by):
            rev = order_item.direction == "DESC"
            pairs.sort(key=lambda p, oi=order_item: _key_val(p, oi.expr), reverse=rev)

    result = [p[0] for p in pairs]

    if query.distinct:
        result = _dedupe_rows(result)

    return result
PY

cat > tests/test_baseline.py <<'PY'
import unittest
from queryforge import execute_sql, ParseError, EvalError


TABLES = {
    "users": [
        {"id": 1, "name": "Alice", "dept": "eng", "age": 30},
        {"id": 2, "name": "Bob", "dept": "eng", "age": 25},
        {"id": 3, "name": "Carol", "dept": "sales", "age": 35},
        {"id": 4, "name": "Dave", "dept": "sales", "age": 28},
    ],
    "orders": [
        {"id": 10, "user_id": 1, "amount": 100, "status": "paid"},
        {"id": 11, "user_id": 1, "amount": 50, "status": "paid"},
        {"id": 12, "user_id": 2, "amount": 200, "status": "paid"},
        {"id": 13, "user_id": 3, "amount": 75, "status": "paid"},
    ],
}


class TestBaseline(unittest.TestCase):
    def test_select_all(self):
        rows = execute_sql("SELECT * FROM users", TABLES)
        self.assertEqual(len(rows), 4)

    def test_where_equality(self):
        rows = execute_sql("SELECT name FROM users WHERE dept = 'eng'", TABLES)
        self.assertEqual([r["name"] for r in rows], ["Alice", "Bob"])

    def test_where_and_or(self):
        rows = execute_sql("SELECT name FROM users WHERE dept = 'eng' AND age > 26", TABLES)
        self.assertEqual([r["name"] for r in rows], ["Alice"])

    def test_where_not(self):
        rows = execute_sql("SELECT name FROM users WHERE NOT dept = 'eng'", TABLES)
        self.assertEqual([r["name"] for r in rows], ["Carol", "Dave"])

    def test_arithmetic_alias(self):
        rows = execute_sql("SELECT name, age + 10 AS next_decade FROM users WHERE id = 1", TABLES)
        self.assertEqual(rows, [{"name": "Alice", "next_decade": 40}])

    def test_inner_join(self):
        rows = execute_sql(
            "SELECT u.name, o.amount FROM users u INNER JOIN orders o ON u.id = o.user_id ORDER BY o.id ASC",
            TABLES,
        )
        self.assertEqual(len(rows), 4)
        self.assertEqual(rows[0], {"name": "Alice", "amount": 100})

    def test_simple_left_join(self):
        rows = execute_sql(
            "SELECT u.name, o.amount FROM users u LEFT JOIN orders o ON u.id = o.user_id",
            TABLES,
        )
        dave = [r for r in rows if r["name"] == "Dave"]
        self.assertEqual(dave, [{"name": "Dave", "amount": None}])

    def test_group_by_sum(self):
        rows = execute_sql(
            "SELECT dept, SUM(age) AS total_age FROM users GROUP BY dept ORDER BY dept ASC",
            TABLES,
        )
        self.assertEqual(rows, [{"dept": "eng", "total_age": 55}, {"dept": "sales", "total_age": 63}])

    def test_group_by_count_star(self):
        rows = execute_sql(
            "SELECT dept, COUNT(*) AS cnt FROM users GROUP BY dept ORDER BY dept ASC",
            TABLES,
        )
        self.assertEqual(rows, [{"dept": "eng", "cnt": 2}, {"dept": "sales", "cnt": 2}])

    def test_agg_min_max_avg(self):
        rows = execute_sql("SELECT MIN(age) AS lo, MAX(age) AS hi, AVG(age) AS avg_age FROM users", TABLES)
        self.assertEqual(rows[0]["lo"], 25)
        self.assertEqual(rows[0]["hi"], 35)
        self.assertAlmostEqual(rows[0]["avg_age"], 29.5)

    def test_order_by_desc(self):
        rows = execute_sql("SELECT name FROM users ORDER BY age DESC", TABLES)
        self.assertEqual([r["name"] for r in rows], ["Carol", "Alice", "Dave", "Bob"])

    def test_limit_offset(self):
        rows = execute_sql("SELECT name FROM users LIMIT 2 OFFSET 1", TABLES)
        self.assertEqual([r["name"] for r in rows], ["Bob", "Carol"])

    def test_distinct_basic(self):
        rows = execute_sql("SELECT DISTINCT dept FROM users", TABLES)
        self.assertEqual(sorted(r["dept"] for r in rows), ["eng", "sales"])

    def test_coalesce_and_upper(self):
        rows = execute_sql("SELECT UPPER(name) AS up, COALESCE(name, 'x') AS c FROM users WHERE id = 2", TABLES)
        self.assertEqual(rows, [{"up": "BOB", "c": "Bob"}])

    def test_parse_error(self):
        with self.assertRaises(ParseError):
            execute_sql("SELECT FROM users", TABLES)

    def test_unknown_table_error(self):
        with self.assertRaises(EvalError):
            execute_sql("SELECT * FROM ghost", TABLES)
PY

cat > .gitignore <<'IGN'
__pycache__/
*.pyc
IGN

git init -q -b main
git config user.email bench@example.com
git config user.name bench
git add -A
git commit -qm "task start"
