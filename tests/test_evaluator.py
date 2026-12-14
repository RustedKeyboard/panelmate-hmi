"""Unit and security tests for the safe AST-based PanelMate expression evaluator."""

from __future__ import annotations

import pytest

from runtime.engine.evaluator import (
    ExpressionError,
    evaluate_expression,
    evaluate_states,
    extract_tags,
)


def test_math_and_comparisons():
    tags = {"N7:10": 1200, "N7:11": 600, "F8:2": 75.5}
    assert evaluate_expression("(N7:10 + N7:11) / 2", tags) == pytest.approx(900.0)
    assert evaluate_expression("N7:10 > 1000 AND F8:2 >= 75.5", tags) is True
    assert evaluate_expression("N7:10 = 1200", tags) is True
    assert evaluate_expression("N7:10 <> 900", tags) is True
    assert evaluate_expression("N7:10 / 0", tags) == 0.0  # Safe division by zero


def test_bit_level_checks_and_helpers():
    tags = {
        "B3:0/1": 1,
        "B3:0/7": 0,
        "N7:25": 0b101010,  # bits 1, 3, 5 are set
    }
    assert evaluate_expression("B3:0/1 == 1 AND NOT B3:0/7 == 1", tags) is True
    # Direct bit-slice fallback from base word N7:25
    assert evaluate_expression("N7:25/1 == 1", tags) is True
    assert evaluate_expression("N7:25/2 == 1", tags) is False
    # Whitelisted BIT / BITS helpers
    assert evaluate_expression("BIT(N7:25, 3)", tags) == 1
    assert evaluate_expression("BIT(N7:25, 4)", tags) == 0
    assert evaluate_expression("BITS(N7:25, 1, 3)", tags) == 0b101
    assert evaluate_expression("ABS(-12) + MIN(5, 9) + MAX(2, 4)", tags) == 21


def test_top_to_bottom_first_match_state_priority():
    states = [
        {"expression": "B3:0/7 == 1", "label": "E-STOP", "fg": "#fff", "bg": "#f00", "blink": True},
        {"expression": "B3:0/1 == 1", "label": "RUNNING", "fg": "#fff", "bg": "#0f0", "blink": False},
        {"expression": "true", "label": "STOPPED", "fg": "#ccc", "bg": "#333", "blink": False},
    ]
    # Both E-STOP and RUNNING true -> first state MUST win
    res = evaluate_states(states, {"B3:0/7": 1, "B3:0/1": 1})
    assert res is not None
    assert res["index"] == 0
    assert res["label"] == "E-STOP"
    assert res["blink"] is True

    # Only RUNNING true -> second state wins
    res2 = evaluate_states(states, {"B3:0/7": 0, "B3:0/1": 1})
    assert res2 is not None
    assert res2["index"] == 1
    assert res2["label"] == "RUNNING"

    # Neither -> fallback third state wins
    res3 = evaluate_states(states, {"B3:0/7": 0, "B3:0/1": 0})
    assert res3 is not None
    assert res3["index"] == 2
    assert res3["label"] == "STOPPED"


def test_extract_tags():
    expr = "B3:0/7 == 1 OR (N7:10 > 1500 AND F8:2 >= 85.0) OR B3:0/7 == 0"
    assert extract_tags(expr) == ["B3:0/7", "N7:10", "F8:2"]


@pytest.mark.parametrize(
    "malicious_expr",
    [
        "__import__('os').system('echo pwned')",
        "open('/etc/passwd').read()",
        "().__class__.__bases__[0].__subclasses__()",
        "(lambda x: x)(1)",
        "[x for x in range(10)]",
        "eval('1+1')",
        "getattr(1, '__class__')",
        "N7:10.__class__",
        "unknown_var == 1",
    ],
)
def test_rejects_unsafe_code_injection(malicious_expr: str):
    with pytest.raises(ExpressionError):
        evaluate_expression(malicious_expr, {"N7:10": 100})
