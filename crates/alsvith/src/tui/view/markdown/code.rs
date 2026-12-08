use alsvith_local::config::presentation::CodeBlocks;
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    safe_text,
    tui::view::{Palette, clipped, literal_rows},
};

pub(super) fn lines(
    source: &str,
    width: usize,
    language: &str,
    settings: &CodeBlocks,
    palette: Palette,
) -> Vec<Line<'static>> {
    let source = safe_text(source);
    let digits = source.split('\n').count().to_string().len();
    let numbering = settings.line_numbers && width > digits + 3;
    let number_width = if numbering { digits + 3 } else { 0 };
    let language = safe_text(language);
    let keywords = if settings.highlight_keywords {
        keywords(&language)
    } else {
        ""
    };
    let keyword = palette.style(&settings.keyword_style);
    let number = palette.style(&settings.line_number_style);
    let mut lines = Vec::new();
    if settings.show_language && !language.is_empty() && width >= 2 {
        lines.push(Line::styled(
            clipped(&language, width),
            palette.style(&settings.language_style),
        ));
    }
    for (index, line) in source.split('\n').enumerate() {
        let rows = literal_rows(&line.replace('\t', "    "), width - number_width);
        for (offset, row) in rows.into_iter().enumerate() {
            let mut rendered = tokens(row, keywords, keyword);
            if numbering {
                let prefix = if offset == 0 {
                    format!("{:>digits$} │ ", index + 1)
                } else {
                    format!("{} │ ", " ".repeat(digits))
                };
                rendered.spans.insert(0, Span::styled(prefix, number));
            }
            lines.push(rendered);
        }
    }
    lines
}

fn tokens(row: String, keywords: &str, keyword: Style) -> Line<'static> {
    if keywords.is_empty() {
        return Line::raw(row);
    }
    Line::from_iter(row.split_word_bounds().map(|word| {
        let style = if keywords.split_whitespace().any(|known| known == word) {
            keyword
        } else {
            Style::default()
        };
        Span::styled(word.to_owned(), style)
    }))
}

fn keywords(language: &str) -> &'static str {
    match language {
        "rust" | "rs" => {
            "as async await const else enum fn for if impl let loop match mod move mut pub return self struct trait type use where while"
        }
        "python" | "py" => {
            "and as assert async await class def elif else except for from if import in is lambda not or pass return try while with yield"
        }
        "javascript" | "js" | "typescript" | "ts" => {
            "async await break case class const else export for function if import let new return switch throw try type var while"
        }
        "bash" | "sh" => "case do done else esac fi for function if in then until while",
        _ => "",
    }
}
