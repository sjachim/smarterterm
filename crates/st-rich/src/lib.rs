//! Rich content for smarterterm, rendered without a display.
//!
//! A terminal shows text; this crate turns the things text cannot show into something it can.
//! A LaTeX formula becomes pixels the terminal can place like an inline image, through
//! [`render_math`]. A Markdown document becomes text with escape sequences, laid out for a
//! terminal of a given width, through [`render_markdown`]; its formulas go through `render_math`.
//! Nothing here knows about GTK or about the rest of smarterterm, so it can run on a worker
//! thread and be tested without a display.
//!
//! [`inline_image`] and [`tty`] hold what the command-line programs `stex` and `stmd` share:
//! the escape sequence for an inline image, and asking the terminal for its cell size.
//!
//! # Formulas
//!
//! The engine is RaTeX, a Rust re-implementation of KaTeX, with the KaTeX fonts compiled in
//! (`docs/research/spike-c-latex-engines.md` has the comparison that led to it). It understands
//! KaTeX's command set, which is smaller than LaTeX's: `\R` and similar names are predefined and
//! cannot be defined again with `\newcommand`, and there are no packages to load.
//!
//! ## Characters the bundled fonts do not have
//!
//! The KaTeX fonts hold Latin letters, Greek, the mathematical symbols and the accents TeX has
//! commands for. An accented letter typed directly is taken apart into letter and accent, so
//! `ż ó ć ś ź ń é ü ñ å č ő` come out of the bundled fonts, the same on every machine.
//!
//! Any other character (the Polish `ł`, `ę`, `ą`, Cyrillic, CJK, emoji) is not in them. For
//! those, RaTeX 0.1.16 looks in **one font file of the machine it runs on**, chosen once per
//! process:
//!
//! 1. the file named by the environment variable `RATEX_UNICODE_FONT` (a path, or `path#index`
//!    or `path#Family Name` for a font collection), if it is set and readable;
//! 2. otherwise `/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc`, if it exists;
//! 3. otherwise a sans-serif font suggested for the system's locale.
//!
//! Emoji are taken from Noto Color Emoji when it is installed. A character that the chosen font
//! lacks is **left out without an error**: its space stays empty. On Ubuntu 24.04 with Noto Sans
//! CJK installed, `\text{zażółć gęślą jaźń}` comes out with `ł`, `ę` and `ą` missing, because
//! that font does not have them. With
//! `RATEX_UNICODE_FONT=/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf` all of it is drawn.
//!
//! RaTeX has no function to choose that font: `ratex-render` exports `render_to_png` and
//! `RenderOptions` only, and the font is found and cached inside `ratex-unicode-font`.
//! (`ratex_layout::layout_with_fallback_metrics` lets a caller supply the measurements of such
//! characters, but not their shapes.) This crate does not set the variable, because changing the
//! environment of a process is not for a library to do. So, for these characters only:
//!
//! - a program that wants them sets `RATEX_UNICODE_FONT` before its first formula, or the user
//!   does in the shell;
//! - they are drawn in that font's own style on a guessed width, so the spacing around them is
//!   uneven;
//! - the picture depends on the machine's fonts and on the environment;
//! - RaTeX prints one line on standard error when it picks the font
//!   (`[ratex-unicode-font] found via builtin path: …`).

pub mod inline_image;
pub mod markdown;
pub mod sparkline;
pub mod tty;

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};

pub use markdown::{MarkdownOptions, MarkdownTheme, Styling, contains_math, render_markdown};

use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_render::{RenderOptions, render_to_png};
use ratex_types::color::Color;
use ratex_types::math_style::MathStyle;

/// Longest TeX source [`render_math`] accepts, in bytes. A formula that fills a terminal window
/// is a few hundred bytes; this leaves room for a long `align` and still bounds the work a
/// hostile program can ask for by printing a formula.
pub const MAX_TEX_BYTES: usize = 16 * 1024;

/// Font sizes outside this range (pixels per em) are refused: below it nothing is legible,
/// above it a single letter is larger than a screen.
pub const FONT_SIZE_RANGE: std::ops::RangeInclusive<f32> = 4.0..=512.0;

/// Transparent margin around the formula, in pixels, so that anti-aliased edges are not cut.
const PADDING: f32 = 1.0;

/// RaTeX refuses to allocate a larger canvas than this, whatever the caller allows.
const ENGINE_PIXEL_LIMIT: u64 = 16 * 1024 * 1024;

/// How the message of a [`MathError::Render`] starts when the engine panicked.
const ENGINE_PANIC: &str = "the formula engine failed unexpectedly";

/// How a formula is to be drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct MathOptions {
    /// Font size: the height of 1 em in pixels. For a formula inside a line of text, about 0.78
    /// of the row height keeps plain formulas within one row. Must be within [`FONT_SIZE_RANGE`].
    pub font_size: f32,
    /// Colour of the formula as red, green, blue; `\color` in the TeX overrides it for a part.
    pub color: [u8; 3],
    /// `true` for display style (a formula on its own line: large operators, limits above and
    /// below), `false` for inline style (compact, for a formula inside a line of text).
    pub display: bool,
    /// The widest image allowed, in pixels. A formula that needs more is an error; it is never
    /// scaled down or cut. Whatever is set here and in `max_height`, the engine itself stops
    /// at 16,777,216 pixels in all.
    pub max_width: u32,
    /// The tallest image allowed, in pixels.
    pub max_height: u32,
}

impl Default for MathOptions {
    /// An inline formula for an 18-pixel text row, in light grey for a dark background, at most
    /// 4096 x 2048 pixels (32 MB of pixels in the worst case).
    fn default() -> Self {
        Self { font_size: 14.0, color: [0xe6, 0xe6, 0xe6], display: false, max_width: 4096, max_height: 2048 }
    }
}

/// A formula as pixels.
#[derive(Clone, PartialEq)]
pub struct RenderedMath {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, row by row from the top: red, green, blue, alpha, 8 bits
    /// each. Alpha is straight (not premultiplied) and the background is fully transparent.
    /// There is one transparent pixel of margin on every side.
    pub rgba: Vec<u8>,
    /// Distance in pixels from the top edge down to the formula's baseline, never outside the
    /// image. Put this on the baseline of the surrounding text and the formula sits in the line
    /// like a word.
    pub baseline: f32,
}

impl fmt::Debug for RenderedMath {
    /// The size and the baseline only: the pixels would bury the message of a failed assertion.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RenderedMath({}x{}, baseline {})", self.width, self.height, self.baseline)
    }
}

/// Why a formula was not rendered. `Display` gives a sentence that can be shown to the user.
#[derive(Debug, Clone, PartialEq)]
pub enum MathError {
    /// The source is empty or only white space.
    Empty,
    /// The source is longer than [`MAX_TEX_BYTES`].
    InputTooLong { bytes: usize, max: usize },
    /// The TeX is wrong: what is wrong, and the byte offset into the source where the engine
    /// noticed it, when it knows.
    Parse { message: String, offset: Option<usize> },
    /// The formula needs a larger image than the options allow. `width` and `height` are what it
    /// would have needed (`u32::MAX` when it is beyond that).
    TooLarge { width: u32, height: u32, max_width: u32, max_height: u32 },
    /// An option has a value that cannot be used.
    InvalidOptions(String),
    /// The engine understood the TeX and still could not draw it.
    Render(String),
}

impl fmt::Display for MathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "the formula is empty"),
            Self::InputTooLong { bytes, max } => {
                write!(f, "the formula is {bytes} bytes long; the limit is {max}")
            }
            Self::Parse { message, offset: Some(offset) } => write!(f, "TeX error at position {offset}: {message}"),
            Self::Parse { message, offset: None } => write!(f, "TeX error: {message}"),
            Self::TooLarge { width, height, max_width, max_height } => {
                write!(f, "the formula would be {width}x{height} pixels; the limit is {max_width}x{max_height}")
            }
            Self::InvalidOptions(message) => write!(f, "{message}"),
            Self::Render(message) => write!(f, "the formula could not be drawn: {message}"),
        }
    }
}

impl std::error::Error for MathError {}

/// Turn a TeX formula (without the surrounding `$…$` or `\[…\]`) into pixels.
///
/// Safe to call with text from an untrusted program: the source length, the nesting depth, the
/// number of macro expansions and the image size are all bounded, a failure is an error and not
/// a panic, and the TeX cannot name a file to read (`\input` and `\includegraphics` do not
/// exist). The same input gives the same pixels; the one exception is a character the bundled
/// fonts lack, see the crate documentation.
///
/// It can be called from any thread, and from several at once.
pub fn render_math(tex: &str, options: &MathOptions) -> Result<RenderedMath, MathError> {
    if !FONT_SIZE_RANGE.contains(&options.font_size) {
        return Err(MathError::InvalidOptions(format!(
            "the font size must be between {} and {} pixels, not {}",
            FONT_SIZE_RANGE.start(),
            FONT_SIZE_RANGE.end(),
            options.font_size
        )));
    }
    if tex.len() > MAX_TEX_BYTES {
        return Err(MathError::InputTooLong { bytes: tex.len(), max: MAX_TEX_BYTES });
    }
    if tex.trim().is_empty() {
        return Err(MathError::Empty);
    }
    guarded(|| render_unguarded(tex, options))
}

/// Run the engine and turn a panic inside it into an error. RaTeX is young and the text may come
/// from anywhere: should the engine panic on some input, it must not take the terminal down with
/// it. (This cannot help in a build with `panic = "abort"`.)
fn guarded<T>(engine: impl FnOnce() -> Result<T, MathError>) -> Result<T, MathError> {
    match catch_unwind(AssertUnwindSafe(engine)) {
        Ok(result) => result,
        Err(panic) => {
            let detail = panic
                .downcast_ref::<&str>()
                .map(|text| text.to_string())
                .or_else(|| panic.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "no details".into());
            Err(MathError::Render(format!("{ENGINE_PANIC} ({detail})")))
        }
    }
}

fn render_unguarded(tex: &str, options: &MathOptions) -> Result<RenderedMath, MathError> {
    let ast = ratex_parser::parser::parse(tex)
        .map_err(|error| MathError::Parse { message: error.message, offset: error.loc.map(|loc| loc.start) })?;

    // RaTeX turns a colour back into bytes by cutting off the fraction, so aim at the middle of
    // each byte's interval: 230/255 would otherwise be free to come back as 229.
    let [red, green, blue] = options.color.map(|byte| ((f32::from(byte) + 0.5) / 255.0).min(1.0));
    let style = if options.display { MathStyle::Display } else { MathStyle::Text };
    let layout_options = LayoutOptions::default().with_style(style).with_color(Color::rgb(red, green, blue));
    let boxes = layout(&ast, &layout_options);
    validate_layout(&boxes).map_err(MathError::Render)?;
    let list = to_display_list(&boxes);

    // Check the size before any pixel is allocated: `\hspace{1000000em}` is 20 bytes of TeX.
    let em = f64::from(options.font_size);
    let (Some(width), Some(height)) = (padded_pixels(list.width * em), padded_pixels((list.height + list.depth) * em))
    else {
        return Err(MathError::Render("the formula has no usable size".into()));
    };
    let too_large = |width: u32, height: u32| MathError::TooLarge {
        width,
        height,
        max_width: options.max_width,
        max_height: options.max_height,
    };
    if width > options.max_width
        || height > options.max_height
        || u64::from(width) * u64::from(height) > ENGINE_PIXEL_LIMIT
    {
        return Err(too_large(width, height));
    }

    let render_options = RenderOptions {
        font_size: options.font_size,
        padding: PADDING,
        background_color: Color::new(0.0, 0.0, 0.0, 0.0),
        // The KaTeX fonts are compiled in; there is no directory to read them from.
        font_dir: String::new(),
        device_pixel_ratio: 1.0,
    };
    let png = render_to_png(&list, &render_options).map_err(MathError::Render)?;
    let (width, height, rgba) = decode_rgba(&png)?;
    // RaTeX computes the canvas size in single precision, so it may differ from ours by a pixel
    // at a boundary. What is promised is about the image that is handed out.
    if width > options.max_width || height > options.max_height {
        return Err(too_large(width, height));
    }

    let baseline = (PADDING + (list.height * em) as f32).clamp(0.0, height as f32);
    Ok(RenderedMath { width, height, rgba, baseline })
}

/// A length in pixels plus the padding on both sides, rounded up to whole pixels. `None` if it
/// is not a length at all (negative or not a number); `u32::MAX` if it is beyond that.
fn padded_pixels(length: f64) -> Option<u32> {
    if length.is_nan() || length < 0.0 {
        return None;
    }
    // A float-to-integer cast saturates, which is what is wanted for absurd sizes.
    Some((length + 2.0 * f64::from(PADDING)).ceil() as u32)
}

/// RaTeX hands its picture out as a PNG file only; get the pixels back out of it.
fn decode_rgba(png: &[u8]) -> Result<(u32, u32, Vec<u8>), MathError> {
    let unreadable = |error: png::DecodingError| MathError::Render(format!("the engine's image is unreadable: {error}"));
    let mut decoder = png::Decoder::new(png);
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().map_err(unreadable)?;
    let mut rgba = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut rgba).map_err(unreadable)?;
    if frame.color_type != png::ColorType::Rgba || frame.bit_depth != png::BitDepth::Eight {
        return Err(MathError::Render("the engine's image is not 8-bit RGBA".into()));
    }
    rgba.truncate(frame.buffer_size());
    Ok((frame.width, frame.height, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The valid formulas of spike C (`docs/research/spike-c-latex-engines.md`, section 5 and
    /// the extra checks): `true` for display style. Item 17 is missing, see
    /// `a_predefined_name_cannot_be_defined_again`.
    const CORPUS: &[(&str, bool, &str)] = &[
        ("01-emc2", false, r"E = mc^2"),
        ("02-quadratic", true, r"\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}"),
        ("03-gauss", true, r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}"),
        ("04-sumsq", true, r"\sum_{k=1}^{n} k^2 = \frac{n(n+1)(2n+1)}{6}"),
        (
            "05-matrix",
            true,
            r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}^{-1} = \frac{1}{ad-bc}\begin{pmatrix} d & -b \\ -c & a \end{pmatrix}",
        ),
        (
            "06-maxwell",
            true,
            r"\nabla \times \mathbf{B} = \mu_0 \mathbf{J} + \mu_0 \varepsilon_0 \frac{\partial \mathbf{E}}{\partial t}",
        ),
        ("07-limit", true, r"\lim_{x \to 0} \frac{\sin x}{x} = 1"),
        ("08-cases", true, r"\begin{cases} x^2 & x \ge 0 \\ -x & x < 0 \end{cases}"),
        ("09-sets", false, r"\mathbb{R} \subset \mathbb{C}, \quad \forall \epsilon > 0\ \exists \delta > 0"),
        (
            "10-braces",
            true,
            r"\underbrace{a + \overbrace{b + c}^{2} + d}_{4} \quad \hat{f}(\xi) = \int f(x) e^{-2\pi i x \xi}\,dx",
        ),
        ("11-align", true, r"\begin{align*} (a+b)^2 &= a^2 + 2ab + b^2 \\ e^{i\pi} + 1 &= 0 \end{align*}"),
        (
            "15-fonts",
            false,
            r"\text{if } x \in \mathcal{A},\ \mathfrak{g} \to \mathscr{L},\ \mathsf{T},\ \mathtt{code},\ \mathrm{d}x",
        ),
        (
            "16-arrows",
            true,
            r"A \xrightarrow{f} B \quad \overrightarrow{AB} \quad \binom{n}{k} \quad \left\langle \psi \middle| \phi \right\rangle",
        ),
        (
            "18-misc",
            true,
            r"\color{red}{x} + \boxed{y} = \operatorname{argmax}_\theta \tfrac{1}{2} \dfrac{1}{2} \sum_{\substack{i<n \\ j<m}} a_{ij}",
        ),
        (
            "19-matrices",
            true,
            r"\begin{bmatrix} 1 & 0 \\ 0 & 1 \end{bmatrix} \begin{vmatrix} a & b \\ c & d \end{vmatrix} \begin{array}{c|c} 1 & 2 \\ \hline 3 & 4 \end{array}",
        ),
        ("20-unicode-text", false, r"\alpha + β = \gamma \quad \text{zażółć gęślą jaźń}"),
        (
            "21-accents",
            false,
            r"\sqrt[3]{x} + \overline{z} + \vec{v} + \dot{x} + \ddot{x} + \tilde{x} + \bar{x} + \widehat{xyz}",
        ),
        ("22-packages", false, r"\cancel{x} + \bm{x} + \boldsymbol{\alpha} + \ce{H2O}"),
        (
            "23-delims",
            true,
            r"\prod_{i=1}^n \left( 1 + \frac{1}{i} \right) \oint_C \left\{ \frac{a}{b} \right\} \Bigl( \bigl( x \bigr) \Bigr) \lfloor x \rfloor \|v\|",
        ),
        (
            "24-symbols",
            false,
            r"\hbar\, \ell\, \aleph_0\, \dagger \otimes \oplus \leq \geq \neq \approx \equiv \propto \sim \ldots \cdots \vdots \ddots",
        ),
        (
            "25-inline-big",
            false,
            r"\sum_{k=1}^{n} k^2 = \frac{n(n+1)(2n+1)}{6} \text{ and } \int_0^\infty e^{-x^2}\,dx",
        ),
        (
            "26-schrodinger",
            true,
            r"i\hbar\frac{\partial}{\partial t}\Psi(\mathbf{r},t) = \left[-\frac{\hbar^2}{2m}\nabla^2 + V(\mathbf{r},t)\right]\Psi(\mathbf{r},t)",
        ),
        ("e1-align-numbered", true, r"\begin{align} a &= b \\ c &= d \end{align}"),
        ("e2-equation", true, r"\begin{equation} E = mc^2 \end{equation}"),
        ("e3-gather", true, r"\begin{gather*} a = b \\ c = d + e \end{gather*}"),
        ("e4-aligned", true, r"\begin{aligned} a &= b \\ c &= d \end{aligned}"),
        ("e5-tag", true, r"E = mc^2 \tag{1}"),
        ("e6-textcolor", false, r"\textcolor{#ff8800}{x} + \textcolor{blue}{y}"),
        ("e7-operatorname", false, r"\operatorname{Var}(X) = \mathbb{E}[X^2] - \mathbb{E}[X]^2"),
        ("e8-big-ops", true, r"\bigcup_{i=1}^n A_i \quad \bigoplus_k V_k \quad \iint_D f \, dA \quad \coprod"),
        ("e9-stackrel", false, r"a \stackrel{\text{def}}{=} b \overset{!}{=} c \underset{x}{\min}"),
        ("e10-mathrm-units", false, r"9.81\,\mathrm{m/s^2} \approx 10^{1}\ \mathrm{m\,s^{-2}}"),
        ("e11-cfrac", true, r"\cfrac{1}{1 + \cfrac{1}{1 + \cfrac{1}{x}}}"),
        ("e12-smallmatrix", false, r"\bigl(\begin{smallmatrix} a & b \\ c & d \end{smallmatrix}\bigr)"),
        ("e13-not", false, r"a \not= b \notin C \nleq d \not\subset E"),
        ("e14-phantom", false, r"x \phantom{y} z \quad \mathbin{\#} \quad 50\%"),
        (
            "e15-substack-lim",
            true,
            r"\limsup_{n\to\infty} a_n \quad \varinjlim \quad \max_{\substack{x \in X \\ y \in Y}} f(x,y)",
        ),
    ];

    fn options(font_size: f32, display: bool) -> MathOptions {
        MathOptions { font_size, display, ..MathOptions::default() }
    }

    fn inline(tex: &str, font_size: f32) -> RenderedMath {
        render_math(tex, &options(font_size, false)).unwrap()
    }

    fn pixel(image: &RenderedMath, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * image.width + x) * 4) as usize;
        image.rgba[at..at + 4].try_into().unwrap()
    }

    /// The first and the last row with a mostly opaque pixel.
    fn inked_rows(image: &RenderedMath) -> (u32, u32) {
        let inked: Vec<u32> = (0..image.height)
            .filter(|y| (0..image.width).any(|x| pixel(image, x, *y)[3] >= 128))
            .collect();
        (*inked.first().expect("the image has ink"), *inked.last().unwrap())
    }

    #[test]
    fn corpus_renders_with_sane_size_and_a_baseline_inside_the_image() {
        for &(name, display, tex) in CORPUS {
            for font_size in [14.0, 18.0, 36.0] {
                let image = render_math(tex, &options(font_size, display))
                    .unwrap_or_else(|error| panic!("{name} at {font_size} px: {error}"));
                let what = format!("{name} at {font_size} px: {image:?}");
                assert_eq!(image.rgba.len(), (image.width * image.height * 4) as usize, "{what}");
                // Between two letters wide and a full line of 100 letters; between a letter
                // and a dozen lines tall.
                let (em_wide, em_tall) = (image.width as f32 / font_size, image.height as f32 / font_size);
                assert!((0.9..50.0).contains(&em_wide), "width, {what}");
                assert!((0.6..12.0).contains(&em_tall), "height, {what}");
                assert!(image.baseline > 1.0 && image.baseline <= image.height as f32, "baseline, {what}");
                let (top, bottom) = inked_rows(&image);
                assert!((top as f32) < image.baseline && bottom < image.height, "ink above the baseline, {what}");
            }
        }
    }

    #[test]
    fn invalid_tex_is_an_error_that_says_what_is_wrong_and_where() {
        let error = |tex: &str| render_math(tex, &MathOptions::default()).unwrap_err();

        let unclosed = error(r"\frac{a}{b");
        assert_eq!(
            unclosed,
            MathError::Parse { message: "Unexpected end of input in a macro argument".into(), offset: Some(10) }
        );
        assert_eq!(unclosed.to_string(), "TeX error at position 10: Unexpected end of input in a macro argument");

        let MathError::Parse { message, offset } = error(r"\undefinedcommand{x} + 1") else { panic!("not a TeX error") };
        assert_eq!((message.as_str(), offset), (r"Undefined control sequence: \undefinedcommand", Some(0)));

        let MathError::Parse { message, .. } = error(r"\begin{pmatrix} a & b \end{bmatrix}") else {
            panic!("not a TeX error")
        };
        assert!(message.contains(r"\begin{pmatrix}") && message.contains(r"\end{bmatrix}"), "{message}");

        for tex in ["x^", r"\frac", r"\left( x", "a & b", "}", r"\sqrt[3"] {
            assert!(matches!(error(tex), MathError::Parse { .. }), "{tex}");
        }
    }

    /// RaTeX knows KaTeX's commands, where `\R` already means the real numbers. Item 17 of the
    /// spike's corpus is valid LaTeX and an error here.
    #[test]
    fn a_predefined_name_cannot_be_defined_again() {
        let redefined = render_math(r"\newcommand{\R}{\mathbb{R}} f\colon \R^n \to \R", &MathOptions::default());
        assert!(matches!(redefined, Err(MathError::Parse { .. })), "{redefined:?}");
        // The name works without the definition, and a new name can be defined.
        inline(r"f\colon \R^n \to \R", 14.0);
        inline(r"\newcommand{\RR}{\mathbb{R}} f\colon \RR^n \to \RR", 14.0);
    }

    #[test]
    fn empty_formula_is_an_error() {
        for tex in ["", " ", "\n\t  "] {
            assert_eq!(render_math(tex, &MathOptions::default()), Err(MathError::Empty));
        }
    }

    #[test]
    fn input_over_the_length_limit_is_refused() {
        let too_long = "x".repeat(MAX_TEX_BYTES + 1);
        assert_eq!(
            render_math(&too_long, &MathOptions::default()),
            Err(MathError::InputTooLong { bytes: MAX_TEX_BYTES + 1, max: MAX_TEX_BYTES })
        );
        // Exactly at the limit it is looked at, and is then far too wide for an image.
        let at_limit = render_math(&too_long[1..], &MathOptions::default());
        assert!(matches!(at_limit, Err(MathError::TooLarge { .. })), "{at_limit:?}");
    }

    #[test]
    fn a_formula_larger_than_the_cap_is_an_error_not_an_image() {
        let tex = r"\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}";
        let free = render_math(tex, &options(18.0, true)).unwrap();
        assert!(free.width > 100 && free.height > 30, "{free:?}");

        // The error says how large the image would have been.
        let capped = |max_width, max_height| {
            render_math(tex, &MathOptions { max_width, max_height, ..options(18.0, true) })
        };
        let too_large = |max_width, max_height| {
            Err(MathError::TooLarge { width: free.width, height: free.height, max_width, max_height })
        };
        assert_eq!(capped(100, 100), too_large(100, 100));
        assert_eq!(capped(free.width - 1, free.height), too_large(free.width - 1, free.height));
        assert_eq!(capped(free.width, free.height - 1), too_large(free.width, free.height - 1));
        assert_eq!(capped(0, 0), too_large(0, 0));
        // Exactly the needed size is allowed.
        assert_eq!(capped(free.width, free.height), Ok(free));
    }

    #[test]
    fn twenty_bytes_of_tex_cannot_ask_for_gigabytes_of_pixels() {
        let default = MathOptions::default();
        let unlimited = MathOptions { max_width: u32::MAX, max_height: u32::MAX, ..MathOptions::default() };
        for tex in [
            r"\hspace{1000000em} x",
            r"\rule{100000em}{100000em}",
            r"\rule{1em}{100000em}",
            r"\kern 99999999em x",
            // 7000 x 7000 pixels: inside any single limit a caller may set, beyond the engine's.
            r"\rule{500em}{500em}",
        ] {
            for options in [&default, &unlimited] {
                let result = render_math(tex, options);
                assert!(matches!(result, Err(MathError::TooLarge { .. })), "{tex}: {result:?}");
            }
        }
        assert_eq!(
            render_math(r"\hspace{1000000em} x", &default).unwrap_err().to_string(),
            "the formula would be 14000011x9 pixels; the limit is 4096x2048"
        );
    }

    #[test]
    fn hostile_input_is_an_error_or_a_small_image_and_never_a_panic() {
        let long_sum: String = (0..1500).map(|i| format!("x_{{{i}}} + ")).collect::<String>() + "x";
        assert!(long_sum.len() <= MAX_TEX_BYTES);
        let many_lines = r"x \\ ".repeat(3000);
        let hostile: Vec<String> = [
            // Endless or explosive expansion and nesting.
            r"\def\a{\a\a}\a",
            r"\def\a{\a}\a",
            r"\def\a#1{\a{#1#1}}\a{x}",
            &("{".repeat(5000) + &"}".repeat(5000)),
            &(r"\sqrt{".repeat(300) + &"}".repeat(300)),
            &(r"\frac{1}{".repeat(200) + "1" + &"}".repeat(200)),
            &("x^{".repeat(100) + "x" + &"}".repeat(100)),
            &(r"\left(".repeat(100) + "x" + &r"\right)".repeat(100)),
            // Huge or impossible sizes.
            r"\rule{100000em}{100000em}",
            r"\hspace{1000000em} x",
            r"\hspace{-1000000em} x",
            r"\rule{-5em}{-5em}",
            r"\rule{1em}{1e308em}",
            r"\rule{NaNem}{1em}",
            r"\raisebox{100000em}{x}",
            r"\kern-99999em x \kern99999em",
            r"\Huge\Huge\Huge\Huge x",
            r"\tiny\tiny\tiny\scriptscriptstyle x",
            &(r"\begin{array}{".to_string() + &"c".repeat(10000) + "} x \\end{array}"),
            &long_sum,
            &many_lines,
            // Files, links and other things a formula has no business with.
            r"\includegraphics{/etc/hostname}",
            r"\input{/etc/hostname}",
            r"\href{file:///etc/hostname}{x}",
            r"\url{file:///etc/passwd}",
            r"\htmlClass{a}{x} \htmlData{a=b}{x}",
            r##"\text{#(1+1) #read("/etc/hostname")} \text{#while true {}}"##,
            r"\verb|x",
            r"\verb",
            // Broken syntax.
            "x^",
            r"\frac",
            r"\left( x",
            r"\begin{",
            r"\begin{array}{",
            r"\end{matrix}",
            r"\sqrt[",
            r"\color{#zzzzzz} x \textcolor{}{x}",
            r"\\",
            "\\",
            "{",
            "}",
            "$",
            "%",
            "&",
            "#",
            "~",
            "^_^_",
            r"\char",
            r#"\char"110000"#,
            r#"\char"D800"#,
            r"\char`\",
            r"\ce{((((((((((}",
            r"\ce{A + B ->[x][y] C v ^ <=>> ...}",
            r"\pu{1e999999 kg}",
            // Bytes a terminal program should not be printing in a formula.
            "x \0 y \x1b[31m z \x07 \u{9b}",
            "\u{feff}x\u{200b}\u{202e}y",
            "x ≤ y ∈ ℝ, 你好 🙂 → ∑",
            "\u{10ffff} \u{fffd} \u{e000}",
            &"é".repeat(2000),
        ]
        .map(String::from)
        .into();

        let options = MathOptions::default();
        for tex in &hostile {
            let shown: String = tex.chars().take(60).collect();
            match render_math(tex, &options) {
                Ok(image) => {
                    assert!(image.width <= options.max_width && image.height <= options.max_height, "{shown:?}");
                    assert_eq!(image.rgba.len(), (image.width * image.height * 4) as usize, "{shown:?}");
                }
                // The guard would hide a panic in the engine; the test wants to see it.
                Err(error) => assert!(!error.to_string().contains(ENGINE_PANIC), "{shown:?}: {error}"),
            }
        }
    }

    #[test]
    fn a_panic_in_the_engine_becomes_an_error() {
        let result: Result<(), MathError> = guarded(|| panic!("index out of bounds"));
        assert_eq!(
            result.unwrap_err().to_string(),
            "the formula could not be drawn: the formula engine failed unexpectedly (index out of bounds)"
        );
    }

    #[test]
    fn same_input_gives_the_same_pixels_on_every_call_and_every_thread() {
        for &(name, display, tex) in CORPUS {
            let options = options(18.0, display);
            let first = render_math(tex, &options).unwrap();
            let again = render_math(tex, &options).unwrap();
            assert_eq!(first, again, "{name}");
            let elsewhere: Vec<RenderedMath> = std::thread::scope(|scope| {
                let threads: Vec<_> =
                    (0..4).map(|_| scope.spawn(|| render_math(tex, &options).unwrap())).collect();
                threads.into_iter().map(|thread| thread.join().unwrap()).collect()
            });
            assert!(elsewhere.iter().all(|image| *image == first), "{name}");
        }
    }

    #[test]
    fn unusable_font_sizes_are_refused() {
        for font_size in [0.0, -14.0, 3.9, 513.0, f32::NAN, f32::INFINITY] {
            let result = render_math("x", &options(font_size, false));
            assert!(matches!(result, Err(MathError::InvalidOptions(_))), "{font_size}: {result:?}");
        }
        assert_eq!(
            render_math("x", &options(1000.0, false)).unwrap_err().to_string(),
            "the font size must be between 4 and 512 pixels, not 1000"
        );
        inline("x", 4.0);
        inline("x", 512.0);
    }

    #[test]
    fn font_size_scales_the_image() {
        let (small, large) = (inline("E = mc^2", 14.0), inline("E = mc^2", 28.0));
        // Twice the size, give or take the fixed margin and rounding.
        assert!((large.width as i64 - 2 * small.width as i64).abs() <= 4, "{small:?} {large:?}");
        assert!((large.height as i64 - 2 * small.height as i64).abs() <= 4, "{small:?} {large:?}");
        assert!((large.baseline - 2.0 * small.baseline).abs() <= 2.0, "{small:?} {large:?}");
    }

    #[test]
    fn display_style_sets_limits_above_and_below() {
        let tex = r"\sum_{k=1}^{n} k^2";
        let inline = render_math(tex, &options(18.0, false)).unwrap();
        let display = render_math(tex, &options(18.0, true)).unwrap();
        // Limits beside the sign make it wide and low; above and below, narrow and tall.
        assert!(display.height > inline.height + 10, "{inline:?} {display:?}");
        assert!(display.width < inline.width, "{inline:?} {display:?}");
    }

    #[test]
    fn baseline_is_where_the_letters_stand() {
        // An x stands on the baseline: its ink ends there.
        let x = inline("x", 40.0);
        let (_, bottom) = inked_rows(&x);
        assert!((bottom as f32 + 1.0 - x.baseline).abs() <= 1.5, "{x:?}, ink ends in row {bottom}");
        // A y hangs below it by its tail, about a fifth of an em.
        let y = inline("y", 40.0);
        let (_, bottom) = inked_rows(&y);
        assert!(bottom as f32 + 1.0 - y.baseline >= 6.0, "{y:?}, ink ends in row {bottom}");
        // Both sit at the same height above the baseline, so they line up in a row of text.
        assert!((inked_rows(&x).0 as f32 - x.baseline - (inked_rows(&y).0 as f32 - y.baseline)).abs() <= 1.0);
    }

    #[test]
    fn ink_has_exactly_the_colour_asked_for_on_a_transparent_background() {
        // Every value of a byte must come back as itself, through RaTeX's floating-point colours.
        for level in 0..=255u8 {
            let color = [level, 255 - level, level / 2];
            let square = render_math(r"\rule{2em}{2em}", &MathOptions { color, ..options(8.0, false) }).unwrap();
            assert_eq!(pixel(&square, square.width / 2, square.height / 2), [color[0], color[1], color[2], 255]);
            assert_eq!(pixel(&square, 0, 0)[3], 0, "the margin is transparent");
        }

        // Letters: straight alpha, so a half-covered edge pixel carries the full colour too
        // (to within the rounding of un-multiplying it).
        let color = [0x12, 0xab, 0xef];
        let letters = render_math("E = mc^2", &MathOptions { color, ..options(18.0, false) }).unwrap();
        let (mut opaque, mut clear, mut edge) = (0, 0, 0);
        for px in letters.rgba.as_chunks::<4>().0 {
            match px[3] {
                0 => clear += 1,
                255 => opaque += 1,
                _ => edge += 1,
            }
            if px[3] == 255 {
                assert_eq!(px[..3], color);
            } else if px[3] >= 128 {
                assert!(px[..3].iter().zip(color).all(|(got, want)| got.abs_diff(want) <= 2), "{px:?}");
            }
        }
        assert!(opaque > 20 && edge > 20 && clear > opaque + edge, "{opaque} opaque, {edge} edge, {clear} clear");
    }

    #[test]
    fn color_in_the_tex_overrides_the_option_for_its_part() {
        let image = render_math(r"\color{#ff0000}\rule{2em}{2em}", &options(8.0, false)).unwrap();
        assert_eq!(pixel(&image, image.width / 2, image.height / 2), [255, 0, 0, 255]);
    }

    /// The part of the crate documentation that does not depend on the machine's fonts.
    #[test]
    fn accented_letters_are_built_from_the_bundled_fonts() {
        let plain = inline(r"\text{zazolc gesla jazn}", 18.0);
        let accented = inline(r"\text{zażółć gęślą jaźń}", 18.0);
        assert_ne!(plain.rgba, accented.rgba);
        // The acute accent is ink above the letter, in the bundled font: taller than the o alone.
        let (o, o_acute) = (inline(r"\text{o}", 40.0), inline(r"\text{ó}", 40.0));
        let ink_height = |image: &RenderedMath| image.baseline - inked_rows(image).0 as f32;
        assert!(ink_height(&o_acute) > ink_height(&o) + 5.0, "{o:?} {o_acute:?}");
    }

    #[test]
    fn results_can_cross_threads() {
        fn sendable<T: Send + Sync>() {}
        sendable::<RenderedMath>();
        sendable::<MathError>();
        sendable::<MathOptions>();
    }
}
