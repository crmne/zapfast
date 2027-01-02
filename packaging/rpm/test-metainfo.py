#!/usr/bin/env python3
"""Check generated AppStream metadata and all packaging routes."""

from pathlib import Path
import sys
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[2]
RPM_METADATA = ROOT / "packaging/rpm/rocks.zapfast.ZapFast.metainfo.xml"
FLATPAK_METADATA = ROOT / "packaging/flatpak/rocks.zapfast.ZapFast.metainfo.xml"
RPM_SPEC = ROOT / "packaging/rpm/zapfast.spec"
NATIVE_PACKAGES = ROOT / "native-packages.yaml"
RELEASE_WORKFLOW = ROOT / ".github/workflows/release.yml"
METADATA_PATH = "%{_datadir}/metainfo/rocks.zapfast.ZapFast.metainfo.xml"


def fail(message: str) -> None:
    print(f"metainfo check failed: {message}", file=sys.stderr)
    raise SystemExit(1)


rpm_root = ET.parse(RPM_METADATA).getroot()
flatpak_root = ET.parse(FLATPAK_METADATA).getroot()

if rpm_root.findtext("id") != "rocks.zapfast.ZapFast":
    fail("generated component id must remain rocks.zapfast.ZapFast")
launchable = rpm_root.find("launchable")
if launchable is None or launchable.get("type") != "desktop-id" or launchable.text != "zapfast.desktop":
    fail("generated launchable must be desktop-id zapfast.desktop")

def normalized(root: ET.Element) -> bytes:
    copy = ET.fromstring(ET.tostring(root))
    launch = copy.find("launchable")
    if launch is not None:
        launch.text = "LAUNCHABLE_TEXT"
    return ET.tostring(copy, encoding="utf-8")


if normalized(rpm_root) != normalized(flatpak_root):
    fail("generated metadata differs from Flatpak canonical source beyond launchable text")

spec = RPM_SPEC.read_text(encoding="utf-8")
if "python3 packaging/rpm/generate-metainfo.py --output packaging/rpm/rocks.zapfast.ZapFast.metainfo.xml" not in spec:
    fail("RPM spec does not generate metadata from the canonical source")
if "BuildRequires:  python3" not in spec:
    fail("RPM spec does not declare the metadata generator runtime")
install_line = f"install -Dm644 packaging/rpm/rocks.zapfast.ZapFast.metainfo.xml %{{buildroot}}{METADATA_PATH}"
if install_line not in spec or f"\n{METADATA_PATH}\n" not in spec:
    fail("RPM spec does not install and own the generated metadata")

native = NATIVE_PACKAGES.read_text(encoding="utf-8")
if "@PAYLOAD@/zapfast-v@VERSION@-@TARGET@/packaging/rpm/rocks.zapfast.ZapFast.metainfo.xml" not in native:
    fail("native-packages does not map the generated metadata from the release payload")
if '"/usr/share/metainfo/rocks.zapfast.ZapFast.metainfo.xml"' not in native:
    fail("native-packages does not install metadata at the shared AppStream path")

release = RELEASE_WORKFLOW.read_text(encoding="utf-8")
if 'python3 packaging/rpm/generate-metainfo.py --output "dist/$name/packaging/rpm/rocks.zapfast.ZapFast.metainfo.xml"' not in release:
    fail("Linux release tar payload does not generate the metadata")

print("Generated AppStream metadata matches canonical content and RPM/DEB/RPM-spec/release routes.")
