//! Sharkord's message html, read into a small tree of our own, and the user's typing turned into it.
//!
//! Nothing a server sends is ever rendered as html: there is no browser here. A message becomes
//! [`Span`]s, and those become either plain text or Markdown in which every character that could
//! mean something is escaped, so a message can only carry the styles this file knows.

/// How a run of text looks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    /// a mention, a channel reference, a command: drawn in the accent colour
    pub chip: bool,
    pub link: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Span {
    Text(String, Style),
    Break,
}

/// Who a message mentions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mentions {
    pub users: Vec<i64>,
    pub roles: Vec<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Body {
    pub spans: Vec<Span>,
    pub mentions: Mentions,
}

/// More than this and the rest of a message is dropped: Sharkord's own limit is 10,000 characters,
/// and a hostile server has none.
const MAX_SPANS: usize = 4_000;
const MAX_TEXT: usize = 40_000;

/// One tag as written: its name, whether it closes, and the text between its name and `>`.
struct Tag<'a> {
    name: String,
    closing: bool,
    attributes: &'a str,
}

fn read_tag(raw: &str) -> Tag<'_> {
    let (closing, raw) = match raw.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, raw),
    };
    let end = raw
        .find(|c: char| c.is_whitespace() || c == '/')
        .unwrap_or(raw.len());

    Tag {
        name: raw[..end].to_ascii_lowercase(),
        closing,
        attributes: &raw[end..],
    }
}

impl Tag<'_> {
    /// An attribute's decoded value. Sharkord's sanitiser always writes `name="value"`.
    fn attribute(&self, name: &str) -> Option<String> {
        let text = self.attributes;

        text.match_indices(name).find_map(|(at, _)| {
            if !text[..at].ends_with(char::is_whitespace) {
                return None;
            }

            let value = text[at + name.len()..].strip_prefix("=\"")?;

            Some(decode(&value[..value.find('"')?]))
        })
    }
}

/// Decodes the entities a sanitiser writes, and numeric ones; anything else stays as it is.
fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;

    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];

        // no entity is longer; a lone `&` is not searched past this
        let end = rest.bytes().take(12).position(|byte| byte == b';');
        let decoded = end.and_then(|end| {
            let name = &rest[1..end];

            Some((
                match name {
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    "apos" => '\'',
                    "nbsp" => ' ',
                    _ => {
                        let digits = name.strip_prefix('#')?;
                        let code = match digits.strip_prefix(['x', 'X']) {
                            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                            None => digits.parse().ok()?,
                        };

                        char::from_u32(code)?
                    }
                },
                end + 1,
            ))
        });

        match decoded {
            Some((character, length)) => {
                out.push(character);
                rest = &rest[length..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }

    out.push_str(rest);
    out
}

/// Characters that reorder or hide text, which would let a message pass for something else.
fn is_deceptive(character: char) -> bool {
    matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
        || (character.is_control() && character != '\n' && character != '\t')
}

/// Reads a message. Unknown tags are skipped and their text kept.
pub fn parse(html: &str) -> Body {
    let mut body = Body::default();
    let mut style = Style::default();
    // what each open `<span>` was, so its `</span>` undoes only that
    let mut chips: Vec<bool> = Vec::new();
    let mut depth = Depth::default();
    let mut length = 0;
    let mut rest = html;

    while !rest.is_empty() && body.spans.len() < MAX_SPANS && length < MAX_TEXT {
        let Some(open) = rest.find('<') else {
            push(&mut body.spans, rest, &style, depth.pre > 0);

            break;
        };

        length += open;
        push(&mut body.spans, &rest[..open], &style, depth.pre > 0);
        rest = &rest[open + 1..];

        // an unclosed tag ends the message: what follows cannot be told from markup
        let Some(close) = rest.find('>') else { break };
        let tag = read_tag(&rest[..close]);

        rest = &rest[close + 1..];

        let step = |count: &mut u32| {
            *count = if tag.closing {
                count.saturating_sub(1)
            } else {
                count.saturating_add(1)
            };

            *count > 0
        };

        match tag.name.as_str() {
            "br" => body.spans.push(Span::Break),
            "p" if tag.closing => body.spans.push(Span::Break),
            "strong" | "b" => style.bold = step(&mut depth.bold),
            "em" | "i" => style.italic = step(&mut depth.italic),
            "code" => style.code = step(&mut depth.code) || depth.pre > 0,
            "pre" => {
                let inside = step(&mut depth.pre);

                style.code = inside || depth.code > 0;

                if !matches!(body.spans.last(), None | Some(Span::Break)) {
                    body.spans.push(Span::Break);
                }
            }
            "a" => {
                style.link = if tag.closing {
                    None
                } else {
                    tag.attribute("href")
                };
            }
            "img" => {
                let alt = tag.attribute("alt").unwrap_or_default();

                push(&mut body.spans, &alt, &style, false);
            }
            "span" if tag.closing => {
                chips.pop();
                style.chip = chips.contains(&true);
            }
            "span" => {
                let kind = tag.attribute("data-type");
                let id = |name| tag.attribute(name).and_then(|id| id.parse::<i64>().ok());

                match kind.as_deref() {
                    Some("mention") => body.mentions.users.extend(id("data-user-id")),
                    Some("role-mention") => body.mentions.roles.extend(id("data-role-id")),
                    _ => {}
                }

                chips.push(matches!(
                    kind.as_deref(),
                    Some("mention" | "role-mention" | "channel-reference" | "plugin-command")
                ));
                style.chip = chips.contains(&true);
            }
            _ => {}
        }
    }

    while matches!(body.spans.last(), Some(Span::Break)) {
        body.spans.pop();
    }

    body
}

#[derive(Default)]
struct Depth {
    bold: u32,
    italic: u32,
    code: u32,
    pre: u32,
}

fn push(spans: &mut Vec<Span>, raw: &str, style: &Style, pre: bool) {
    if raw.is_empty() {
        return;
    }

    let text: String = decode(raw)
        .chars()
        .filter(|character| !is_deceptive(*character))
        .collect();

    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            // a newline is a space in html, and a line only inside `<pre>`
            spans.push(if pre {
                Span::Break
            } else {
                Span::Text(" ".into(), style.clone())
            });
        }

        if !line.is_empty() {
            spans.push(Span::Text(line.to_string(), style.clone()));
        }
    }
}

impl Body {
    /// One line of text, for a notification, a reply's preview or the inbox.
    pub fn line(&self) -> String {
        let mut text = String::new();

        for span in &self.spans {
            match span {
                Span::Text(piece, _) => text.push_str(piece),
                Span::Break => text.push(' '),
            }
        }

        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// The message as [`compose`] reads it, for the edit box.
    pub fn source(&self) -> String {
        let mut text = String::new();

        for span in &self.spans {
            match span {
                Span::Break => text.push('\n'),
                Span::Text(piece, style) => {
                    let mark = match style {
                        Style { code: true, .. } => "`",
                        Style { bold: true, .. } => "**",
                        Style { italic: true, .. } => "*",
                        _ => "",
                    };

                    text.push_str(mark);
                    text.push_str(piece);
                    text.push_str(mark);
                }
            }
        }

        text
    }

    /// Where its links lead, each once.
    pub fn links(&self) -> Vec<&str> {
        let mut links = Vec::new();

        for span in &self.spans {
            if let Span::Text(_, Style { link: Some(link), .. }) = span
                && !links.contains(&link.as_str())
            {
                links.push(link.as_str());
            }
        }

        links
    }

    /// Markdown for the text item. Every punctuation mark in the message itself is escaped, so the
    /// only markup is what this function adds.
    pub fn markdown(&self, accent: &str) -> String {
        let mut text = String::new();

        for span in &self.spans {
            match span {
                // a paragraph: the text item draws a soft break as a space
                Span::Break => text.push_str("\n\n"),
                Span::Text(piece, style) => text.push_str(&styled(piece, style, accent)),
            }
        }

        text
    }
}

fn styled(piece: &str, style: &Style, accent: &str) -> String {
    // markers must touch the text they style, so spaces at either end stay outside
    let inner = piece.trim();

    if inner.is_empty() {
        return escape(piece);
    }

    let lead = &piece[..piece.len() - piece.trim_start().len()];
    let tail = &piece[piece.trim_end().len()..];
    let mut text = if style.code {
        code(inner)
    } else {
        escape(inner)
    };

    if style.bold {
        text = format!("**{text}**");
    }

    if style.italic {
        text = format!("*{text}*");
    }

    if style.chip {
        text = format!("<font color=\"{accent}\">{text}</font>");
    }

    if let Some(link) = style.link.as_deref().and_then(destination) {
        text = format!("[{text}](<{link}>)");
    }

    format!("{}{text}{}", escape(lead), escape(tail))
}

/// A link's address as a Markdown destination: http(s) only, re-serialised by the url parser, which
/// percent-encodes `<`, `>` and newlines.
fn destination(link: &str) -> Option<String> {
    let url = url::Url::parse(link).ok()?;

    matches!(url.scheme(), "http" | "https")
        .then(|| url.to_string().replace('\\', "%5C").replace('<', "%3C").replace('>', "%3E"))
}

/// A code span fenced by more backticks than it contains.
fn code(text: &str) -> String {
    let longest = text
        .split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = if longest > 0 { " " } else { "" };

    format!("{fence}{pad}{text}{pad}{fence}")
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);

    for character in text.chars() {
        match character {
            '\t' => out.push_str("    "),
            character => {
                if character.is_ascii_punctuation() {
                    out.push('\\');
                }

                out.push(character);
            }
        }
    }

    out
}

/// What the user typed, as the html Sharkord stores: a paragraph per line, `**bold**`, `*italic*`,
/// `` `code` ``, bare links, and `@name` for anyone in `people`.
pub fn compose(text: &str, people: &[(i64, &str)]) -> String {
    text.trim()
        .lines()
        .map(|line| {
            if line.trim().is_empty() {
                "<p><br class=\"hard-break\"></p>".into()
            } else {
                format!("<p>{}</p>", inline(line, people))
            }
        })
        .collect()
}

fn inline(line: &str, people: &[(i64, &str)]) -> String {
    let mut out = String::new();
    let mut rest = line;
    let mut before = ' ';

    'next: while let Some(character) = rest.chars().next() {
        for (mark, tag) in [("`", "code"), ("**", "strong"), ("*", "em")] {
            let Some(after) = rest.strip_prefix(mark) else {
                continue;
            };
            let Some(end) = after.find(mark).filter(|end| *end > 0) else {
                continue;
            };
            let inner = &after[..end];

            // `2 * 3 * 4` is arithmetic, not emphasis
            if tag != "code" && (inner.starts_with(' ') || inner.ends_with(' ')) {
                continue;
            }

            let inner = match tag {
                "code" => entities(inner),
                _ => inline(inner, people),
            };

            out.push_str(&format!("<{tag}>{inner}</{tag}>"));
            rest = &after[end + mark.len()..];
            before = ' ';

            continue 'next;
        }

        let fresh = !before.is_alphanumeric();

        if fresh && (rest.starts_with("https://") || rest.starts_with("http://")) {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            // the full stop after a link ends the sentence, not the address
            let link = rest[..end].trim_end_matches(['.', ',', ')', '!', '?', ';', ':', '"', '\'']);

            if url::Url::parse(link).is_ok() {
                let shown = entities(link);

                out.push_str(&format!("<a href=\"{shown}\">{shown}</a>"));
                rest = &rest[link.len()..];
                before = 'a';

                continue;
            }
        }

        if fresh && character == '@' {
            if let Some((id, name)) = mentioned(&rest[1..], people) {
                out.push_str(&format!(
                    "<span data-type=\"mention\" data-user-id=\"{id}\" class=\"mention\">@{}</span>",
                    entities(name)
                ));
                rest = &rest[1 + name.len()..];
                before = 'a';

                continue;
            }
        }

        out.push_str(&entities(&rest[..character.len_utf8()]));
        rest = &rest[character.len_utf8()..];
        before = character;
    }

    out
}

/// The longest name in `people` that `text` starts with, as a whole word.
fn mentioned<'a>(text: &str, people: &[(i64, &'a str)]) -> Option<(i64, &'a str)> {
    people
        .iter()
        .filter(|(_, name)| {
            !name.is_empty()
                && text
                    .strip_prefix(*name)
                    .is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
        })
        .max_by_key(|(_, name)| name.len())
        .copied()
}

fn entities(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_reads_as_a_line_and_as_markdown() {
        let body = parse(
            "<p>Hi <strong>there</strong>, see <a href=\"https://a.example/x\">this</a></p><p><code>x = 1</code> &amp; more</p>",
        );

        assert_eq!(body.line(), "Hi there, see this x = 1 & more");
        assert_eq!(
            body.markdown("#ffffff"),
            "Hi **there**\\, see [this](<https://a.example/x>)\n\n`x = 1` \\& more"
        );
    }

    /// SECURITY: a message cannot smuggle markup past the escaping, whatever it writes as text.
    #[test]
    fn text_can_never_become_markup() {
        for hostile in [
            "[click](https://evil.example)",
            "&lt;font color=\"#f00\"&gt;x&lt;/font&gt;",
            "# heading",
            "- item",
            "1. item",
            "**bold** `code` ~~x~~",
            "&#91;x&#93;&#40;https://evil.example&#41;",
            "![x](y)",
            "---",
            "\\[x](y)",
        ] {
            let body = parse(&format!("<p>{hostile}</p>"));
            let text = slint::StyledText::from_markdown(&body.markdown("#ffffff")).unwrap();

            assert_eq!(
                text,
                slint::StyledText::from_plain_text(&body.line()),
                "{hostile}"
            );
        }
    }

    #[test]
    fn only_web_links_are_links() {
        let link = |href: &str| parse(&format!("<a href=\"{href}\">x</a>")).markdown("#ffffff");

        assert_eq!(link("javascript:alert(1)"), "x");
        assert_eq!(link("file:///etc/passwd"), "x");
        assert_eq!(link("https://a.example/&gt;)"), "[x](<https://a.example/%3E)>)");
    }

    #[test]
    fn mentions_are_read_and_written() {
        let body = parse(
            "<p><span data-type=\"mention\" data-user-id=\"7\" class=\"mention\">@Ana</span> and <span data-type=\"role-mention\" data-role-id=\"3\">@mods</span></p>",
        );

        assert_eq!(body.mentions, Mentions { users: vec![7], roles: vec![3] });
        assert_eq!(body.line(), "@Ana and @mods");

        let people = [(7, "Ana"), (8, "Ana Lee")];

        assert_eq!(parse(&compose("hi @Ana Lee!", &people)).mentions.users, vec![8]);
        assert_eq!(parse(&compose("hi @Ana", &people)).mentions.users, vec![7]);
        assert!(parse(&compose("me@Ana @Anabel", &people)).mentions.users.is_empty());
    }

    #[test]
    fn what_is_typed_is_escaped_and_survives_an_edit() {
        assert_eq!(compose("<b>&", &[]), "<p>&lt;b&gt;&amp;</p>");
        assert_eq!(
            compose("go to https://a.example/?a=1&b=2.", &[]),
            "<p>go to <a href=\"https://a.example/?a=1&amp;b=2\">https://a.example/?a=1&amp;b=2</a>.</p>"
        );
        assert_eq!(compose("2 * 3 * 4", &[]), "<p>2 * 3 * 4</p>");

        let typed = "one **two** *three* `a < b`\nhttps://a.example/ 5 < 6";

        assert_eq!(parse(&compose(typed, &[])).source(), typed);
    }

    #[test]
    fn broken_and_hostile_html_is_survived() {
        assert_eq!(parse("a<").line(), "a");
        assert_eq!(parse("a</span></span></strong>b").line(), "ab");
        assert_eq!(parse("&&& &bogus; &#x110000; &").line(), "&&& &bogus; &#x110000; &");
        assert_eq!(parse("ad\u{202e}min").line(), "admin");
        // é straddles the entity window: no slicing inside a character
        assert_eq!(parse("&aaaaaaaaaaé;").line(), "&aaaaaaaaaaé;");
        assert!(parse(&"<br>x".repeat(50_000)).spans.len() <= MAX_SPANS + 2);
    }

    #[test]
    fn pre_keeps_its_lines() {
        assert_eq!(
            parse("<pre><code>a\nb</code></pre><p>c</p>").markdown("#ffffff"),
            "`a`\n\n`b`\n\nc"
        );
    }
}
