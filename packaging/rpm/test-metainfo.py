#!/usr/bin/env python3
"""Check RPM AppStream metadata against the canonical Flatpak metadata."""

from pathlib import Path
import sys
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[2]
RPM_METADATA = ROOT / "packaging/rpm/me.paolino.zapfast.metainfo.xml"
FLATPAK_METADATA = ROOT / "packaging/flatpak/rocks.zapfast.ZapFast.metainfo.xml"
RPM_SPEC = ROOT / "packaging/rpm/zapfast.spec"
METADATA_PATH = "%{_datadir}/metainfo/me.paolino.zapfast.metainfo.xml"


def fail(message: str) -> None:
    print(f"metainfo check failed: {message}", file=sys.stderr)
    raise SystemExit(1)


rpm_root = ET.parse(RPM_METADATA).getroot()
flatpak_root = ET.parse(FLATPAK_METADATA).getroot()

if rpm_root.findtext("id") != "me.paolino.zapfast":
    fail("RPM component id must be me.paolino.zapfast")
launchable = rpm_root.find("launchable")
if launchable is None or launchable.get("type") != "desktop-id" or launchable.text != "zapfast.desktop":
    fail("RPM launchable must be desktop-id zapfast.desktop")

def shared_content(root: ET.Element) -> bytes:
    copy = ET.fromstring(ET.tostring(root))
    for tag in ("id", "launchable"):
        for element in copy.findall(tag):
            copy.remove(element)
    return ET.tostring(copy, encoding="utf-8")


if shared_content(rpm_root) != shared_content(flatpak_root):
    fail("RPM metadata content differs from the Flatpak canonical metadata")

spec = RPM_SPEC.read_text(encoding="utf-8")
install_line = f"install -Dm644 packaging/rpm/me.paolino.zapfast.metainfo.xml %{{buildroot}}{METADATA_PATH}"
if install_line not in spec:
    fail("RPM spec does not install metadata at the expected path")
if f"\n{METADATA_PATH}\n" not in spec:
    fail("RPM %files does not own the installed metadata path")

print("RPM AppStream metadata matches Flatpak content and spec install/%files paths.")
