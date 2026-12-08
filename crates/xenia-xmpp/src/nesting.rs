//! A bound on how deeply the XML a server sends may nest, enforced on the bytes before
//! tokio-xmpp parses them.
//!
//! Neither rxml nor minidom limit nesting, and minidom's trees are built, cloned, compared,
//! printed and dropped recursively, so one stanza of tens of thousands of nested elements (a
//! few hundred kilobytes, which servers pass on) overflows the stack of whatever task touches
//! it. No XMPP payload needs more than a few levels, so elements nested deeper than
//! [`MAX_DEPTH`] are cut out of the stream, with everything inside them, and the rest of the
//! stanza arrives as usual. Cutting rather than refusing keeps one hostile stanza (which an
//! archive would replay on every catch-up) from breaking the connection.

use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};

use tokio::io::{AsyncBufRead, AsyncRead, AsyncWrite, ReadBuf};

/// The deepest element kept, counting the stream's root element as 1: a stanza is at 2, and a
/// carbon or archived message wrapped in its forwarding elements still has its payloads well
/// inside this.
pub(crate) const MAX_DEPTH: u32 = 64;

/// Long enough to recognise the stream's root element by name.
const MAX_NAME: usize = 16;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Lex {
    #[default]
    Text,
    /// After `<`.
    Open,
    StartTag,
    EndTag,
    /// After `<!`, until it's known to be a comment, a CDATA section or a declaration.
    Bang,
    Comment,
    CData,
    Declaration,
    /// `<?...?>`, the XML declaration.
    Instruction,
}

/// Follows the markup of the bytes it is fed (as rxml reads them: elements, attributes with
/// quoted values, comments, CDATA sections and declarations) and passes on all but the
/// elements nested deeper than its limit.
#[derive(Debug)]
pub(crate) struct NestingFilter {
    max: u32,
    /// Open elements passed on.
    depth: u32,
    /// Open elements inside the one being cut out; 0 when nothing is.
    cut: u32,
    lex: Lex,
    /// Whether the markup being read is passed on.
    keep: bool,
    name: Vec<u8>,
    in_name: bool,
    quote: Option<u8>,
    /// The last byte of a start tag outside quotes was `/`: it closes itself.
    slash: bool,
    bang: Vec<u8>,
    /// How many of a terminator's leading bytes (`--`, `]]`, `?`) were just seen.
    run: u8,
}

impl NestingFilter {
    pub fn new(max: u32) -> Self {
        Self {
            max,
            depth: 0,
            cut: 0,
            lex: Lex::Text,
            keep: true,
            name: Vec::new(),
            in_name: false,
            quote: None,
            slash: false,
            bang: Vec::new(),
            run: 0,
        }
    }

    /// Appends what is kept of `input` to `out`.
    pub fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) {
        for &b in input {
            self.step(b, out);
        }
    }

    fn step(&mut self, b: u8, out: &mut Vec<u8>) {
        match self.lex {
            Lex::Text => {
                if b == b'<' {
                    // Held back until the next byte says what it opens.
                    self.lex = Lex::Open;
                } else if self.cut == 0 {
                    out.push(b);
                }
            }
            Lex::Open => {
                self.keep = self.cut == 0;
                self.lex = match b {
                    b'/' => Lex::EndTag,
                    b'!' => {
                        self.bang.clear();
                        Lex::Bang
                    }
                    b'?' => {
                        self.run = 0;
                        Lex::Instruction
                    }
                    _ => {
                        if self.cut == 0 && self.depth >= self.max {
                            self.keep = false;
                        }
                        self.name.clear();
                        self.name.push(b);
                        self.in_name = true;
                        self.quote = None;
                        self.slash = false;
                        Lex::StartTag
                    }
                };
                if self.keep {
                    out.extend_from_slice(&[b'<', b]);
                }
            }
            Lex::StartTag => {
                if self.keep {
                    out.push(b);
                }
                match (self.quote, b) {
                    (Some(q), b) if b == q => self.quote = None,
                    (Some(_), _) => {}
                    (None, b'"' | b'\'') => {
                        self.quote = Some(b);
                        self.in_name = false;
                        self.slash = false;
                    }
                    (None, b'>') => self.end_start_tag(),
                    (None, b'/') => {
                        self.in_name = false;
                        self.slash = true;
                    }
                    (None, b) if b.is_ascii_whitespace() => self.in_name = false,
                    (None, b) => {
                        self.slash = false;
                        if self.in_name && self.name.len() < MAX_NAME {
                            self.name.push(b);
                        }
                    }
                }
            }
            Lex::EndTag => {
                if self.keep {
                    out.push(b);
                }
                if b == b'>' {
                    if self.keep {
                        self.depth = self.depth.saturating_sub(1);
                    } else {
                        self.cut = self.cut.saturating_sub(1);
                    }
                    self.lex = Lex::Text;
                }
            }
            Lex::Bang => {
                if self.keep {
                    out.push(b);
                }
                self.bang.push(b);
                self.run = 0;
                self.lex = if self.bang == b"--" {
                    Lex::Comment
                } else if self.bang == b"[CDATA[" {
                    Lex::CData
                } else if b"--".starts_with(&self.bang) || b"[CDATA[".starts_with(&self.bang) {
                    Lex::Bang
                } else if b == b'>' {
                    Lex::Text
                } else {
                    Lex::Declaration
                };
            }
            Lex::Comment | Lex::CData => {
                if self.keep {
                    out.push(b);
                }
                let lead = if self.lex == Lex::Comment { b'-' } else { b']' };
                if b == b'>' && self.run >= 2 {
                    self.lex = Lex::Text;
                } else if b == lead {
                    self.run = self.run.saturating_add(1);
                } else {
                    self.run = 0;
                }
            }
            Lex::Instruction => {
                if self.keep {
                    out.push(b);
                }
                if b == b'>' && self.run > 0 {
                    self.lex = Lex::Text;
                }
                self.run = u8::from(b == b'?');
            }
            Lex::Declaration => {
                if self.keep {
                    out.push(b);
                }
                if b == b'>' {
                    self.lex = Lex::Text;
                }
            }
        }
    }

    fn end_start_tag(&mut self) {
        self.lex = Lex::Text;
        if self.slash {
            return;
        }
        if !self.keep {
            self.cut += 1;
        } else if self.depth <= 1 && (self.name == b"stream" || self.name.ends_with(b":stream")) {
            // A new stream header after STARTTLS or authentication starts over at the stream's
            // level; the old one is never closed. Further in, an element named like it is just
            // an element.
            self.depth = 1;
        } else {
            self.depth += 1;
        }
    }
}

/// The reading side of a transport with [`NestingFilter`] in front of it; writes pass through.
pub(crate) struct DepthLimit<S> {
    inner: S,
    filter: NestingFilter,
    out: Vec<u8>,
    pos: usize,
}

impl<S> DepthLimit<S> {
    pub fn new(inner: S) -> Self {
        Self::with_limit(inner, MAX_DEPTH)
    }

    fn with_limit(inner: S, max: u32) -> Self {
        Self { inner, filter: NestingFilter::new(max), out: Vec::new(), pos: 0 }
    }

    /// The transport, for STARTTLS. Nothing is buffered then: the server waits for the TLS
    /// handshake after `<proceed/>`.
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: AsyncBufRead + Unpin> AsyncBufRead for DepthLimit<S> {
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        let this = self.get_mut();
        while this.pos >= this.out.len() {
            let input = ready!(Pin::new(&mut this.inner).poll_fill_buf(cx))?;
            if input.is_empty() {
                return Poll::Ready(Ok(&[]));
            }
            let read = input.len();
            this.out.clear();
            this.pos = 0;
            this.filter.feed(input, &mut this.out);
            Pin::new(&mut this.inner).consume(read);
        }
        Poll::Ready(Ok(&this.out[this.pos..]))
    }

    fn consume(self: Pin<&mut Self>, amt: usize) {
        let this = self.get_mut();
        this.pos = (this.pos + amt).min(this.out.len());
    }
}

impl<S: AsyncBufRead + Unpin> AsyncRead for DepthLimit<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let available = ready!(self.as_mut().poll_fill_buf(cx))?;
        let n = available.len().min(buf.remaining());
        buf.put_slice(&available[..n]);
        self.consume(n);
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for DepthLimit<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    fn filtered(max: u32, xml: &str) -> String {
        let mut filter = NestingFilter::new(max);
        let mut out = Vec::new();
        // One byte at a time: markup split across reads must come out the same.
        for b in xml.as_bytes() {
            filter.feed(std::slice::from_ref(b), &mut out);
        }
        String::from_utf8(out).expect("utf-8")
    }

    const HEADER: &str = "<?xml version='1.0'?><stream:stream xmlns='jabber:client' xmlns:stream='s'>";

    #[test]
    fn shallow_xml_passes_unchanged() {
        let xml = format!(
            "{HEADER}<message to='a' id='x/>y'><body>a &lt; b > c</body><!-- </message> -->\
             <x><![CDATA[</x></message>]]></x><r/><e a=\"'\" b='\"'/></message>"
        );
        assert_eq!(filtered(4, &xml), xml);
    }

    #[test]
    fn elements_below_the_limit_are_cut_with_their_contents() {
        let xml = format!("{HEADER}<message><a><b><c>deep<d/></c>kept?</b>yes</a><z/></message>");
        assert_eq!(filtered(3, &xml), format!("{HEADER}<message><a>yes</a><z/></message>"));
        let xml = format!("{HEADER}<message><a><b/><b x='>'>t</b></a></message>");
        assert_eq!(filtered(3, &xml), format!("{HEADER}<message><a></a></message>"));
    }

    #[test]
    fn markup_inside_comments_cdata_and_quotes_does_not_count() {
        // Each of these would close the stanza early to a careless scanner, letting what follows
        // nest unchecked.
        for trick in ["<!-- </a></a></a> -->", "<![CDATA[</a></a></a>]]>", "<?pi </a></a></a>?>"] {
            let xml = format!("{HEADER}<a><a>{trick}<a><a>x</a></a></a></a>");
            assert_eq!(filtered(3, &xml), format!("{HEADER}<a><a>{trick}</a></a>"), "{trick}");
        }
        let xml = format!("{HEADER}<a q='</a></a>'><a><a/></a></a>");
        assert_eq!(filtered(3, &xml), format!("{HEADER}<a q='</a></a>'><a></a></a>"));
    }

    #[test]
    fn a_new_stream_header_starts_over_only_at_the_top() {
        let xml = format!("{HEADER}<success/>{HEADER}<a><b/></a>");
        assert_eq!(filtered(3, &xml), xml);
        // Deeper in, an element named like the stream is nesting like any other.
        let xml = format!("{HEADER}<a><stream:stream><b><c/></b></stream:stream></a>");
        assert_eq!(filtered(3, &xml), format!("{HEADER}<a><stream:stream></stream:stream></a>"));
    }

    #[test]
    fn a_hostile_stanza_parses_shallow_and_whole() {
        let depth = 100_000;
        let xml =
            format!("{HEADER}<message>{}{}<body>after</body></message>", "<a>".repeat(depth), "</a>".repeat(depth));
        let kept = filtered(MAX_DEPTH, &xml);
        let stanza = &kept[HEADER.len()..];
        let element: minidom::Element =
            format!("<message xmlns='jabber:client'>{}", &stanza["<message>".len()..]).parse().expect("well-formed");
        let mut deepest = 0;
        let mut level = vec![(&element, 1)];
        while let Some((el, d)) = level.pop() {
            deepest = deepest.max(d);
            level.extend(el.children().map(|c| (c, d + 1)));
        }
        assert_eq!(deepest, MAX_DEPTH as usize - 1, "the message sits at depth 2");
        assert_eq!(element.get_child("body", "jabber:client").map(minidom::Element::text).as_deref(), Some("after"));
    }

    #[tokio::test]
    async fn reads_go_through_the_filter() {
        let (mut server, client) = tokio::io::duplex(64);
        let mut limited = DepthLimit::with_limit(tokio::io::BufReader::with_capacity(5, client), 2);
        let xml = format!("{HEADER}<a><b>gone</b>kept</a>");
        let writer = tokio::spawn(async move {
            server.write_all(xml.as_bytes()).await.expect("writes");
        });
        let mut out = String::new();
        limited.read_to_string(&mut out).await.expect("reads");
        writer.await.expect("wrote");
        assert_eq!(out, format!("{HEADER}<a>kept</a>"));
    }
}
