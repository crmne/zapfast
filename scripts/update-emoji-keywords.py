#!/usr/bin/env python3
"""Regenerate the emoji picker's search keywords from Unicode CLDR.

Downloads the English and Arabic annotations of a CLDR release (the argument,
a tag of github.com/unicode-org/cldr) and writes assets/emoji/keywords-<lang>.tsv:
one emoji per line without its U+FE0F selectors, a tab, and its keywords in
lower case separated by " | ". Skin tone variants are left out (and English
names too, since the emojis crate already has them).
"""
from pathlib import Path
import sys
import urllib.request
import xml.etree.ElementTree as ET


ROOT = Path(__file__).resolve().parents[1]
OUT_DIR = ROOT / 'assets/emoji'
URL = 'https://raw.githubusercontent.com/unicode-org/cldr/{}/common/{}/{}.xml'
SKIN_TONES = range(0x1F3FB, 0x1F400)
LANGS = ('en', 'ar')


def annotations(release, part, lang):
    with urllib.request.urlopen(URL.format(release, part, lang)) as response:
        return ET.parse(response).getroot().iter('annotation')


def generate(release, lang):
    if lang == 'en':
        lines = []
        for part in ('annotations', 'annotationsDerived'):
            for node in annotations(release, part, lang):
                emoji = node.get('cp', '').replace('\ufe0f', '')
                # The tts entry is the name, which the emojis crate already has.
                if (
                    not node.text
                    or node.get('type') == 'tts'
                    or any(ord(c) in SKIN_TONES for c in emoji)
                ):
                    continue
                lines.append(f'{emoji}\t{node.text.lower()}\n')
        (OUT_DIR / f'keywords-{lang}.tsv').write_text(''.join(lines), encoding='utf-8')
        return

    # For non-English locales, keep the localized name (tts) alongside keywords,
    # since the emojis crate only carries English names.
    entries = {}
    for part in ('annotations', 'annotationsDerived'):
        for node in annotations(release, part, lang):
            emoji = node.get('cp', '').replace('\ufe0f', '')
            if not node.text or any(ord(c) in SKIN_TONES for c in emoji):
                continue
            bucket = entries.setdefault(emoji, [])
            for kw in node.text.split(' | '):
                kw = kw.strip().lower()
                if kw and kw not in bucket:
                    bucket.append(kw)
    lines = [f'{emoji}\t{" | ".join(kws)}\n' for emoji, kws in entries.items()]
    (OUT_DIR / f'keywords-{lang}.tsv').write_text(''.join(lines), encoding='utf-8')


def main():
    release = sys.argv[1] if len(sys.argv) > 1 else 'release-49'
    for lang in LANGS:
        generate(release, lang)


if __name__ == '__main__':
    main()
