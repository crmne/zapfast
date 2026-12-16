# Media memory audit (Phase 14)

Lifecycle inventory and measured transient peaks for every media
allocation class, plus the two fixes kept this phase. All
measurements are release-mode with generated synthetic assets;
GPU-side texture memory is estimated from dimensions (no GPU
utilization tooling on this host: `intel_gpu_top` missing,
debugfs denied), and labelled as estimates where so.

## Lifecycle map

```
compressed file (archive/download cache, auto-download ≤64 MiB)
  → bytes read              bounded_image loader / animation / wallpaper::decode
  → decoded bitmap          image crate, Limits::reserve(total_bytes) vs bound
      ├─ cover path: scratch full bitmap → area-averaged scaled() → ColorImage
      └─ plain path:  DynamicImage → [NEW: resize to texture_side if opaque]
                      → RGBA buffer → ColorImage (Vec<Color32> copy)
                      → fitted() only for alpha-carrying pictures (premultiplied)
  → GPU texture             egui texture manager (one upload per URI)
  → cache                   image_cache LRU-by-budget (48 MiB decoded pixels)
                          animation: ≤450 resident frame textures, 20 s idle evict
                          wallpaper: one-entry generation cache
  → eviction                forget_image / release_all on background trim
```

Ownership: `bounded_image` decoders run on a small worker pool and
hand `ColorImage` to egui; the byte buffer is freed after upload
endorsed by `reduce_texture_memory` (`src/theme.rs` install).
`animation` holds `TextureHandle`s per scope (poster-only while
paused, full frames only while playing). Video holds exactly one
texture per player, updated in place. Avatars/stickers/photos all
funnel through the same URI loaders, so `image_cache` accounting
(URI → byte cost, scaled variants included) covers them uniformly.

## Budgets in force (existing, verified in source)

| Cache | Bound | Location |
|---|---|---|
| Still-image decoded pixels (off-screen) | 48 MiB LRU sweep; unsized counts BUDGET/96 | `src/image_cache.rs:15` |
| Thumbnail decode allocation | 64 MiB, side ≤4096 | `src/bounded_image.rs:61` |
| Photo decode allocation | 512 MiB, side ≤30,000 | `src/bounded_image.rs:70` |
| Animation frames | ≤150 frames/animation, ≤320 px wide, ≤450 resident textures global, 2 decoders, 20 s idle eviction (source ≤4096 side / 64 MiB) | `src/animation.rs:18` |
| Wallpaper | stored copy ≤2560 side (scaled at import), one texture cached by generation | `src/wallpaper.rs:16`, `import`/`decode` |
| Video preview | one texture, ≤720 side inline / ≤1920 expanded, updated in place | `src/video.rs:24` |
| Audio samples | mono 48 kHz retained; duration cap 3600 s (see fix below) | `src/audio.rs` `decode_file`, `src/voice.rs:20` |
| Emoji | bundled 11 MiB font file; pictures drawn on worker thread into egui's atlas, growing with glyphs actually used | `src/emoji.rs`, `assets/fonts/NotoColorEmoji.ttf` |

Duplicates identified: (1) the plain decode path held decoded
bitmap + RGBA buffer + `ColorImage` copy + `fit()` byte copy +
scaled buffer simultaneously (measured below); (2) audio decoding
held compressed bytes + interleaved samples + mono copy + resample
copy. Both are fixed in this phase; no other duplicate-buffer
path was found (cover path reuses a scratch buffer; video/audio
streaming decoders are thread-fed; wallpaper decode is bounded by
the import-scaled stored file).

## Measured: large-photo decode transient (kept fix)

Fixture: generated 6000×4000 JPEG, 531,943 bytes compressed,
decoded via the production `decode_bounded(PHOTO, None, 4096)`
path (release, ignored measurement test sampling RSS every 2 ms):

| | Peak sampled RSS Δ | Elapsed | Output |
|---|---|---|---|
| Before | 600,904 − 17,380 ≈ **583 MB** | 677 ms | 4096×2731 |
| After hoist | 378,940 − 17,268 ≈ **362 MB** | 563 ms | 4096×2731 (identical) |
| Retained after decode | 63,616 KB RSS total | — | one 44.8 MB texture (GPU-side estimate: 4096×2731×4 B) |

**−38 % peak, −17 % time.** The hoist resizes the opaque
`DynamicImage` to the texture side *before* RGBA/`ColorImage`
conversion; alpha-carrying pictures keep the old premultiplied
`fit()` route (a first cut that resized straight-alpha first
bled transparent-edge colours and failed
`a_scaled_picture_keeps_the_colour_of_its_transparent_edges` —
caught by the existing test, fixed by the alpha gate).

Remaining peak is dominated by the unavoidable full decode in
the pinned `image` 0.25.10 (72 MB RGB at 24 MP) plus resize and
one `ColorImage` copy, amplified by allocator arenas.
Decoder-level JPEG scaling (DCT 1/2/4/8) was probed and
**rejected**: `image` 0.25.10 has no `scale` API anywhere in its
source (grep-verified); using zune-jpeg directly would add a
dependency and bypass the limits/orientation handling for a
user-initiated, worker-thread decode. Documented, not done.

## Measured: long-audio decode transient (kept fix)

Fixture: generated 300 s stereo 48 kHz WAV (57.6 MB), decoded via
`decode_file` (release, sampled peak RSS): retained mono samples
are 14.4M × 4 B = 57.6 MB by design (Player needs random access
for seek/speed/waveform).

| | Peak sampled RSS Δ | Retained after | Elapsed |
|---|---|---|---|
| Before | **226,672 KB** | 57,552 KB delta | 315 ms |
| After | **57,460 KB** | 57,524 KB delta | 300 ms |

**−70 % peak**, retained identical. Fix: sniff OGG magic from 4
bytes instead of reading the whole file; downmix out of the rodio
decoder frame-by-frame with the duration budget enforced during
collection (over-long files are refused without allocating past
it); skip the resample copy when already mono 48 kHz. The old
path held compressed bytes + interleaved (115 MB) + mono (58 MB)
+ resample copy (58 MB) at once; the theoretical worst case at
the 3600 s cap was ~2 GB transient for a 1 h stereo file.

## Media stress at application level

Release demo tour (media-heavy synthetic chat: photos, voice,
video notes, stickers), sampled live: RSS 185 MB → peak
203,280 KB, private-dirty 73,884 → 89,048 KB over 43 s — caches
filling toward their budgets, bounded (image budget 48 MiB
decoded + animation textures GPU-side). Hundreds-of-avatars /
500-thumbnail fixtures were not separately built: avatar and
thumbnail rendering share the same bounded loaders and budgets
measured above, and the tour + unit fixtures (pixel bombs,
oversized headers) cover the rejection paths. This gap is
recorded honestly rather than filled with invented numbers.

## Rejected / not pursued

- **Decoder-level JPEG scaling**: API absent in pinned image
  0.25.10 (see above).
- **Lowering animation resident cap (450)**: no measured harm in
  any fixture; tour peak is bounded well below theoretical worst
  case. Changing it risks visible re-decode stalls for no
  demonstrated benefit.
- **Allocator trimming (`malloc_trim`)**: speculative; allocator
  retention was measured and is reuse, not leak (flat across
  30 minimize cycles in Phase 13).
- **Streaming audio playback redesign**: would cap retained
  samples too, but Player's seek/speed/waveform need random
  access; the transient fix above captures most of the peak
  without restructuring. Revisit only with a long-audio usage
  profile to justify it.

## Verification

`cargo test --locked --lib bounded_image` (19 passed incl.
transparent-edge regression), `audio::` (73 passed), full suite
in the companion background report. Measurements are reproducible
via the ignored tests `measure_decode_large_jpeg` (needs
`DECODE_JPG=…`) and `measure_decode_long_wav` (needs
`DECODE_WAV=…`) with generated fixtures.
