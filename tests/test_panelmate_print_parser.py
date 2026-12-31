"""Tests for real PanelMate Power Pro Configuration Report print-to-file parser.

Uses strictly synthetic/anonymized report fixtures (no real plant data).
"""

from __future__ import annotations

from converter.panelmate_report_parser import (
    color_index_to_hex,
    is_panelmate_print_report,
    normalize_panelmate_expression,
)
from converter.parser import parse_report_text

SYNTHETIC_REPORT = """\
                                                                                  Configuration Information
   Configuration
   Configuration Information
   Configuration Name: DEMO_HMI.PPS
   Company Name: Cutler-Hammer
   Startup Page: 0

   Default PLC Name: PLC1

   Directory of Selected Configuration Pages
    Page     Protection                   Page Title                Allow   intenance    Maintenance
      0 None                Demo Main Menu                          No       No        None
      1 None                Demo Process Screen                     No       No        None

   Flexible Page Layout
   Page# e Status Banne Alarm Table    Cancel Key   efault Buttons
       0 No             No             No             No

   Message Library
   essagestinatio Font   regroun ckgroun                          Message Text
     #                    Color   Color
      10 Screen  Normal        7       4 System E-Stop Active
      11 Screen  Normal        7       2 System Ready

                                                                                     0 - Demo Main Menu
   Template Data
   Variable-Sized Control Button Template(s)

   Visual Order:
               X 
                 O
                 6rigin: Y
                         2 
                          4O
                           8rigin: X
                                   2 
                                    3S
                                     9ize: 12Y
                                             0 Size: 50
   Refresh Affected Graphics Online? No
   Lens Color: 18
   Control Type: Page ChaE
                         nx
                          ge
                           pression: 1


   Visual OrderX
               : 
                 1
                 O4
                  rigin: Y
                         1 
                          77
                           Origin: 2
                                   X8
                                     S
                                     1ize: 87Y Size: 45
   Refresh Affected Graphics Online? No
   Lens Color: 2
   Control Type: Normaly O
                         Rp
                          ee
                           fn
                            er
                             ,e
                              M
                               nc
                                om
                                 e:
                                  e 
                                   n[
                                    tS
                                     a,
                                      ry
                                       B10/3]


   Static Graphic Data
   Rectangle Element(s)
    sual X    Y   ize  ize Pen  Pen  ill
   rder igin igin X    Y   idth olor olor
      1    0    0  640  464    1    7  112

   Text Element(s)
    sual X    Y   resh Affect ble Cond        Visibility          Font   regroun ckgroun      Text
   rder igin iginphics Onlin sibility        Expression                  Color   Color
      4  265  256 No          No                                  Normal        1      18 PROCESS SCREEN
      5   20   40 No          Yes      [B20/1]                    Normal        2       7 READY STATUS

                                                                                     1 - Demo Process Screen
   Template Data
   Variable-Sized Display Template(s)

   Visual Order:
               X 
                 O
                 2rigin: Y
                         1 
                          2Origin: X
                                   1 
                                    0S
                                     2ize: 40Y
                                             0 Size: 16
   Message Expression: [N7:10]+10

   Variable-Sized Readout Template(s)

   Visual OrderX
               : 
                 5
                 Or
                  3igin: 2
                         Y2
                           O
                           8rigin: X
                                   2 
                                    1S
                                     7ize: 48Y Size: 16Font: Normal
   Foreground Color: 1   Background Color: 7 Text Direction: Horizontal
   Decimal Places: 1
   Value Expression: [N7:20]/100
   Control Definitions
   ontrol         Control Label           regroun ckgroun               PLC Bit Reference
     #                                     Color   Color
       1 INC OFFSET                             7      18 [PLC1,B10:1/0]
"""


def test_detect_and_parse_synthetic_panelmate_print_report() -> None:
    assert is_panelmate_print_report(SYNTHETIC_REPORT)
    project = parse_report_text(SYNTHETIC_REPORT)

    assert project.metadata.name == "DEMO_HMI.PPS"
    assert project.metadata.default_page_id == "page_0"
    assert project.messages["10"] == "System E-Stop Active"
    assert project.message_styles["10"]["bg"] == color_index_to_hex(4)
    assert len(project.pages) == 2

    p0 = project.pages[0]
    assert p0.layout_mode == "pixel"
    assert p0.canvas_width == 640 and p0.canvas_height == 464
    assert p0.background_color == "#081b4d"

    # Page 0 has 2 control buttons + 1 conditional-visibility text indicator
    btns = [t for t in p0.templates if t.type == "control_button"]
    assert len(btns) == 2
    assert btns[0].x == 248 and btns[0].y == 239 and btns[0].w == 120 and btns[0].h == 50
    assert btns[0].action is not None
    assert btns[0].action.type == "GOTO_PAGE"
    assert btns[0].action.target_page == "page_1"
    assert btns[0].name == "PROCESS SCREEN"

    assert btns[1].action is not None
    assert btns[1].action.type == "MOMENTARY"
    assert btns[1].action.address == "S.B10/3"

    vtxts = [t for t in p0.templates if t.options.get("visibility_text")]
    assert len(vtxts) == 1
    assert vtxts[0].tags == ["B20/1"]

    # Page 1 has 1 display template + 1 readout template
    p1 = project.pages[1]
    disps = [t for t in p1.templates if t.options.get("message_display")]
    assert len(disps) == 1
    assert disps[0].value_expression == "N7:10+10"
    assert disps[0].tags == ["N7:10"]

    ros = [t for t in p1.templates if t.type == "readout"]
    assert len(ros) == 1
    assert ros[0].value_expression == "N7:20 / 100"
    assert "N7:20" in ros[0].tags
    assert "B10:1/0" in ros[0].tags  # Default PLC1 prefix stripped!
    assert len(ros[0].options["controls"]) == 1


def test_normalize_panelmate_expression_division_and_plc_alias() -> None:
    assert normalize_panelmate_expression("[N7:24]/100", "PLC1") == "N7:24 / 100"
    assert normalize_panelmate_expression("[PLC1,B10/7]", "PLC1") == "B10/7"
    assert normalize_panelmate_expression("[S,B20/6]", "PLC1") == "S.B20/6"
    assert normalize_panelmate_expression("[N7;1]", "PLC1") == "N7:1"
    assert normalize_panelmate_expression("[F8:16", "PLC1") == "F8:16"


def test_parse_indicator_controls_bar_calibration_target_word_and_nav_codes() -> None:
    report = """\
                                                                                  Configuration Information
   Configuration Name: DEMO_FULL.PPS
   Default PLC Name: PLC1
   Directory of Selected Configuration Pages
      1 None                Demo Controls                           No       No        None

                                                                                     1 - Demo Controls
   Template Data
   Indicator Template(s)

   Visual Order: 1  X Origin: 10  Y Origin: 20  X Size: 97  Y Size: 97
   Device Name: DEMO¬¬GUIDE
   Control Definitions
   ontrol         Control Label           regroun ckgroun               PLC Bit Reference
     #                                     Color   Color
       1 DEMO¬¬JOG OUT                          0       3 [AUX,B20/1]
       2 DEMO¬¬JOG IN                           0       3 [AUX,B20/2]

   Bar Template(s)

   Visual Order: 2  X Origin: 200  Y Origin: 20  X Size: 97  Y Size: 209  Font: Normal  Units: PSI
   Minimum Calibration: -15.0000  Maximum Calibration: 30.0000
   Device Name: TANK¬¬PRESSURE
   Value 1 Expression: [F8:1]

   Variable-Sized Readout Template(s)

   Visual Order: 3  X Origin: 10  Y Origin: 250  X Size: 60  Y Size: 24
   Decimal Places: 2
   Value Expression: [F8:10]
   Control Definitions
        Input Value Expression: [?]
        Target Word Address: [F8:11]

   Variable-Sized Control Button Template(s)

   Visual Order: 4  X Origin: 540  Y Origin: 420  X Size: 45  Y Size: 40
   Lens Color: 18
   Control Type: Page Change  Expression: [N7:1]

   Visual Order: 5  X Origin: 590  Y Origin: 420  X Size: 45  Y Size: 40
   Lens Color: 18
   Control Type: Page Change  Expression: 101
"""
    project = parse_report_text(report)
    p1 = project.pages[0]

    ind = next(t for t in p1.templates if t.type == "indicator")
    assert ind.name == "DEMO\nGUIDE"
    assert len(ind.options["controls"]) == 2
    assert ind.options["controls"][0]["label"] == "DEMO\nJOG OUT"
    assert "AUX.B20/1" in ind.tags

    bar = next(t for t in p1.templates if t.type == "bargraph")
    assert bar.name == "TANK\nPRESSURE"
    assert bar.options["min"] == -15.0
    assert bar.options["max"] == 30.0
    assert bar.options["units"] == "PSI"
    assert bar.options["orientation"] == "vertical"

    ro = next(t for t in p1.templates if t.type == "readout")
    assert ro.options["editable"] is True
    assert ro.options["write_address"] == "F8:11"
    assert "F8:11" in ro.tags

    btns = [t for t in p1.templates if t.type == "control_button"]
    assert btns[0].action is not None and btns[0].action.target_page == "__PREV_PAGE__"
    assert btns[1].action is not None and btns[1].action.target_page == "__OFFLINE__"


def test_split_leading_plc_address_and_message_addresses_extraction() -> None:
    import pytest
    from converter.panelmate_report_parser import split_leading_plc_address
    from converter.schema import ProjectSchema

    assert split_leading_plc_address("B353/223 Station 1 Disable Relay Not Reset") == (
        "B353/223",
        "Station 1 Disable Relay Not Reset",
    )
    assert split_leading_plc_address("b3:0/7 - Emergency Stop Active") == (
        "B3:0/7",
        "Emergency Stop Active",
    )
    assert split_leading_plc_address("I:012/4: Safety Gate Open") == (
        "I:012/4",
        "Safety Gate Open",
    )
    assert split_leading_plc_address("BOT.T4:0.DN Timeout Fault") == (
        "BOT.T4:0.DN",
        "Timeout Fault",
    )
    assert split_leading_plc_address("Modes Alarm Master E-Stop") == (
        None,
        "Modes Alarm Master E-Stop",
    )
    assert split_leading_plc_address("NO/1 Valve Fault") == (None, "NO/1 Valve Fault")
    assert split_leading_plc_address("IN: Auto Mode") == (None, "IN: Auto Mode")
    assert split_leading_plc_address("ON/OFF Switch") == (None, "ON/OFF Switch")
    assert split_leading_plc_address("B3:0/7") == (None, "B3:0/7")

    report = """\
                                                                                  Configuration Information
   Configuration Name: ALARM_ADDR.PPS
   Message Library
      10 Screen  Normal        7       4 B353/223 Station 1 Disable Relay
      11 Screen  Normal        7       4 Modes Alarm Master E-Stop
   Template Data
"""
    proj = parse_report_text(report)
    assert proj.messages["10"] == "Station 1 Disable Relay"
    assert proj.message_addresses["10"] == "B353/223"
    assert proj.messages["11"] == "Modes Alarm Master E-Stop"
    assert "11" not in proj.message_addresses

    # Transport-agnostic validator rejects raw IP addresses in message_addresses
    with pytest.raises(ValueError):
        ProjectSchema(message_addresses={"10": "192.168.1.10/bp/3"})


