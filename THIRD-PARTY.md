# Third-party material

## Fonts, embedded in the manager window

All three are licensed under the SIL Open Font License 1.1. Texts: `crates/ui/web/fonts/OFL-*.txt`.

| Font | Copyright |
|---|---|
| Barlow Condensed | 2017 The Barlow Project Authors (https://github.com/jpt/barlow) |
| Archivo | 2020 The Archivo Project Authors (https://github.com/Omnibus-Type/Archivo) |
| Azeret Mono | 2021 The Azeret Project Authors (https://github.com/displaay/azeret) |

The files are the upstream fonts converted to WOFF2 without other changes.

## Libraries

Rust crates (see `Cargo.lock`) keep their own licences. At run time the worker loads the system `libmpv` (GPL/LGPL, depending on how your distribution built it) with `dlopen`; it is not bundled.
