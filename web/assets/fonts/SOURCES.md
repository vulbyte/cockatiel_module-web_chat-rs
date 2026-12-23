# Vendored Font Sources

All fonts are vendored for offline OBS overlay use. No CDN/Google Fonts URLs
are referenced at runtime. Paths below are relative to `web/assets/fonts/`.

## Submodules

| Family | Source | License | Files used |
| --- | --- | --- | --- |
| Geist | `git submodule` https://github.com/vercel/geist-font (`geist/`) | SIL OFL 1.1 (`geist/OFL.txt`) | `geist/packages/next/dist/fonts/geist-sans/Geist-{Regular,Bold,Black}.woff2` |
| Inter | `git submodule` https://github.com/rsms/inter (`inter/`) | SIL OFL 1.1 (`inter/LICENSE.txt`) | `inter/docs/font-files/Inter-{Regular,Bold,Black}.woff2` |
| JetBrains Mono | `git submodule` https://github.com/JetBrains/JetBrainsMono (`jetbrains-mono/`) | SIL OFL 1.1 (`jetbrains-mono/OFL.txt`) | `jetbrains-mono/fonts/webfonts/JetBrainsMono-{Regular,Bold}.woff2` |
| Orbitron | `git submodule` https://github.com/theleagueof/orbitron (`orbitron/`) | SIL OFL 1.1 (`orbitron/Open Font License.markdown`) | `orbitron/webfonts/orbitron-{medium,bold,black}-webfont.ttf` |
| Cormorant | `git submodule` https://github.com/CatharsisFonts/Cormorant (`cormorant/`) | SIL OFL 1.1 (`cormorant/OFL.txt`) | `cormorant/fonts/webfonts/Cormorant-{Regular,Bold}.woff2` |
| Archivo Black | `git submodule` https://github.com/Omnibus-Type/Archivo (`archivo/`) | SIL OFL 1.1 (`archivo/OFL.txt`) | `archivo/fonts/webfonts/Archivo-Black.woff2` |
| Nunito | `git submodule` https://github.com/googlefonts/nunito (`nunito/`) | SIL OFL 1.1 (`nunito/OFL.txt`) | `nunito/fonts/variable/Nunito[wght].ttf`, `nunito/fonts/variable/Nunito-Italic[wght].ttf` |

## Bundled (Google Fonts, `google/fonts` main branch)

| Family | Source path | License | Files used |
| --- | --- | --- | --- |
| IBM Plex Mono | `ofl/ibmplexmono/` (compiled woff2 from IBM/plex) | SIL OFL 1.1 (`bundled/ibmplexmono/LICENSE.txt`) | `bundled/ibmplexmono/IBMPlexMono-{Regular,Bold}.woff2` |
| Cinzel | `ofl/cinzel/` | SIL OFL 1.1 (`bundled/cinzel/OFL.txt`) | `Cinzel[wght].ttf` |
| EB Garamond | `ofl/ebgaramond/` | SIL OFL 1.1 (`bundled/ebgaramond/OFL.txt`) | `EBGaramond[wght].ttf`, `EBGaramond-Italic[wght].ttf` |
| IM Fell English | `ofl/imfellenglish/` | SIL OFL 1.1 (`bundled/imfellenglish/OFL.txt`) | `IMFeENrm28P.ttf`, `IMFeENit28P.ttf` |
| Bebas Neue | `ofl/bebasneue/` | SIL OFL 1.1 (`bundled/bebasneue/OFL.txt`) | `BebasNeue-Regular.ttf` |
| Anton | `ofl/anton/` | SIL OFL 1.1 (`bundled/anton/OFL.txt`) | `Anton-Regular.ttf` |
| Bangers | `ofl/bangers/` | SIL OFL 1.1 (`bundled/bangers/OFL.txt`) | `Bangers-Regular.ttf` |
| Comic Neue | `ofl/comicneue/` | SIL OFL 1.1 (`bundled/comicneue/OFL.txt`) | `ComicNeue-{Regular,Bold,Italic,BoldItalic}.ttf` |
| Patrick Hand | `ofl/patrickhand/` | SIL OFL 1.1 (`bundled/patrickhand/OFL.txt`) | `PatrickHand-Regular.ttf` |
| Caveat | `ofl/caveat/` | SIL OFL 1.1 (`bundled/caveat/OFL.txt`) | `Caveat[wght].ttf` |
| Press Start 2P | `ofl/pressstart2p/` | SIL OFL 1.1 (`bundled/pressstart2p/OFL.txt`) | `PressStart2P-Regular.ttf` |
| VT323 | `ofl/vt323/` | SIL OFL 1.1 (`bundled/vt323/OFL.txt`) | `VT323-Regular.ttf` |
| Monoton | `ofl/monoton/` | SIL OFL 1.1 (`bundled/monoton/OFL.txt`) | `Monoton-Regular.ttf` |
| Bungee | `ofl/bungee/` | SIL OFL 1.1 (`bundled/bungee/OFL.txt`) | `Bungee-Regular.ttf` |
| Special Elite | `apache/specialelite/` | Apache License 2.0 (`bundled/specialelite/LICENSE.txt`) | `SpecialElite-Regular.ttf` |
| Share Tech Mono | `ofl/sharetechmono/` | SIL OFL 1.1 (`bundled/sharetechmono/OFL.txt`) | `ShareTechMono-Regular.ttf` |

## Notes

- **IBM Plex Mono**: the full `IBM/plex` repo is ~1.6 GB of sources/multi-format
  builds. Only the two compiled woff2 faces the overlay uses are bundled, so the
  family ships offline without forcing every clone to fetch the entire repo.
- **EB Garamond**: the upstream repo `georgd/EB-Garamond` ships only source
  files (SFD/UFO), not compiled fonts, so the family is bundled from Google
  Fonts instead.
- **Bungee**: the candidate repo
  `https://github.com/davidjonathancarter/bungee` no longer exists (404), so
  the family is bundled from Google Fonts.
