# Spike C: which engine turns a LaTeX formula into pixels

Date: 2026-11-23. Time-boxed spike for section 9 of `initial-research.md`.
Machine: Ubuntu 24.04, x86_64, 12 hardware threads, Rust 1.100.0, cargo-deny 0.22.0, no system TeX.
Another build was running on the machine the whole time (load average 2 to 13), so **all timings
are approximate**.

## 1. Answer

Neither of the two named candidates should be the built-in engine. A third one, found while doing
the spike, is far cheaper to build, ship and start than both, as fast as the faster one, and at
least as correct on this corpus. Its weak point is that it covers KaTeX's command set, which is
smaller than MathJax's:

**Use RaTeX** (`ratex-parser` + `ratex-layout` + `ratex-render`, version 0.1.16, MIT, a pure-Rust
re-implementation of KaTeX; fonts are the KaTeX fonts under the SIL Open Font License 1.1).

| | (a) mitex + typst | (b) mathjax_svg + resvg | (c) RaTeX |
|---|---|---|---|
| Works from crates.io as published | **No** (see 3.1) | Yes | Yes |
| Downloads at build time | No | **Yes: 151 MB V8 library from GitHub** | No |
| JavaScript engine | No | **Yes, V8** | No |
| Stripped release binary | 40.6 MB | 36.7 MB | 6.1 MB |
| Cold start to first formula | about 20 ms | about 157 ms | about 1 ms |
| Warm render | 0.4 to 0.5 ms | 5 to 8 ms | 0.15 to 0.6 ms |
| `cargo deny check licenses` | ok | ok | ok |
| Licence problems cargo-deny cannot see | **two GPL items** (see 6) | none found | none found |

If the choice had to be between the two named candidates only, (a) would win over (b), but only
with a patched copy of mitex and our own copy of its Typst-side definitions. Details and the
reasoning are in section 8.

## 2. What was built and run

Everything lives in the scratch directory `…/scratchpad/spike-c` (not in the repository). One
throwaway Cargo project per candidate, each with its own `target` directory:

| Project | Direct dependencies (exact versions from `Cargo.lock`) |
|---|---|
| `typst/` | `mitex 0.2.4` (crates.io), `typst 0.15.1`, `typst-layout 0.15.1`, `typst-render 0.15.1`, `typst-svg 0.15.1`, `typst-assets 0.15.1`, `tiny-skia 0.12.0`, `mitex-spec 0.2.4`, `serde_json` |
| `typst-patched/` | same, but `mitex` and `mitex-spec` **0.2.7** from a local clone of `github.com/mitex-rs/mitex` at tag `0.2.7` (commit `51f7210`) with a 3-line fix (see 3.1) |
| `mathjax/` | `mathjax_svg 3.2.0` (which pins `v8 139.0.0` and bundles MathJax 3.2.2), `resvg 0.50.0` (`usvg 0.50.0`, `tiny-skia 0.12.0`) |
| `ratex/` | `ratex-parser`, `ratex-layout`, `ratex-types`, `ratex-render` (feature `embed-fonts`), all 0.1.16; `png 0.17` |

Each binary takes the same arguments:

```
<bin> [--em PX] [--fg RRGGBB] [--bg RRGGBB] [--display] [--out F.png] 'TEX'      # one formula
<bin> --em 18 --bg 1e1e1e --corpus corpus.tsv --outdir out/<engine>-18           # whole corpus, one process
<bin> --em 18 --display --bench 300 'TEX'     # 300 warm renders, each a different formula
<bin> --em 18 --display --threads 4 'TEX'     # 4 threads x 20 renders
```

`--em` is the font size in pixels (1 em). Without `--bg` the PNG has a transparent background; text
is light (`e6e6e6` by default). Every program prints the image size and the **baseline offset**
(pixels from the top edge to the text baseline).

Commands used for the measurements:

```
. ~/.cargo/env
time cargo build --release                       # clean build, default release profile
cargo tree --prefix none | sed 's/ (\*)//' | sort -u | wc -l
strip <copy of the binary>; ls -l
cp /home/szymon/src/smarterterm/deny.toml . && cargo deny check licenses
/usr/bin/time -f '%e s, %M KB' <bin> --em 18 --display --out x.png 'TEX'
```

Corpus: the 12 formulas of the task (items 01 to 14; three invalid ones) plus 12 that expose
differences (15 to 26), plus 15 extra environment and command checks and 20 hostile inputs. Rendered
at em 14, 18 and 36. Files: `corpus.tsv`, `extra.tsv`, `hostile/*.tex` in the scratch directory.

## 3. How each candidate is put together

### 3.1 (a) mitex + typst

mitex converts TeX to **Typst source text**, for example
`\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}` becomes `frac(- b  plus.minus  mitexsqrt(b ^(2 ) -  4 a c ),2 a )`.
That text only compiles together with mitex's Typst-side definitions (`specs/prelude.typ`,
`specs/latex/standard.typ`, 50 KB at 0.2.7, Apache-2.0), which are **not in the Rust crate**: they come from
the mitex Typst package and have to be embedded by us. The spike implements `typst::World` over
in-memory files, compiles a 5-line main file per formula with page size `auto`, and rasterises the
page with `typst-render` at 1 px per pt.

What went wrong on the way, in order:

1. **`mitex 0.2.4` from crates.io does not work with `typst 0.15.1`.** crates.io stopped at 0.2.4
   (June 2024, written for Typst 0.11). With the matching 0.2.4 definitions the two formulas tried
   fail with `unknown variable: kai`. The error is raised while loading the definitions, so it
   does not depend on the formula.
2. The 0.2.4 definitions import the Typst package `@preview/xarrow:0.2.0`, which is
   **GPL-3.0-only** (see 6). Upstream removed that import in 0.2.5.
3. With the 0.2.7 definitions (from git, not on crates.io) and the stock 0.2.4 crate, 4 corpus
   formulas still fail, because the converter emits Typst names that no longer exist (`diff`,
   `planck.reduce`, `angle.l`), and a fifth because `\mathscr` is missing. Both come from a
   command table compiled into the crate (`default.rkyv`).
4. That table is stale in upstream too: the file at tag 0.2.7 is **byte-identical** to the one in
   the 0.2.4 crate (same SHA-256). Upstream regenerates it only when a `typst` executable is on
   `PATH` at build time (`mitex-spec-gen/build.rs`), so a build's result depends on what is installed.
5. `mitex::convert_math(tex, Some(spec))` accepts a custom table but **ignores it for the
   conversion** (`converter.rs` passes `DEFAULT_SPEC.clone()` to the writer). Unfixed at upstream
   `HEAD` (`23ab8df`, 2026-10-11).

`typst-patched/` fixes this with a 3-line change to `convert_inner` (use the given table) and by
building the table in-process at start-up from the embedded definitions (what the build script
does through the `typst` command line). With that, 22 of 26 corpus items render. All numbers for
(a) below are for this patched variant.

The definitions also make `\includegraphics{/etc/hostname}` turn into `#image("/etc/hostname")`.
The spike's `World` serves only embedded files, so it fails with "file not found"; a `World` that
reads the disk would open the file. TeX input therefore reaches a general programming language,
and the sandbox is ours to keep.

### 3.2 (b) mathjax_svg + resvg

`mathjax_svg` embeds V8 through the `v8` crate and runs a 1.83 MB minified MathJax 3.2.2 bundle
(`mathjax-full` with `AllPackages`). It returns an SVG string. The spike reads the `viewBox`
(1/1000 em units, y = 0 is the baseline), replaces `currentColor`, and renders with `resvg`.

- The `v8` build script **downloads a prebuilt static library** from
  `https://github.com/denoland/rusty_v8/releases/download/v139.0.0/librusty_v8_release_x86_64-unknown-linux-gnu.a.gz`
  (151 MB unpacked), by running Python, falling back to `curl`. Not from crates.io; an offline or
  packaged build fails unless `RUSTY_V8_ARCHIVE` or `RUSTY_V8_MIRROR` is set.
- `mathjax_svg` keeps one V8 isolate per thread in a `thread_local`, and builds a new MathJax
  document for every call.
- `mathjax_svg 3.2.0` pins `v8 139`; the current `v8` crate is 152.2.0.

### 3.3 (c) RaTeX

`ratex_parser::parser::parse(tex)` gives an AST, `ratex_layout::layout` a box tree,
`to_display_list` a flat list of glyphs, lines and paths with `width`, `height` (above the
baseline) and `depth` (below), all in em. `ratex_render::render_to_png` rasterises that with
`tiny-skia` and `ab_glyph` and returns PNG bytes. The 20 KaTeX fonts (514 KB) are compiled in with
the `embed-fonts` feature. Related crates exist and were not tested: `ratex-cairo`, `ratex-gtk4`
(a GTK4 widget), `ratex-svg`.

crates.io: first release 2026-03-12, last update 2026-11-16, 387 000 downloads of `ratex-layout`.
Young, but active.

## 4. Measurements

| | (a) typst + mitex (patched) | (b) mathjax_svg + resvg | (c) RaTeX |
|---|---|---|---|
| Builds on this machine | yes | yes | yes |
| Clean release build, wall time | 2 min 54 s (2 min 57 s with crates.io mitex) | 40 s, including the download | 21 s |
| Largest single compiler process during the build | 2.0 GB | not measured | not measured |
| Crates in `cargo tree` (normal + build) | 318 | 113 | 72 |
| Packages in `Cargo.lock` | 355 | 121 | 86 |
| Release binary, default profile | 54.0 MB (2 fonts), 62.0 MB (all 17 typst-assets fonts) | 50.4 MB | 7.6 MB |
| Same, stripped | 40.6 MB, 48.6 MB | 36.7 MB | 6.1 MB |
| Fat LTO, 1 codegen unit, `panic=abort`, stripped | 33.5 MB (2 fonts; that build took 6 min 8 s) | not measured | 4.9 MB (build 1 min 21 s) |
| Cold start: process start to first pixmap (10 runs) | 19.5 to 26 ms | 156 to 168 ms | 0.9 to 1.6 ms |
| of which engine start-up | 18 to 25 ms (fonts, definitions, command table) | about 150 ms (V8 + MathJax bundle), **again on every new thread** | none measurable |
| Warm render, median of 300 different formulas | 0.40 ms (quadratic), 0.48 ms (matrix), 0.52 ms (matrix at em 36) | 5.1 ms, 7.6 ms, 7.7 ms | 0.14 ms, 0.27 ms, 0.58 ms (includes PNG encoding) |
| Same formula again | 0.09 ms (memoised by `comemo`) | no cache | no cache |
| Resident memory after 1 render | 25 MB | 44 MB | 6.2 MB |
| Resident memory after 2000 different renders | 80 MB (cache grows; `comemo::evict` not called) | **522 MB** | 6.7 MB |
| Fonts | must be supplied by us; `typst-assets` has 17 (9.7 MB); the spike's small set is New CM Math (1.31 MB) + Libertinus Serif Regular (0.34 MB) | glyph outlines are path data inside the JS bundle; no font files | 20 KaTeX TrueType files, 514 KB, compiled in |
| Needs a system font | no | only for non-ASCII `\text` (and then it did not work, see 5) | only for characters outside the KaTeX fonts |
| Downloads | none | 151 MB at build time | none |
| Run-time network or file access | none (our `World` decides) | none seen | reads system font files for fallback glyphs |

`Cargo.lock` counts include platform-specific packages that are not built on Linux.

Rendered sizes agree closely. Formula 02 at em 18 is 127x42 (typst), 131x43 (MathJax), 129x43
(RaTeX, with 1 px padding), with the baseline at 29.4 to 29.6 px from the top in all three.

## 5. Results per formula

"ok" means it renders and I judged it correct by eye at em 18 and 36. Images are in `spike-c/`.

| # | Formula | (a) typst + mitex (patched) | (b) MathJax | (c) RaTeX |
|---|---|---|---|---|
| 01 | `E = mc^2` (inline) | ok | ok | ok |
| 02 | quadratic formula | ok | ok | ok |
| 03 | Gaussian integral | ok | ok | ok |
| 04 | sum of squares | ok | ok | ok |
| 05 | `pmatrix` inverse | ok, columns closer together than in LaTeX | ok | ok |
| 06 | Maxwell, `\mathbf`, `\partial` | ok | ok | ok |
| 07 | `\lim` of `\frac{\sin x}{x}` | ok | ok | ok |
| 08 | `cases` | **wrong**: no gap between the two columns, the second row reads "−xx < 0" | ok | ok |
| 09 | `\mathbb`, `\forall`, `\exists` (inline) | ok | ok | ok |
| 10 | `\underbrace`, `\overbrace`, `\hat` | ok | ok | ok |
| 11 | `align*`, two equations | ok | ok | ok |
| 12 | invalid: `\frac{a}{b` | **no error**, draws a/b | error `Missing close brace` | error `ParseError at position 10: Unexpected end of input in a macro argument` |
| 13 | invalid: `\undefinedcommand{x} + 1` | error `unknown command: \undefinedcommand` | **no error**, prints the command name in red | error `ParseError at position 0: Undefined control sequence: \undefinedcommand` |
| 14 | invalid: `\begin{pmatrix} … \end{bmatrix}` | **no error**, draws (a b) | error `\begin{pmatrix} ended with \end{bmatrix}` | error `Mismatch: \begin{pmatrix} matched by \end{bmatrix}` |
| 15 | `\text`, `\mathcal`, `\mathfrak`, `\mathscr`, `\mathsf`, `\mathtt`, `\mathrm` | ok, except `\mathsf` comes out italic | ok | ok |
| 16 | `\xrightarrow`, `\overrightarrow`, `\binom`, `\left\langle … \middle\| … \right\rangle` | ok | ok | ok |
| 17 | `\newcommand{\R}{\mathbb{R}}` then `\R` | ok | ok | **error**: `\R` is predefined, "use \renewcommand". `\newcommand{\RR}` and `\def\sq#1{…}` work |
| 18 | `\color`, `\boxed`, `\operatorname`, `\tfrac`, `\dfrac`, `\substack` | **wrong**: the `\boxed` frame is drawn black, invisible on a dark background | ok | ok |
| 19 | `bmatrix`, `vmatrix`, `array` with `c\|c` and `\hline` | **wrong**: `\hline` missing | **wrong through resvg**: the array's rules are almost invisible, their stroke width comes from a CSS class that is not in the SVG | ok |
| 20 | Greek, literal `β`, `\text{zażółć gęślą jaźń}` | ok | **wrong**: every non-ASCII letter of the text is dropped (emitted as SVG `<text>`; still dropped with system fonts loaded) | **wrong**: ł, ę, ą dropped. Complete, in mixed fonts, with `RATEX_UNICODE_FONT=…/DejaVuSans.ttf` |
| 21 | `\sqrt[3]`, `\overline`, `\vec`, `\dot`, `\ddot`, `\tilde`, `\bar`, `\widehat` | ok | ok | ok |
| 22 | `\cancel`, `\bm`, `\boldsymbol`, `\ce{H2O}` | **fails**: `unknown command: \ce` (the other three work alone) | `\bm` unknown, printed in red; the rest ok | ok, all four |
| 23 | `\prod`, `\oint`, `\left\{`, `\Bigl(`, `\lfloor`, `\\|v\\|` | ok, extra space inside the norm bars | ok | ok |
| 24 | `\hbar`, `\ell`, `\aleph`, relations, dots | ok | ok | ok |
| 25 | sum, fraction and integral in inline style | ok | ok | ok |
| 26 | Schrödinger equation | ok, but the `+` before `V` has no space around it | ok | ok |

Counts over the 23 valid items: (a) 22 render, of which 3 wrongly (08, 18, 19) and 4 with small
flaws (05, 15, 23, 26); (b) 23 render, 2 wrongly (19, 20), 1 with an unknown command (22);
(c) 22 render, 1 wrongly (20), 1 rejected (17).

With the unpatched crates.io `mitex 0.2.4`: none with its own definitions (see 3.1); 17 of 23
with the 0.2.7 definitions.

Extra checks (`extra.tsv`, em 18):

- `gather*` and `\varinjlim`: unknown to mitex 0.2.7 (`gather*` was added upstream after the tag).
- `\textcolor{#ff8800}{x}`: mitex ignores hexadecimal colours.
- `\tag{1}`: MathJax returns an SVG with zero width (it lays tags out with percentage widths), so
  the image is empty. RaTeX puts "(1)" directly after the formula.
- `align` and `equation` without a star: RaTeX adds equation numbers "(1)", "(2)" as LaTeX does;
  the other two do not.
- `\underset{x}{\min}`: RaTeX omits the thin space before it.
- CJK text and a colour emoji inside a formula: RaTeX draws both from system fonts; the other two
  drop them with the font sets used here.

### Quality of the pixels

- Baseline: all three report it correctly. In `spike-c/baseline-zoom.png` the red line at the
  reported offset runs under the bodies of a, x and through the descenders of g, y, p, at em 14
  and em 18, for every engine.
- Glyph shapes: all three are Computer Modern. Typst with New CM Math Regular has the thinnest
  strokes and reads faintest on a dark background at 18 px; MathJax is the crispest; RaTeX is close
  to MathJax.
- Fraction bars and radicals: correct everywhere; the bar is thinnest (grey rather than white) in
  Typst at 18 px.
- Matrix delimiters and braces: correct everywhere; RaTeX's `cases` brace is the heaviest.
- Legibility at 18 px: all three are readable, including second-level subscripts such as the
  exponent in `e^{-x^2}`.
- Row fit: with 18 px rows, em 14 puts plain inline formulas in one row (`E = mc^2` is 12 to 14 px
  tall, formula 09 is 13 to 15 px). An inline formula with `\tfrac` or `\sum` is 17 to 19 px. The
  quadratic formula at em 14 is 33 to 34 px, two rows.

Sample images (dark background `1e1e1e`, text `e6e6e6`):

- `spike-c/typst-18.png`, `spike-c/mathjax-18.png`, `spike-c/ratex-18.png`: corpus items 01 to
  11 at em 18, two per row in corpus order.
- `spike-c/compare-36.png`: items 05, 08 and 10 at em 36, one block per engine.
- `spike-c/differences-18.png`: items 18, 19, 20 and 22 per engine (22 is missing for typst
  because it fails).
- `spike-c/baseline-zoom.png`: the baseline check, enlarged four times.

![compare at 36 px](spike-c/compare-36.png)

![differences at 18 px](spike-c/differences-18.png)

## 6. Licences

`cargo deny check licenses` with the repository's `deny.toml`, copied unchanged into each project:

| Project | Result | Rejected licences |
|---|---|---|
| `typst/` (crates.io mitex) | `licenses ok` | none |
| `typst-patched/` | `licenses ok` | none |
| `mathjax/` | `licenses ok` | none |
| `ratex/` | `licenses ok` | none |

No package in any of the four `cargo metadata` outputs mentions GPL, AGPL, LGPL or MPL in its
licence field, not even as one alternative of an `OR`.
The only output is `license-not-encountered` warnings for allow-list entries that the tree does
not use.

**cargo-deny only reads crate manifests. Three things it cannot see matter here:**

1. **`@preview/xarrow:0.2.0`, GPL-3.0-only** (Typst package, checked in its `typst.toml` and
   `LICENSE`). The Typst-side definitions of mitex 0.2.4 import it for `\xrightarrow`. Embedding
   those definitions means embedding xarrow. **Copyleft: rules that combination out.** The 0.2.7
   definitions do not import it. The spike never embedded it (it served a 1-line stand-in of its own).
2. **`NewCM10-Regular.otf`, GPL-3.0-or-later with Font Exception and Distribution Exception**
   (stated in the `NOTICE` file of `typst-assets 0.15.1`). The `fonts` feature of `typst-assets`
   compiles all 17 fonts into the binary, this one included; the crate itself declares Apache-2.0.
   **Copyleft: do not enable `typst-assets/fonts`.** Bundle chosen font files instead.
3. Fonts in general, none of them on the code allow-list, none of them copyleft in the GPL sense:

| Font | Used by | Licence | Copyleft? |
|---|---|---|---|
| New Computer Modern Math (and the other NewCM files except NewCM10-Regular) | (a) | GUST Font License 1.0, which is LPPL 1.3c plus a non-binding request to rename modified fonts | No GPL-style copyleft; modified versions must be marked as such. Needs an explicit decision |
| Libertinus Serif | (a), fallback | SIL OFL 1.1 | No. The font must stay under OFL and cannot be sold alone; bundling with software is allowed |
| DejaVu Sans Mono | (a), only with all fonts | Bitstream Vera licence | No |
| MathJax TeX glyphs, as path data inside the MathJax bundle | (b) | the bundle is Apache-2.0; the MathJax TeX font files are OFL 1.1 according to their name table and Debian's copyright file. Which of the two governs the path data is **(unverified)** | No |
| KaTeX fonts (`ratex-katex-fonts`, crate declared MIT) | (c) | SIL OFL 1.1 (`fonts/FONT_NOTICE.txt`, `OFL.txt` in the crate) | No |

Other bundled material: mitex's Typst definitions are Apache-2.0 (keep the notice). The `v8`
crate is MIT; V8 itself is BSD-3-Clause and carries third-party notices that would have to ship
with the binary **(not checked in this spike)**. MathJax is Apache-2.0.

For the dependency table in `initial-research.md`: `ratex-*` 0.1.16 MIT; KaTeX fonts OFL-1.1.

## 7. Errors, hostile input, threads

How errors surface:

- (a) `mitex::convert_math` returns `Result<String, String>` with a message and no position. Typst
  returns diagnostics (message, hints, span); the spans refer to the generated Typst text, not to
  the user's TeX **(unverified, only messages were printed)**. The parser is lenient: unbalanced
  braces and mismatched environments are accepted silently.
- (b) `mathjax_svg::Error::V8ExceptionThrown(message)` with MathJax's message, no position.
  Unknown commands are not errors.
- (c) `ratex_parser::error::ParseError { message, loc }` with a source position for most errors;
  layout and render errors are strings.

Hostile inputs, each in a fresh process with a 10 s limit:

| Input | (a) | (b) | (c) |
|---|---|---|---|
| `\def\a{\a\a}\a` | error `unknown command: \a` | error, substitution limit | error `Too many expansions` |
| 5000 nested braces | ok, 142 ms | error `Maximum call stack size exceeded` | error `Recursion limit exceeded` |
| `\rule{100000em}{100000em}` | error, unknown command | **process abort** in the spike: it asked for a 12 960 GB pixmap; no size limit of its own | error `PNG pixel limit exceeded` (limit 16 777 216 pixels) |
| `\hspace{1000000em} x` | **produces an 18 000 010 x 8 px image** (576 MB of pixels); 2.8 s, mostly PNG encoding | same width, 4.4 s | error, pixel limit |
| `\includegraphics{/etc/hostname}` | becomes `#image(…)`; blocked only by our `World` | no error, the command name is printed in red | error, undefined |
| `\text{#while true {}}`, `\text{#read("…")}` | `#` is escaped, no injection in these cases | error | drawn as text |
| 2500-term sum (20 kB) | 380 ms, 147 019 px wide | 2.2 s, 141 039 px wide | 240 ms, 138 956 px wide |
| 300 nested `\sqrt`, 200 nested `\frac` | error (Typst parsing depth) / ok | error / ok, 807x1646 px | error, recursion limit |

No engine hung. Whatever is chosen, the terminal must cap the pixel size itself; RaTeX is the only
one with a cap built in, and it is high.

Threads:

- (a) `typst::World` requires `Send + Sync`; one engine behind an `Arc` rendered from 4 threads
  (80 renders, serialised by a lock around the single main-file slot) in 37 ms. Rendering off the
  UI thread works.
- (b) Works off the UI thread, but each thread that renders gets its own V8 isolate and pays the
  start-up again: 165 to 184 ms for the first render on each of 4 new threads. One dedicated
  worker thread is the only sensible arrangement.
- (c) `parse`, `layout` and `render_to_png` are plain functions with no engine object. 4 threads x
  20 renders in parallel took 3.8 ms in total. `DisplayList` and `ParseError` are `Send + Sync`
  (checked by a compile-time assertion). Font data is cached in process-wide locks.

Other things noticed:

- RaTeX prints to stderr when it resolves a system fallback font
  (`[ratex-unicode-font] found via builtin path: …`).
- `mitex-spec-gen`'s build script runs a `typst` executable if one is on `PATH`.
- Node exists on this machine (`/home/linuxbrew/.linuxbrew/bin/node`); no build used it.

## 8. Recommendation and reasoning

**Built-in engine: RaTeX 0.1.16** (`ratex-parser`, `ratex-layout`, `ratex-render` with
`embed-fonts`). **Keep system LaTeX as the opt-in back end** for what KaTeX's command set does not
cover, as section 9.2 of the research already proposes.

Why not (b) `mathjax_svg` + `resvg`:

- It makes the terminal embed V8 and fetch a 151 MB binary from GitHub at build time. That alone
  breaks offline and distribution builds and adds 37 MB to the binary.
- 157 ms before the first formula and 5 to 8 ms per formula after it; memory reached 522 MB after
  2000 formulas.
- Its SVG is written for a browser: array rules need MathJax's CSS, `\tag` needs percentage
  widths, non-ASCII text needs `<text>` and a font mapping. Each is fixable, each is our work.
- Its strength is real: the best TeX fidelity and the widest coverage of the three.

Why not (a) mitex + typst:

- It does not work as published. It needs a patched mitex (git, not crates.io, so a new `allow-git`
  entry or vendored source), our own copy of the Typst definitions, and a command table built at
  start-up. Every Typst upgrade can break the definitions again, as 0.11 to 0.15 did.
- Two GPL items sit on the obvious path (xarrow, `typst-assets/fonts`), invisible to cargo-deny.
- 318 crates, a 3-minute build and 40 MB for a formula renderer.
- Output is good but has more layout mistakes on this corpus than the others (`cases`, `\boxed`,
  `\hline`, spacing), and it accepts invalid TeX without complaint.
- TeX input is translated into a programming language and evaluated.
- Its strength: once Typst is in the binary it could also typeset Markdown documents. That is a
  different decision from formulas and should be taken on its own.

Why RaTeX:

- 72 crates, 21 s to build, 6 MB, 1 ms cold, well under 1 ms warm, 6 MB of memory.
- MIT code, OFL fonts, nothing fetched, no JavaScript, no system dependency.
- 10 of the 11 valid formulas of the task's own list are correct in all three engines (typst
  gets `cases` wrong). Over the whole corpus RaTeX has the fewest wrong renderings (1, against 2
  and 3), and its errors carry positions.
- Limits against runaway input are built in.
- It returns `height` and `depth` directly, which is exactly the baseline offset the terminal needs.

What to accept or work around with RaTeX:

- It is 8 months old and at 0.1.x. Pin the exact version; keep the engine behind one small
  function (section 9) so it can be replaced.
- It implements KaTeX's command set, not LaTeX: `\R` and similar names are predefined, starred and
  unstarred environments are numbered as in LaTeX, some spacing details differ.
- Non-ASCII letters in `\text` are taken from a system font and dropped when that font lacks them.
  Set the fallback font explicitly to the terminal's own font (the `RATEX_UNICODE_FONT` variable
  works today; an API for it is **(unverified)**).
- `render_to_png` returns PNG bytes, not pixels. Decoding takes 0.026 ms for a 129x43 image, so
  this is an inconvenience, not a cost. Painting the public `DisplayList` ourselves, or using
  `ratex-cairo`, would avoid the round trip **(unverified)**.
- The stderr message on font fallback should be reported upstream.
- OFL fonts compiled into the binary: this needs Szymon's explicit yes, since OFL is not on the
  allow-list (the research doc already assumes OFL is acceptable for Cascadia Code).

Not evaluated, seen on crates.io during the spike: `katex-rs 0.3.0` (MIT, another Rust KaTeX),
`mathjax-svg-rs 0.4.0` (MIT, MathJax on QuickJS-ng instead of V8), `latex-rust 3.0.3`,
`mathtex 0.2.0`, `tylax 0.3.8` (Apache-2.0, TeX to Typst). `tex2typst-rs 0.4.1` is
GPL-3.0-or-later and is ruled out.

## 9. Sketch of the call from the terminal

A headless crate (no GTK), called from a worker thread. This is a sketch with parts left out,
not compiled as written; the RaTeX calls in it are the ones the `ratex/` spike makes.

```rust
pub struct MathRequest<'a> {
    pub tex: &'a str,          // without the surrounding $…$ or \[…\]
    pub display: bool,         // false: inline style, sits on the text baseline
    pub cell_height_px: u32,   // one terminal row, e.g. 18
    pub scale: f32,            // device pixel ratio (1.0, 2.0, …)
    pub fg: [u8; 3],           // default text colour of the cell
}

pub struct MathImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,         // straight alpha, transparent background, width*height*4
    pub baseline: f32,         // px from the top edge to the text baseline
}

pub enum MathError {
    Parse { message: String, offset: Option<usize> },
    TooLarge { width: u32, height: u32 },
    Render(String),
}

pub fn render_math(req: &MathRequest) -> Result<MathImage, MathError> {
    // 0.78 of the row height: at 18 px rows this gives em 14, which keeps plain inline
    // formulas (12 to 15 px tall in the spike) inside one row.
    let em = (req.cell_height_px as f32 * 0.78).round();
    let ast = ratex_parser::parser::parse(req.tex).map_err(/* message + loc */)?;
    let opts = LayoutOptions::default()
        .with_style(if req.display { MathStyle::Display } else { MathStyle::Text })
        .with_color(Color::rgb(r, g, b));
    let lbox = ratex_layout::layout(&ast, &opts);
    ratex_layout::validate_layout(&lbox).map_err(|e| MathError::Render(e.to_string()))?;
    let dl = ratex_layout::to_display_list(&lbox);

    // Our own cap, well below RaTeX's 16.7 M pixels: e.g. 200 columns x 50 rows.
    let (w, h) = (dl.width as f32 * em, (dl.height + dl.depth) as f32 * em);
    if w > MAX_W || h > MAX_H { return Err(MathError::TooLarge { .. }); }

    let png = ratex_render::render_to_png(&dl, &RenderOptions {
        font_size: em,
        padding: PAD,                       // 1.0 in the spike
        background_color: Color::new(0.0, 0.0, 0.0, 0.0),
        font_dir: String::new(),            // fonts are embedded
        device_pixel_ratio: req.scale,
    }).map_err(MathError::Render)?;
    let (width, height, rgba) = decode_png(&png);   // `png` crate, EXPAND transformation
    Ok(MathImage { width, height, rgba, baseline: (PAD + dl.height as f32 * em) * req.scale })
}
```

Placement, done by the caller, with the same machinery as inline images:

- Inline: put the image so that `image.baseline` lands on the row's text baseline, that is
  `y = row_top + font_ascent_px - image.baseline`. If the image then sticks out above or below
  the row, give the block `ceil` of the needed height in rows and keep the baseline on the last
  row that holds text.
- Display: `rows = ceil(height / cell_height)`, `cols = ceil(width / cell_width)`, centred
  vertically in its rows.
- Cache by `(tex, display, em, scale, fg)`. A theme change that alters `fg` invalidates the cache.
- On `MathError`, show the TeX source as plain text and keep the message for a tooltip.

## 10. Not done, or not verified

- Peak build memory for (b) and (c); LTO size for (b).
- Which licence governs MathJax's glyph path data (see 6).
- `ratex-cairo`, `ratex-gtk4`, `ratex-svg` were not built. Whether RaTeX has an API to set the
  fallback font, or to paint into a caller's buffer, was not checked beyond what
  `ratex-render` exports (`render_to_png`, `RenderOptions`).
- RaTeX's coverage was tested on 41 formulas, not against KaTeX's full function list.
- `typst-svg` was added as a dependency but the SVG path was not used; `typst-render` was enough.
- Why MathJax's `<text>` elements stay invisible even with system fonts loaded (probably the
  generic `serif` family mapping in `fontdb`) was not investigated.
- No fuzzing beyond the 20 hostile inputs; no test under memory pressure.
- Timings were taken under load from an unrelated build and should be read as orders of magnitude.
