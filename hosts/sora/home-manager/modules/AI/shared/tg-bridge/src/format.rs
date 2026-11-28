/// Formats a completed reasoning/thinking trace as a Telegram collapsible `<blockquote expandable>` box.
pub fn format_thinking_blockquote(thinking: &str) -> Option<String> {
    let trimmed = thinking.trim();
    if trimmed.is_empty() {
        return None;
    }
    const MAX_THINKING_CHARS: usize = 1600;
    let body = if trimmed.chars().count() <= MAX_THINKING_CHARS {
        trimmed.to_string()
    } else {
        let cut: String = trimmed.chars().take(MAX_THINKING_CHARS).collect();
        format!("{cut}…")
    };
    Some(format!(
        "<blockquote expandable>💭 <b>Thinking</b>\n{}</blockquote>",
        escape_html(&body)
    ))
}

/// Converts standard Markdown (as produced by LLMs) into Telegram-compatible HTML.
///
/// Telegram's HTML parse mode supports: `<b>`, `<i>`, `<s>`, `<code>`, `<pre>`,
/// `<blockquote>`, and `<a href="...">`. Unlike MarkdownV2, HTML does not fail on
/// unescaped punctuation, making it far more reliable for arbitrary model output.
pub fn markdown_to_telegram_html(md: &str) -> String {
    let lines: Vec<&str> = md.split('\n').collect();
    let mut out = String::with_capacity(md.len() + 64);
    let mut i = 0;

    while i < lines.len() {
        let trimmed = lines[i].trim_start();

        // Fenced code block: ```lang ... ```
        if let Some(fence_rest) = trimmed.strip_prefix("```") {
            let lang = fence_rest.split_whitespace().next().unwrap_or("");
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() {
                if lines[i].trim_start().starts_with("```") {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            let code = escape_html(&code_lines.join("\n"));
            if !lang.is_empty()
                && lang
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '#'))
            {
                out.push_str(&format!(
                    "<pre><code class=\"language-{}\">{code}</code></pre>",
                    escape_html_attr(lang)
                ));
            } else {
                out.push_str(&format!("<pre><code>{code}</code></pre>"));
            }
            if i < lines.len() {
                out.push('\n');
            }
            continue;
        }

        // Consecutive blockquote lines: > ...
        if trimmed.starts_with('>') {
            let mut quote_lines = Vec::new();
            while i < lines.len() {
                let t = lines[i].trim_start();
                if let Some(rest) = t.strip_prefix('>') {
                    let content = rest.strip_prefix(' ').unwrap_or(rest);
                    quote_lines.push(render_inline(content, true));
                    i += 1;
                } else {
                    break;
                }
            }
            out.push_str("<blockquote>");
            out.push_str(&quote_lines.join("\n"));
            out.push_str("</blockquote>");
            if i < lines.len() {
                out.push('\n');
            }
            continue;
        }

        // ATX headings: # Title .. ###### Title
        if let Some(heading) = strip_atx_heading(trimmed) {
            out.push_str("<b>");
            out.push_str(&render_inline(heading, false));
            out.push_str("</b>");
        } else {
            out.push_str(&render_inline(lines[i], true));
        }

        if i + 1 < lines.len() {
            out.push('\n');
        }
        i += 1;
    }

    out
}

fn strip_atx_heading(trimmed: &str) -> Option<&str> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &trimmed[hashes..];
        if let Some(title) = rest.strip_prefix(' ') {
            let title = title.trim();
            if !title.is_empty() {
                return Some(title);
            }
        }
    }
    None
}

fn render_inline(line: &str, protect_filenames: bool) -> String {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(line.len() + 16);
    let mut i = 0;

    while i < len {
        // 1. Inline code: `...`
        if bytes[i] == b'`'
            && let Some(rel_end) = line[i + 1..].find('`')
        {
            let code = &line[i + 1..i + 1 + rel_end];
            out.push_str("<code>");
            out.push_str(&escape_html(code));
            out.push_str("</code>");
            i += 2 + rel_end;
            continue;
        }

        // 2. Markdown link: [label](url)
        if bytes[i] == b'['
            && let Some((label, url, next_i)) = parse_md_link(line, i)
        {
            if is_telegram_link_scheme(url) {
                out.push_str("<a href=\"");
                out.push_str(&escape_html_attr(url));
                out.push_str("\">");
                out.push_str(&escape_html(label));
                out.push_str("</a>");
            } else if url.starts_with("file://") {
                // Telegram rejects file:// URIs in <a href>; render as clean inline code.
                out.push_str("<code>");
                out.push_str(&escape_html(label));
                out.push_str("</code>");
            } else {
                out.push_str(&escape_html(&line[i..next_i]));
            }
            i = next_i;
            continue;
        }

        // 3. Bold: **...**
        if line[i..].starts_with("**")
            && let Some(rel_end) = find_closing_delim(line, i + 2, "**")
        {
            let inner = &line[i + 2..i + 2 + rel_end];
            out.push_str("<b>");
            out.push_str(&render_inline(inner, false));
            out.push_str("</b>");
            i += 4 + rel_end;
            continue;
        }

        // 4. Strikethrough: ~~...~~
        if line[i..].starts_with("~~")
            && let Some(rel_end) = find_closing_delim(line, i + 2, "~~")
        {
            let inner = &line[i + 2..i + 2 + rel_end];
            out.push_str("<s>");
            out.push_str(&render_inline(inner, false));
            out.push_str("</s>");
            i += 4 + rel_end;
            continue;
        }

        // 5. Italic: *...* (avoid matching list bullets "* item" or lone math "2 * 3")
        if bytes[i] == b'*'
            && i + 1 < len
            && bytes[i + 1] != b' '
            && bytes[i + 1] != b'*'
            && let Some(rel_end) = find_closing_single(line, i + 1, b'*')
        {
            let inner = &line[i + 1..i + 1 + rel_end];
            if !inner.ends_with(' ') {
                out.push_str("<i>");
                out.push_str(&render_inline(inner, false));
                out.push_str("</i>");
                i += 2 + rel_end;
                continue;
            }
        }

        // 6. Italic: _..._ (word-boundary guarded so snake_case is never mangled)
        if bytes[i] == b'_'
            && !prev_is_word_char(line, i)
            && i + 1 < len
            && bytes[i + 1] != b' '
            && bytes[i + 1] != b'_'
            && let Some(rel_end) = find_closing_underscore(line, i + 1)
        {
            let inner = &line[i + 1..i + 1 + rel_end];
            if !inner.ends_with(' ') {
                out.push_str("<i>");
                out.push_str(&render_inline(inner, false));
                out.push_str("</i>");
                i += 2 + rel_end;
                continue;
            }
        }

        // Protect bare local filenames without rewriting URLs, email addresses or links.
        if protect_filenames
            && (i == 0 || line[..i].ends_with(char::is_whitespace))
            && let Some(name) = bare_filename(&line[i..])
        {
            out.push_str("<code>");
            out.push_str(name);
            out.push_str("</code>");
            i += name.len();
            continue;
        }

        // Default: copy next UTF-8 char with HTML escaping.
        let ch = line[i..].chars().next().unwrap();
        push_escaped_char(&mut out, ch);
        i += ch.len_utf8();
    }

    out
}

fn bare_filename(rest: &str) -> Option<&str> {
    let token = rest.split_whitespace().next()?;
    let name = token.trim_end_matches(['.', ',', ':', ';', '!', '?', ')']);
    let (stem, ext) = name.rsplit_once('.')?;
    if !stem.is_empty()
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        && matches!(
            ext.to_ascii_lowercase().as_str(),
            "md" | "py" | "sh" | "zip" | "mov"
        )
    {
        Some(name)
    } else {
        None
    }
}

fn parse_md_link(line: &str, start: usize) -> Option<(&str, &str, usize)> {
    let rest = &line[start + 1..];
    let close_bracket = rest.find(']')?;
    let label = &rest[..close_bracket];
    let after_bracket = start + 1 + close_bracket + 1;
    if line.as_bytes().get(after_bracket) != Some(&b'(') {
        return None;
    }
    let url_start = after_bracket + 1;
    // Allow balanced parentheses inside URLs (e.g. Wikipedia links).
    let mut depth = 0usize;
    for (offset, ch) in line[url_start..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    let url = &line[url_start..url_start + offset];
                    if url.is_empty() || url.contains(' ') {
                        return None;
                    }
                    return Some((label, url, url_start + offset + 1));
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn is_telegram_link_scheme(url: &str) -> bool {
    url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("tg://")
        || url.starts_with("mailto:")
}

fn find_closing_delim(line: &str, start: usize, delim: &str) -> Option<usize> {
    let rest = &line[start..];
    let pos = rest.find(delim)?;
    if pos == 0 {
        return None;
    }
    Some(pos)
}

fn find_closing_single(line: &str, start: usize, needle: u8) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut idx = start;
    while idx < bytes.len() {
        if bytes[idx] == b'`'
            && let Some(skip) = line[idx + 1..].find('`')
        {
            idx += skip + 2;
            continue;
        }
        if bytes[idx] == needle && bytes.get(idx + 1) != Some(&needle) && idx > start {
            return Some(idx - start);
        }
        idx += 1;
    }
    None
}

fn find_closing_underscore(line: &str, start: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut idx = start;
    while idx < bytes.len() {
        if bytes[idx] == b'`'
            && let Some(skip) = line[idx + 1..].find('`')
        {
            idx += skip + 2;
            continue;
        }
        if bytes[idx] == b'_' && idx > start && !next_is_word_char(line, idx + 1) {
            return Some(idx - start);
        }
        idx += 1;
    }
    None
}

fn prev_is_word_char(s: &str, idx: usize) -> bool {
    s[..idx]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
}

fn next_is_word_char(s: &str, idx: usize) -> bool {
    s.get(idx..)
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        push_escaped_char(&mut out, ch);
    }
    out
}

fn escape_html_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("&quot;"),
            _ => push_escaped_char(&mut out, ch),
        }
    }
    out
}

fn push_escaped_char(out: &mut String, ch: char) {
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        _ => out.push(ch),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_bold_italic_code_and_file_links() {
        let md = "1. **Stickers:** Not yet — [telegram.rs](file:///home/rakki/telegram.rs#L38-L51) only handles `photo` and *italic* plus snake_case_var.";
        let html = markdown_to_telegram_html(md);
        assert_eq!(
            html,
            "1. <b>Stickers:</b> Not yet — <code>telegram.rs</code> only handles <code>photo</code> and <i>italic</i> plus snake_case_var."
        );
    }

    #[test]
    fn converts_http_links_headings_blockquotes_and_fenced_code() {
        let md = "## Summary\n> Check [docs](https://example.com?a=1&b=2)\n```rust\nlet x = a < b && c > d;\n```";
        let html = markdown_to_telegram_html(md);
        assert_eq!(
            html,
            "<b>Summary</b>\n<blockquote>Check <a href=\"https://example.com?a=1&amp;b=2\">docs</a></blockquote>\n<pre><code class=\"language-rust\">let x = a &lt; b &amp;&amp; c &gt; d;</code></pre>"
        );
    }

    #[test]
    fn escapes_raw_html_and_preserves_bullet_lists() {
        let md = "* item one with <script>\n* ~~strike~~ and _ital_";
        let html = markdown_to_telegram_html(md);
        assert_eq!(
            html,
            "* item one with &lt;script&gt;\n* <s>strike</s> and <i>ital</i>"
        );
    }

    #[test]
    fn protects_bare_filenames_without_touching_links_or_email() {
        let input = "notes.md, test.py run.sh pack.zip clip.mov **read.md** `one.py` https://example.com/run.sh admin@site.sh [read.md](https://example.com)";
        assert_eq!(
            markdown_to_telegram_html(input),
            "<code>notes.md</code>, <code>test.py</code> <code>run.sh</code> <code>pack.zip</code> <code>clip.mov</code> <b>read.md</b> <code>one.py</code> https://example.com/run.sh admin@site.sh <a href=\"https://example.com\">read.md</a>"
        );
    }

    #[test]
    fn formats_expandable_thinking_blockquote() {
        assert_eq!(format_thinking_blockquote("   "), None);
        let box_html = format_thinking_blockquote("check <tag> & logic").unwrap();
        assert!(box_html.starts_with("<blockquote expandable>💭 <b>Thinking</b>\n"));
        assert!(box_html.contains("check &lt;tag&gt; &amp; logic"));
        assert!(box_html.ends_with("</blockquote>"));
    }
}
