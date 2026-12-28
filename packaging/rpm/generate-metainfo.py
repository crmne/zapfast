#!/usr/bin/env python3
"""Derive RPM/DEB AppStream metadata from the canonical Flatpak metadata."""

import argparse
from pathlib import Path
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "packaging/flatpak/rocks.zapfast.ZapFast.metainfo.xml"
DEFAULT_OUTPUT = ROOT / "packaging/rpm/rocks.zapfast.ZapFast.metainfo.xml"


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    args = parser.parse_args()

    tree = ET.parse(SOURCE)
    launchable = tree.getroot().find("launchable")
    if launchable is None or launchable.get("type") != "desktop-id":
        raise SystemExit("canonical AppStream metadata has no desktop-id launchable")
    launchable.text = "zapfast.desktop"
    args.output.parent.mkdir(parents=True, exist_ok=True)
    tree.write(args.output, encoding="utf-8", xml_declaration=True)


if __name__ == "__main__":
    main()
