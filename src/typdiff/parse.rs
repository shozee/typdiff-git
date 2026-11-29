use typst_syntax::{
    ast::{self, AstNode, Expr},
    is_newline,
};

use super::Block;

/// Parse a Typst source string into a sequence of blocks.
pub fn parse(source: &str) -> Vec<Block> {
    let root = typst_syntax::parse(source);
    let markup: ast::Markup = match root.cast() {
        Some(m) => m,
        None => return Vec::new(),
    };

    let mut blocks = Vec::new();
    parse_markup(markup, &mut blocks);
    blocks
}

fn parse_markup(markup: ast::Markup<'_>, blocks: &mut Vec<Block>) {
    let mut paragraph_buf = String::new();

    let exprs: Vec<_> = markup.exprs().collect();
    for i in 0..exprs.len() {
        let expr = &exprs[i];
        match expr {
            // ---- transparent content-block wrappers (e.g. #abstractblock[...]) ----
            Expr::FuncCall(fc) if is_content_block_wrapper(fc) => {
                flush_paragraph(&mut paragraph_buf, blocks);
                let (prefix, body, suffix) = unpack_content_block_wrapper(fc);
                blocks.push(Block::FuncCall { content: prefix });
                parse_markup(body, blocks);
                blocks.push(Block::FuncCall { content: suffix });
            }

            // ---- block-level elements ----
            Expr::Heading(h) => {
                flush_paragraph(&mut paragraph_buf, blocks);
                let depth = h.depth().get();
                let body_text = markup_text(h.body());
                blocks.push(Block::Heading { depth, body_text });
            }
            Expr::ListItem(li) => {
                flush_paragraph(&mut paragraph_buf, blocks);
                let body_text = markup_text(li.body());
                blocks.push(Block::ListItem { body_text });
            }
            Expr::EnumItem(ei) => {
                flush_paragraph(&mut paragraph_buf, blocks);
                let number = ei.number().map(|n| n as usize);
                let body_text = markup_text(ei.body());
                blocks.push(Block::EnumItem { number, body_text });
            }
            Expr::TermItem(ti) => {
                flush_paragraph(&mut paragraph_buf, blocks);
                let term = markup_text(ti.term());
                let description = markup_text(ti.description());
                blocks.push(Block::TermItem { term, description });
            }
            Expr::Parbreak(_) => {
                flush_paragraph(&mut paragraph_buf, blocks);
                // Collapse consecutive Parbreaks into one. Extra blank lines
                // (e.g. around /* textlint-disable */ comments) are semantically
                // equivalent to a single paragraph break.
                if !matches!(blocks.last(), Some(Block::Parbreak)) {
                    blocks.push(Block::Parbreak);
                }
            }
            Expr::Raw(r) if r.block() => {
                flush_paragraph(&mut paragraph_buf, blocks);
                blocks.push(Block::RawBlock {
                    content: node_text(expr),
                });
            }
            Expr::Equation(eq) if eq.block() => {
                flush_paragraph(&mut paragraph_buf, blocks);
                blocks.push(Block::Equation {
                    block: true,
                    content: node_text(expr),
                });
            }
            Expr::Label(_) if paragraph_buf.trim().is_empty() => {
                flush_paragraph(&mut paragraph_buf, blocks);
                blocks.push(Block::Paragraph {
                    source_text: node_text(expr),
                });
            }

            // ---- inline elements (accumulate into paragraph) ----
            Expr::Space(_) => {
                let text = node_text(expr);
                // Two consecutive Space nodes spanning a newline arise only when
                // a comment was dropped between them (bare \n\n is always a
                // Parbreak token, never two Space nodes). Reconstructing them
                // verbatim would leave a blank or whitespace-only line, which
                // Typst treats as a paragraph break. Drop the buffer's trailing
                // indent and the duplicate newline so the two lines stay in one
                // paragraph. The buffer may end in a newline plus indent when
                // the dropped comment was itself indented.
                let joined = match strip_newline_prefix(&text) {
                    Some(rest) => {
                        let line_start = paragraph_buf.trim_end_matches([' ', '\t']);
                        if line_start.chars().next_back().is_some_and(is_newline) {
                            paragraph_buf.truncate(line_start.len());
                            paragraph_buf.push_str(rest);
                            true
                        } else {
                            false
                        }
                    }
                    None => false,
                };
                if !joined {
                    paragraph_buf.push_str(&text);
                }
            }
            Expr::Text(_)
            | Expr::Linebreak(_)
            | Expr::Escape(_)
            | Expr::Shorthand(_)
            | Expr::SmartQuote(_)
            | Expr::Strong(_)
            | Expr::Emph(_)
            | Expr::Link(_)
            | Expr::Label(_)
            | Expr::Ref(_)
            | Expr::ContentBlock(_) => {
                paragraph_buf.push_str(&node_text(expr));
            }
            // inline raw
            Expr::Raw(_) => {
                paragraph_buf.push_str(&node_text(expr));
            }
            // inline equation
            Expr::Equation(_) => {
                paragraph_buf.push_str(&node_text(expr));
            }

            // ---- everything else: FuncCall, CodeBlock, SetRule, ShowRule, etc. ----
            _ => {
                if is_statement_expr(expr) {
                    flush_paragraph(&mut paragraph_buf, blocks);
                    blocks.push(Block::FuncCall {
                        content: node_text(expr),
                    });
                } else if paragraph_buf.trim().is_empty() {
                    let next = exprs.get(i + 1);
                    if followed_by_inline_content(next) {
                        paragraph_buf.push_str(&node_text(expr));
                    } else {
                        flush_paragraph(&mut paragraph_buf, blocks);
                        blocks.push(Block::FuncCall {
                            content: node_text(expr),
                        });
                    }
                } else {
                    paragraph_buf.push_str(&node_text(expr));
                }
            }
        }
    }

    flush_paragraph(&mut paragraph_buf, blocks);
}

/// Returns true if the function call is a transparent wrapper for content blocks
/// that should be parsed into its inner blocks (e.g. #abstractblock[...]).
fn is_content_block_wrapper(fc: &ast::FuncCall<'_>) -> bool {
    if let Expr::Ident(id) = fc.callee() {
        if matches!(id.as_str(), "abstractblock") {
            return fc
                .args()
                .items()
                .any(|arg| matches!(arg, ast::Arg::Pos(Expr::ContentBlock(_))));
        }
    }
    false
}

/// Unpacks a content-block wrapper function into opening prefix, body markup, and closing suffix.
fn unpack_content_block_wrapper<'a>(
    fc: &'a ast::FuncCall<'a>,
) -> (String, ast::Markup<'a>, String) {
    if let Expr::Ident(id) = fc.callee() {
        for arg in fc.args().items() {
            if let ast::Arg::Pos(Expr::ContentBlock(cb)) = arg {
                return (format!("#{}[\n", id.as_str()), cb.body(), "]\n".to_string());
            }
        }
    }
    unreachable!("caller checked is_content_block_wrapper");
}

/// Returns true if the expression is a statement-level construct or a block-level
/// function call that should always form its own standalone block.
fn is_statement_expr(expr: &Expr<'_>) -> bool {
    match expr {
        Expr::SetRule(_)
        | Expr::ShowRule(_)
        | Expr::ModuleImport(_)
        | Expr::ModuleInclude(_)
        | Expr::LetBinding(_) => true,
        Expr::FuncCall(_) => is_block_level_funccall(expr),
        _ => false,
    }
}

/// Returns true if the next expression represents inline content continuing on the same line.
fn followed_by_inline_content(next_expr: Option<&Expr<'_>>) -> bool {
    match next_expr {
        Some(Expr::Space(s)) => {
            let text = s.to_untyped().clone().into_text();
            !text.chars().any(is_newline)
        }
        Some(
            Expr::Text(_)
            | Expr::Linebreak(_)
            | Expr::Escape(_)
            | Expr::Shorthand(_)
            | Expr::SmartQuote(_)
            | Expr::Strong(_)
            | Expr::Emph(_)
            | Expr::Link(_)
            | Expr::Label(_)
            | Expr::Ref(_)
            | Expr::Raw(_)
            | Expr::Equation(_),
        ) => true,
        _ => false,
    }
}

/// Returns true if the expression is a function call that typically forms
/// its own block element (e.g. #figure, #table, #grid, #align, #block).
fn is_block_level_funccall(expr: &Expr<'_>) -> bool {
    if let Expr::FuncCall(fc) = expr {
        if let Expr::Ident(id) = fc.callee() {
            return matches!(
                id.as_str(),
                "figure"
                    | "table"
                    | "grid"
                    | "block"
                    | "box"
                    | "align"
                    | "pad"
                    | "stack"
                    | "place"
                    | "columns"
                    | "colbreak"
                    | "pagebreak"
            );
        }
    }
    false
}

/// Extract the source text of a Markup body, trimming leading whitespace.
fn markup_text(markup: ast::Markup<'_>) -> String {
    let text = markup.to_untyped().clone().into_text().to_string();
    text.trim_start().to_string()
}

/// Extract the full source text of any AST expression.
///
/// Code-mode expressions (FuncCall, SetRule, ShowRule, etc.) need a `#` prefix
/// when they appear in markup, because the AST node does not include it.
fn node_text(expr: &Expr<'_>) -> String {
    let text = expr.to_untyped().clone().into_text().to_string();
    if expr.hash() {
        format!("#{text}")
    } else {
        text
    }
}

/// Strip one Typst newline, treating CRLF as a single sequence.
fn strip_newline_prefix(text: &str) -> Option<&str> {
    let first = text.chars().next().filter(|&c| is_newline(c))?;
    let mut len = first.len_utf8();
    if first == '\r' && text[len..].starts_with('\n') {
        len += '\n'.len_utf8();
    }
    Some(&text[len..])
}

/// Flush the paragraph buffer into blocks if non-empty.
fn flush_paragraph(buf: &mut String, blocks: &mut Vec<Block>) {
    let trimmed = buf.trim();
    if !trimmed.is_empty() {
        blocks.push(Block::Paragraph {
            source_text: trimmed.to_string(),
        });
    }
    buf.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_heading() {
        let blocks = parse("= Introduction\n");
        assert_eq!(blocks.len(), 1);
        assert!(
            matches!(&blocks[0], Block::Heading { depth: 1, body_text } if body_text == "Introduction")
        );
    }

    #[test]
    fn test_parse_paragraph() {
        let blocks = parse("Hello world.\n");
        assert_eq!(blocks.len(), 1);
        assert!(
            matches!(&blocks[0], Block::Paragraph { source_text } if source_text == "Hello world.")
        );
    }

    #[test]
    fn test_parse_heading_and_paragraph() {
        let blocks = parse("= Title\n\nSome text here.\n");
        assert!(blocks.len() >= 3);
        assert!(matches!(&blocks[0], Block::Heading { depth: 1, .. }));
        assert!(matches!(&blocks[1], Block::Parbreak));
        assert!(matches!(&blocks[2], Block::Paragraph { .. }));
    }

    #[test]
    fn test_parse_list_items() {
        let blocks = parse("- First\n- Second\n");
        assert!(blocks.iter().any(|b| matches!(b, Block::ListItem { .. })));
    }

    #[test]
    fn test_parse_enum_items() {
        let blocks = parse("+ One\n+ Two\n");
        assert!(blocks.iter().any(|b| matches!(b, Block::EnumItem { .. })));
    }

    #[test]
    fn test_parse_inline_markup() {
        let blocks = parse("Hello *bold* and _italic_ text.\n");
        assert_eq!(blocks.len(), 1);
        if let Block::Paragraph { source_text } = &blocks[0] {
            assert!(source_text.contains("*bold*"));
            assert!(source_text.contains("_italic_"));
        } else {
            panic!("expected paragraph");
        }
    }

    #[test]
    fn test_parse_inline_funccall() {
        // #footnote[...] mid-paragraph should stay inline, not split the paragraph.
        let blocks = parse("Some text before #footnote[https://example.com] and after.\n");
        assert_eq!(blocks.len(), 1, "expected 1 block, got: {blocks:?}");
        if let Block::Paragraph { source_text } = &blocks[0] {
            assert!(source_text.contains("#footnote["));
            assert!(source_text.contains("Some text before"));
            assert!(source_text.contains("and after."));
        } else {
            panic!("expected paragraph, got: {:?}", blocks[0]);
        }
    }

    #[test]
    fn test_parse_figure_after_comment_without_blank_line() {
        let input = "Uncertainties in model physics.\n//------------------\n#figure(\n  image(\"test.pdf\"),\n  caption: [Test],\n)<fig:test>\n";
        let blocks = parse(input);
        assert_eq!(blocks.len(), 3, "expected 3 blocks, got: {blocks:?}");
        assert!(matches!(&blocks[0], Block::Paragraph { source_text } if source_text == "Uncertainties in model physics."));
        assert!(matches!(&blocks[1], Block::FuncCall { content } if content.starts_with("#figure")));
        assert!(matches!(&blocks[2], Block::Paragraph { source_text } if source_text == "<fig:test>"));
    }

    #[test]
    fn test_parse_markup_reference_split() {
        let text = "#[@foo]が段落の先頭にある場合、改行が挿入されないことを確認するテストです。\n";
        let blocks = parse(text);
        assert_eq!(blocks.len(), 1, "expected single paragraph block");
        if let Block::Paragraph { source_text } = &blocks[0] {
            assert!(source_text.starts_with("#[@foo]"));
        }
    }

    #[test]
    fn test_parse_abstractblock() {
        let text = "#abstractblock[\n*Abstract.*\nHello world.\n]\n";
        let blocks = parse(text);
        assert_eq!(blocks.len(), 3, "blocks: {blocks:#?}");
        assert!(matches!(&blocks[0], Block::FuncCall { content } if content.starts_with("#abstractblock")));
        assert!(matches!(&blocks[1], Block::Paragraph { source_text } if source_text.contains("Hello world.")));
        assert!(matches!(&blocks[2], Block::FuncCall { content } if content.trim() == "]"));
    }

    #[test]
    fn test_diff_abstractblock_content() {
        let old_text = "#abstractblock[\n*Abstract.*\nThis warms by 0.6 K.\n]\n";
        let new_text = "#abstractblock[\n*Abstract.*\nThis warms by +0.6 K.\n]\n";
        let old_blocks = parse(old_text);
        let new_blocks = parse(new_text);
        let diff_results = crate::typdiff::diff::diff(&old_blocks, &new_blocks);
        let rendered = crate::typdiff::render::render(&diff_results);
        assert!(rendered.contains("#abstractblock["));
        assert!(rendered.contains("#diff-added[+]0.6"));
        assert!(rendered.trim_end().ends_with(']'));
    }

    #[test]
    fn test_parse_contentblock_various_positions() {
        for &case in &["#[foo]\n", "prefix #[foo] suffix\n", "#[foo]#[bar]\n"] {
            let blocks = parse(case);
            assert_eq!(blocks.len(), 1);
            if let Block::Paragraph { source_text } = &blocks[0] {
                assert!(source_text.contains("#[foo]"));
            }
        }
    }

    #[test]
    fn test_parse_line_comment_keeps_single_paragraph() {
        let blocks = parse("First.\n// a comment\nSecond.\n");
        assert_eq!(blocks.len(), 1, "expected 1 block, got: {blocks:?}");
        assert!(
            matches!(&blocks[0], Block::Paragraph { source_text } if source_text == "First.\nSecond.")
        );
    }

    #[test]
    fn test_parse_indented_line_comment_keeps_single_paragraph() {
        let blocks = parse("First.\n  // indented comment\nSecond.\n");
        assert_eq!(blocks.len(), 1, "expected 1 block, got: {blocks:?}");
        assert!(
            matches!(&blocks[0], Block::Paragraph { source_text } if source_text == "First.\nSecond.")
        );
    }

    #[test]
    fn test_parse_indented_line_comment_with_each_newline_form() {
        for newline in [
            "\n", "\x0B", "\x0C", "\r", "\r\n", "\u{0085}", "\u{2028}", "\u{2029}",
        ] {
            let source = format!("First.{newline}  // indented comment{newline}Second.{newline}");
            let blocks = parse(&source);
            let expected = format!("First.{newline}Second.");
            assert_eq!(
                blocks,
                vec![Block::Paragraph {
                    source_text: expected,
                }],
                "newline: {newline:?}"
            );
        }
    }

    #[test]
    fn test_parse_consecutive_indented_comments_keep_single_paragraph() {
        let blocks = parse("First.\n  // c1\n  // c2\nSecond.\n");
        assert_eq!(blocks.len(), 1, "expected 1 block, got: {blocks:?}");
        assert!(
            matches!(&blocks[0], Block::Paragraph { source_text } if source_text == "First.\nSecond.")
        );
    }

    #[test]
    fn test_parse_blank_line_before_comment_keeps_paragraph_break() {
        let blocks = parse("First.\n\n// a comment\nSecond.\n");
        assert!(
            blocks
                .iter()
                .any(|b| matches!(b, Block::Paragraph { source_text } if source_text == "First."))
        );
        assert!(blocks.iter().any(|b| matches!(b, Block::Parbreak)));
        assert!(
            blocks
                .iter()
                .any(|b| matches!(b, Block::Paragraph { source_text } if source_text == "Second."))
        );
    }

    #[test]
    fn test_parse_label_at_paragraph_start_as_own_block() {
        let blocks = parse("= Sample\n\n<sample-anchor>\nAlpha beta.\n");
        assert!(matches!(&blocks[0], Block::Heading { .. }));
        assert!(blocks.iter().any(
            |b| matches!(b, Block::Paragraph { source_text } if source_text == "<sample-anchor>")
        ));
        assert!(blocks.iter().any(
            |b| matches!(b, Block::Paragraph { source_text } if source_text == "Alpha beta.")
        ));
    }
}
