//! Total Commander's detection expressions (design §4.1).
//!
//! A plugin's `ListGetDetectString` (WLX) or `ContentGetDetectString` (WDX)
//! tells Total Commander which files the plugin claims, as a small boolean
//! expression such as `MULTIMEDIA & (EXT="PDF" | EXT="DJVU")`. The viewer side
//! uses it to pick the plugin for F3: the first enabled plugin whose
//! expression matches a file is asked to open it.
//!
//! The grammar is the one the 2.13 SDK documents on its
//! `ListGetDetectString` page (<https://ghisler.github.io/WLX-SDK/listgetdetectstring.htm>):
//! `EXT`, `SIZE`, `[n]`, `FIND("…")`, `FINDI("…")`, `FORCE`, `MULTIMEDIA`,
//! comparisons `=`, `!=`, `<`, `>`, `<=`, `>=`, `!`, `&`, `|`, parentheses and
//! double-quoted strings. Precedence, strongest first: comparisons, `!`, `&`,
//! `|`.
//!
//! `MULTIMEDIA` is special: the SDK page says it is **always TRUE**. It does
//! not test whether the file is a media file; a plugin that has it in its
//! expression overrides Total Commander's built-in multimedia viewers.
//!
//! A string that cannot be read is an error here, not an empty expression:
//! the caller decides what to do with a plugin whose string is malformed (the
//! settings page can flag it; the viewer treats it as "try every file", as
//! §4.1 says an empty expression does).

use std::cmp::Ordering;
use std::fmt;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;

/// How many bytes of the file `[n]`, `FIND` and `FINDI` may look at: the SDK
/// page says "The first 8192 bytes can be checked for a match".
pub const HEAD_BYTES: usize = 8192;

/// The file as a detection expression sees it.
#[derive(Debug, Clone, Copy)]
pub struct DetectFile<'a> {
    /// The extension without its dot, as written; comparisons fold case.
    pub ext: &'a str,
    /// The size in bytes (`0` for a folder).
    pub size: u64,
    /// The first bytes of the file; only the first [`HEAD_BYTES`] are read.
    pub head: &'a [u8],
}

/// Why a detection expression could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectError {
    /// Where in the text reading stopped, counted in characters from 0.
    pub position: usize,
    /// What was wrong there.
    pub message: String,
}

impl fmt::Display for DetectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at character {})", self.message, self.position)
    }
}

impl std::error::Error for DetectError {}

/// A parsed detection expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectExpr {
    root: Node,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    /// `MULTIMEDIA` (always true) and the empty expression.
    Always,
    /// `FORCE`: true only when the user picks the plugin by hand.
    Force,
    Compare {
        operand: Operand,
        op: CompareOp,
        literal: Literal,
    },
    Find {
        text: String,
        ignore_case: bool,
    },
    Not(Box<Node>),
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Operand {
    Ext,
    Size,
    /// `[n]`: the n-th byte of the file, counting from 1.
    Byte(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompareOp {
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Literal {
    Text(String),
    Number(i64),
}

impl DetectExpr {
    /// The expression that matches every file: what an empty detection string
    /// means for a viewer plugin.
    pub fn catch_all() -> Self {
        Self { root: Node::Always }
    }

    /// Reads `text`. An empty (or whitespace-only) text is the catch-all
    /// expression, as an empty detection string is for a viewer plugin.
    pub fn parse(text: &str) -> Result<Self, DetectError> {
        let tokens = tokenize(text)?;
        if tokens.is_empty() {
            return Ok(Self::catch_all());
        }
        let mut parser = Parser { tokens, at: 0 };
        let root = parser.expression()?;
        match parser.peek() {
            Token::End => Ok(Self { root }),
            other => Err(DetectError {
                position: parser.at,
                message: format!("unexpected {other} after the expression"),
            }),
        }
    }

    /// Whether the expression has to look into the file's bytes at all.
    pub fn needs_head(&self) -> bool {
        fn walk(node: &Node) -> bool {
            match node {
                Node::Always | Node::Force => false,
                Node::Compare { operand, .. } => matches!(operand, Operand::Byte(_)),
                Node::Find { .. } => true,
                Node::Not(inner) => walk(inner),
                Node::And(left, right) | Node::Or(left, right) => walk(left) || walk(right),
            }
        }
        walk(&self.root)
    }

    /// Evaluates the expression for a file described ahead of time. `force`
    /// is true only when the user picks this plugin by hand.
    pub fn evaluate(&self, file: &DetectFile<'_>, force: bool) -> bool {
        evaluate(&self.root, file, force)
    }

    /// Evaluates the expression for `path`, reading the file's first bytes only
    /// when the expression looks at them. Blocking file I/O: call it from a
    /// background thread, never the UI thread.
    #[allow(clippy::disallowed_methods)]
    pub fn matches_path(&self, path: &Path, force: bool) -> bool {
        let metadata = std::fs::metadata(path).ok();
        let is_folder = metadata.as_ref().is_some_and(|data| data.is_dir());
        let size = metadata
            .as_ref()
            .filter(|data| data.is_file())
            .map_or(0, |data| data.len());
        let ext = if is_folder {
            ""
        } else {
            path.extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or("")
        };
        let head = if self.needs_head() {
            first_bytes(path)
        } else {
            Vec::new()
        };
        self.evaluate(
            &DetectFile {
                ext,
                size,
                head: &head,
            },
            force,
        )
    }
}

/// Reads at most [`HEAD_BYTES`] from the start of `path`. A folder, a missing
/// file or an unreadable one gives no bytes: expressions that ask for bytes
/// then simply do not match.
#[allow(clippy::disallowed_methods)]
fn first_bytes(path: &Path) -> Vec<u8> {
    let Ok(file) = File::open(path) else {
        return Vec::new();
    };
    let mut head = Vec::with_capacity(HEAD_BYTES);
    if let Err(error) = file.take(HEAD_BYTES as u64).read_to_end(&mut head) {
        tracing::debug!("reading the first bytes of {}: {error}", path.display());
    }
    head
}

fn evaluate(node: &Node, file: &DetectFile<'_>, force: bool) -> bool {
    match node {
        Node::Always => true,
        Node::Force => force,
        Node::Compare {
            operand,
            op,
            literal,
        } => compare(operand, *op, literal, file),
        Node::Find { text, ignore_case } => find(file.head, text, *ignore_case),
        Node::Not(inner) => !evaluate(inner, file, force),
        Node::And(left, right) => evaluate(left, file, force) && evaluate(right, file, force),
        Node::Or(left, right) => evaluate(left, file, force) || evaluate(right, file, force),
    }
}

fn compare(operand: &Operand, op: CompareOp, literal: &Literal, file: &DetectFile<'_>) -> bool {
    match operand {
        Operand::Ext => match literal {
            Literal::Text(wanted) => {
                let left = file.ext.to_ascii_lowercase();
                let right = wanted.to_ascii_lowercase();
                holds(op, left.cmp(&right))
            }
            // An extension compares with a string; `EXT=123` is not a text
            // match and so does not claim anything.
            Literal::Number(_) => false,
        },
        Operand::Size => match literal {
            Literal::Number(wanted) => holds(op, (file.size as i128).cmp(&(*wanted as i128))),
            Literal::Text(text) => match text.trim().parse::<i64>() {
                Ok(number) => holds(op, (file.size as i128).cmp(&(number as i128))),
                Err(_) => false,
            },
        },
        Operand::Byte(index) => {
            let Some(&byte) = index.checked_sub(1).and_then(|at| file.head.get(at)) else {
                // There is no such byte, so neither `[5]=1` nor `[5]!=1` holds.
                return false;
            };
            let value = literal_number(literal);
            match value {
                Some(number) => holds(op, (byte as i128).cmp(&number)),
                None => false,
            }
        }
    }
}

/// The number a literal stands for: a number as written, or a one-byte string
/// such as `"M"` as its byte value. A longer string is no byte.
fn literal_number(literal: &Literal) -> Option<i128> {
    match literal {
        Literal::Number(number) => Some(*number as i128),
        Literal::Text(text) => {
            let mut bytes = text.bytes();
            let first = bytes.next()?;
            bytes.next().is_none().then_some(first as i128)
        }
    }
}

fn holds(op: CompareOp, order: Ordering) -> bool {
    match op {
        CompareOp::Eq => order == Ordering::Equal,
        CompareOp::Ne => order != Ordering::Equal,
        CompareOp::Lt => order == Ordering::Less,
        CompareOp::Gt => order == Ordering::Greater,
        CompareOp::Le => order != Ordering::Greater,
        CompareOp::Ge => order != Ordering::Less,
    }
}

fn find(head: &[u8], needle: &str, ignore_case: bool) -> bool {
    if needle.is_empty() {
        return true;
    }
    let haystack = String::from_utf8_lossy(head);
    if ignore_case {
        haystack.to_lowercase().contains(&needle.to_lowercase())
    } else {
        haystack.contains(needle)
    }
}

// ---------------------------------------------------------------------------
// Reading the text
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    LParen,
    RParen,
    LBracket,
    RBracket,
    Bang,
    Amp,
    Pipe,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    Text(String),
    Number(i64),
    Word(String),
    End,
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Token::LParen => write!(f, "`(`"),
            Token::RParen => write!(f, "`)`"),
            Token::LBracket => write!(f, "`[`"),
            Token::RBracket => write!(f, "`]`"),
            Token::Bang => write!(f, "`!`"),
            Token::Amp => write!(f, "`&`"),
            Token::Pipe => write!(f, "`|`"),
            Token::Eq => write!(f, "`=`"),
            Token::Ne => write!(f, "`!=`"),
            Token::Lt => write!(f, "`<`"),
            Token::Gt => write!(f, "`>`"),
            Token::Le => write!(f, "`<=`"),
            Token::Ge => write!(f, "`>=`"),
            Token::Text(text) => write!(f, "\"{text}\""),
            Token::Number(number) => write!(f, "{number}"),
            Token::Word(word) => write!(f, "{word}"),
            Token::End => write!(f, "the end"),
        }
    }
}

fn fail(position: usize, message: impl Into<String>) -> DetectError {
    DetectError {
        position,
        message: message.into(),
    }
}

fn tokenize(text: &str) -> Result<Vec<Token>, DetectError> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let character = chars[at];
        if character.is_whitespace() {
            at += 1;
            continue;
        }
        match character {
            '(' => {
                tokens.push(Token::LParen);
                at += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                at += 1;
            }
            '[' => {
                tokens.push(Token::LBracket);
                at += 1;
            }
            ']' => {
                tokens.push(Token::RBracket);
                at += 1;
            }
            '!' => {
                if chars.get(at + 1) == Some(&'=') {
                    tokens.push(Token::Ne);
                    at += 2;
                } else {
                    tokens.push(Token::Bang);
                    at += 1;
                }
            }
            '&' => {
                tokens.push(Token::Amp);
                at += 1;
            }
            '|' => {
                tokens.push(Token::Pipe);
                at += 1;
            }
            '=' => {
                tokens.push(Token::Eq);
                at += 1;
            }
            '<' => {
                if chars.get(at + 1) == Some(&'=') {
                    tokens.push(Token::Le);
                    at += 2;
                } else {
                    tokens.push(Token::Lt);
                    at += 1;
                }
            }
            '>' => {
                if chars.get(at + 1) == Some(&'=') {
                    tokens.push(Token::Ge);
                    at += 2;
                } else {
                    tokens.push(Token::Gt);
                    at += 1;
                }
            }
            '"' => {
                let start = at;
                at += 1;
                let mut value = String::new();
                loop {
                    let Some(&next) = chars.get(at) else {
                        return Err(fail(start, "a quoted string is not closed"));
                    };
                    at += 1;
                    if next == '"' {
                        break;
                    }
                    value.push(next);
                }
                tokens.push(Token::Text(value));
            }
            character if character.is_ascii_digit() => {
                let start = at;
                let mut digits = String::new();
                while let Some(&next) = chars.get(at) {
                    if next.is_ascii_digit() {
                        digits.push(next);
                        at += 1;
                    } else {
                        break;
                    }
                }
                let number = digits.parse::<i64>().map_err(|_| {
                    fail(
                        start,
                        format!("`{digits}` is not a number this build reads"),
                    )
                })?;
                tokens.push(Token::Number(number));
            }
            character if character.is_ascii_alphabetic() || character == '_' => {
                let start = at;
                let mut word = String::new();
                while let Some(&next) = chars.get(at) {
                    if next.is_ascii_alphanumeric() || next == '_' {
                        word.push(next);
                        at += 1;
                    } else {
                        break;
                    }
                }
                let _ = start;
                tokens.push(Token::Word(word));
            }
            other => {
                return Err(fail(at, format!("unexpected character `{other}`")));
            }
        }
    }
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    /// Index of the next token; also the position used in error messages.
    at: usize,
}

impl Parser {
    fn peek(&self) -> Token {
        self.tokens.get(self.at).cloned().unwrap_or(Token::End)
    }

    fn next(&mut self) -> Token {
        let token = self.peek();
        if self.at < self.tokens.len() {
            self.at += 1;
        }
        token
    }

    fn expect(&mut self, wanted: &Token) -> Result<(), DetectError> {
        let got = self.next();
        if &got == wanted {
            Ok(())
        } else {
            Err(fail(self.at, format!("expected {wanted}, found {got}")))
        }
    }

    /// `or := and ( '|' and )*`
    fn expression(&mut self) -> Result<Node, DetectError> {
        let mut left = self.conjunction()?;
        while self.peek() == Token::Pipe {
            self.next();
            let right = self.conjunction()?;
            left = Node::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    /// `and := unary ( '&' unary )*`
    fn conjunction(&mut self) -> Result<Node, DetectError> {
        let mut left = self.unary()?;
        while self.peek() == Token::Amp {
            self.next();
            let right = self.unary()?;
            left = Node::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    /// `unary := '!' unary | '(' expression ')' | primary`
    fn unary(&mut self) -> Result<Node, DetectError> {
        match self.next() {
            Token::Bang => Ok(Node::Not(Box::new(self.unary()?))),
            Token::LParen => {
                let inner = self.expression()?;
                self.expect(&Token::RParen)?;
                Ok(inner)
            }
            token => self.primary(token),
        }
    }

    fn primary(&mut self, token: Token) -> Result<Node, DetectError> {
        match token {
            Token::Word(word) => self.word(&word),
            Token::LBracket => {
                let index = match self.next() {
                    Token::Number(number) if number >= 0 => number as usize,
                    other => {
                        return Err(fail(
                            self.at,
                            format!("expected a byte number after `[`, found {other}"),
                        ));
                    }
                };
                self.expect(&Token::RBracket)?;
                let op = self.compare_op()?;
                let literal = self.literal()?;
                Ok(Node::Compare {
                    operand: Operand::Byte(index),
                    op,
                    literal,
                })
            }
            other => Err(fail(self.at, format!("expected a test, found {other}"))),
        }
    }

    fn word(&mut self, word: &str) -> Result<Node, DetectError> {
        match word.to_ascii_uppercase().as_str() {
            "MULTIMEDIA" => Ok(Node::Always),
            "FORCE" => Ok(Node::Force),
            "FIND" | "FINDI" => {
                let ignore_case = word.eq_ignore_ascii_case("FINDI");
                self.expect(&Token::LParen)?;
                let text = match self.next() {
                    Token::Text(text) => text,
                    other => {
                        return Err(fail(
                            self.at,
                            format!("expected a quoted search text, found {other}"),
                        ));
                    }
                };
                self.expect(&Token::RParen)?;
                Ok(Node::Find { text, ignore_case })
            }
            "EXT" | "SIZE" => {
                let operand = if word.eq_ignore_ascii_case("EXT") {
                    Operand::Ext
                } else {
                    Operand::Size
                };
                let op = self.compare_op()?;
                let literal = self.literal()?;
                Ok(Node::Compare {
                    operand,
                    op,
                    literal,
                })
            }
            other => Err(fail(self.at, format!("unknown test `{other}`"))),
        }
    }

    fn compare_op(&mut self) -> Result<CompareOp, DetectError> {
        let op = match self.next() {
            Token::Eq => CompareOp::Eq,
            Token::Ne => CompareOp::Ne,
            Token::Lt => CompareOp::Lt,
            Token::Gt => CompareOp::Gt,
            Token::Le => CompareOp::Le,
            Token::Ge => CompareOp::Ge,
            other => {
                return Err(fail(
                    self.at,
                    format!("expected a comparison such as `=` or `>`, found {other}"),
                ));
            }
        };
        Ok(op)
    }

    fn literal(&mut self) -> Result<Literal, DetectError> {
        match self.next() {
            Token::Text(text) => Ok(Literal::Text(text)),
            Token::Number(number) => Ok(Literal::Number(number)),
            other => Err(fail(
                self.at,
                format!("expected a number or a quoted string, found {other}"),
            )),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn file<'a>(ext: &'a str, size: u64, head: &'a [u8]) -> DetectFile<'a> {
        DetectFile { ext, size, head }
    }

    fn yes(text: &str, ext: &str, size: u64, head: &[u8]) -> bool {
        let expr = DetectExpr::parse(text).unwrap();
        expr.evaluate(&file(ext, size, head), false)
    }

    #[test]
    fn the_slisters_expression_claims_the_documents_it_lists() {
        let slister = r#"MULTIMEDIA& (EXT="PDF" | EXT="DJVU" | EXT="DJV"| EXT="XPS" | EXT="CBZ" | EXT="CBR" )"#;
        let expr = DetectExpr::parse(slister).unwrap();
        for ext in ["pdf", "PDF", "Djvu", "djvu", "djv", "xps", "cbz", "cbr"] {
            assert!(
                expr.evaluate(&file(ext, 10, b""), false),
                "{ext} should be claimed"
            );
        }
        for ext in ["txt", "avi", "mp4", "png", "", "pdfx", "djb"] {
            assert!(
                !expr.evaluate(&file(ext, 10, b""), false),
                "{ext} should not be claimed"
            );
        }
        assert!(!expr.needs_head(), "only EXT tests: no bytes to read");
    }

    #[test]
    fn the_vlisters_expression_claims_only_videos() {
        let vlister = r#"MULTIMEDIA & (EXT="AVI" | EXT="MKV" | EXT="MP4")"#;
        assert!(yes(vlister, "mp4", 1, b""));
        assert!(yes(vlister, "mkv", 1, b""));
        assert!(!yes(vlister, "pdf", 1, b""));
        assert!(!yes(vlister, "mp3", 1, b""));
    }

    #[test]
    fn multimedia_is_always_true_as_the_sdk_says() {
        // The SDK page: "MULTIMEDIA ... It is always TRUE"; it is not a test
        // of the file's type. This is why slister's leading MULTIMEDIA works.
        assert!(yes("MULTIMEDIA", "anything", 0, b""));
        assert!(yes("MULTIMEDIA", "", 0, b""));
        assert!(yes("MULTIMEDIA & EXT=\"PDF\"", "pdf", 0, b""));
        assert!(!yes("MULTIMEDIA & EXT=\"PDF\"", "txt", 0, b""));
    }

    #[test]
    fn the_empty_expression_matches_everything() {
        for text in ["", "   ", "\t\n"] {
            let expr = DetectExpr::parse(text).unwrap();
            assert_eq!(expr, DetectExpr::catch_all());
            assert!(expr.evaluate(&file("txt", 3, b"abc"), false));
            assert!(!expr.needs_head());
        }
    }

    #[test]
    fn and_binds_more_tightly_than_or() {
        // EXT="TXT" | EXT="PDF" & SIZE>10  ==  EXT="TXT" | (EXT="PDF" & SIZE>10)
        let text = r#"EXT="TXT" | EXT="PDF" & SIZE>10"#;
        assert!(yes(text, "txt", 1, b""));
        assert!(!yes(text, "pdf", 1, b""));
        assert!(yes(text, "pdf", 11, b""));
        // (EXT="TXT" | EXT="PDF") & SIZE>10
        let grouped = r#"(EXT="TXT" | EXT="PDF") & SIZE>10"#;
        assert!(!yes(grouped, "txt", 1, b""));
        assert!(yes(grouped, "txt", 11, b""));
    }

    #[test]
    fn not_applies_to_the_test_beside_it() {
        let text = r#"!EXT="TXT" & SIZE>=2"#;
        assert!(!yes(text, "txt", 10, b"xx"));
        assert!(yes(text, "pdf", 2, b"xx"));
        assert!(!yes(text, "pdf", 1, b"x"));
        assert!(yes(r#"!(EXT="TXT" | EXT="PDF")"#, "png", 0, b""));
        assert!(!yes(r#"!(EXT="TXT" | EXT="PDF")"#, "pdf", 0, b""));
    }

    #[test]
    fn ext_compares_without_case_and_only_as_a_string() {
        assert!(yes(r#"EXT="pdf""#, "PDF", 0, b""));
        assert!(yes(r#"EXT!="pdf""#, "txt", 0, b""));
        assert!(!yes(r#"EXT="pdf""#, "txt", 0, b""));
        assert!(!yes("EXT=123", "123", 0, b""));
        // Ordering on extensions is a plain case-folded text order.
        assert!(yes(r#"EXT>"a""#, "pdf", 0, b""));
        assert!(!yes(r#"EXT<"a""#, "pdf", 0, b""));
    }

    #[test]
    fn size_compares_as_a_number() {
        assert!(yes("SIZE=10", "x", 10, b""));
        assert!(yes("SIZE!=10", "x", 11, b""));
        assert!(yes("SIZE>10", "x", 11, b""));
        assert!(yes("SIZE>=10", "x", 10, b""));
        assert!(yes("SIZE<10", "x", 9, b""));
        assert!(yes("SIZE<=10", "x", 10, b""));
        assert!(!yes("SIZE>10", "x", 10, b""));
        assert!(yes(r#"SIZE > "10""#, "x", 11, b""));
        assert!(!yes(r#"SIZE > "ten""#, "x", 11, b""));
    }

    #[test]
    fn a_byte_is_counted_from_one_and_missing_bytes_never_hold() {
        let head = b"PNG\x89rest";
        assert!(yes(r#"[1]="P""#, "x", 8, head));
        assert!(yes("[4]=137", "x", 8, head));
        assert!(yes("[4]!=0", "x", 8, head));
        // Past the end of the file: neither = nor != can hold.
        assert!(!yes("[20]=1", "x", 8, head));
        assert!(!yes("[20]!=1", "x", 8, head));
        // Index 0 is not a byte.
        assert!(!yes("[0]=0", "x", 8, head));
        let expr = DetectExpr::parse("[1]=1").unwrap();
        assert!(expr.needs_head());
    }

    #[test]
    fn find_and_findi_look_inside_the_head() {
        let head = b"Hello World";
        assert!(yes(r#"FIND("World")"#, "txt", 11, head));
        assert!(!yes(r#"FIND("world")"#, "txt", 11, head));
        assert!(yes(r#"FINDI("world")"#, "txt", 11, head));
        assert!(!yes(r#"FINDI("planet")"#, "txt", 11, head));
        assert!(yes(r#"FIND("")"#, "txt", 11, head));
        assert!(DetectExpr::parse(r#"FIND("x")"#).unwrap().needs_head());
    }

    #[test]
    fn force_holds_only_when_the_plugin_is_picked_by_hand() {
        let expr = DetectExpr::parse(r#"FORCE | EXT="TXT""#).unwrap();
        assert!(expr.evaluate(&file("txt", 0, b""), false));
        assert!(!expr.evaluate(&file("pdf", 36, b""), false));
        assert!(expr.evaluate(&file("pdf", 36, b""), true));
        assert!(
            DetectExpr::parse("FORCE")
                .unwrap()
                .evaluate(&file("any", 0, b""), true)
        );
        assert!(
            !DetectExpr::parse("FORCE")
                .unwrap()
                .evaluate(&file("any", 0, b""), false)
        );
    }

    #[test]
    fn malformed_expressions_say_what_is_wrong() {
        for text in [
            r#"EXT="PDF"#,
            "EXT=",
            "SIZE >",
            "FIND(x)",
            "FIND(\"x\"",
            "(EXT=\"PDF\"",
            "EXT=\"PDF\")",
            "AND",
            "[1] =",
            "MULTIMEDIA &",
            "EXT=\"PDF\" EXT=\"TXT\"",
        ] {
            assert!(
                DetectExpr::parse(text).is_err(),
                "{text:?} should be refused"
            );
        }
        let error = DetectExpr::parse(r#"EXT="PDF" & &"#).unwrap_err();
        assert!(error.to_string().contains("character"), "{error}");
    }

    #[test]
    fn keywords_are_read_without_regard_to_case() {
        assert!(yes(r#"multimedia & ext="pdf""#, "pdf", 0, b""));
        assert!(yes(r#"findi("pdf")"#, "x", 3, b"PDF"));
    }

    #[test]
    fn matches_path_reads_the_file_only_when_it_has_to() {
        let directory =
            std::env::temp_dir().join(format!("nohrs-plugins-detect-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&directory);
        let pdf = directory.join("A SAMPLE.PDF");
        std::fs::write(&pdf, b"%PDF-1.7 says Hello").unwrap();
        let txt = directory.join("notes.txt");
        std::fs::write(&txt, b"hello world").unwrap();

        let by_ext = DetectExpr::parse(r#"EXT="pdf""#).unwrap();
        assert!(by_ext.matches_path(&pdf, false));
        assert!(!by_ext.matches_path(&txt, false));

        let by_content = DetectExpr::parse(r#"FIND("%PDF-") & SIZE>5"#).unwrap();
        assert!(by_content.matches_path(&pdf, false));
        assert!(!by_content.matches_path(&txt, false));

        // A folder has no extension and no bytes; an empty expression still
        // claims it (DirSizeCalcCharts has no detect string).
        let folder = directory.join("album.pdf");
        std::fs::create_dir_all(&folder).unwrap();
        assert!(!by_ext.matches_path(&folder, false));
        assert!(DetectExpr::catch_all().matches_path(&folder, false));

        // A file that is not there has no bytes to look at; an extension test
        // still reads the name it was given.
        assert!(!by_content.matches_path(&directory.join("gone.txt"), false));
        assert!(!by_ext.matches_path(&directory.join("gone.txt"), false));
        let _ = std::fs::remove_dir_all(directory);
    }
}
