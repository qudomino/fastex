use super::database::Database;
use super::input::Input;
use super::{Options, Run, Stop};
use std::borrow::Cow;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    At,
    /// What follows the `@`: the type of an entry, or a command.
    Type,
    /// The brace or parenthesis after the type.
    Open,
    Key,
    Comma,
    /// The name of a field or of a string.
    Name,
    Equals,
    /// A part of a value with its braces or quotation marks, a number or the name of a string.
    Part,
    Hash,
    Close,
}

/// A token and its bytes. Only white space comes between two tokens of an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub range: Range<usize>,
}

/// An entry or a command of a database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub tokens: Vec<Token>,
    /// Where BibTeX goes on looking for the next `@`.
    pub end: usize,
    /// What BibTeX says when it stops reading the item before its end.
    pub error: Option<String>,
}

/// The items that BibTeX reads in a database, as [`super::run`] does. Of `@comment` it reads
/// only the name, and finds items in the text after it. Behind an item that ends on the last
/// line it reads nothing.
pub fn items(database: &[u8]) -> Vec<Item> {
    let mut run = Run::new(&|_, _| None, &Options::default(), &|| false);
    let mut items = Vec::new();
    if run.define_known_strings().is_err() {
        return items;
    }
    run.databases.push(Database { name: run.null, input: Input::new(Cow::Borrowed(database)) });
    run.tokens = Some(Vec::new());
    run.line.move_to_end();
    while !run.databases[0].input.at_end() {
        let outcome = run.read_entry_or_command();
        let tokens = run.tokens.replace(Vec::new()).unwrap_or_default();
        if !tokens.is_empty() {
            let error = outcome.is_err().then(|| run.report.messages.pop().map(|m| m.text).unwrap_or_default());
            items.push(Item { tokens, end: run.offset().min(database.len()), error });
        }
        run.entry_key.clear();
        run.report.forget();
        if !matches!(outcome, Ok(()) | Err(Stop::Skip)) {
            break;
        }
    }
    items
}
