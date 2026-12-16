#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Block {
    Prose(String),
    Code { lang: String, code: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inline {
    Text(String),
    Code(String),
}

/// Split reply text into prose and fenced code blocks. An unclosed fence (mid-stream) is shown as code.
pub fn parse_blocks(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut prose: Vec<&str> = Vec::new();
    let lines: Vec<&str> = text.split('\n').collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if let Some(rest) = line.strip_prefix("```") {
            push_prose(&mut blocks, &mut prose);
            let lang = rest.trim().to_string();
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() && !lines[i].starts_with("```") {
                code_lines.push(lines[i]);
                i += 1;
            }
            let mut code = code_lines.join("\n");
            if i < lines.len() {
                i += 1;
            } else if code.ends_with('\n') {
                // keep partial stream content as-is
            }
            if code.is_empty() {
                code = String::new();
            }
            blocks.push(Block::Code { lang, code });
        } else {
            prose.push(line);
            i += 1;
        }
    }
    push_prose(&mut blocks, &mut prose);
    blocks
}

fn push_prose(blocks: &mut Vec<Block>, prose: &mut Vec<&str>) {
    if prose.is_empty() {
        return;
    }
    let joined = prose.join("\n");
    let trimmed = joined.trim_matches('\n');
    if !trimmed.trim().is_empty() {
        blocks.push(Block::Prose(trimmed.to_string()));
    }
    prose.clear();
}

/// Split prose into plain text and inline `code` spans. Backticks inside prose toggle code spans.
pub fn parse_inline(text: &str) -> Vec<Inline> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_code = false;
    for ch in text.chars() {
        if ch == '`' {
            if !current.is_empty() {
                parts.push(if in_code {
                    Inline::Code(std::mem::take(&mut current))
                } else {
                    Inline::Text(std::mem::take(&mut current))
                });
            }
            in_code = !in_code;
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        parts.push(if in_code { Inline::Code(current) } else { Inline::Text(current) });
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_code_with_language_and_trailing_prose() {
        let blocks = parse_blocks("Intro line.\n\n```rust\nfn main() {}\n```\nAfter.");
        assert_eq!(
            blocks,
            vec![
                Block::Prose("Intro line.".to_string()),
                Block::Code { lang: "rust".to_string(), code: "fn main() {}".to_string() },
                Block::Prose("After.".to_string()),
            ]
        );
    }

    #[test]
    fn keeps_unclosed_fence_as_code_while_streaming() {
        let blocks = parse_blocks("Here:\n```python\nprint(1)\nprint(");
        assert_eq!(
            blocks,
            vec![
                Block::Prose("Here:".to_string()),
                Block::Code { lang: "python".to_string(), code: "print(1)\nprint(".to_string() },
            ]
        );
    }

    #[test]
    fn parses_inline_code_spans() {
        assert_eq!(
            parse_inline("Run `cargo test` now and `cargo build`."),
            vec![
                Inline::Text("Run ".to_string()),
                Inline::Code("cargo test".to_string()),
                Inline::Text(" now and ".to_string()),
                Inline::Code("cargo build".to_string()),
                Inline::Text(".".to_string()),
            ]
        );
    }

    #[test]
    fn plain_text_without_fences_is_one_prose_block() {
        assert_eq!(parse_blocks("  just some text\nsecond line  "), vec![Block::Prose("  just some text\nsecond line  ".to_string())]);
    }
}
