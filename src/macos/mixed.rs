//! Track scripts, not the contents of the word. Only suggest on explicit acceptance.
use crate::{
    engine::Layout,
    layout_convert::LayoutConverter,
    predictor::LangPair,
    spell::{self, SpellConfig},
};

#[derive(Default)]
pub(super) struct WordScripts {
    first: Option<Layout>,
    mixed: bool,
    code: bool,
}
impl WordScripts {
    pub fn letter(&mut self, layout: Layout, code: bool) {
        self.code |= code;
        self.mixed |= *self.first.get_or_insert(layout) != layout;
    }
    pub fn switched(&mut self, layout: Layout, retro: bool) {
        // A short-word fix on the separator belongs to the previous word.
        if self.first.is_none() {
            return;
        }
        if retro {
            self.first = Some(layout);
        } else {
            self.mixed = true;
        }
    }
    pub fn mixed(&self) -> bool {
        self.mixed
    }
    pub fn code(&self) -> bool {
        self.code
    }
}

pub(super) fn choices(
    word: &str,
    converter: &LayoutConverter,
    langs: &LangPair,
    personal: &[String],
    cfg: &SpellConfig,
) -> Vec<String> {
    let mut chars = word.chars();
    if !(4..=32).contains(&word.chars().count())
        || !chars.next().is_some_and(char::is_alphabetic)
        || !chars.all(char::is_lowercase)
        || personal.contains(&word.to_lowercase())
    {
        return vec![];
    }
    let mut ru = String::new();
    let mut en = String::new();
    let mut latin = false;
    let mut cyr = false;
    for c in word.chars() {
        let Some((other, _)) = converter.convert(&c.to_string()) else {
            return vec![];
        };
        if c.is_ascii_alphabetic() {
            latin = true;
            en.push(c);
            ru.push_str(&other);
        } else if matches!(c, 'А'..='я' | 'ё' | 'Ё') {
            cyr = true;
            ru.push(c);
            en.push_str(&other);
        } else {
            return vec![];
        }
    }
    if !latin || !cyr {
        return vec![];
    }
    let mut results = vec![];
    for (candidate, model) in [(&ru, &langs.ru), (&en, &langs.en)] {
        if candidate.chars().all(char::is_alphabetic) && model.valid(&candidate.to_lowercase()) {
            results.push(candidate.clone());
        }
    }
    if results.is_empty() {
        for candidate in [&ru, &en] {
            if candidate.chars().all(char::is_alphabetic) {
                results.extend(
                    spell::suggestions(langs, candidate, None, cfg)
                        .into_iter()
                        .filter(|s| s.freq >= 500)
                        .map(|s| s.text),
                );
            }
        }
    }
    results.truncate(cfg.max_suggestions);
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::StaticKeymap;
    #[test]
    fn switching_at_boundary_does_not_protect_next_word() {
        let mut scripts = WordScripts::default();
        scripts.switched(Layout::Ru, true);
        scripts.letter(Layout::En, false);
        assert!(!scripts.mixed());
        scripts.switched(Layout::Ru, true);
        scripts.letter(Layout::Ru, false);
        assert!(!scripts.mixed());
        scripts.switched(Layout::En, false);
        assert!(scripts.mixed());
    }
    #[test]
    fn mixed_word_guard() {
        let mut scripts = WordScripts::default();
        scripts.letter(Layout::En, true);
        scripts.letter(Layout::Ru, false);
        assert!(scripts.mixed() && scripts.code());
        let converter = LayoutConverter::new(&StaticKeymap);
        let langs = LangPair::load_embedded();
        let candidates = |word| {
            choices(
                word,
                &converter,
                &langs,
                &["тестtest".into()],
                &SpellConfig::default(),
            )
        };
        for (input, expected) in [
            ("приdtn", "привет"),
            ("рабоnftn", "работает"),
            ("выlyj", "видно"),
            ("heддщ", "hello"),
        ] {
            let proposed = candidates(input);
            assert!(
                proposed.iter().any(|s| s == expected),
                "{input} {proposed:?}"
            );
        }
        for word in [
            "тестTest",
            "тестtest",
            "Тест_SQL",
            "SQLкод",
            "idТест",
            "user2Я",
            "привет",
            "hello",
        ] {
            assert!(candidates(word).is_empty());
        }
        assert_eq!(converter.convert("dtn"), Some(("вет".into(), Layout::Ru)));
        assert_eq!(converter.convert("lyj"), Some(("дно".into(), Layout::Ru)));
    }
}
