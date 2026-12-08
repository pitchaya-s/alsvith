mod code;
mod fences;
mod layout;
mod links;
mod table;
mod wrap;

use std::sync::Arc;

use alsvith_local::config::presentation::{Heading, Markdown};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::{style::Style, text::Span};

use crate::{
    safe_text,
    tui::rendered::{LinkedSpan, RenderedLine},
};

use super::{Palette, blocks::BlockGeometry};
use table::Table;

const MAX_MARKDOWN_FENCE_DEPTH: usize = 4;

pub(super) fn render(
    source: &str,
    width: usize,
    settings: &Markdown,
    palette: Palette,
) -> Vec<RenderedLine> {
    if !settings.enabled {
        let geometry = BlockGeometry::new(settings.paragraphs.size, width);
        let style = palette
            .style(&settings.body)
            .patch(palette.style(&settings.paragraphs.style));
        let rows = wrap::literal(source, geometry.width);
        return geometry.decorate(rows, style);
    }
    let mut layout = Layout {
        settings,
        palette,
        width: width.max(1),
        lines: Vec::new(),
        spans: Vec::new(),
        styles: Vec::new(),
        links: Vec::new(),
        lists: Vec::new(),
        quote_depth: 0,
        heading: None,
        prefix: None,
        code: None,
        table: None,
        fence_depth: 0,
    };
    let source = fences::repair(source);
    for event in parser(&source) {
        layout.event(event);
    }
    layout.flush();
    while layout
        .lines
        .last()
        .is_some_and(|row| row.line.spans.is_empty())
    {
        layout.lines.pop();
    }
    layout.lines
}

pub(super) fn plain(source: &str, width: usize) -> Vec<RenderedLine> {
    let text = safe_text(source).replace('\t', "    ");
    wrap::styled(&[Span::raw(text).into()], width)
}

fn parser(source: &str) -> Parser<'_> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    Parser::new_ext(source, options)
}

struct Layout<'a> {
    settings: &'a Markdown,
    palette: Palette,
    width: usize,
    lines: Vec<RenderedLine>,
    spans: Vec<LinkedSpan>,
    styles: Vec<Style>,
    links: Vec<(Arc<str>, bool)>,
    lists: Vec<Option<u64>>,
    quote_depth: usize,
    heading: Option<Heading>,
    prefix: Option<Span<'static>>,
    code: Option<(String, String)>,
    table: Option<Table>,
    fence_depth: usize,
}

impl Layout<'_> {
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                self.flush();
                self.heading = Some(heading(level));
            }
            Event::End(TagEnd::Heading(_)) => {
                self.flush();
                self.heading = None;
            }
            Event::Start(Tag::Strong) => {
                self.styles.push(self.palette.style(&self.settings.strong))
            }
            Event::Start(Tag::Emphasis) => self
                .styles
                .push(self.palette.style(&self.settings.emphasis)),
            Event::Start(Tag::Strikethrough) => self
                .styles
                .push(self.palette.style(&self.settings.strikethrough)),
            Event::End(TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough) => {
                self.styles.pop();
            }
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                let http = links::is_http(&dest_url);
                self.links.push((Arc::from(dest_url.as_ref()), http));
                self.styles
                    .push(self.palette.style(&self.settings.links.style));
            }
            Event::End(TagEnd::Link | TagEnd::Image) => {
                self.styles.pop();
                if let Some((url, http)) = self
                    .links
                    .pop()
                    .filter(|_| self.settings.links.show_destination)
                {
                    let style = self.palette.style(&self.settings.links.destination_style);
                    self.push_link(" (", style, None);
                    self.push_link(&url, style, http.then(|| url.clone()));
                    self.push_link(")", style, None);
                }
            }
            Event::Start(Tag::BlockQuote(_)) => {
                self.flush();
                self.separate(self.settings.block_quotes.size.before);
                self.quote_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                self.flush();
                self.quote_depth = self.quote_depth.saturating_sub(1);
                self.separate(self.settings.block_quotes.size.after);
            }
            Event::Start(Tag::List(start)) => {
                self.flush();
                self.lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                self.flush();
                self.lists.pop();
                if self.lists.is_empty() {
                    self.separate(self.settings.paragraphs.size.after);
                }
            }
            Event::Start(Tag::Item) => self.list_item(),
            Event::End(TagEnd::Item | TagEnd::HtmlBlock | TagEnd::Paragraph) => self.flush(),
            Event::Start(Tag::CodeBlock(kind)) => {
                self.flush();
                let language = match kind {
                    CodeBlockKind::Indented => String::new(),
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                };
                self.code = Some((language, String::new()));
            }
            Event::End(TagEnd::CodeBlock) => self.finish_code(),
            Event::Start(Tag::Table(alignment)) => {
                self.flush();
                self.table = Some(Table::new(alignment));
            }
            Event::End(TagEnd::TableCell) => {
                if let Some(table) = &mut self.table {
                    table.cell(std::mem::take(&mut self.spans));
                }
            }
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                if let Some(table) = &mut self.table {
                    table.row();
                }
            }
            Event::End(TagEnd::Table) => {
                if let Some(table) = self.table.take() {
                    let settings = &self.settings.tables;
                    let width = self.geometry(settings.size).width;
                    self.emit(
                        table.render(width, settings, self.palette),
                        settings.size,
                        self.palette.style(&settings.style),
                    );
                }
            }
            Event::InlineHtml(tag) if is_line_break(&tag) => self.push("\n", Style::default()),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                if let Some((_, source)) = &mut self.code {
                    source.push_str(&text);
                } else {
                    self.push(&text, Style::default());
                }
            }
            Event::Code(text) => self.push(&text, self.palette.style(&self.settings.inline_code)),
            Event::SoftBreak => self.push(" ", Style::default()),
            Event::HardBreak => self.push("\n", Style::default()),
            Event::TaskListMarker(checked) => {
                let marker = if checked {
                    &self.settings.lists.checked
                } else {
                    &self.settings.lists.unchecked
                };
                self.set_prefix(marker);
            }
            Event::Rule => self.rule(),
            _ => {}
        }
    }

    fn finish_code(&mut self) {
        let Some((language, source)) = self.code.take() else {
            return;
        };
        if self.settings.render_markdown_fences
            && self.fence_depth < MAX_MARKDOWN_FENCE_DEPTH
            && fences::is_markdown(&language)
        {
            let body = fences::repair(&source);
            if self.settings.tables.in_markdown_fences
                || !parser(&body).any(|event| matches!(event, Event::Start(Tag::Table(_))))
            {
                self.fence_depth += 1;
                for event in parser(&body) {
                    self.event(event);
                }
                self.flush();
                self.fence_depth -= 1;
                self.separate(self.settings.code_blocks.size.after);
                return;
            }
        }
        let settings = &self.settings.code_blocks;
        let width = self.geometry(settings.size).width;
        let rows = code::lines(
            source.strip_suffix('\n').unwrap_or(&source),
            width,
            &language,
            settings,
            self.palette,
        );
        self.emit(
            rows.into_iter().map(RenderedLine::from).collect(),
            settings.size,
            self.palette.style(&settings.style),
        );
    }

    fn push(&mut self, text: &str, extra: Style) {
        let url = self
            .links
            .last()
            .and_then(|(url, http)| http.then(|| url.clone()));
        self.push_link(text, extra, url);
    }

    fn push_link(&mut self, text: &str, extra: Style, url: Option<Arc<str>>) {
        let style = self
            .styles
            .iter()
            .fold(Style::default(), |style, next| style.patch(*next));
        self.spans.push(LinkedSpan {
            span: Span::styled(safe_text(text), style.patch(extra)),
            url,
        });
    }
}

fn heading(level: HeadingLevel) -> Heading {
    match level {
        HeadingLevel::H1 => Heading::H1,
        HeadingLevel::H2 => Heading::H2,
        HeadingLevel::H3 => Heading::H3,
        HeadingLevel::H4 => Heading::H4,
        HeadingLevel::H5 => Heading::H5,
        HeadingLevel::H6 => Heading::H6,
    }
}

fn is_line_break(tag: &str) -> bool {
    tag.strip_prefix('<')
        .and_then(|tag| tag.strip_suffix('>'))
        .is_some_and(|tag| {
            let tag = tag.trim_end();
            tag.strip_suffix('/')
                .unwrap_or(tag)
                .trim_end()
                .eq_ignore_ascii_case("br")
        })
}
