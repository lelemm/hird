# egui text fallbacks

Hack, already linked by egui, covers arrows, box drawing and mathematical symbols. The
two additional subsets provide dingbats and common monochrome emoji. Together they add
408,784 bytes of font data. Neither requires an installed system font.

- [Noto Sans Symbols 2](https://github.com/google/fonts/tree/7b6724ac7ececc713e9ba93af309f7520c9a80a3/ofl/notosanssymbols2), [license](LICENSE-NotoSansSymbols2.txt). Subset with FontTools 4.61.1, `--no-hinting --unicodes=U+2700-27BF`.
- [Noto Emoji](https://github.com/google/fonts/tree/b979dba422e445492b0eb9951ac52ee0b4d648c3/ofl/notoemoji), [license](LICENSE-NotoEmoji.txt). Instantiate at `wght=400` with FontTools 4.61.1, then subset without hinting to the following ranges.

```text
U+200D,U+20E3,U+23E9-23FA,U+2600-27BF,U+2B00-2BFF,U+FE0E-FE0F,
U+1F170-1F19A,U+1F300-1F321,U+1F381-1F3C6,U+1F440-1F4FF,
U+1F500-1F53D,U+1F550-1F567,U+1F5A5-1F5A8,U+1F5B1-1F5B2,
U+1F5C2-1F5C4,U+1F5D2-1F5D3,U+1F5DC-1F5DE,U+1F5E8-1F5EF,
U+1F600-1F64F,U+1F680-1F6A8,U+1F6D1,U+1F6E0,U+1F7E0-1F7EB,
U+1F900-1F92F,U+1F9D0,U+1F9E0-1F9EA,U+1FA84,U+1FAE0-1FAE8,U+1FAF0-1FAF8
```
