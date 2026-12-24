//! Short, in-memory context for English input. Never persisted or logged.
use crate::keymap::codes;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct CodeContext {
    tail: String,
    active: bool,
    last: Option<Instant>,
}

impl CodeContext {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn active(&self) -> bool {
        self.active
    }
    pub fn feed(&mut self, key: u8, ch: Option<char>, now: Instant) -> bool {
        if self
            .last
            .is_some_and(|t| now.duration_since(t) > Duration::from_secs(30))
        {
            self.reset();
        }
        self.last = Some(now);
        let c = match key {
            codes::RETURN => '\n',
            codes::SPACE | codes::TAB => ' ',
            codes::BACKSPACE => {
                self.tail.pop();
                return self.active;
            }
            _ => match ch {
                Some(c) if c.is_ascii() => c.to_ascii_lowercase(),
                _ => {
                    self.reset();
                    return false;
                }
            },
        };
        if c == ';' || (c == '\n' && self.tail.ends_with('\n')) {
            let old = self.active;
            self.reset();
            return old;
        }
        if self.tail.len() >= 128 {
            self.tail.remove(0);
        }
        self.tail.push(c);
        if self.active {
            return true;
        }
        let s = &self.tail;
        let token = s.split_ascii_whitespace().next_back().unwrap_or("");
        let dotted = token.split_once('.').is_some_and(|(a, b)| {
            !a.is_empty() && b.starts_with(|x: char| x.is_ascii_alphabetic())
        });
        self.active = dotted
            || [
                "=>", "==", "!=", "::", "->", "()", "{", "://", "&&", "||", "_",
            ]
            .iter()
            .any(|op| s.ends_with(op))
            || s.ends_with("insert into ")
            || s.ends_with("delete from ")
            || s.ends_with("create table ")
            || s.ends_with("order by ")
            || s.ends_with("group by ")
            || matches!(token, "select" | "const" | "import" | "def" | "var" | "fn")
                && c.is_whitespace();
        // Keep a SQL keyword intact even before its first separator.
        if token.len() >= 2
            && [
                "select", "insert", "update", "delete", "from", "where", "join", "alter", "create",
            ]
            .iter()
            .any(|keyword| keyword.starts_with(token))
        {
            return true;
        }
        self.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn type_text(ctx: &mut CodeContext, s: &str) -> bool {
        s.chars()
            .map(|c| {
                ctx.feed(
                    if c == '\n' { codes::RETURN } else { 0 },
                    Some(c),
                    Instant::now(),
                )
            })
            .last()
            .unwrap()
    }
    #[test]
    fn sql_with_real_predictor() {
        use crate::engine::Layout;
        use crate::keymap::{KeyChars, StaticKeymap};
        use crate::predictor::{Decision, LangPair, Predictor, PredictorConfig};
        let mut p = Predictor::new(LangPair::load_embedded(), PredictorConfig::default());
        let mut ctx = CodeContext::default();
        for c in "select * from wh1.receiptdetail rcd ".chars() {
            let shift = c == '*';
            let key = if c == ' ' {
                codes::SPACE
            } else {
                (0..128)
                    .find(|&k| StaticKeymap.chars_for(k, shift).and_then(|v| v.0) == Some(c))
                    .unwrap()
            };
            let now = Instant::now();
            let active = ctx.feed(
                key,
                StaticKeymap.chars_for(key, shift).and_then(|v| v.0),
                now,
            );
            p.update_config(PredictorConfig {
                enabled: !active,
                ..Default::default()
            });
            assert!(matches!(
                p.feed_key(key, shift, Layout::En, false, &StaticKeymap, now),
                Decision::None
            ));
        }
        assert_eq!(p.take_committed().unwrap().view_en.as_deref(), Some("rcd"));
    }
    #[test]
    fn protects_sql() {
        let mut ctx = CodeContext::default();
        assert!(type_text(&mut ctx, "SELECT * from wh1.receiptdetail "));
        for c in "rcd ".chars() {
            assert!(ctx.feed(0, Some(c), Instant::now()));
        }
        assert!(!type_text(&mut ctx, "; ghbdtn "));
        assert!(type_text(&mut ctx, "const some_id = foo()"));
        assert!(!type_text(&mut ctx, "\n\nhello. How are you?"));
    }
}
