"""Build-time CLI for converting and validating PanelMate Power Pro configurations."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from .parser import ReportParseError, parse_report_file
from .schema import ProjectSchema


def _cmd_parse(args: argparse.Namespace) -> int:
    input_path = Path(args.input)
    if not input_path.exists():
        print(f"Error: input report not found: {input_path}", file=sys.stderr)
        return 1

    try:
        project = parse_report_file(input_path)
    except (ReportParseError, ValueError) as exc:
        print(f"Parse error: {exc}", file=sys.stderr)
        return 2

    payload = project.model_dump()
    indent = 2 if args.pretty else None
    serialized = json.dumps(payload, indent=indent) + "\n"

    if args.output:
        out_path = Path(args.output)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(serialized, encoding="utf-8")
    else:
        sys.stdout.write(serialized)

    # Summary statistics to stderr when printing JSON to stdout, or stdout when writing file
    unique_tags = sorted(
        {t for p in project.pages for tpl in p.templates for t in tpl.tags}
        | {t for a in project.alarms for t in a.tags}
    )
    tpl_count = sum(len(p.templates) for p in project.pages)
    summary_stream = sys.stdout if args.output else sys.stderr
    print(
        f"Converted '{project.metadata.name}' -> "
        f"{len(project.pages)} pages, {tpl_count} templates, "
        f"{len(project.alarms)} alarms, {len(project.messages)} messages, "
        f"{len(unique_tags)} unique PLC tags.",
        file=summary_stream,
    )
    return 0


def _cmd_validate(args: argparse.Namespace) -> int:
    proj_path = Path(args.project)
    if not proj_path.exists():
        print(f"Error: project file not found: {proj_path}", file=sys.stderr)
        return 1
    try:
        raw = json.loads(proj_path.read_text(encoding="utf-8"))
        project = ProjectSchema.model_validate(raw)
    except Exception as exc:
        print(f"Validation failed: {exc}", file=sys.stderr)
        return 2

    print(
        f"Valid PanelMate project.json (schema {project.schema_version}): "
        f"'{project.metadata.name}' ({len(project.pages)} pages, {len(project.alarms)} alarms)."
    )
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="panelmate-converter",
        description="Convert PanelMate Power Pro Configuration Reports to normalized project.json.",
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_parse = sub.add_parser("parse", help="Parse a PanelMate plain-text report into project.json")
    p_parse.add_argument("input", help="Path to PanelMate Configuration Report (.txt)")
    p_parse.add_argument("-o", "--output", help="Output path for normalized project.json")
    p_parse.add_argument("--pretty", action="store_true", default=True, help="Pretty-print JSON output (default: true)")
    p_parse.add_argument("--compact", dest="pretty", action="store_false", help="Write compact single-line JSON")
    p_parse.set_defaults(func=_cmd_parse)

    p_val = sub.add_parser("validate", help="Validate an existing project.json against the transport-agnostic schema")
    p_val.add_argument("project", help="Path to project.json")
    p_val.set_defaults(func=_cmd_validate)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
