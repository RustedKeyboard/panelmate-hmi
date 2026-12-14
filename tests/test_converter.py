"""Tests for the build-time PanelMate Power Pro Configuration Report converter."""

from __future__ import annotations

import json
from pathlib import Path

import pytest
from pydantic import ValidationError

from converter.cli import main as cli_main
from converter.parser import parse_report_file
from converter.schema import ProjectSchema

ROOT_DIR = Path(__file__).resolve().parent.parent
SAMPLE_REPORT = ROOT_DIR / "converter" / "samples" / "sample_panelmate_report.txt"


def test_parse_sample_report_is_transport_agnostic():
    project = parse_report_file(SAMPLE_REPORT)
    assert project.metadata.name == "Line 4 Mixing & Conveyor Control"
    assert len(project.pages) == 4
    assert len(project.alarms) == 6
    assert len(project.messages) == 15

    # Ensure every template type is represented
    tpl_types = {tpl.type for page in project.pages for tpl in page.templates}
    assert tpl_types == {"alarm_banner", "indicator", "readout", "bargraph", "control_button"}

    # Ensure every write action type is represented
    action_types = {
        tpl.action.type
        for page in project.pages
        for tpl in page.templates
        if tpl.action is not None
    }
    assert action_types == {"SET", "RESET", "MOMENTARY", "TOGGLE", "GOTO_PAGE"}

    # Verify [PLC1] prefixes from the raw text report were completely stripped
    dumped = json.dumps(project.model_dump())
    assert "[PLC1]" not in dumped
    assert "opc.tcp://" not in dumped


def test_cli_parse_and_validate_roundtrip(tmp_path: Path):
    out_file = tmp_path / "converted_project.json"
    rc_parse = cli_main(["parse", str(SAMPLE_REPORT), "-o", str(out_file), "--pretty"])
    assert rc_parse == 0
    assert out_file.exists()

    rc_val = cli_main(["validate", str(out_file)])
    assert rc_val == 0


def test_schema_rejects_transport_specific_addresses():
    with pytest.raises(ValidationError):
        ProjectSchema.model_validate(
            {
                "pages": [
                    {
                        "id": "page_1",
                        "title": "Bad Page",
                        "templates": [
                            {
                                "id": "bad_tpl",
                                "type": "readout",
                                "name": "Bad Tag",
                                "x": 0,
                                "y": 0,
                                "w": 2,
                                "h": 2,
                                "tags": ["[TopicName]N7:10"],
                            }
                        ],
                    }
                ]
            }
        )
