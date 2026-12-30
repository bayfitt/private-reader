# Third-party data and asset notices

## Shabbat 2a transliteration source

When the selected Hebrew edition is `Wikisource Talmud Bavli`, the PWA uses a
SHA-256-pinned `William Davidson Edition - Vocalized Aramaic` copy only to
derive transliteration for Shabbat 2a. It accepts that companion only after
each selected Hebrew row has the exact same ordered consonant-word sequence;
otherwise reading and printing fail closed. The selected Wikisource Hebrew
remains the displayed source. The vocalized edition is fetched from the
Reader backend and is not bundled in this source tree. Sefaria describes the
underlying edition as the Koren Noé Talmud, credits Dicta for vocalization and
Sefaria for digitization, and labels it CC BY-NC: [Shabbat 2a source and
license information](https://www.sefaria.org/Shabbat.2a?lang=bi&vhe=hebrew%7CWilliam_Davidson_Edition_-_Vocalized_Aramaic&with=About).
Print pages that use it include that attribution and a source link in the
bottom footer.

## CIE 1931 colour-matching functions

The `CIE_MATCHING_FUNCTIONS` data array in `app.js` is a compact, 32-bit
floating-point representation of the CIE 1931 standard colorimetric observer's
2° colour-matching functions from 360 nm through 830 nm. The source dataset is
the official CIE data table:

- CIE 2019, *Colour-matching functions of CIE 1931 standard colorimetric
  observer*, International Commission on Illumination (CIE), Vienna, Austria.
- DOI: [10.25039/CIE.DS.xvudnb9b](https://doi.org/10.25039/CIE.DS.xvudnb9b)
- Dataset page: [CIE 1931 colour-matching functions, 2 degree
  observer](https://www.cie.co.at/datatable/cie-1931-colour-matching-functions-2-degree-observer)
- Source CSV SHA-256:
  `fa663e3535a7e0763a745993a1f0a192eb0275ac46ad2d1befd7626841e713c1`
- License: [Creative Commons Attribution-ShareAlike 4.0
  International](https://creativecommons.org/licenses/by-sa/4.0/)

The embedded values match the official table after conversion to 32-bit
floating point. This data remains under CC BY-SA 4.0; the PWA's MIT OR
Apache-2.0 license applies to the surrounding original application code, not
to the CIE dataset.

## Bundled Reader fonts

The font files under `fonts/` are third-party assets. Their copyright metadata,
upstream sources, and license terms are recorded in [FONT-LICENSES.txt](./FONT-LICENSES.txt).

## Transliteration WASM

The compiled `transliteration.wasm` includes the MIT-licensed vendored
`sefaria-transliteration` crate and its bundled `havarotjs` syllabification
dependency. Preserve the upstream attributions and MIT notices in
`vendor/sefaria-transliteration/THIRD_PARTY_NOTICES.md` and
`vendor/sefaria-transliteration/LICENSE-havarotjs.txt`. The wrapper source has
its own MIT OR Apache-2.0 license; it does not replace those upstream notices.

## Android launcher icon

`icons/reader-native.png` is copied from the Android app's `ic_launcher.png`.
It remains under the Android project's original license and is not relicensed
by the PWA's MIT OR Apache-2.0 license.
