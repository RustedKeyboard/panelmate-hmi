"""Safe AST-based PanelMate expression evaluator (strictly no eval())."""

from __future__ import annotations

import ast
import operator
import re
from functools import lru_cache
from typing import Any


class ExpressionError(ValueError):
    """Raised when a PanelMate expression is invalid or uses disallowed syntax."""


# Canonical Allen-Bradley PLC-5 / SLC 500 address pattern:
#   N7:10, N7:25/0, B3:0/1, B3:0, B3/7, F8:2, T4:0.ACC, C5:1.DN, I:1/0, O:2/3
#   Optional logical PLC alias prefix: PLC2.B3/6, AUX.F8:4, AUX.N7:30
_AB_ADDR_CORE = (
    r"(?:[A-Za-z][A-Za-z0-9_]*\.)?"
    r"(?:[NBFSTCR]\d+(?::\d+(?:/\d+|\.(?:ACC|PRE|EN|TT|DN|CU|CD|OV|UN))?|/\d+)"
    r"|[IO]\d*:\d+(?:\.\d+)?(?:/\d+)?)"
)

PLC_TAG_RE = re.compile(rf"\b{_AB_ADDR_CORE}\b", re.IGNORECASE)

# String literal or token scanner to avoid rewriting inside quotes
_TOKEN_RE = re.compile(
    rf"""
    (?P<string>'[^']*'|"[^"]*")
    |(?P<tag>\b{_AB_ADDR_CORE}\b)
    |(?P<neq><>)
    |(?P<cmp>==|!=|<=|>=)
    |(?P<eq>=)
    |(?P<word>\b[A-Za-z_][A-Za-z0-9_]*\b)
    """,
    re.VERBOSE | re.IGNORECASE,
)

_KEYWORD_MAP = {
    "AND": "and",
    "OR": "or",
    "NOT": "not",
    "TRUE": "True",
    "FALSE": "False",
    "NONE": "None",
    "MOD": "%",
}

_BIN_OPS: dict[type[ast.operator], Any] = {
    ast.Add: operator.add,
    ast.Sub: operator.sub,
    ast.Mult: operator.mul,
    ast.Div: lambda a, b: (a / b) if b != 0 else 0.0,
    ast.FloorDiv: lambda a, b: (a // b) if b != 0 else 0,
    ast.Mod: lambda a, b: (a % b) if b != 0 else 0,
    ast.BitAnd: lambda a, b: int(a) & int(b),
    ast.BitOr: lambda a, b: int(a) | int(b),
    ast.BitXor: lambda a, b: int(a) ^ int(b),
    ast.LShift: lambda a, b: int(a) << int(b),
    ast.RShift: lambda a, b: int(a) >> int(b),
}

_UNARY_OPS: dict[type[ast.unaryop], Any] = {
    ast.UAdd: operator.pos,
    ast.USub: operator.neg,
    ast.Not: operator.not_,
    ast.Invert: lambda a: ~int(a),
}

_CMP_OPS: dict[type[ast.cmpop], Any] = {
    ast.Eq: operator.eq,
    ast.NotEq: operator.ne,
    ast.Lt: operator.lt,
    ast.LtE: operator.le,
    ast.Gt: operator.gt,
    ast.GtE: operator.ge,
}


def _fn_bit(word: Any, bit_index: Any) -> int:
    """Extract a single bit (0 or 1) from an integer word."""
    idx = int(bit_index)
    if not 0 <= idx <= 31:
        raise ExpressionError(f"BIT index out of range (0-31): {idx}")
    return (int(word) >> idx) & 1


def _fn_bits(word: Any, low_bit: Any, high_bit: Any) -> int:
    """Extract an inclusive bit range [low_bit..high_bit] from an integer word."""
    lo = int(low_bit)
    hi = int(high_bit)
    if not (0 <= lo <= hi <= 31):
        raise ExpressionError(f"BITS range invalid: {lo}..{hi}")
    mask = (1 << (hi - lo + 1)) - 1
    return (int(word) >> lo) & mask


_SAFE_FUNCS: dict[str, Any] = {
    "BIT": _fn_bit,
    "BITS": _fn_bits,
    "ABS": abs,
    "MIN": min,
    "MAX": max,
    "ROUND": round,
    "INT": int,
    "FLOAT": float,
}


def extract_tags(expression: str) -> list[str]:
    """Return unique canonical PLC addresses referenced in an expression (order-preserved)."""
    if not expression or not expression.strip():
        return []
    seen: set[str] = set()
    ordered: list[str] = []
    for match in _TOKEN_RE.finditer(expression):
        tag = match.group("tag")
        if tag:
            norm = tag.upper()
            if norm not in seen:
                seen.add(norm)
                ordered.append(norm)
    return ordered


def _preprocess_expression(expression: str) -> tuple[str, dict[str, str]]:
    """Rewrite PLC addresses into safe synthetic Python identifiers and normalize operators."""
    tag_to_ident: dict[str, str] = {}
    ident_to_tag: dict[str, str] = {}

    def _replace(match: re.Match[str]) -> str:
        if match.group("string") is not None:
            return match.group("string")
        if match.group("tag") is not None:
            norm_tag = match.group("tag").upper()
            if norm_tag not in tag_to_ident:
                ident = f"__plc_tag_{len(tag_to_ident)}"
                tag_to_ident[norm_tag] = ident
                ident_to_tag[ident] = norm_tag
            return tag_to_ident[norm_tag]
        if match.group("neq") is not None:
            return "!="
        if match.group("cmp") is not None:
            return match.group("cmp")
        if match.group("eq") is not None:
            return "=="
        word = match.group("word")
        if word is not None:
            upper = word.upper()
            if upper in _KEYWORD_MAP:
                return _KEYWORD_MAP[upper]
            if upper in _SAFE_FUNCS:
                return upper
            return word
        return match.group(0)

    rewritten = _TOKEN_RE.sub(_replace, expression.strip())
    return rewritten, ident_to_tag


@lru_cache(maxsize=512)
def _compile_expression(expression: str) -> tuple[ast.Expression, tuple[tuple[str, str], ...]]:
    """Parse and validate an expression AST once and cache it."""
    if not expression or not expression.strip():
        raise ExpressionError("Empty expression")
    if len(expression) > 1024:
        raise ExpressionError("Expression exceeds maximum allowed length")

    rewritten, ident_to_tag = _preprocess_expression(expression)
    try:
        tree = ast.parse(rewritten, mode="eval")
    except SyntaxError as exc:
        raise ExpressionError(f"Syntax error in expression '{expression}': {exc.msg}") from exc

    _validate_ast(tree, set(ident_to_tag.keys()))
    return tree, tuple(ident_to_tag.items())


def _validate_ast(node: ast.AST, allowed_names: set[str]) -> None:
    """Strictly verify that every node in the AST belongs to the safe whitelist."""
    if isinstance(node, ast.Expression):
        _validate_ast(node.body, allowed_names)
        return

    if isinstance(node, ast.Constant):
        if not isinstance(node.value, (int, float, bool, str, type(None))):
            raise ExpressionError(f"Unsupported constant type: {type(node.value).__name__}")
        return

    if isinstance(node, ast.Name):
        if node.id not in allowed_names:
            raise ExpressionError(f"Unknown or disallowed identifier: '{node.id}'")
        return

    if isinstance(node, ast.BinOp):
        if type(node.op) not in _BIN_OPS:
            raise ExpressionError(f"Unsupported binary operator: {type(node.op).__name__}")
        _validate_ast(node.left, allowed_names)
        _validate_ast(node.right, allowed_names)
        return

    if isinstance(node, ast.UnaryOp):
        if type(node.op) not in _UNARY_OPS:
            raise ExpressionError(f"Unsupported unary operator: {type(node.op).__name__}")
        _validate_ast(node.operand, allowed_names)
        return

    if isinstance(node, ast.BoolOp):
        if not isinstance(node.op, (ast.And, ast.Or)):
            raise ExpressionError(f"Unsupported boolean operator: {type(node.op).__name__}")
        for val in node.values:
            _validate_ast(val, allowed_names)
        return

    if isinstance(node, ast.Compare):
        _validate_ast(node.left, allowed_names)
        for op in node.ops:
            if type(op) not in _CMP_OPS:
                raise ExpressionError(f"Unsupported comparison operator: {type(op).__name__}")
        for comp in node.comparators:
            _validate_ast(comp, allowed_names)
        return

    if isinstance(node, ast.IfExp):
        _validate_ast(node.test, allowed_names)
        _validate_ast(node.body, allowed_names)
        _validate_ast(node.orelse, allowed_names)
        return

    if isinstance(node, ast.Call):
        if not isinstance(node.func, ast.Name) or node.func.id not in _SAFE_FUNCS:
            raise ExpressionError("Only whitelisted helper functions may be called")
        if node.keywords:
            raise ExpressionError("Keyword arguments are not permitted in expressions")
        for arg in node.args:
            _validate_ast(arg, allowed_names)
        return

    raise ExpressionError(f"Disallowed AST node type: {type(node).__name__}")


def _eval_node(node: ast.AST, env: dict[str, Any]) -> Any:
    if isinstance(node, ast.Expression):
        return _eval_node(node.body, env)

    if isinstance(node, ast.Constant):
        return node.value

    if isinstance(node, ast.Name):
        return env[node.id]

    if isinstance(node, ast.BinOp):
        left = _eval_node(node.left, env)
        right = _eval_node(node.right, env)
        return _BIN_OPS[type(node.op)](left, right)

    if isinstance(node, ast.UnaryOp):
        operand = _eval_node(node.operand, env)
        return _UNARY_OPS[type(node.op)](operand)

    if isinstance(node, ast.BoolOp):
        if isinstance(node.op, ast.And):
            result: Any = True
            for val in node.values:
                result = _eval_node(val, env)
                if not result:
                    return False
            return bool(result)
        if isinstance(node.op, ast.Or):
            for val in node.values:
                result = _eval_node(val, env)
                if result:
                    return True
            return False

    if isinstance(node, ast.Compare):
        left = _eval_node(node.left, env)
        for op, comparator in zip(node.ops, node.comparators):
            right = _eval_node(comparator, env)
            if not _CMP_OPS[type(op)](left, right):
                return False
            left = right
        return True

    if isinstance(node, ast.IfExp):
        cond = _eval_node(node.test, env)
        return _eval_node(node.body, env) if cond else _eval_node(node.orelse, env)

    if isinstance(node, ast.Call):
        assert isinstance(node.func, ast.Name)
        fn = _SAFE_FUNCS[node.func.id]
        args = [_eval_node(arg, env) for arg in node.args]
        return fn(*args)

    raise ExpressionError(f"Unexpected AST node during evaluation: {type(node).__name__}")


def _lookup_tag_value(tag: str, tag_values: dict[str, Any]) -> Any:
    """Resolve a PLC tag value, supporting bit fallback (e.g. N7:25/0 from N7:25)."""
    if tag in tag_values:
        return tag_values[tag]

    # Case-insensitive lookup fallback
    upper = tag.upper()
    for k, v in tag_values.items():
        if k.upper() == upper:
            return v

    # If a bit address like N7:25/2 wasn't polled separately but base word N7:25 exists
    if "/" in upper:
        base, bit_str = upper.rsplit("/", 1)
        if bit_str.isdigit():
            for k, v in tag_values.items():
                if k.upper() == base and isinstance(v, (int, float)):
                    return (int(v) >> int(bit_str)) & 1

    return 0


def evaluate_expression(expression: str, tag_values: dict[str, Any]) -> Any:
    """Safely evaluate a PanelMate expression against current PLC tag values."""
    tree, ident_pairs = _compile_expression(expression)
    env = {ident: _lookup_tag_value(tag, tag_values) for ident, tag in ident_pairs}
    return _eval_node(tree, env)


def evaluate_states(
    states: list[dict[str, Any]],
    tag_values: dict[str, Any],
    messages: dict[str, str] | None = None,
) -> dict[str, Any] | None:
    """Evaluate ordered PanelMate states with top-to-bottom first-match priority."""
    for idx, state in enumerate(states):
        expr = state.get("expression", "true")
        try:
            matched = bool(evaluate_expression(expr, tag_values))
        except ExpressionError:
            matched = False

        if matched:
            msg_id = state.get("message_id")
            label = state.get("label") or ""
            if not label and msg_id and messages:
                label = messages.get(str(msg_id), "")
            return {
                "index": idx,
                "label": label,
                "fg": state.get("fg", "#f8fafc"),
                "bg": state.get("bg", "#334155"),
                "blink": bool(state.get("blink", False)),
                "expression": expr,
            }
    return None
