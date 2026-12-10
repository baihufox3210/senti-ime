pub mod context;
pub mod decoder;
pub mod engine;
pub mod english;
pub mod keymap;
pub mod lexicon;
pub mod llm;
pub mod phrases;
pub mod privacy;
pub mod punct;
pub mod segment;
pub mod syllable;

pub use engine::{Effect, Engine, EngineConfig};
pub use keymap::{Dachen, Keymap};
pub use lexicon::{EnglishLexicon, Lexicon, LexiconError, MemLexicon};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawKey {
    pub ch: char,
    pub hint: LangHint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LangHint {
    #[default]
    Auto,
    Zh,
    En,
}

impl RawKey {
    pub fn new(ch: char) -> Self {
        RawKey {
            ch,
            hint: LangHint::Auto,
        }
    }
}

pub fn raw_from_str(s: &str) -> Vec<RawKey> {
    s.chars().map(RawKey::new).collect()
}
