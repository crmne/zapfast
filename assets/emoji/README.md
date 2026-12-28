# Emoji search keywords

`keywords-en.tsv` and `keywords-ar.tsv` hold the English and Arabic search
keywords of each emoji for the picker: the emoji without its U+FE0F selectors,
a tab, and the keywords in lower case separated by ` | `. They are derived
from the annotations of Unicode CLDR 49 (<https://cldr.unicode.org>) by
`scripts/update-emoji-keywords.py`, which leaves out the skin tone variants
(and English names, which the `emojis` crate already carries). Do not edit them
by hand.

CLDR is distributed under the Unicode License, version 3; the full text is in
`THIRD-PARTY-NOTICES.md` at the repository root. These files remain under that
license. The rest of ZapFast is MIT-licensed.
