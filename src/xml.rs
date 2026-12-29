//! XML from outside: podcasts' feeds, Apple's library files.

use roxmltree::{Document, ParsingOptions};

/// Tags inside tags, at most (real files have about ten; HTML written straight into a feed has some more).
const DEEPEST: usize = 200;

/// The document. One nested deeper than anything real is refused: the reader takes a bit of the stack for each level,
/// and a few thousand of them, a file of some KB, would end the whole server.
pub fn parse(xml: &str, allow_dtd: bool) -> Result<Document<'_>, String> {
    if too_deep(xml) {
        return Err(format!("more than {DEEPEST} tags inside each other"));
    }
    Document::parse_with_options(xml, ParsingOptions { allow_dtd, ..Default::default() }).map_err(|e| e.to_string())
}

fn too_deep(xml: &str) -> bool {
    let (mut depth, mut rest) = (0usize, xml);
    let after = |s: &str, start: usize, end: &str| s[start..].find(end).map_or(s.len(), |i| start + i + end.len());
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        let skip = if rest.starts_with("<!--") {
            after(rest, 4, "-->")
        } else if rest.starts_with("<![CDATA[") {
            after(rest, 9, "]]>")
        } else if rest.starts_with("<?") {
            after(rest, 2, "?>")
        } else if rest.starts_with("</") {
            depth = depth.saturating_sub(1);
            2
        } else if rest.starts_with("<!") {
            2 // (what a doctype's entities have in them counts)
        } else {
            depth += 1;
            if depth > DEEPEST {
                return true;
            }
            // to its end, which isn't a ">" in quotes
            let mut quote = None;
            let end = rest.bytes().position(|c| match quote {
                Some(q) => {
                    if c == q {
                        quote = None;
                    }
                    false
                }
                None => {
                    if matches!(c, b'"' | b'\'') {
                        quote = Some(c);
                    }
                    c == b'>'
                }
            });
            let Some(end) = end else { break };
            if rest.as_bytes()[end - 1] == b'/' {
                depth -= 1;
            }
            end + 1
        };
        rest = &rest[skip..];
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_without_end_is_refused_and_doesnt_end_the_server() {
        let nested = |open: &str, n: usize| format!("<r>{}{}</r>", open.repeat(n), "</a>".repeat(n));
        assert!(parse(&nested("<a>", 150), false).is_ok());
        // however it's hidden from a quick look
        for open in ["<a>", "<a b='/>'>", "<a><!-- </a> -->", "<a><!--></a>-->", "<a><![CDATA[</a>]]>", "<a><?x </a>?>", "<a b=\">'\">"] {
            assert!(parse(&nested(open, 100_000), false).is_err(), "{open}");
        }
        // a long file isn't a deep one
        let long = format!("<r>{}</r>", "<a x='1>'><b/>text<!-- <c> --><![CDATA[<d>]]></a>".repeat(5000));
        assert!(parse(&long, false).is_ok());
    }
}
