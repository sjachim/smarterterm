//! Markdown laid out for a terminal: [`render_markdown`] turns a document into lines of text
//! that fit a given width, with escape sequences for the things a terminal can show (bold,
//! colour, clickable links, formulas as inline images).
//!
//! The parser is pulldown-cmark (CommonMark, with GitHub's tables, strikethrough, task lists,
//! footnotes and alerts, and `$…$` formulas). Everything after the parser is here: the document
//! is first built into a small tree, then laid out into lines of spans, then written out.
//!
//! # What the output looks like
//!
//! - Headings are bold. Levels 1 and 2 are underlined with `═` and `─`; deeper levels keep their
//!   `###`. So the levels can be told apart without colour, too.
//! - Paragraphs are wrapped at spaces to the width. A word longer than a line is cut.
//! - Block quotes have a `│` bar, lists hang from their markers (`•`, `◦`, `▪`, numbers, `[x]`).
//! - Code blocks are indented by four columns, with the language on a line above. Their lines
//!   are **not** wrapped or padded: the terminal wraps a long one itself and still knows it is
//!   one line, so a command copied out of a code block arrives whole. They are the one thing
//!   that can be wider than the width asked for. There is no syntax highlighting.
//! - Tables have box-drawing borders. Columns are as wide as their content when that fits, and
//!   otherwise the widest are narrowed and their cells wrapped. A table with so many columns
//!   that they would be narrower than a short word is shown as one paragraph per row instead.
//! - A link is underlined and carries the address as an OSC 8 hyperlink. Where that cannot be
//!   done (plain output, or an address that is not absolute) the address follows in brackets.
//!   An image is its description, `[image: …]`, linked the same way. Nothing is fetched.
//! - Raw HTML: a block is shown as code, tags inside a line are left out, `<br>` breaks the line.
//!   YAML front matter is shown as code. A footnote is `[name]` where it is referred to, and a
//!   paragraph hanging from `[name]` where it is given.
//!
//! # Formulas, and telling `$` from a dollar amount
//!
//! `$…$` is a formula in the line, `$$…$$` and a code block marked `math` are formulas on lines
//! of their own. A pair of `$` in a line is a formula only if all of this holds:
//!
//! - the opening `$` is followed by something other than a space, and the closing `$` comes
//!   after something other than a space (the parser's rule): "from $5 to $10" and "$20,000 and
//!   $30,000" are text;
//! - the closing `$` is not followed by a digit (Pandoc's rule): "$5-$6" and "$5/$10" are text;
//! - the opening `$` does not follow a letter or a digit: "US$5 and US$6" is text.
//!
//! `\$` is always a dollar sign. What fails a rule is shown as it was written. So "$x$",
//! "$x$-axis" and "$n$th" are formulas; a sentence such as "it costs $5, in total$" still
//! reads as one, and wants `\$`.
//!
//! With images enabled a formula is rendered by [`render_math`] and sent as an inline image
//! (iTerm2's protocol), sized in character cells so that the line comes out as wide as it was
//! counted. A formula taller than a row gets the rows it needs above the line of its text.
//! When images are off, when the TeX is wrong, or when the picture would not fit in the line,
//! the TeX source is shown instead, with its dollar signs, looking like code.
//!
//! # Text from anywhere
//!
//! The document may come from an untrusted place. Control characters in it never reach the
//! output (they become `\u{fffd}`), link addresses are percent-encoded before they go into an
//! escape sequence, nesting is followed to a fixed depth and flattened beyond it, and the
//! number of formulas that are rendered is bounded.

use std::collections::HashMap;
use std::mem::take;

use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, CowStr, Event, HeadingLevel, LinkType, MetadataBlockKind, Options,
    Parser, Tag, TagEnd,
};
use unicode_width::UnicodeWidthChar;

use crate::inline_image::{
    DEFAULT_CELL_HEIGHT, MAX_CELL_HEIGHT, encode_png, fit_to_cells, fit_to_rows, font_size_for_row,
    inline_image_sequence_in_cells,
};
use crate::{MathOptions, render_math};

/// The narrowest and the widest layout: a width outside this range is taken as its nearest end.
/// Below the minimum there is no room for a list marker and a word; the maximum bounds the
/// length of a rule or a table border that a caller can ask for with one number.
pub const WIDTH_RANGE: std::ops::RangeInclusive<usize> = 10..=1000;

/// A quote or a list item is indented only while this many columns are left for its content.
/// Deeper ones are set at the same indentation: narrow text is unreadable long before it is
/// impossible.
const MIN_INNER_WIDTH: usize = 6;

/// A table column is narrowed to this and no further, unless its content is narrower anyway.
/// A table whose columns would have to be narrower still is shown as paragraphs: words cut
/// into pieces of two letters are a table only in name.
const MIN_COLUMN_WIDTH: usize = 6;

/// How deep quotes and lists are followed. What is nested deeper is laid out at this depth: the
/// layout calls itself once per level, and a file of ten thousand `>` must not exhaust the stack.
const MAX_DEPTH: usize = 32;

/// How many different formulas of one document are rendered. Each costs about a millisecond,
/// and a hostile document can hold a million; the rest are shown as their source.
const MAX_FORMULAS: usize = 2000;

/// The tallest formula image, in rows.
const MAX_FORMULA_ROWS: u32 = 40;

/// The longest link address that is made a hyperlink, in bytes after encoding. Terminals limit
/// it (VTE at 2083); a longer one is shown as text.
const MAX_URL_BYTES: usize = 2000;

/// The longest code block label and footnote name, in characters.
const MAX_LABEL_CHARS: usize = 32;

/// Which escape sequences the output may contain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Styling {
    /// None at all: text for a file or a pipe. Inline code keeps its backticks and struck-out
    /// text its tildes, since nothing else can mark them.
    Plain,
    /// Bold, italic, underline, strikethrough and hyperlinks, but no colours: what the
    /// `NO_COLOR` convention asks for. Inline code keeps its backticks here too.
    Attributes,
    /// Those and 24-bit colours from the [`MarkdownTheme`].
    Colors,
}

/// The colours of a rendered document, as red, green, blue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownTheme {
    /// Headings of level 1, of level 2, and of the deeper levels.
    pub headings: [[u8; 3]; 3],
    /// Inline code, code blocks and TeX source.
    pub code: [u8; 3],
    /// Behind inline code.
    pub code_background: [u8; 3],
    pub link: [u8; 3],
    /// Everything that is structure and not text: borders, quote bars, rules, list markers,
    /// code block labels.
    pub muted: [u8; 3],
    /// The ink of formula images. A picture cannot follow the terminal's own text colour.
    pub math: [u8; 3],
}

impl MarkdownTheme {
    /// For a dark background.
    pub fn dark() -> Self {
        Self {
            headings: [[0x7d, 0xcf, 0xff], [0xc0, 0xa0, 0xf5], [0x9c, 0xd0, 0x7a]],
            code: [0xe5, 0xb5, 0x6c],
            code_background: [0x2b, 0x2f, 0x3a],
            link: [0x6c, 0xb6, 0xff],
            muted: [0x80, 0x88, 0x99],
            math: MathOptions::default().color,
        }
    }

    /// For a light background.
    pub fn light() -> Self {
        Self {
            headings: [[0x00, 0x5c, 0xa8], [0x6b, 0x3f, 0xb8], [0x2b, 0x74, 0x2f]],
            code: [0x8f, 0x52, 0x00],
            code_background: [0xec, 0xec, 0xec],
            link: [0x00, 0x52, 0xcc],
            muted: [0x6a, 0x70, 0x7c],
            math: [0x20, 0x20, 0x20],
        }
    }
}

/// How a document is to be laid out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownOptions {
    /// Width of the terminal in columns; taken into [`WIDTH_RANGE`].
    pub width: usize,
    pub styling: Styling,
    /// Whether formulas are sent as inline images. Has no effect with [`Styling::Plain`].
    pub images: bool,
    /// Size of a character cell in pixels: the height sets the size of the formulas, both say
    /// how many cells a formula image covers. A value of zero or above [`MAX_CELL_HEIGHT`]
    /// cannot be true: such a height is taken as 18, such a width as half the height.
    pub cell_width: u32,
    pub cell_height: u32,
    pub theme: MarkdownTheme,
}

impl Default for MarkdownOptions {
    /// 80 columns, colours for a dark background, formulas as images in cells of 9 x 18 pixels.
    fn default() -> Self {
        Self {
            width: 80,
            styling: Styling::Colors,
            images: true,
            cell_width: DEFAULT_CELL_HEIGHT / 2,
            cell_height: DEFAULT_CELL_HEIGHT,
            theme: MarkdownTheme::dark(),
        }
    }
}

impl MarkdownOptions {
    /// Text without any escape sequence, wrapped to `width` columns.
    pub fn plain(width: usize) -> Self {
        Self { width, styling: Styling::Plain, images: false, ..Self::default() }
    }
}

/// Lay a Markdown document out for a terminal. See the module documentation for what the output
/// looks like and for how untrusted text is treated.
///
/// The result ends with a line break unless it is empty. No line of it is wider than the width
/// in the options, except the lines of code blocks. The same input gives the same output.
pub fn render_markdown(text: &str, options: &MarkdownOptions) -> String {
    let believable = |pixels: u32| (1..=MAX_CELL_HEIGHT).contains(&pixels);
    let cell_height = Some(options.cell_height).filter(|height| believable(*height)).unwrap_or(DEFAULT_CELL_HEIGHT);
    let cell_width = Some(options.cell_width).filter(|width| believable(*width)).unwrap_or(cell_height.div_ceil(2));
    let options = MarkdownOptions {
        width: options.width.clamp(*WIDTH_RANGE.start(), *WIDTH_RANGE.end()),
        images: options.images && options.styling != Styling::Plain,
        cell_width,
        cell_height,
        ..options.clone()
    };

    let mut builder = Builder::new(&options);
    for event in events(text) {
        builder.event(event);
    }
    let (blocks, links) = builder.finish();

    let mut layout = Layout { options: &options, formulas: HashMap::new() };
    let lines = layout.blocks(&blocks, options.width, 0);
    Writer { styling: options.styling, links: &links }.write(&lines)
}

/// Whether a document has a formula in it. A program that would ask the terminal for its cell
/// size only for the sake of formulas can leave the terminal alone when this is `false`.
pub fn contains_math(text: &str) -> bool {
    events(text).any(|event| match event {
        Event::InlineMath(_) | Event::DisplayMath(_) => true,
        Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => code_label(&info) == "math",
        _ => false,
    })
}

/// The parser's events for a document, with the "formulas" that are sums of money turned back
/// into the text they were (the module documentation has the rules).
fn events(text: &str) -> impl Iterator<Item = Event<'_>> {
    Parser::new_ext(text, parser_options()).into_offset_iter().map(move |(event, range)| match event {
        Event::InlineMath(_) => {
            let before = text[..range.start].chars().next_back();
            let after = text[range.end..].chars().next();
            if before.is_some_and(char::is_alphanumeric) || after.is_some_and(|c| c.is_ascii_digit()) {
                Event::Text(CowStr::Borrowed(&text[range]))
            } else {
                event
            }
        }
        event => event,
    })
}

fn parser_options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH
        | Options::ENABLE_GFM
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
}

// ---------------------------------------------------------------------------------------------
// The document as a tree
// ---------------------------------------------------------------------------------------------

/// How a piece of text is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Style {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    fg: Option<[u8; 3]>,
    bg: Option<[u8; 3]>,
}

/// A style, and the hyperlink the text belongs to (an index into the document's addresses).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Look {
    style: Style,
    link: Option<usize>,
}

#[derive(Debug)]
enum Inline {
    /// `literal` text (inline code) keeps every space it has; other text is wrapped at its
    /// spaces and several of them count as one.
    Text { text: String, look: Look, literal: bool },
    /// A formula. `look` is for the TeX source, should that have to be shown instead.
    Math { tex: String, display: bool, look: Look },
    /// A forced line break.
    Break,
}

/// The cells of one row of a table, each a paragraph of its own.
type TableRow = Vec<Vec<Inline>>;

#[derive(Debug)]
enum Block {
    Paragraph(Vec<Inline>),
    /// The text of an item in a list written without blank lines: a paragraph that is not set
    /// apart from what follows it.
    Plain(Vec<Inline>),
    Heading(u8, Vec<Inline>),
    Code {
        label: String,
        text: String,
    },
    Rule,
    Quote {
        label: Option<&'static str>,
        blocks: Vec<Block>,
    },
    List {
        first: Option<u64>,
        items: Vec<Item>,
    },
    Footnote {
        label: String,
        blocks: Vec<Block>,
    },
    /// The first row is the header.
    Table {
        alignments: Vec<Alignment>,
        rows: Vec<TableRow>,
    },
}

#[derive(Debug)]
struct Item {
    /// `Some(checked)` for an item of a task list.
    task: Option<bool>,
    blocks: Vec<Block>,
}

/// A quote, list or item whose end the parser has not reported yet.
struct Open {
    kind: OpenKind,
    blocks: Vec<Block>,
    items: Vec<Item>,
    task: Option<bool>,
}

enum OpenKind {
    Document,
    Quote(Option<&'static str>),
    List(Option<u64>),
    Item,
    Footnote(String),
}

/// A paragraph, heading or table cell whose text is being collected.
struct Run {
    target: RunTarget,
    inlines: Vec<Inline>,
    /// The look of the text at this point; emphasis, links and the like add one and take it
    /// away again. Never empty.
    looks: Vec<Look>,
    /// The links and images that are open: where their text starts in `inlines`, their
    /// address, whether the address is carried as a hyperlink, and whether it is an image.
    marks: Vec<Mark>,
}

struct Mark {
    start: usize,
    url: String,
    hyperlinked: bool,
    image: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum RunTarget {
    Paragraph,
    Plain,
    Heading(u8),
    Cell,
}

/// Turns the parser's events into the tree. It keeps its own stack instead of calling itself,
/// so the depth of the document costs memory and not stack.
struct Builder<'a> {
    options: &'a MarkdownOptions,
    /// Link addresses, encoded for an escape sequence. A [`Look`] refers to them by index.
    links: Vec<String>,
    stack: Vec<Open>,
    /// How many quotes and lists are open beyond [`MAX_DEPTH`]. Their content goes to the
    /// deepest one that was let in.
    overflow: usize,
    run: Option<Run>,
    /// The code block, HTML block or metadata block being collected: its label and its text.
    code: Option<(String, String)>,
    /// The table being collected: the alignment of its columns and the rows so far.
    table: Option<(Vec<Alignment>, Vec<TableRow>)>,
}

impl<'a> Builder<'a> {
    fn new(options: &'a MarkdownOptions) -> Self {
        let document = Open { kind: OpenKind::Document, blocks: Vec::new(), items: Vec::new(), task: None };
        Self { options, links: Vec::new(), stack: vec![document], overflow: 0, run: None, code: None, table: None }
    }

    fn colors(&self) -> bool {
        self.options.styling == Styling::Colors
    }

    fn muted(&self) -> Look {
        Look { style: Style { fg: Some(self.options.theme.muted), ..Style::default() }, link: None }
    }

    /// The look of code in the middle of text that looks like `outer`.
    fn code_look(&self, outer: Look) -> Look {
        let theme = &self.options.theme;
        Look {
            style: Style { fg: Some(theme.code), bg: Some(theme.code_background), ..outer.style },
            link: outer.link,
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => match &mut self.code {
                Some((_, code)) => code.push_str(&text),
                None => {
                    let look = self.look();
                    self.inline(Inline::Text { text: clean(&text), look, literal: false });
                }
            },
            Event::Code(code) => {
                let look = self.look();
                let inline = if self.colors() {
                    Inline::Text { text: clean(&code), look: self.code_look(look), literal: true }
                } else {
                    Inline::Text { text: format!("`{}`", clean(&code)), look, literal: true }
                };
                self.inline(inline);
            }
            Event::InlineMath(tex) | Event::DisplayMath(tex) if self.code.is_some() => {
                // Cannot happen (code is not parsed), but text must not get lost if it does.
                self.code.as_mut().unwrap().1.push_str(&tex);
            }
            Event::InlineMath(tex) => self.math(&tex, false),
            Event::DisplayMath(tex) => self.math(&tex, true),
            Event::SoftBreak => {
                let look = self.look();
                self.inline(Inline::Text { text: " ".into(), look, literal: false });
            }
            Event::HardBreak => self.inline(Inline::Break),
            Event::InlineHtml(html) => {
                if is_line_break_tag(&html) {
                    self.inline(Inline::Break);
                }
            }
            Event::Html(html) => match &mut self.code {
                Some((_, code)) => code.push_str(&html),
                None => {
                    self.end_plain();
                    self.add(Block::Code { label: "html".into(), text: html.to_string() });
                }
            },
            Event::FootnoteReference(name) => {
                let look = Look { link: self.look().link, ..self.muted() };
                self.inline(Inline::Text { text: format!("[{}]", label(&name)), look, literal: false });
            }
            Event::TaskListMarker(checked) => {
                if let Some(open) = self.stack.last_mut().filter(|open| matches!(open.kind, OpenKind::Item)) {
                    open.task = Some(checked);
                }
            }
            Event::Rule => {
                self.end_plain();
                self.add(Block::Rule);
            }
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => self.begin(RunTarget::Paragraph, Look::default()),
            Tag::Heading { level, .. } => {
                let level = heading_number(level);
                let color = self.options.theme.headings[usize::from(level.min(3)) - 1];
                let style = Style { bold: true, fg: Some(color), ..Style::default() };
                self.begin(RunTarget::Heading(level), Look { style, link: None });
            }
            Tag::BlockQuote(kind) => self.open(OpenKind::Quote(kind.map(alert_name))),
            Tag::List(first) => self.open(OpenKind::List(first)),
            Tag::Item => self.open(OpenKind::Item),
            Tag::FootnoteDefinition(name) => self.open(OpenKind::Footnote(label(&name))),
            Tag::CodeBlock(kind) => {
                self.end_plain();
                let label = match kind {
                    CodeBlockKind::Fenced(info) => code_label(&info),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((label, String::new()));
            }
            Tag::HtmlBlock => {
                self.end_plain();
                self.code = Some(("html".into(), String::new()));
            }
            Tag::MetadataBlock(kind) => {
                self.end_plain();
                let label = match kind {
                    MetadataBlockKind::YamlStyle => "yaml",
                    MetadataBlockKind::PlusesStyle => "toml",
                };
                self.code = Some((label.into(), String::new()));
            }
            Tag::Table(alignments) => {
                self.end_plain();
                self.table = Some((alignments, Vec::new()));
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some((_, rows)) = &mut self.table {
                    rows.push(Vec::new());
                }
            }
            Tag::TableCell => {
                let in_head = self.table.as_ref().is_some_and(|(_, rows)| rows.len() == 1);
                let style = Style { bold: in_head, ..Style::default() };
                self.begin(RunTarget::Cell, Look { style, link: None });
            }
            Tag::Emphasis => self.restyle(|style| style.italic = true),
            Tag::Strong => self.restyle(|style| style.bold = true),
            Tag::Strikethrough => {
                self.tilde();
                self.restyle(|style| style.strike = true);
            }
            Tag::Superscript | Tag::Subscript => self.restyle(|_| {}),
            // The parser gives the address in `<me@example.org>` as it is written.
            Tag::Link { link_type: LinkType::Email, dest_url, .. } if !dest_url.starts_with("mailto:") => {
                self.begin_link(&format!("mailto:{dest_url}"), false);
            }
            Tag::Link { dest_url, .. } => self.begin_link(&dest_url, false),
            Tag::Image { dest_url, .. } => self.begin_link(&dest_url, true),
            // Not asked of the parser.
            Tag::DefinitionList | Tag::DefinitionListTitle | Tag::DefinitionListDefinition => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => self.end_run(),
            TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item | TagEnd::FootnoteDefinition => self.close(),
            TagEnd::CodeBlock | TagEnd::HtmlBlock | TagEnd::MetadataBlock(_) => {
                let Some((label, text)) = self.code.take() else { return };
                if label == "math" {
                    let look = self.code_look(Look::default());
                    self.add(Block::Paragraph(vec![Inline::Math { tex: text, display: true, look }]));
                } else if !(label == "html" && is_html_comment(&text)) {
                    self.add(Block::Code { label, text });
                }
            }
            TagEnd::Table => {
                if let Some((alignments, rows)) = self.table.take() {
                    self.add(Block::Table { alignments, rows });
                }
            }
            TagEnd::TableHead | TagEnd::TableRow => {}
            TagEnd::TableCell => self.end_run(),
            TagEnd::Strikethrough => {
                self.unstyle();
                self.tilde();
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Superscript | TagEnd::Subscript => self.unstyle(),
            TagEnd::Link | TagEnd::Image => self.end_link(),
            TagEnd::DefinitionList | TagEnd::DefinitionListTitle | TagEnd::DefinitionListDefinition => {}
        }
    }

    /// Put a finished block where it belongs: into the innermost open quote or item.
    fn add(&mut self, block: Block) {
        self.stack.last_mut().expect("the document is never closed").blocks.push(block);
    }

    fn open(&mut self, kind: OpenKind) {
        self.end_plain();
        // A list is let in only together with room for its items, so that an item always
        // finds its list on top of the stack.
        let needed = if matches!(kind, OpenKind::List(_)) { 2 } else { 1 };
        if self.overflow > 0 || self.stack.len() + needed > MAX_DEPTH {
            self.overflow += 1;
            return;
        }
        self.stack.push(Open { kind, blocks: Vec::new(), items: Vec::new(), task: None });
    }

    fn close(&mut self) {
        self.end_plain();
        if self.overflow > 0 {
            self.overflow -= 1;
            return;
        }
        if self.stack.len() < 2 {
            return;
        }
        let open = self.stack.pop().expect("checked above");
        match open.kind {
            OpenKind::Document => unreachable!("the document is the bottom of the stack"),
            OpenKind::Quote(label) => self.add(Block::Quote { label, blocks: open.blocks }),
            OpenKind::List(first) => self.add(Block::List { first, items: open.items }),
            OpenKind::Footnote(label) => self.add(Block::Footnote { label, blocks: open.blocks }),
            OpenKind::Item => {
                let parent = self.stack.last_mut().expect("the document is never closed");
                parent.items.push(Item { task: open.task, blocks: open.blocks });
            }
        }
    }

    fn begin(&mut self, target: RunTarget, look: Look) {
        self.end_plain();
        self.run = Some(Run { target, inlines: Vec::new(), looks: vec![look], marks: Vec::new() });
    }

    /// End the text of a list item that has no paragraph around it, if one is being collected.
    /// Called before anything that is a block of its own.
    fn end_plain(&mut self) {
        if self.run.as_ref().is_some_and(|run| run.target == RunTarget::Plain) {
            self.end_run();
        }
    }

    fn end_run(&mut self) {
        let Some(run) = self.run.take() else { return };
        match run.target {
            RunTarget::Paragraph => self.add(Block::Paragraph(run.inlines)),
            RunTarget::Plain => self.add(Block::Plain(run.inlines)),
            RunTarget::Heading(level) => self.add(Block::Heading(level, run.inlines)),
            RunTarget::Cell => {
                if let Some(row) = self.table.as_mut().and_then(|(_, rows)| rows.last_mut()) {
                    row.push(run.inlines);
                }
            }
        }
    }

    /// The text being collected; a list item's text starts without the parser saying so.
    fn run(&mut self) -> &mut Run {
        self.run.get_or_insert_with(|| Run {
            target: RunTarget::Plain,
            inlines: Vec::new(),
            looks: vec![Look::default()],
            marks: Vec::new(),
        })
    }

    fn look(&mut self) -> Look {
        *self.run().looks.last().expect("a run always has a look")
    }

    fn inline(&mut self, inline: Inline) {
        self.run().inlines.push(inline);
    }

    fn restyle(&mut self, change: impl FnOnce(&mut Style)) {
        let mut look = self.look();
        change(&mut look.style);
        self.run().looks.push(look);
    }

    fn unstyle(&mut self) {
        let looks = &mut self.run().looks;
        if looks.len() > 1 {
            looks.pop();
        }
    }

    /// Without escape sequences nothing can strike text out, and text that was struck out
    /// means the opposite of what it says: keep the tildes.
    fn tilde(&mut self) {
        if self.options.styling == Styling::Plain {
            let look = self.look();
            self.inline(Inline::Text { text: "~~".into(), look, literal: true });
        }
    }

    fn math(&mut self, tex: &str, display: bool) {
        let outer = self.look();
        let look = if self.colors() { self.code_look(outer) } else { outer };
        self.inline(Inline::Math { tex: tex.to_string(), display, look });
    }

    fn begin_link(&mut self, url: &str, image: bool) {
        let outer = self.look();
        let inside_link = outer.link.is_some() || self.run().marks.iter().any(|mark| !mark.image);
        let mut look = outer;
        let mut hyperlinked = false;
        if !inside_link {
            look.style.underline = true;
            look.style.fg = Some(self.options.theme.link);
            if self.options.styling != Styling::Plain
                && let Some(encoded) = hyperlink_address(url)
            {
                self.links.push(encoded);
                look.link = Some(self.links.len() - 1);
                hyperlinked = true;
            }
        }
        // The address of an image inside a link is not shown: the link's own address is.
        let url = if image && inside_link { String::new() } else { clean(url) };
        let run = self.run();
        run.marks.push(Mark { start: run.inlines.len(), url, hyperlinked: hyperlinked || inside_link, image });
        run.looks.push(look);
    }

    fn end_link(&mut self) {
        let look = self.look();
        self.unstyle();
        let outer = self.look();
        let run = self.run();
        let Some(mark) = run.marks.pop() else { return };
        let start = mark.start.min(run.inlines.len());
        if mark.image {
            // An image is shown as its description.
            let description = run.inlines.split_off(start);
            let opening = if description.is_empty() { "[image" } else { "[image: " };
            run.inlines.push(Inline::Text { text: opening.into(), look, literal: true });
            run.inlines.extend(description);
            run.inlines.push(Inline::Text { text: "]".into(), look, literal: true });
        }
        if mark.hyperlinked || mark.url.is_empty() {
            return;
        }
        // The address cannot be carried invisibly, so it is written out, unless the text of
        // the link is the address already.
        let shown: String = run.inlines[start..]
            .iter()
            .map(|inline| match inline {
                Inline::Text { text, .. } => text.as_str(),
                _ => "",
            })
            .collect();
        let shown = shown.trim();
        if shown != mark.url && Some(shown) != mark.url.strip_prefix("mailto:") {
            run.inlines.push(Inline::Text { text: format!(" ({})", mark.url), look: outer, literal: false });
        }
    }

    fn finish(mut self) -> (Vec<Block>, Vec<String>) {
        self.end_run();
        self.overflow = 0;
        while self.stack.len() > 1 {
            self.close();
        }
        let document = self.stack.pop().expect("the document is never closed");
        (document.blocks, self.links)
    }
}

fn heading_number(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn alert_name(kind: BlockQuoteKind) -> &'static str {
    match kind {
        BlockQuoteKind::Note => "Note",
        BlockQuoteKind::Tip => "Tip",
        BlockQuoteKind::Important => "Important",
        BlockQuoteKind::Warning => "Warning",
        BlockQuoteKind::Caution => "Caution",
    }
}

/// Text of the document made safe for the terminal and for the layout: a line break or a tab
/// is a space, and no other control character gets through. That covers the escape character,
/// the bell, and the 8-bit forms of CSI and OSC (U+009B, U+009D), which some terminals obey.
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' | '\t' => ' ',
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}

/// A short name out of the document (a footnote's, a code block's language) as it is shown.
fn label(name: &str) -> String {
    let name = clean(name);
    let name = name.trim();
    match name.char_indices().nth(MAX_LABEL_CHARS) {
        Some((end, _)) => format!("{}…", &name[..end]),
        None => name.to_string(),
    }
}

/// The language of a fenced code block: the first word after the fence. What follows it
/// (`rust,no_run`, `python title="x"`) is for other tools.
fn code_label(info: &str) -> String {
    label(info.split([' ', '\t', ',', '{']).find(|word| !word.is_empty()).unwrap_or(""))
}

/// `<br>`, `<br/>`, `<BR />`.
fn is_line_break_tag(html: &str) -> bool {
    let inner = html.trim().strip_prefix('<').and_then(|rest| rest.strip_suffix('>')).unwrap_or("");
    inner.trim_end_matches('/').trim().eq_ignore_ascii_case("br")
}

/// Whether a block of HTML is nothing but one comment, which is not for the reader.
fn is_html_comment(html: &str) -> bool {
    let html = html.trim();
    html.strip_prefix("<!--").and_then(|rest| rest.strip_suffix("-->")).is_some_and(|inner| !inner.contains("-->"))
}

/// A link address in the form it has inside an OSC 8 escape sequence, or `None` if it is not
/// made a hyperlink: only an address with a scheme means something to the terminal (`other.md`
/// or `#section` do not), and only one of a sane length.
///
/// Every byte outside printable ASCII is percent-encoded, as the hyperlink convention asks.
/// That is also what keeps an address from ending the escape sequence early and continuing
/// with one of its own.
fn hyperlink_address(url: &str) -> Option<String> {
    let scheme_end = url.find(':')?;
    let scheme = &url[..scheme_end];
    let valid = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c));
    if !valid {
        return None;
    }
    let mut encoded = String::with_capacity(url.len());
    for byte in url.bytes() {
        if (0x21..=0x7e).contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    (encoded.len() <= MAX_URL_BYTES).then_some(encoded)
}

// ---------------------------------------------------------------------------------------------
// Layout: the tree as lines of spans
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpanKind {
    Text,
    /// Part of a border or a quote bar: it is repeated in the rows above a line that a tall
    /// formula makes room for, where text is not.
    Frame,
    /// An inline image this many rows tall. The span's text is its escape sequence.
    Image {
        rows: usize,
    },
}

/// A piece of a line that is drawn in one look.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Span {
    text: String,
    /// Columns it takes.
    width: usize,
    look: Look,
    kind: SpanKind,
}

impl Span {
    fn text(text: impl Into<String>, look: Look) -> Self {
        let text = text.into();
        Self { width: text_width(&text), text, look, kind: SpanKind::Text }
    }

    fn frame(text: impl Into<String>, look: Look) -> Self {
        Self { kind: SpanKind::Frame, ..Self::text(text, look) }
    }

    fn spaces(count: usize) -> Self {
        Self { text: " ".repeat(count), width: count, look: Look::default(), kind: SpanKind::Text }
    }
}

type Line = Vec<Span>;

fn line_width(line: &[Span]) -> usize {
    line.iter().map(|span| span.width).sum()
}

fn char_width(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// Columns a text takes, counted character by character. An emoji sequence joined by zero-width
/// joiners is counted as its parts, which is what a terminal that does not join them shows; on
/// one that does, the line is merely shorter than it could have been.
fn text_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// What a paragraph is made of when it is wrapped.
#[derive(Debug, Clone)]
enum Atom {
    /// Something that is not divided between lines unless it is longer than one. Atoms that
    /// follow each other without a space between them stay together.
    Word(Span),
    /// A place where the line may end, and a space if it does not.
    Space(Look),
    /// A place where the line does end.
    Break,
}

/// Divide `text` into words and the spaces between them. In `literal` text every space after
/// the first of a row of them is kept, as part of the word that follows.
fn text_atoms(text: &str, look: Look, literal: bool, atoms: &mut Vec<Atom>) {
    let mut word = String::new();
    let mut spaces = 0;
    for c in text.chars() {
        if c == ' ' {
            if !word.is_empty() {
                atoms.push(Atom::Word(Span::text(take(&mut word), look)));
            }
            spaces += 1;
            if spaces == 1 {
                atoms.push(Atom::Space(look));
            }
        } else {
            if literal && spaces > 1 {
                word.push_str(&" ".repeat(spaces - 1));
            }
            spaces = 0;
            word.push(c);
        }
    }
    if !word.is_empty() {
        atoms.push(Atom::Word(Span::text(word, look)));
    }
}

/// Break a paragraph into lines of at most `width` columns.
fn wrap(atoms: &[Atom], width: usize) -> Vec<Line> {
    let mut wrapper =
        Wrapper { width, lines: Vec::new(), line: Vec::new(), line_width: 0, space: None, word: Vec::new() };
    for atom in atoms {
        match atom {
            Atom::Word(span) => wrapper.word.push(span.clone()),
            Atom::Space(look) => {
                wrapper.place_word();
                wrapper.space.get_or_insert(*look);
            }
            Atom::Break => {
                wrapper.place_word();
                wrapper.end_line();
            }
        }
    }
    wrapper.place_word();
    wrapper.end_line();
    wrapper.lines
}

struct Wrapper {
    width: usize,
    lines: Vec<Line>,
    line: Line,
    line_width: usize,
    /// The space that goes before the next word, if that word stays on this line.
    space: Option<Look>,
    /// The spans of the word that is being put together.
    word: Vec<Span>,
}

impl Wrapper {
    fn end_line(&mut self) {
        if !self.line.is_empty() {
            self.lines.push(take(&mut self.line));
        }
        self.line_width = 0;
        self.space = None;
    }

    fn push(&mut self, span: Span) {
        self.line_width += span.width;
        self.line.push(span);
    }

    fn place_word(&mut self) {
        if self.word.is_empty() {
            return;
        }
        let word = take(&mut self.word);
        let space = self.space.take().filter(|_| !self.line.is_empty());
        if self.line_width + usize::from(space.is_some()) + line_width(&word) > self.width {
            self.end_line();
        } else if let Some(look) = space {
            self.push(Span::text(" ", look));
        }
        for span in word {
            if self.line_width + span.width <= self.width {
                self.push(span);
            } else if span.kind != SpanKind::Text {
                // An image cannot be cut. Its width was bounded when it was made.
                self.end_line();
                self.push(span);
            } else {
                self.cut(span);
            }
        }
    }

    /// Put a span that does not fit on the line across as many lines as it needs.
    fn cut(&mut self, span: Span) {
        let mut piece = String::new();
        let mut piece_width = 0;
        for c in span.text.chars() {
            let width = char_width(c);
            if self.line_width + piece_width + width > self.width && self.line_width + piece_width > 0 {
                if !piece.is_empty() {
                    self.push(Span { text: take(&mut piece), width: piece_width, ..span.clone() });
                }
                self.end_line();
                piece_width = 0;
            }
            piece.push(c);
            piece_width += width;
        }
        if !piece.is_empty() {
            self.push(Span { text: piece, width: piece_width, ..span });
        }
    }
}

/// A formula as an image: its escape sequence and the cells it covers.
struct Formula {
    sequence: String,
    columns: usize,
    rows: usize,
}

struct Layout<'a> {
    /// With the width and the cell size already made sane.
    options: &'a MarkdownOptions,
    /// Every formula that was tried, by its TeX and whether it is in display style. `None` for
    /// one that could not be rendered.
    formulas: HashMap<(String, bool), Option<Formula>>,
}

impl Layout<'_> {
    fn muted(&self) -> Look {
        Look { style: Style { fg: Some(self.options.theme.muted), ..Style::default() }, link: None }
    }

    /// Columns left inside a container that takes `taken` of `width` for its bar or marker;
    /// `None` when that is too few to indent any further.
    fn inner(width: usize, taken: usize) -> Option<usize> {
        width.checked_sub(taken).filter(|inner| *inner >= MIN_INNER_WIDTH)
    }

    /// Lay out the blocks of a container, `width` columns wide. `depth` counts the lists
    /// around them, for the choice of bullet.
    fn blocks(&mut self, blocks: &[Block], width: usize, depth: usize) -> Vec<Line> {
        let mut lines = Vec::new();
        for (index, block) in blocks.iter().enumerate() {
            // A blank line between blocks, except after the text of a tight list item.
            if index > 0 && !matches!(blocks[index - 1], Block::Plain(_)) {
                lines.push(Line::new());
            }
            match block {
                Block::Paragraph(inlines) | Block::Plain(inlines) => {
                    let atoms = self.atoms(inlines, width);
                    lines.extend(wrap(&atoms, width));
                }
                Block::Heading(level, inlines) => lines.extend(self.heading(*level, inlines, width)),
                Block::Code { label, text } => lines.extend(self.code(label, text)),
                Block::Rule => lines.push(vec![Span::frame("─".repeat(width), self.muted())]),
                Block::Quote { label, blocks } => {
                    let inner = Self::inner(width, 2);
                    let mut quoted = self.blocks(blocks, inner.unwrap_or(width), depth);
                    if let Some(label) = label {
                        let style = Style { bold: true, ..self.muted().style };
                        quoted.insert(0, vec![Span::text(*label, Look { style, link: None })]);
                    }
                    if inner.is_none() {
                        lines.extend(quoted);
                        continue;
                    }
                    for mut line in quoted {
                        line.splice(0..0, [Span::frame("│", self.muted()), Span::spaces(1)]);
                        lines.push(line);
                    }
                }
                Block::List { first, items } => lines.extend(self.list(*first, items, width, depth)),
                Block::Footnote { label, blocks } => {
                    let marker = Span::text(format!("[{label}]"), self.muted());
                    let inner = Self::inner(width, marker.width + 1);
                    let content = self.blocks(blocks, inner.unwrap_or(width), depth);
                    match inner {
                        Some(_) => lines.extend(hang(content, marker)),
                        None => lines.extend(content),
                    }
                }
                Block::Table { alignments, rows } => lines.extend(self.table(alignments, rows, width)),
            }
        }
        lines
    }

    /// The text of a paragraph as atoms, with its formulas rendered. An image wider than
    /// `max_columns` is not used.
    fn atoms(&mut self, inlines: &[Inline], max_columns: usize) -> Vec<Atom> {
        let mut atoms = Vec::new();
        for inline in inlines {
            match inline {
                Inline::Text { text, look, literal } => text_atoms(text, *look, *literal, &mut atoms),
                Inline::Break => atoms.push(Atom::Break),
                Inline::Math { tex, display: false, look } => match self.formula(tex, false, max_columns) {
                    Some(image) => {
                        atoms.push(Atom::Word(Span { look: Look { link: look.link, ..Look::default() }, ..image }))
                    }
                    None => text_atoms(&format!("${}$", clean(tex).trim()), *look, true, &mut atoms),
                },
                Inline::Math { tex, display: true, look } => {
                    // On a line of its own, set in from the text around it.
                    atoms.push(Atom::Break);
                    match self.formula(tex, true, max_columns.saturating_sub(2)) {
                        Some(image) => atoms.extend([Atom::Word(Span::spaces(2)), Atom::Word(image)]),
                        None => text_atoms(&format!("$${}$$", clean(tex).trim()), *look, true, &mut atoms),
                    }
                    atoms.push(Atom::Break);
                }
            }
        }
        atoms
    }

    /// The image of a formula as a span, or `None` when its source is to be shown instead:
    /// images are off, the TeX is wrong, the picture is too large, or the document has used
    /// up its formulas.
    fn formula(&mut self, tex: &str, display: bool, max_columns: usize) -> Option<Span> {
        if !self.options.images {
            return None;
        }
        let key = (tex.to_string(), display);
        if !self.formulas.contains_key(&key) {
            if self.formulas.len() >= MAX_FORMULAS {
                return None;
            }
            let formula = self.render_formula(tex, display);
            self.formulas.insert(key.clone(), formula);
        }
        let formula = self.formulas[&key].as_ref().filter(|formula| formula.columns <= max_columns)?;
        Some(Span {
            text: formula.sequence.clone(),
            width: formula.columns,
            look: Look::default(),
            kind: SpanKind::Image { rows: formula.rows },
        })
    }

    fn render_formula(&self, tex: &str, display: bool) -> Option<Formula> {
        let (cell_width, cell_height) = (self.options.cell_width, self.options.cell_height);
        let whole_line = u32::try_from(self.options.width).unwrap_or(u32::MAX).saturating_mul(cell_width);
        let math_options = MathOptions {
            font_size: font_size_for_row(cell_height),
            color: self.options.theme.math,
            display,
            max_width: whole_line.min(8192),
            max_height: (MAX_FORMULA_ROWS * cell_height).min(4096),
        };
        let image = render_math(tex.trim(), &math_options).ok()?;
        // In a line the formula stands on the baseline of the text; alone it is centred in
        // its rows.
        let image = if display { image } else { fit_to_rows(&image, cell_height) };
        let (image, columns, rows) = fit_to_cells(&image, cell_width, cell_height, display);
        let png = encode_png(&image).ok()?;
        Some(Formula {
            sequence: inline_image_sequence_in_cells(&png, columns, rows),
            columns: columns as usize,
            rows: rows as usize,
        })
    }

    fn heading(&mut self, level: u8, inlines: &[Inline], width: usize) -> Vec<Line> {
        let color = self.options.theme.headings[usize::from(level.clamp(1, 3)) - 1];
        if level > 2 {
            let marker = Span::text("#".repeat(usize::from(level)), self.muted());
            return match Self::inner(width, marker.width + 1) {
                Some(inner) => hang(wrap(&self.atoms(inlines, inner), inner), marker),
                None => wrap(&self.atoms(inlines, width), width),
            };
        }
        let mut lines = wrap(&self.atoms(inlines, width), width);
        let longest = lines.iter().map(|line| line_width(line)).max().unwrap_or(0).max(3);
        let rule = if level == 1 { "═" } else { "─" };
        let look = Look { style: Style { fg: Some(color), ..Style::default() }, link: None };
        lines.push(vec![Span::frame(rule.repeat(longest), look)]);
        lines
    }

    fn code(&self, label: &str, text: &str) -> Vec<Line> {
        let mut lines = Vec::new();
        if !label.is_empty() {
            lines.push(vec![Span::spaces(2), Span::text(format!("{label}:"), self.muted())]);
        }
        let look = Look { style: Style { fg: Some(self.options.theme.code), ..Style::default() }, link: None };
        let text = text.strip_suffix('\n').unwrap_or(text);
        if text.is_empty() {
            return lines;
        }
        for line in text.split('\n') {
            let line = code_line(line);
            lines.push(if line.is_empty() { Line::new() } else { vec![Span::spaces(4), Span::text(line, look)] });
        }
        lines
    }

    fn list(&mut self, first: Option<u64>, items: &[Item], width: usize, depth: usize) -> Vec<Line> {
        let markers: Vec<String> = items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let task = item.task.map(|checked| if checked { "[x]" } else { "[ ]" });
                match (first, task) {
                    (Some(first), Some(task)) => format!("{}. {task}", first.saturating_add(index as u64)),
                    (Some(first), None) => format!("{}.", first.saturating_add(index as u64)),
                    (None, Some(task)) => task.to_string(),
                    (None, None) => ["•", "◦", "▪"][depth % 3].to_string(),
                }
            })
            .collect();
        let marker_width = markers.iter().map(|marker| text_width(marker)).max().unwrap_or(0);
        let inner = Self::inner(width, marker_width + 1);
        // A list written with blank lines between its items is shown with them.
        let loose = items.iter().any(|item| item.blocks.iter().any(|block| matches!(block, Block::Paragraph(_))));

        let mut lines = Vec::new();
        for (index, (item, marker)) in items.iter().zip(markers).enumerate() {
            if index > 0 && loose {
                lines.push(Line::new());
            }
            let content = self.blocks(&item.blocks, inner.unwrap_or(width), depth + 1);
            match inner {
                Some(_) => {
                    // Numbers are set flush right, so that the text of items 9 and 10 starts in
                    // one column; bullets stay at the left when a check box is wider.
                    let padding = " ".repeat(marker_width - text_width(&marker));
                    let marker =
                        if first.is_some() { format!("{padding}{marker}") } else { format!("{marker}{padding}") };
                    lines.extend(hang(content, Span::text(marker, self.muted())));
                }
                None => lines.extend(content),
            }
        }
        lines
    }

    fn table(&mut self, alignments: &[Alignment], rows: &[TableRow], width: usize) -> Vec<Line> {
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns == 0 {
            return Vec::new();
        }
        // Each column costs a bar and a space on either side of its text; one more bar ends the row.
        let budget = width.saturating_sub(3 * columns + 1);
        let image_columns = budget.saturating_sub(columns - 1).max(1);
        let cells: Vec<Vec<Vec<Atom>>> = rows
            .iter()
            .map(|row| {
                (0..columns)
                    .map(|column| row.get(column).map_or_else(Vec::new, |cell| self.atoms(cell, image_columns)))
                    .collect()
            })
            .collect();

        // What each column would like (its longest cell on one line) and what it cannot do
        // without (its widest image, and room for a short word).
        let mut natural = vec![1; columns];
        let mut least = vec![1; columns];
        for row in &cells {
            for (column, cell) in row.iter().enumerate() {
                let longest = wrap(cell, usize::MAX / 2).iter().map(|line| line_width(line)).max().unwrap_or(0);
                natural[column] = natural[column].max(longest);
                let image = cell.iter().filter_map(|atom| match atom {
                    Atom::Word(span) if span.kind != SpanKind::Text => Some(span.width),
                    _ => None,
                });
                least[column] = least[column].max(image.max().unwrap_or(0));
            }
        }
        for column in 0..columns {
            least[column] = least[column].max(natural[column].min(MIN_COLUMN_WIDTH));
        }
        let Some(widths) = fit_columns(&natural, &least, budget) else {
            return self.table_as_paragraphs(&cells, width);
        };

        let wrapped: Vec<Vec<Vec<Line>>> = cells
            .iter()
            .map(|row| row.iter().zip(&widths).map(|(cell, width)| wrap(cell, *width)).collect())
            .collect();
        // Rows of several lines run into each other without a border between them.
        let tall = |line: &Line| line.iter().any(|span| matches!(span.kind, SpanKind::Image { rows } if rows > 1));
        let ruled = wrapped.iter().any(|row| row.iter().any(|cell| cell.len() > 1 || cell.iter().any(tall)));
        let muted = self.muted();
        let border = |left: &str, middle: &str, right: &str| -> Line {
            let bars: Vec<String> = widths.iter().map(|width| "─".repeat(width + 2)).collect();
            vec![Span::frame(format!("{left}{}{right}", bars.join(middle)), muted)]
        };

        let mut lines = vec![border("┌", "┬", "┐")];
        for (index, row) in wrapped.iter().enumerate() {
            if index == 1 || (index > 1 && ruled) {
                lines.push(border("├", "┼", "┤"));
            }
            let height = row.iter().map(Vec::len).max().unwrap_or(0).max(1);
            for line_index in 0..height {
                let mut line = vec![Span::frame("│", muted)];
                for (column, cell) in row.iter().enumerate() {
                    let content = cell.get(line_index).cloned().unwrap_or_default();
                    let free = widths[column] - line_width(&content).min(widths[column]);
                    let before = match alignments.get(column) {
                        Some(Alignment::Right) => free,
                        Some(Alignment::Center) => free / 2,
                        _ => 0,
                    };
                    line.push(Span::spaces(1 + before));
                    line.extend(content);
                    line.push(Span::spaces(free - before + 1));
                    line.push(Span::frame("│", muted));
                }
                lines.push(line);
            }
        }
        lines.push(border("└", "┴", "┘"));
        lines
    }

    /// A table with more columns than the width has room for, even at their narrowest: every
    /// row becomes a paragraph, with bars between its cells.
    fn table_as_paragraphs(&self, cells: &[Vec<Vec<Atom>>], width: usize) -> Vec<Line> {
        let mut lines = Vec::new();
        for row in cells {
            let mut atoms = Vec::new();
            for (column, cell) in row.iter().enumerate() {
                if column > 0 {
                    atoms.extend([
                        Atom::Space(Look::default()),
                        Atom::Word(Span::text("│", self.muted())),
                        Atom::Space(Look::default()),
                    ]);
                }
                // A forced break inside a cell would end the row's paragraph early.
                atoms.extend(cell.iter().map(|atom| match atom {
                    Atom::Break => Atom::Space(Look::default()),
                    other => other.clone(),
                }));
            }
            lines.extend(wrap(&atoms, width));
        }
        lines
    }
}

/// A line of code as it is shown: tabs become spaces up to the next multiple of four columns,
/// and no control character gets through.
fn code_line(line: &str) -> String {
    let mut shown = String::with_capacity(line.len());
    let mut column = 0;
    for c in line.chars() {
        match c {
            '\t' => {
                let spaces = 4 - column % 4;
                shown.push_str(&" ".repeat(spaces));
                column += spaces;
            }
            c => {
                let c = if c.is_control() { '\u{fffd}' } else { c };
                shown.push(c);
                column += char_width(c);
            }
        }
    }
    shown.truncate(shown.trim_end().len());
    shown
}

/// Put a marker (a bullet, a number, a heading's `###`) before the first line and the same
/// number of columns, plus one, before all the others.
fn hang(mut lines: Vec<Line>, marker: Span) -> Vec<Line> {
    let indent = marker.width + 1;
    if lines.is_empty() || lines[0].is_empty() {
        // An empty item, or one that starts with something that is not text.
        lines.insert(0, Line::new());
    }
    for (index, line) in lines.iter_mut().enumerate() {
        if index == 0 {
            line.splice(0..0, [marker.clone(), Span::spaces(1)]);
        } else if !line.is_empty() {
            line.insert(0, Span::spaces(indent));
        }
    }
    lines
}

/// Widths for the columns of a table that add up to at most `budget`, or `None` if not even the
/// `least` widths do. Columns get their `natural` width when all of them fit. Otherwise the
/// widest are narrowed to a common width, which leaves the narrow columns (a number, a name)
/// whole and wraps the ones with sentences in them.
fn fit_columns(natural: &[usize], least: &[usize], budget: usize) -> Option<Vec<usize>> {
    if natural.iter().sum::<usize>() <= budget {
        return Some(natural.to_vec());
    }
    if least.iter().sum::<usize>() > budget {
        return None;
    }
    let widths_at = |cap: usize| -> Vec<usize> {
        natural.iter().zip(least).map(|(natural, least)| (*natural).min(cap).max(*least)).collect()
    };
    // The largest common width that fits: more of it only ever takes more room.
    let (mut fits, mut too_wide) = (0, budget + 1);
    while too_wide - fits > 1 {
        let cap = fits + (too_wide - fits) / 2;
        if widths_at(cap).iter().sum::<usize>() <= budget {
            fits = cap;
        } else {
            too_wide = cap;
        }
    }
    let mut widths = widths_at(fits);
    // Columns that are left over go to the narrowed columns, one each from the left.
    let mut spare = budget - widths.iter().sum::<usize>();
    for (width, natural) in widths.iter_mut().zip(natural) {
        if spare > 0 && *width < *natural {
            *width += 1;
            spare -= 1;
        }
    }
    Some(widths)
}

// ---------------------------------------------------------------------------------------------
// Writing the lines out
// ---------------------------------------------------------------------------------------------

struct Writer<'a> {
    styling: Styling,
    links: &'a [String],
}

impl Writer<'_> {
    fn write(&self, lines: &[Line]) -> String {
        let mut out = String::new();
        for line in lines {
            // A formula taller than a row hangs up into the rows above its line. Those rows
            // are made first, empty but for the borders, so that the screen scrolls for them
            // before the image is drawn; the image then starts that many rows up and leaves
            // the cursor back on the line of the text.
            let rows = line
                .iter()
                .map(|span| if let SpanKind::Image { rows } = span.kind { rows } else { 1 })
                .max()
                .unwrap_or(1);
            for _ in 1..rows {
                self.line(line, true, &mut out);
            }
            self.line(line, false, &mut out);
        }
        out
    }

    /// Write one line; with `frame_only`, the row of borders that stands in for it.
    fn line(&self, line: &[Span], frame_only: bool, out: &mut String) {
        let mut pen = Look::default();
        // Spaces that have not been written yet: at the end of a line they never are.
        let mut owed = 0;
        for span in line {
            let invisible = span.look.style.bg.is_none() && !span.look.style.underline && !span.look.style.strike;
            let blank = match span.kind {
                SpanKind::Frame => false,
                SpanKind::Text => frame_only || (invisible && span.text.bytes().all(|byte| byte == b' ')),
                SpanKind::Image { .. } => frame_only,
            };
            if blank {
                owed += span.width;
                continue;
            }
            if owed > 0 {
                // Between two spans of one look the pen stays as it is, unless it would draw
                // on the spaces: a space looks the same in bold or in a colour.
                let draws = pen.link.is_some() || pen.style.bg.is_some() || pen.style.underline || pen.style.strike;
                if draws || span.look != pen {
                    self.switch(&mut pen, Look::default(), out);
                }
                out.push_str(&" ".repeat(take(&mut owed)));
            }
            self.switch(&mut pen, span.look, out);
            if let SpanKind::Image { rows } = span.kind
                && rows > 1
            {
                out.push_str(&format!("\x1b[{}A", rows - 1));
            }
            out.push_str(&span.text);
        }
        self.switch(&mut pen, Look::default(), out);
        out.push('\n');
    }

    /// Change from the look the terminal has now to another, with as little as it takes.
    fn switch(&self, pen: &mut Look, to: Look, out: &mut String) {
        if self.styling == Styling::Plain {
            return;
        }
        let style = match self.styling {
            Styling::Colors => to.style,
            _ => Style { fg: None, bg: None, ..to.style },
        };
        if pen.link != to.link {
            // OSC 8: an address opens a hyperlink, an empty one closes it.
            let address = to.link.and_then(|index| self.links.get(index)).map_or("", String::as_str);
            out.push_str(&format!("\x1b]8;;{address}\x1b\\"));
            pen.link = to.link;
        }
        if pen.style != style {
            let mut codes: Vec<String> = Vec::new();
            if pen.style != Style::default() {
                codes.push("0".into());
            }
            for (on, code) in [(style.bold, "1"), (style.italic, "3"), (style.underline, "4"), (style.strike, "9")]
            {
                if on {
                    codes.push(code.into());
                }
            }
            for (color, code) in [(style.fg, 38), (style.bg, 48)] {
                if let Some([red, green, blue]) = color {
                    codes.push(format!("{code};2;{red};{green};{blue}"));
                }
            }
            out.push_str(&format!("\x1b[{}m", codes.join(";")));
            pen.style = style;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without any escape sequence.
    fn plain(text: &str, width: usize) -> String {
        render_markdown(text, &MarkdownOptions::plain(width))
    }

    /// With colours; formulas as their source, so that the output is the same everywhere.
    fn colored(text: &str, width: usize) -> String {
        render_markdown(text, &MarkdownOptions { width, images: false, ..MarkdownOptions::default() })
    }

    /// With colours and formula images, in cells of 9 x 18 pixels.
    fn with_images(text: &str, width: usize) -> String {
        render_markdown(text, &MarkdownOptions { width, ..MarkdownOptions::default() })
    }

    /// One of the escape sequences the renderer writes.
    #[derive(Debug, PartialEq)]
    enum Sequence {
        /// `CSI … m`: its parameters.
        Sgr(String),
        /// `CSI n A`.
        CursorUp(usize),
        /// OSC 8: the address, empty at the end of a hyperlink.
        Hyperlink(String),
        /// OSC 1337: columns, rows and the PNG file.
        Image { columns: usize, rows: usize, png: Vec<u8> },
    }

    /// Take rendered output apart into the text a terminal would show and the escape sequences
    /// in it. An image is shown as one `▒` per column it covers.
    ///
    /// This is the check that nothing reaches the terminal that the renderer did not mean to
    /// send: it panics on a control character other than the line break, and on an escape
    /// sequence that is not exactly one of the four kinds the renderer writes.
    fn take_apart(output: &str) -> (String, Vec<Sequence>) {
        use base64::Engine;
        let (mut shown, mut sequences) = (String::new(), Vec::new());
        let mut rest = output;
        while let Some(c) = rest.chars().next() {
            if c != '\x1b' {
                assert!(c == '\n' || !c.is_control(), "control character {c:?} in the output");
                shown.push(c);
                rest = &rest[c.len_utf8()..];
            } else if let Some(body) = rest.strip_prefix("\x1b[") {
                let end = body.find(|c: char| !(c.is_ascii_digit() || c == ';')).expect("a CSI sequence ends");
                let parameters = &body[..end];
                match &body[end..=end] {
                    "m" => sequences.push(Sequence::Sgr(parameters.to_string())),
                    "A" => sequences.push(Sequence::CursorUp(parameters.parse().expect("a number of rows"))),
                    other => panic!("unexpected CSI sequence ending in {other:?}"),
                }
                rest = &body[end + 1..];
            } else if let Some(body) = rest.strip_prefix("\x1b]8;;") {
                let (address, after) = body.split_once("\x1b\\").expect("OSC 8 ends with ST");
                assert!(address.bytes().all(|byte| (0x21..=0x7e).contains(&byte)), "address {address:?}");
                sequences.push(Sequence::Hyperlink(address.to_string()));
                rest = after;
            } else if let Some(body) = rest.strip_prefix("\x1b]1337;File=inline=1;width=") {
                let (arguments, after) = body.split_once(':').expect("arguments, a colon, then the file");
                let (payload, after) = after.split_once('\x07').expect("OSC 1337 ends with BEL");
                let (columns, arguments) = arguments.split_once(";height=").expect("a height");
                let rows =
                    arguments.strip_suffix(";preserveAspectRatio=0").expect("both sizes are taken as they are");
                let (columns, rows) = (columns.parse().expect("columns"), rows.parse().expect("rows"));
                let png = base64::engine::general_purpose::STANDARD.decode(payload).expect("base64");
                shown.push_str(&"▒".repeat(columns));
                sequences.push(Sequence::Image { columns, rows, png });
                rest = after;
            } else {
                panic!("unexpected escape sequence: {:?}", rest.chars().take(20).collect::<String>());
            }
        }
        (shown, sequences)
    }

    /// The text a terminal would show.
    fn shown(output: &str) -> String {
        take_apart(output).0
    }

    fn images(output: &str) -> Vec<(usize, usize, Vec<u8>)> {
        let sequences = take_apart(output).1.into_iter();
        sequences
            .filter_map(|sequence| match sequence {
                Sequence::Image { columns, rows, png } => Some((columns, rows, png)),
                _ => None,
            })
            .collect()
    }

    fn widest_line(output: &str) -> usize {
        shown(output).lines().map(text_width).max().unwrap_or(0)
    }

    /// A document with one of everything except code blocks, whose lines may be of any length.
    const EVERYTHING: &str = "\
# A title that is rather long for a heading and will wrap in a narrow terminal

Some *emphasised*, **strong**, ~~struck~~ and `coded` text with a [link](https://example.com/path)
and an ![image](pic.png), a formula $E = mc^2$ and Supercalifragilisticexpialidocious-and-then-some.

## Lists

- one
  - two with words that go on and on until the line is full and wraps
    1. three
    2. four

      five
- [x] done
- [ ] open

> quoted text, long enough that it has to be wrapped to the width of the terminal
> > and nested 日本語のテキストも入っています。

| Left | Right | Centre |
|:-----|------:|:------:|
| a cell with a sentence in it | 12345 | x |
| b | 6 | another cell with rather a lot of text in it |

***

$$\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}$$

Text with a footnote.[^note]

[^note]: The note, with `code`.
";

    #[test]
    fn paragraphs_are_rewrapped_to_the_width() {
        let text = "The quick brown fox jumps\nover the lazy dog.   Twice,\neven.\n\nA second paragraph.\n";
        assert_eq!(
            plain(text, 80),
            "The quick brown fox jumps over the lazy dog. Twice, even.\n\nA second paragraph.\n"
        );
        assert_eq!(
            plain(text, 20),
            "The quick brown fox\njumps over the lazy\ndog. Twice, even.\n\nA second paragraph.\n"
        );
        // A line may be filled to its last column and no further.
        assert_eq!(plain("12345 789 12345 7890", 10), "12345 789\n12345 7890\n");
        assert_eq!(plain("12345 7890 2345 78901", 10), "12345 7890\n2345 78901\n");
        // A break asked for with two spaces or a backslash is kept.
        assert_eq!(plain("one  \ntwo\\\nthree", 80), "one\ntwo\nthree\n");
        assert_eq!(plain("", 80), "");
        assert_eq!(plain(" \n\n \n", 80), "");
    }

    #[test]
    fn a_word_longer_than_the_line_is_cut_at_the_width() {
        let word = "x".repeat(25);
        assert_eq!(plain(&format!("a {word} b"), 10), "a\nxxxxxxxxxx\nxxxxxxxxxx\nxxxxx b\n");
        // In a list the pieces stay inside the item.
        assert_eq!(plain(&format!("- {word}"), 12), "• xxxxxxxxxx\n  xxxxxxxxxx\n  xxxxx\n");
        // A megabyte of one word is laid out without fuss.
        let huge = "é".repeat(500_000);
        let lines = plain(&huge, 100);
        assert_eq!(lines.lines().count(), 5000);
        assert!(lines.lines().all(|line| line.chars().count() == 100));
    }

    #[test]
    fn wide_characters_count_as_two_columns() {
        // Nine columns hold four of these and not a half of the fifth.
        assert_eq!(plain("日本語のテキスト", 10), "日本語のテ\nキスト\n");
        assert_eq!(plain("日本語のテキスト", 11), "日本語のテ\nキスト\n");
        assert_eq!(plain("abcde 日本 cd", 10), "abcde 日本\ncd\n");
        assert_eq!(plain("abcdef 日本 cd", 10), "abcdef\n日本 cd\n");
        // A combining accent takes no column of its own and stays with its letter.
        let accented = "e\u{301}".repeat(10);
        assert_eq!(plain(&format!("{accented} xx"), 10), format!("{accented}\nxx\n"));
        assert_eq!(plain(&accented.repeat(2), 10), format!("{accented}\n{accented}\n"));
    }

    #[test]
    fn headings_are_told_apart_by_level_without_colour_too() {
        let text = "# One\n## Two\n### Three\n#### Four\n###### Six\ntext";
        assert_eq!(plain(text, 40), "One\n═══\n\nTwo\n───\n\n### Three\n\n#### Four\n\n###### Six\n\ntext\n");
        // A long heading is wrapped, underlined as far as its longest line, or hangs from its marks.
        assert_eq!(plain("# A heading of several words", 12), "A heading of\nseveral\nwords\n════════════\n");
        assert_eq!(plain("### A heading of several words", 14), "### A heading\n    of several\n    words\n");
        // Setext headings are headings too.
        assert_eq!(plain("One\n===\nTwo\n---\n", 40), "One\n═══\n\nTwo\n───\n");
        assert_eq!(
            colored("# One\n### Three *x*", 40),
            "\x1b[1;38;2;125;207;255mOne\x1b[0m\n\x1b[38;2;125;207;255m═══\x1b[0m\n\n\
             \x1b[38;2;128;136;153m###\x1b[0m \x1b[1;38;2;156;208;122mThree\x1b[0m \x1b[1;3;38;2;156;208;122mx\x1b[0m\n"
        );
    }

    #[test]
    fn emphasis_strong_and_strikethrough_are_terminal_attributes() {
        let text = "plain *italic* **bold** ***both*** ~~gone~~ end";
        assert_eq!(
            colored(text, 80),
            "plain \x1b[3mitalic\x1b[0m \x1b[1mbold\x1b[0m \x1b[1;3mboth\x1b[0m \x1b[9mgone\x1b[0m end\n"
        );
        // Without colours the attributes stay; without escape sequences only the tildes do,
        // because struck-out text means the opposite of what it says.
        let attributes = MarkdownOptions { styling: Styling::Attributes, ..MarkdownOptions::default() };
        assert_eq!(render_markdown(text, &attributes), colored(text, 80));
        assert_eq!(plain(text, 80), "plain italic bold both ~~gone~~ end\n");
        // An attribute goes on over the spaces it covers, and ends with its line.
        assert_eq!(colored("aaaa **bbb ccc ddd** e", 10), "aaaa \x1b[1mbbb\x1b[0m\n\x1b[1mccc ddd\x1b[0m e\n");
        assert_eq!(colored("~~a b~~", 80), "\x1b[9ma b\x1b[0m\n");
    }

    #[test]
    fn inline_code_is_coloured_or_keeps_its_backticks() {
        assert_eq!(colored("run `ls -l` now", 80), "run \x1b[38;2;229;181;108;48;2;43;47;58mls -l\x1b[0m now\n");
        assert_eq!(plain("run `ls -l` now", 80), "run `ls -l` now\n");
        let attributes = MarkdownOptions { styling: Styling::Attributes, ..MarkdownOptions::default() };
        assert_eq!(render_markdown("run **`ls`** now", &attributes), "run \x1b[1m`ls`\x1b[0m now\n");
        // Spaces inside code are code: none of them is dropped.
        assert_eq!(plain("`a   b`", 80), "`a   b`\n");
        // Markdown inside code is not Markdown.
        assert_eq!(plain("`*a* $x$ <b> [c](d)`", 80), "`*a* $x$ <b> [c](d)`\n");
    }

    #[test]
    fn links_are_osc_8_hyperlinks_with_underlined_text() {
        assert_eq!(
            colored("See [the *fine* manual](https://example.com/a?b=c#d) now.", 80),
            "See \x1b]8;;https://example.com/a?b=c#d\x1b\\\x1b[4;38;2;108;182;255mthe \x1b[0;3;4;38;2;108;182;255mfine\
             \x1b[0;4;38;2;108;182;255m manual\x1b]8;;\x1b\\\x1b[0m now.\n"
        );
        // A hyperlink is closed at the end of a line and opened again on the next.
        assert_eq!(
            colored("[one two three](https://x.org)", 10),
            "\x1b]8;;https://x.org\x1b\\\x1b[4;38;2;108;182;255mone two\x1b]8;;\x1b\\\x1b[0m\n\
             \x1b]8;;https://x.org\x1b\\\x1b[4;38;2;108;182;255mthree\x1b]8;;\x1b\\\x1b[0m\n"
        );
        // Bare addresses and e-mail addresses in angle brackets are links to themselves.
        let (text, sequences) = take_apart(&colored("<https://x.org/> and <me@x.org>", 80));
        assert_eq!(text, "https://x.org/ and me@x.org\n");
        assert!(sequences.contains(&Sequence::Hyperlink("https://x.org/".into())));
        assert!(sequences.contains(&Sequence::Hyperlink("mailto:me@x.org".into())));
        // A reference link is resolved.
        assert!(colored("[a][ref]\n\n[ref]: https://r.example/", 80).contains("\x1b]8;;https://r.example/\x1b\\"));
    }

    #[test]
    fn a_link_that_cannot_be_a_hyperlink_shows_its_address() {
        // Plain output cannot carry an address invisibly.
        assert_eq!(
            plain("See [the manual](https://example.com/) now.", 80),
            "See the manual (https://example.com/) now.\n"
        );
        // The address is not said twice.
        assert_eq!(plain("<https://x.org/> and <me@x.org>", 80), "https://x.org/ and me@x.org\n");
        // An address without a scheme means nothing to a terminal: underlined, and written out.
        assert_eq!(colored("[next](other.md#top)", 80), "\x1b[4;38;2;108;182;255mnext\x1b[0m (other.md#top)\n");
        assert_eq!(
            colored("[up](#top) [empty]()", 80),
            "\x1b[4;38;2;108;182;255mup\x1b[0m (#top) \x1b[4;38;2;108;182;255mempty\x1b[0m\n"
        );
        // So is one that is too long to be one.
        let long = format!("https://example.com/{}", "a".repeat(3000));
        let (text, sequences) = take_apart(&colored(&format!("[x]({long})"), 1000));
        assert!(text.starts_with("x\n(https://example.com/aaaa"), "{text:?}");
        assert!(!sequences.iter().any(|sequence| matches!(sequence, Sequence::Hyperlink(_))));
    }

    #[test]
    fn images_are_their_description_and_their_address() {
        assert_eq!(plain("![a cat](cat.png \"title\")", 80), "[image: a cat] (cat.png)\n");
        assert_eq!(plain("![](cat.png)", 80), "[image] (cat.png)\n");
        assert_eq!(
            colored("![a *cat*](https://x.org/cat.png)", 80),
            "\x1b]8;;https://x.org/cat.png\x1b\\\x1b[4;38;2;108;182;255m[image: a \x1b[0;3;4;38;2;108;182;255mcat\
             \x1b[0;4;38;2;108;182;255m]\x1b]8;;\x1b\\\x1b[0m\n"
        );
        // An image that is a link (a badge) leads where the link leads.
        assert_eq!(
            plain("[![build](badge.svg)](https://ci.example/)", 80),
            "[image: build] (https://ci.example/)\n"
        );
        let (text, sequences) =
            take_apart(&colored("[![build](https://x.org/badge.svg)](https://ci.example/)", 80));
        assert_eq!(text, "[image: build]\n");
        let addresses: Vec<&Sequence> =
            sequences.iter().filter(|sequence| matches!(sequence, Sequence::Hyperlink(_))).collect();
        assert_eq!(
            addresses,
            [&Sequence::Hyperlink("https://ci.example/".into()), &Sequence::Hyperlink(String::new())]
        );
    }

    #[test]
    fn lists_hang_from_their_markers_and_nest() {
        let text = "\
- first
- second item that is long enough to wrap
  - nested
    - deeper
      - deepest
  - back
- third
";
        assert_eq!(
            plain(text, 24),
            "\
• first
• second item that is
  long enough to wrap
  ◦ nested
    ▪ deeper
      • deepest
  ◦ back
• third
"
        );
        assert_eq!(colored("- a", 24), "\x1b[38;2;128;136;153m•\x1b[0m a\n");
        // Other blocks inside an item are indented with it.
        assert_eq!(
            plain("- item\n\n  more of it\n\n  > quoted\n- next\n", 24),
            "• item\n\n  more of it\n\n  │ quoted\n\n• next\n"
        );
        // An item with nothing in it is still an item.
        assert_eq!(plain("- a\n-\n- c\n", 24), "• a\n•\n• c\n");
    }

    #[test]
    fn numbered_lists_start_where_the_document_says_and_line_up() {
        assert_eq!(
            plain("8. eight\n9. nine\n10. ten that wraps\n", 12),
            " 8. eight\n 9. nine\n10. ten that\n    wraps\n"
        );
        assert_eq!(plain("1) a\n1) b\n1) c\n", 12), "1. a\n2. b\n3. c\n");
        assert_eq!(plain("0. zero\n", 12), "0. zero\n");
        // The largest number there is does not wrap around.
        assert_eq!(plain("999999999. a\n1. b\n", 80), " 999999999. a\n1000000000. b\n");
    }

    #[test]
    fn a_list_with_blank_lines_between_its_items_keeps_them() {
        assert_eq!(plain("- a\n- b\n", 24), "• a\n• b\n");
        assert_eq!(plain("- a\n\n- b\n", 24), "• a\n\n• b\n");
        assert_eq!(plain("1. a\n\n   more\n2. b\n", 24), "1. a\n\n   more\n\n2. b\n");
    }

    #[test]
    fn task_lists_show_their_check_boxes() {
        assert_eq!(plain("- [x] done\n- [ ] to do\n- neither\n", 24), "[x] done\n[ ] to do\n•   neither\n");
        assert_eq!(plain("1. [x] done\n2. [ ] to do\n", 24), "1. [x] done\n2. [ ] to do\n");
    }

    #[test]
    fn block_quotes_have_a_bar_and_alerts_a_name() {
        assert_eq!(
            plain("> one two three four\n>\n> five\n> > inner\n", 12),
            "│ one two\n│ three four\n│\n│ five\n│\n│ │ inner\n"
        );
        assert_eq!(colored("> a", 12), "\x1b[38;2;128;136;153m│\x1b[0m a\n");
        assert_eq!(plain("> [!WARNING]\n> Hot.\n", 40), "│ Warning\n│ Hot.\n");
        assert_eq!(
            colored("> [!NOTE]\n> x\n", 40).lines().next(),
            Some("\x1b[38;2;128;136;153m│\x1b[0m \x1b[1;38;2;128;136;153mNote\x1b[0m")
        );
        // A quote in a list in a quote.
        assert_eq!(plain("> - a\n>   > b\n", 40), "│ • a\n│   │ b\n");
    }

    #[test]
    fn code_blocks_are_kept_as_written_indented_and_labelled() {
        let text = "\
```rust,no_run
fn main() {
\tlet  x = 1;

    *not emphasis* $not math$ <b>
}
```
";
        assert_eq!(
            plain(text, 80),
            "  rust:\n    fn main() {\n        let  x = 1;\n\n        *not emphasis* $not math$ <b>\n    }\n"
        );
        assert_eq!(
            colored("```sh\nls\n```", 80),
            "  \x1b[38;2;128;136;153msh:\x1b[0m\n    \x1b[38;2;229;181;108mls\x1b[0m\n"
        );
        // A line of code is never wrapped or cut: the terminal wraps it and still knows it is
        // one line, so that a command copied from it arrives whole.
        let long = format!("curl {} | sh", "x".repeat(200));
        assert_eq!(plain(&format!("```\n{long}\n```"), 40), format!("    {long}\n"));
        // Code set off by indentation has no label; neither has a fence without a language.
        assert_eq!(plain("text\n\n    indented\n      more\n", 80), "text\n\n    indented\n      more\n");
        assert_eq!(plain("~~~\na\n~~~\n", 80), "    a\n");
        // An empty block, and one that the document ends in the middle of.
        assert_eq!(plain("```c\n```\n", 80), "  c:\n");
        assert_eq!(plain("```\nunfinished", 80), "    unfinished\n");
        // Tabs go to the next multiple of four columns of the code.
        assert_eq!(plain("```\na\tb\n\tc\n日\td\n```", 80), "    a   b\n        c\n    日  d\n");
    }

    #[test]
    fn tables_have_borders_and_columns_as_wide_as_their_content() {
        let text = "\
| Name | Count | Note |
|:-----|------:|:----:|
| alpha | 1 | a |
| b | 1000 | long |
";
        assert_eq!(
            plain(text, 80),
            "\
┌───────┬───────┬──────┐
│ Name  │ Count │ Note │
├───────┼───────┼──────┤
│ alpha │     1 │  a   │
│ b     │  1000 │ long │
└───────┴───────┴──────┘
"
        );
        // The header is bold, the borders are muted.
        let output = colored("| a |\n|---|\n| b |\n", 80);
        assert_eq!(
            output,
            "\x1b[38;2;128;136;153m┌───┐\x1b[0m\n\
             \x1b[38;2;128;136;153m│\x1b[0m \x1b[1ma\x1b[0m \x1b[38;2;128;136;153m│\x1b[0m\n\
             \x1b[38;2;128;136;153m├───┤\x1b[0m\n\
             \x1b[38;2;128;136;153m│\x1b[0m b \x1b[38;2;128;136;153m│\x1b[0m\n\
             \x1b[38;2;128;136;153m└───┘\x1b[0m\n"
        );
        // Wide characters keep the borders in line; a missing cell is an empty one.
        assert_eq!(
            plain("| 名前 | 値 |\n|---|---|\n| 日本語 |\n| a | b | c |\n", 80),
            "\
┌────────┬────┐
│ 名前   │ 値 │
├────────┼────┤
│ 日本語 │    │
│ a      │ b  │
└────────┴────┘
"
        );
        // A table with a header only, and one inside a quote.
        assert_eq!(plain("| a | b |\n|---|---|\n", 80), "┌───┬───┐\n│ a │ b │\n└───┴───┘\n");
        assert_eq!(plain("> | a |\n> |---|\n> | b |\n", 80), "│ ┌───┐\n│ │ a │\n│ ├───┤\n│ │ b │\n│ └───┘\n");
    }

    #[test]
    fn a_table_wider_than_the_terminal_wraps_its_widest_columns() {
        let text = "\
| Key | Description | N |
|-----|-------------|--:|
| width | the width of the terminal in columns | 80 |
| images | whether formulas are drawn | 1 |
";
        let output = plain(text, 40);
        assert_eq!(
            output,
            "\
┌────────┬────────────────────────┬────┐
│ Key    │ Description            │  N │
├────────┼────────────────────────┼────┤
│ width  │ the width of the       │ 80 │
│        │ terminal in columns    │    │
├────────┼────────────────────────┼────┤
│ images │ whether formulas are   │  1 │
│        │ drawn                  │    │
└────────┴────────────────────────┴────┘
"
        );
        // Every line is exactly as wide as the terminal, down to the width at which the
        // columns would get too narrow to read; from there on see the next test.
        for width in 24..=80 {
            let output = plain(text, width);
            assert!(output.starts_with('┌'), "{width}: {output}");
            assert!(output.lines().all(|line| text_width(line) == width.min(54)), "{width}: {output}");
        }
        assert!(plain(text, 23).starts_with("Key │ Description │ N\n"));
        // Two long columns share the room.
        assert_eq!(fit_columns(&[30, 3, 50], &[2, 2, 2], 43), Some(vec![20, 3, 20]));
        assert_eq!(fit_columns(&[30, 3, 50], &[2, 2, 2], 44), Some(vec![21, 3, 20]));
        assert_eq!(fit_columns(&[30, 3, 50], &[2, 2, 2], 83), Some(vec![30, 3, 50]));
        assert_eq!(fit_columns(&[30, 3, 50], &[6, 3, 6], 15), Some(vec![6, 3, 6]));
        assert_eq!(fit_columns(&[30, 3, 50], &[6, 3, 6], 14), None);
        // A column is never narrower than what it cannot do without.
        assert_eq!(fit_columns(&[30, 30], &[25, 2], 40), Some(vec![25, 15]));
    }

    #[test]
    fn a_table_with_more_columns_than_fit_becomes_paragraphs() {
        let header: String = (0..30).map(|column| format!("| h{column} ")).collect::<String>() + "|\n";
        let rule = "|---".repeat(30) + "|\n";
        let row: String = (0..30).map(|column| format!("| cell{column} ")).collect::<String>() + "|\n";
        let output = plain(&format!("{header}{rule}{row}"), 40);
        assert!(output.starts_with("h0 │ h1 │ h2 │ h3 │ h4 │ h5 │ h6 │ h7 │\nh8 │ h9 │"), "{output}");
        assert!(output.contains("cell28 │ cell29\n"), "{output}");
        assert!(widest_line(&output) <= 40, "{output}");
        // A thousand columns, too.
        let wide = format!("{}|\n{}|\n{}|\n", "|a".repeat(1000), "|-".repeat(1000), "|b".repeat(1000));
        assert!(widest_line(&plain(&wide, 80)) <= 80);
    }

    #[test]
    fn rules_span_the_width() {
        assert_eq!(plain("a\n\n---\n\nb", 12), "a\n\n────────────\n\nb\n");
        assert_eq!(colored("***", 10), "\x1b[38;2;128;136;153m──────────\x1b[0m\n");
        assert_eq!(plain("> ---", 12), "│ ──────────\n");
    }

    #[test]
    fn html_is_shown_as_code_or_left_out() {
        // Tags in a line are left out and their text stays; a line break is a line break.
        assert_eq!(
            plain("Press <kbd>Ctrl</kbd>+<kbd>C</kbd><br>twice<BR/>or <!-- not --> thrice.", 80),
            "Press Ctrl+C\ntwice\nor thrice.\n"
        );
        // A block of HTML is shown as it is; a comment is not for the reader.
        assert_eq!(
            plain("<div align=\"center\">\n  <b>x</b>\n</div>\n", 80),
            "  html:\n    <div align=\"center\">\n      <b>x</b>\n    </div>\n"
        );
        assert_eq!(plain("a\n\n<!-- a comment\nover two lines -->\n\nb", 80), "a\n\nb\n");
    }

    #[test]
    fn footnotes_are_numbered_marks_and_hanging_notes() {
        assert_eq!(
            plain("Said so.[^1] And again.[^long]\n\n[^1]: First note,\n    which wraps.\n[^long]: Second.\n", 22),
            "Said so.[1] And\nagain.[long]\n\n[1] First note, which\n    wraps.\n\n[long] Second.\n"
        );
    }

    #[test]
    fn front_matter_is_shown_as_code() {
        assert_eq!(plain("---\ntitle: x\n---\n\n# T\n", 80), "  yaml:\n    title: x\n\nT\n═══\n");
    }

    #[test]
    fn formulas_are_shown_as_their_source_when_images_are_off() {
        let text = "Since $E = mc^2$, we get\n\n$$\n\\frac{a}{b}\n$$\n\nand\n\n```math\nx^2\n```\n";
        assert_eq!(plain(text, 80), "Since $E = mc^2$, we get\n\n$$\\frac{a}{b}$$\n\nand\n\n$$x^2$$\n");
        assert_eq!(
            colored("Since $E = mc^2$.", 80),
            "Since \x1b[38;2;229;181;108;48;2;43;47;58m$E = mc^2$\x1b[0m.\n"
        );
        // Asking for images in plain text changes nothing: an image is an escape sequence.
        let plain_with_images = MarkdownOptions { images: true, ..MarkdownOptions::plain(80) };
        assert_eq!(render_markdown(text, &plain_with_images), plain(text, 80));
        // A formula in the middle of a paragraph that is written with two dollars gets its own line.
        assert_eq!(plain("before $$x$$ after", 80), "before\n$$x$$\nafter\n");
    }

    #[test]
    fn formulas_become_inline_images_sized_in_cells() {
        let output = with_images("Since $E = mc^2$, we get $x$.", 80);
        let (text, sequences) = take_apart(&output);
        let pictures = images(&output);
        assert_eq!(pictures.len(), 2);
        let (columns, rows, png) = &pictures[0];
        // One row tall and a few letters wide; the text goes on right after it.
        assert_eq!(*rows, 1);
        assert!((5..=9).contains(columns), "{columns}");
        assert_eq!(text, format!("Since {}, we get {}.\n", "▒".repeat(*columns), "▒".repeat(pictures[1].0)));
        assert!(pictures[1].0 < *columns);
        assert!(!sequences.iter().any(|sequence| matches!(sequence, Sequence::CursorUp(_))));
        // The picture covers its cells exactly, so that the terminal does not scale it.
        let mut reader = png::Decoder::new(&png[..]).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((frame.width as usize, frame.height as usize), (columns * 9, rows * 18));
        // Light ink for a dark background, on nothing.
        let pixels = pixels[..frame.buffer_size()].as_chunks::<4>().0;
        assert!(pixels.contains(&[0xe6, 0xe6, 0xe6, 0xff]));
        assert!(pixels.iter().filter(|px| px[3] == 0).count() > pixels.len() / 2);

        // The cell size sets the size of the picture, and the theme its colour.
        let large = MarkdownOptions {
            cell_width: 18,
            cell_height: 36,
            theme: MarkdownTheme::light(),
            ..MarkdownOptions::default()
        };
        let (large_columns, large_rows, large_png) = images(&render_markdown("$E = mc^2$", &large)).remove(0);
        assert_eq!(large_rows, 1);
        assert!(large_columns.abs_diff(*columns) <= 1, "{columns} and {large_columns}");
        let mut reader = png::Decoder::new(&large_png[..]).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((frame.width as usize, frame.height), (large_columns * 18, 36));
        assert!(pixels.as_chunks::<4>().0.contains(&[0x20, 0x20, 0x20, 0xff]));
        // A cell size that cannot be true is replaced by the default.
        let absurd = MarkdownOptions { cell_width: 0, cell_height: u32::MAX, ..MarkdownOptions::default() };
        assert_eq!(render_markdown("$E = mc^2$", &absurd), with_images("$E = mc^2$", 80));
    }

    #[test]
    fn a_formula_taller_than_a_row_gets_rows_above_its_line() {
        // A fraction in a line of text: two rows. The row above is made first, the image is
        // started one row up, and the text of the line stays in one row.
        let output = with_images("> half is $\\frac{1}{2}$ of it", 40);
        let (text, sequences) = take_apart(&output);
        let (columns, rows, _) = images(&output).remove(0);
        assert_eq!(rows, 2);
        assert_eq!(text, format!("│\n│ half is {} of it\n", "▒".repeat(columns)));
        let up =
            sequences.iter().position(|sequence| *sequence == Sequence::CursorUp(1)).expect("the cursor goes up");
        assert!(matches!(sequences[up + 1], Sequence::Image { rows: 2, .. }));

        // A formula on lines of its own: set in by two columns, in display style (taller).
        let output = with_images("so\n\n$$\\sum_{k=1}^{n} k^2$$\n\nholds", 40);
        let (columns, rows, _) = images(&output).remove(0);
        assert!(rows >= 3, "{rows}");
        let blank = "\n".repeat(rows - 1);
        assert_eq!(shown(&output), format!("so\n\n{blank}  {}\n\nholds\n", "▒".repeat(columns)));
        assert!(take_apart(&output).1.contains(&Sequence::CursorUp(rows - 1)));

        // In a table the borders go on beside the image.
        let output = with_images("| a | b |\n|---|---|\n| $\\frac{1}{2}$ | x |\n", 40);
        let (columns, _, _) = images(&output).remove(0);
        let (bar, picture) = ("─".repeat(columns + 2), "▒".repeat(columns));
        let pad = " ".repeat(columns - 1);
        assert_eq!(
            shown(&output),
            format!("┌{bar}┬───┐\n│ a{pad} │ b │\n├{bar}┼───┤\n│ {pad}  │   │\n│ {picture} │ x │\n└{bar}┴───┘\n")
        );
    }

    #[test]
    fn a_formula_that_cannot_be_drawn_is_shown_as_its_source() {
        // Wrong TeX.
        assert_eq!(
            shown(&with_images("Now $\\frac{a}{b$ and $\\nosuchcommand$.", 80)),
            "Now $\\frac{a}{b$ and $\\nosuchcommand$.\n"
        );
        assert_eq!(
            shown(&with_images("$$\\begin{pmatrix} a \\end{bmatrix}$$", 80)),
            "$$\\begin{pmatrix} a \\end{bmatrix}$$\n"
        );
        // Wider than the line it would stand in.
        let wide = format!("${}$", "x + ".repeat(40) + "x");
        let output = with_images(&wide, 30);
        assert!(images(&output).is_empty());
        assert!(widest_line(&output) <= 30);
        assert_eq!(images(&with_images(&wide, 200)).len(), 1);
        // Too large for any picture.
        assert!(images(&with_images("$\\rule{100000em}{100000em}$ $\\hspace{1000000em}x$", 80)).is_empty());
    }

    #[test]
    fn the_same_formula_is_rendered_once_and_a_flood_of_formulas_is_bounded() {
        // Two thousand different formulas are drawn, the rest shown as source.
        let flood: String = (0..MAX_FORMULAS + 50).map(|index| format!("$x_{{{index}}}$\n")).collect();
        let output = with_images(&flood, 80);
        assert_eq!(images(&output).len(), MAX_FORMULAS);
        assert!(shown(&output).contains(&format!("$x_{{{}}}$", MAX_FORMULAS + 49)));
        // The same one over and over is one formula.
        let same = "$a^2$ ".repeat(MAX_FORMULAS + 50);
        let pictures = images(&with_images(&same, 80));
        assert_eq!(pictures.len(), MAX_FORMULAS + 50);
        assert!(pictures.iter().all(|picture| *picture == pictures[0]));
    }

    #[test]
    fn dollar_amounts_are_not_formulas() {
        // In colour, with images off, a formula is the only thing here with a background.
        let formulas = |text: &str| -> Vec<String> {
            let output = colored(text, 1000);
            let mut found = Vec::new();
            for part in output.split(";48;2;43;47;58m").skip(1) {
                found.push(part.split("\x1b[0m").next().unwrap().to_string());
            }
            found
        };
        for money in [
            "It costs $5 and then $10 more.",
            "Between $20,000 and $30,000.",
            "A range of $5-$6, or $5–$6, or $5/$10.",
            "US$5 and US$6, or A$7 and A$8.",
            "Only $5.",
            "5$ and 6$ are written the other way round.",
            "($5) [$6] $7, $8; $9.",
            "Escaped: \\$x\\$ and \\$5 or $6\\$.",
            "$ x$ and $x $ have spaces inside.",
        ] {
            assert_eq!(formulas(money), Vec::<String>::new(), "{money}");
            assert!(!contains_math(money), "{money}");
            // What is not a formula is shown as it was written.
            assert_eq!(plain(money, 1000).trim_end(), money.replace('\\', ""), "{money}");
        }
        for (text, expected) in [
            ("The $x$-axis, the $n$th term ($y$) and **$z$**.", vec!["$x$", "$n$", "$y$", "$z$"]),
            ("$a$ and $b$", vec!["$a$", "$b$"]),
            ("Mixed: $5 for $x$ of them.", vec!["$x$"]),
            ("Price $p$ is $5.", vec!["$p$"]),
            // The one that still goes wrong, as documented.
            ("It costs $5, in total$ now.", vec!["$5, in total$"]),
        ] {
            assert_eq!(formulas(text), expected, "{text}");
            assert!(contains_math(text), "{text}");
        }
    }

    #[test]
    fn unbalanced_dollars_and_other_loose_ends_are_text() {
        for text in [
            "$",
            "$$",
            "$$$",
            "a $ b",
            "$x",
            "x$",
            "$$x$",
            "$x$$",
            "$$\nx\n",
            "*a",
            "**a*",
            "[a](",
            "`a",
            "~~a",
            "| a |\n|--",
            "\\",
        ] {
            let output = plain(text, 80);
            assert!(!output.is_empty(), "{text:?}");
            assert_eq!(colored(text, 80).matches("\x1b]").count(), 0, "{text:?}");
        }
        assert_eq!(plain("a $ b $ c", 80), "a $ b $ c\n");
        assert_eq!(plain("$x", 80), "$x\n");
        assert_eq!(plain(&"$".repeat(101), 200).matches('$').count(), 101);
        // Ten thousand lonely dollars and brackets are not a problem either.
        for piece in ["$a ", "$", "[", "*", "`", "<", "![", "|"] {
            let text = piece.repeat(10_000);
            assert!(widest_line(&colored(&text, 80)) <= 80, "{piece:?}");
        }
    }

    #[test]
    fn contains_math_finds_formulas_and_nothing_else() {
        assert!(contains_math("text $x$ text"));
        assert!(contains_math("$$\nx\n$$"));
        assert!(contains_math("- item\n\n  ```math\n  x\n  ```\n"));
        assert!(contains_math("| a |\n|---|\n| $x$ |\n"));
        for text in
            ["", "plain", "$5 and $6", "`$x$`", "```\n$x$\n```", "```rust\nx\n```", "\\$x\\$", "<!-- $x$ -->"]
        {
            assert!(!contains_math(text), "{text:?}");
        }
    }

    #[test]
    fn control_characters_in_the_document_do_not_reach_the_terminal() {
        let hostile = "\
# Title \x1b[31m red \x1b]0;owned\x07

Text \x1b[2J\x1b[H cleared, bell \x07, backspace \x08\x08, CSI \u{9b}31m, OSC \u{9d}0;x\u{9c}, DCS \u{90}q\x1b\\, null \0, DEL \x7f.
A carriage\rreturn and a form\x0cfeed and a vertical\x0btab.

- item \x1b[1A up
- `code \x1b[0m here`

> quote \x1b]8;;http://evil.example/\x1b\\link\x1b]8;;\x1b\\

```\x1b[5m
code \x1b]1337;File=inline=1:AAAA\x07 block \x1bc
\x1b[?1049h
```

| a \x1b[7m | b |
|---|---|
| \x1b(0 | \x0e |

$\\text{\x1b[31m}$ and $$\x1b]52;c;AAAA\x07$$

[^\x1b[1m]: note \x1b[2m
<div>\x1b[3m</div>
";
        for options in [
            MarkdownOptions::plain(40),
            MarkdownOptions { width: 40, styling: Styling::Attributes, ..MarkdownOptions::default() },
            MarkdownOptions { width: 40, images: false, ..MarkdownOptions::default() },
            MarkdownOptions { width: 40, ..MarkdownOptions::default() },
        ] {
            let output = render_markdown(hostile, &options);
            // `take_apart` panics on any control character and on any escape sequence that
            // is not the renderer's own.
            let (text, sequences) = take_apart(&output);
            assert!(text.contains("Title \u{fffd}[31m red \u{fffd}]0;owned\u{fffd}"), "{text}");
            assert!(text.contains("code \u{fffd}]1337;File=inline=1:AAAA\u{fffd} block \u{fffd}c"), "{text}");
            assert!(text.contains("form\u{fffd}feed"), "{text}");
            // None of the document's own sequences came through as a sequence.
            assert!(
                !sequences
                    .iter()
                    .any(|sequence| matches!(sequence, Sequence::Hyperlink(address) if address.contains("evil")))
            );
            assert!(!sequences.iter().any(|sequence| matches!(sequence, Sequence::CursorUp(_))));
            if options.styling == Styling::Plain {
                assert!(sequences.is_empty(), "{sequences:?}");
            }
        }
    }

    #[test]
    fn a_link_address_cannot_end_its_escape_sequence_early() {
        // In angle brackets an address may hold nearly anything, an escape character included.
        let text = "[click](<https://ok.example/\x1b\\\x1b]8;;https://evil.example/\x07 a b\u{9c}é>)";
        let (shown, sequences) = take_apart(&colored(text, 200));
        assert_eq!(shown, "click\n");
        let addresses: Vec<&Sequence> =
            sequences.iter().filter(|sequence| matches!(sequence, Sequence::Hyperlink(_))).collect();
        assert_eq!(
            addresses,
            [
                &Sequence::Hyperlink(
                    "https://ok.example/%1B\\%1B]8;;https://evil.example/%07%20a%20b%C2%9C%C3%A9".into()
                ),
                &Sequence::Hyperlink(String::new())
            ]
        );
        // Shown as text instead, it is cleaned like any other text.
        assert_eq!(
            plain(text, 200),
            "click (https://ok.example/\u{fffd}\\\u{fffd}]8;;https://evil.example/\u{fffd} a b\u{fffd}é)\n"
        );
        assert_eq!(hyperlink_address("https://x.org/a?b=c#d"), Some("https://x.org/a?b=c#d".into()));
        assert_eq!(hyperlink_address("mailto:me@x.org"), Some("mailto:me@x.org".into()));
        for not_absolute in ["other.md", "#top", "/etc/passwd", "../x", "", ":x", "1a:x", "a b:c", "ż:x"] {
            assert_eq!(hyperlink_address(not_absolute), None, "{not_absolute:?}");
        }
    }

    #[test]
    fn deep_nesting_is_laid_out_at_a_fixed_depth_without_exhausting_the_stack() {
        // Ten thousand quotes in one line, and as many again on the next.
        let quotes = format!("{}deep\n{}still\n", "> ".repeat(10_000), ">".repeat(10_000));
        let output = plain(&quotes, 80);
        assert!(output.contains("deep still"), "{}", &output[..200.min(output.len())]);
        assert!(widest_line(&output) <= 80);
        // Bars are drawn while there is room for text beside them, and no further.
        let bars = output.lines().next().unwrap().matches('│').count();
        assert_eq!(bars, MAX_DEPTH - 1);
        assert_eq!(plain(&quotes, 20).lines().next().unwrap().matches('│').count(), 7);

        // Three hundred lists inside each other.
        let lists: String = (0..300).map(|level| format!("{}- level {level}\n", "  ".repeat(level))).collect();
        let output = plain(&lists, 60);
        assert!(output.contains("level 299"));
        assert!(widest_line(&output) <= 60);
        assert_eq!(output.lines().count(), 300);
        // Lists and quotes in turn, in colour.
        let mixed: String = (0..200).map(|level| "> - ".repeat(level) + "x\n").collect();
        assert!(widest_line(&colored(&mixed, 30)) <= 30);
    }

    #[test]
    fn no_line_is_wider_than_the_terminal() {
        for width in *WIDTH_RANGE.start()..=130 {
            for options in [
                MarkdownOptions::plain(width),
                MarkdownOptions { width, images: false, ..MarkdownOptions::default() },
                MarkdownOptions { width, ..MarkdownOptions::default() },
            ] {
                let output = render_markdown(EVERYTHING, &options);
                assert!(widest_line(&output) <= width, "at {width} columns:\n{}", shown(&output));
                // Nothing was lost on the way.
                let text = shown(&output).replace(['\n', ' ', '│'], "");
                for word in [
                    "title",
                    "emphasised",
                    "coded",
                    "Supercalifragilisticexpialidocious-and-then-some",
                    "three",
                    "five",
                    "12345",
                    "note",
                ] {
                    assert!(text.contains(word), "{word} at {width} columns:\n{}", shown(&output));
                }
            }
        }
    }

    /// Whether a document has a code block somewhere in it: the one thing that may be wider
    /// than the terminal.
    fn has_code(blocks: &[Block]) -> bool {
        blocks.iter().any(|block| match block {
            Block::Code { .. } => true,
            Block::Quote { blocks, .. } | Block::Footnote { blocks, .. } => has_code(blocks),
            Block::List { items, .. } => items.iter().any(|item| has_code(&item.blocks)),
            _ => false,
        })
    }

    #[test]
    fn documents_thrown_together_at_random_are_laid_out_within_the_width() {
        // Pieces of Markdown, of text that looks like it, and of things no document should hold.
        const PIECES: &[&str] = &[
            "word",
            "a",
            "longer-word-with-hyphens",
            "日本語",
            "é",
            " ",
            " ",
            " ",
            "  ",
            "\n",
            "\n",
            "\n\n",
            "\n\n",
            "# ",
            "## ",
            "#### ",
            "- ",
            "* ",
            "1. ",
            "10) ",
            "- [x] ",
            "  - ",
            "    ",
            "> ",
            "> > ",
            ">",
            "---",
            "===",
            "*",
            "**",
            "_",
            "~~",
            "`",
            "```",
            "~~~",
            "$",
            "$$",
            "$x^2$",
            "$\\frac{a}{b}$",
            "$5",
            "\\$",
            "\\",
            "|",
            " | ",
            "|---|---|",
            "|:-:|",
            "[",
            "]",
            "](",
            ")",
            "[a](https://x.org/)",
            "![",
            "<",
            ">",
            "<br>",
            "<div>",
            "<!--",
            "-->",
            "[^1]",
            "[^1]: ",
            "&amp;",
            "&",
            "\t",
            "\r",
            "\x1b[31m",
            "\x1b]8;;x\x07",
            "\u{9b}",
            "\0",
            "\u{feff}",
            "\u{200d}",
            "\u{202e}",
            "👩\u{200d}👩\u{200d}👧",
            "e\u{301}",
            ":",
            "!",
            "0",
            "9",
        ];
        let mut state: u64 = 0x5eed_1234_abcd_ef01;
        let mut next = |below: usize| -> usize {
            // A linear congruential generator: the same documents on every run.
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize % below
        };
        let mut without_code = 0;
        for round in 0..400 {
            let document: String = (0..next(120) + 1).map(|_| PIECES[next(PIECES.len())]).collect();
            let width = 10 + next(90);
            let defaults = MarkdownOptions::default();
            let mut builder = Builder::new(&defaults);
            events(&document).for_each(|event| builder.event(event));
            let code = has_code(&builder.finish().0);
            without_code += usize::from(!code);
            for options in [
                MarkdownOptions::plain(width),
                MarkdownOptions { width, images: false, ..MarkdownOptions::default() },
                MarkdownOptions { width, ..MarkdownOptions::default() },
            ] {
                // `take_apart`, inside `widest_line`, panics on anything that should not be there.
                let output = render_markdown(&document, &options);
                let widest = widest_line(&output);
                assert!(code || widest <= width, "round {round}, {widest} > {width}: {document:?}\n{output}");
                assert_eq!(render_markdown(&document, &options), output, "round {round}: {document:?}");
            }
        }
        // Enough of them had no code block, so the width was really checked.
        assert!(without_code >= 150, "{without_code}");
    }

    #[test]
    fn the_width_is_taken_into_its_range() {
        let text = "one two three four five six\n\n---\n";
        assert_eq!(plain(text, 0), plain(text, 10));
        assert_eq!(plain(text, 3), "one two\nthree four\nfive six\n\n──────────\n");
        assert_eq!(plain(text, usize::MAX), plain(text, 1000));
        assert_eq!(widest_line(&plain(text, usize::MAX)), 1000);
    }

    #[test]
    fn the_same_document_gives_the_same_output() {
        let options = MarkdownOptions { width: 60, ..MarkdownOptions::default() };
        let first = render_markdown(EVERYTHING, &options);
        assert_eq!(render_markdown(EVERYTHING, &options), first);
        assert!(first.ends_with('\n') && !first.ends_with("\n\n"));
    }

    #[test]
    fn options_can_cross_threads() {
        fn sendable<T: Send + Sync>() {}
        sendable::<MarkdownOptions>();
    }
}
