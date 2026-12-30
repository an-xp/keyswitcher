//! Конвертация готового текста между раскладками EN↔RU (для выделенного
//! текста, Punto-стиль).
//!
//! Таблица соответствий строится из любой реализации [`KeyChars`]: для каждой
//! клавиши (без Shift и с Shift) берётся пара символов EN/RU и добавляется
//! в обе стороны: `en→ru` и `ru→en`. Символы, отсутствующие в таблице
//! (цифры, знаки, общие для обеих раскладок), проходят насквозь.
//!
//! Направление конвертации выбирается по большинству букв текста:
//! кириллица → EN, латиница → RU.

use std::collections::HashMap;

use crate::engine::Layout;
use crate::keymap::KeyChars;

/// Конвертер текста между парой раскладок.
pub struct LayoutConverter {
    en_to_ru: HashMap<char, char>,
    ru_to_en: HashMap<char, char>,
}

impl LayoutConverter {
    /// Строит таблицы соответствий из раскладки.
    pub fn new(km: &impl KeyChars) -> Self {
        let mut en_to_ru = HashMap::new();
        let mut ru_to_en = HashMap::new();
        for code in 0u8..=u8::MAX {
            for shift in [false, true] {
                let Some((Some(en), Some(ru))) = km.chars_for(code, shift) else {
                    continue;
                };
                if en != ru {
                    en_to_ru.insert(en, ru);
                    ru_to_en.insert(ru, en);
                }
            }
        }
        Self { en_to_ru, ru_to_en }
    }

    /// У символов нет алфавита. Для первого нажатия важна раскладка,
    /// для повторного — точная пара символов предыдущей замены.
    pub fn toggle_at_caret(
        &self,
        prefix: &str,
        current: Layout,
        previous: Option<&(String, String, Layout)>,
    ) -> Option<(usize, String, Layout)> {
        if let Some((original, inserted, target)) = previous {
            if !inserted.is_empty() && prefix.ends_with(inserted) {
                let reverse = match target {
                    Layout::Ru => Layout::En,
                    Layout::En => Layout::Ru,
                    Layout::Other => return None,
                };
                return Some((inserted.chars().count(), original.clone(), reverse));
            }
        }
        let last = prefix.chars().next_back()?;
        if !last.is_alphabetic() && !last.is_whitespace() {
            let (map, target) = match current {
                Layout::Ru => (&self.ru_to_en, Layout::En),
                Layout::En => (&self.en_to_ru, Layout::Ru),
                Layout::Other => return None,
            };
            return map.get(&last).map(|ch| (1, ch.to_string(), target));
        }
        self.at_caret(prefix)
    }

    /// Берём только слово слева от каретки. Раскладка определяется по тексту.
    pub fn at_caret(&self, prefix: &str) -> Option<(usize, String, Layout)> {
        let end = prefix.trim_end_matches(' ');
        // An isolated uppercase keyboard equivalent such as <AN (БФТ).
        // Never absorb an operator from a neighbouring expression like x<AN.
        let token = end.split_whitespace().next_back()?;
        let mut keys = token.chars();
        let leading_shift_symbol = keys.next().is_some_and(|c| {
            c.is_ascii_punctuation()
                && self
                    .en_to_ru
                    .get(&c)
                    .is_some_and(|r| is_cyrillic(*r) && r.is_uppercase())
        });
        let word =
            if leading_shift_symbol && token.len() >= 3 && keys.all(|c| c.is_ascii_uppercase()) {
                token
            } else {
                end.rsplit(|c: char| !c.is_alphabetic() && c != '-' && c != '\'')
                    .next()?
            };
        if word.is_empty() || (word.len() == end.len() && prefix.encode_utf16().count() >= 128) {
            return None;
        }
        let (mut text, target) = self.convert(word)?;
        text.push_str(&prefix[end.len()..]);
        Some((
            word.chars().count() + prefix.len() - end.len(),
            text,
            target,
        ))
    }

    /// Конвертирует текст в другую раскладку. Возвращает конвертированный
    /// текст и целевую раскладку (раскладка результата). `None` — конвертировать
    /// нечего: нет ни латинских, ни кириллических букв либо текст не изменился.
    pub fn convert(&self, text: &str) -> Option<(String, Layout)> {
        let (ru, en) = text.chars().fold((0usize, 0usize), |(ru, en), c| {
            (
                ru + usize::from(is_cyrillic(c)),
                en + usize::from(c.is_ascii_alphabetic()),
            )
        });
        if ru == 0 && en == 0 {
            return None;
        }
        // При равенстве выбираем ru→en: кириллица в выделении весомее.
        let (map, target) = if ru >= en {
            (&self.ru_to_en, Layout::En)
        } else {
            (&self.en_to_ru, Layout::Ru)
        };
        let converted: String = text
            .chars()
            .map(|c| map.get(&c).copied().unwrap_or(c))
            .collect();
        (converted != text).then_some((converted, target))
    }
}

fn is_cyrillic(c: char) -> bool {
    matches!(c, 'А'..='я' | 'Ё' | 'ё')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::StaticKeymap;

    fn convert(text: &str) -> Option<(String, Layout)> {
        LayoutConverter::new(&StaticKeymap).convert(text)
    }

    #[test]
    fn latin_to_cyrillic() {
        // «привет», набранное в EN-раскладке.
        assert_eq!(convert("ghbdtn"), Some(("привет".into(), Layout::Ru)));
        // Сохраняется регистр (пары с Shift).
        assert_eq!(convert("Ghbdtn"), Some(("Привет".into(), Layout::Ru)));
        // «hello», набранное в RU-раскладке (текст кириллический -> цель EN).
        assert_eq!(convert("руддщ"), Some(("hello".into(), Layout::En)));
    }

    #[test]
    fn cyrillic_to_latin() {
        assert_eq!(convert("привет"), Some(("ghbdtn".into(), Layout::En)));
        assert_eq!(convert("Привет"), Some(("Ghbdtn".into(), Layout::En)));
        assert_eq!(convert("ЁЖИК"), Some(("~:BR".into(), Layout::En)));
    }

    #[test]
    fn digits_and_symbols_pass_through() {
        // Цифры одинаковы в обеих раскладках — текст не меняется.
        assert_eq!(convert("123 +="), None);
        // Цифры остаются, буквы конвертируются.
        assert_eq!(
            convert("123 ghbdtn"),
            Some(("123 привет".into(), Layout::Ru))
        );
    }

    #[test]
    fn direction_by_majority_script() {
        // Больше кириллицы — конвертируем в EN, латиница проходит насквозь.
        assert_eq!(
            convert("abc привет"),
            Some(("abc ghbdtn".into(), Layout::En))
        );
        // Больше латиницы — в RU.
        assert_eq!(
            convert("ghbdtn abcde"),
            Some(("привет фисву".into(), Layout::Ru))
        );
    }

    #[test]
    fn punctuation_follows_direction() {
        // Обратный апостроф в EN — «ё» в RU.
        assert_eq!(convert("ghbdtn`"), Some(("приветё".into(), Layout::Ru)));
        // Кавычка-«э» в RU — апостроф в EN.
        assert_eq!(convert("э"), Some(("'".into(), Layout::En)));
    }

    #[test]
    fn empty_and_unconvertible() {
        assert_eq!(convert(""), None);
        assert_eq!(convert("!!! ???"), None);
    }
}

#[cfg(test)]
mod caret_tests {
    use super::*;
    use crate::keymap::StaticKeymap;
    #[test]
    fn option_respects_caret_and_preserves_neighbors() {
        let c = LayoutConverter::new(&StaticKeymap);
        for (prefix, expected) in [
            ("а у тебя в первом был E", "а у тебя в первом был У"),
            ("был Е", "был T"),
            ("😀 был ghbdtn ", "😀 был привет "),
            ("был привет", "был ghbdtn"),
        ] {
            let (n, replacement, _) = c.at_caret(prefix).unwrap();
            let mut left = prefix.to_owned();
            for _ in 0..n {
                left.pop();
            }
            assert_eq!(format!("{left}{replacement}&&?"), format!("{expected}&&?"));
        }
    }
    #[test]
    fn acronym_and_selection_boundaries() {
        let c = LayoutConverter::new(&StaticKeymap);
        assert_eq!(c.at_caret("это БФТ"), Some((3, "<AN".into(), Layout::En)));
        assert_eq!(c.at_caret("это <AN "), Some((4, "БФТ ".into(), Layout::Ru)));
        assert_eq!(c.at_caret("x<AN"), Some((2, "ФТ".into(), Layout::Ru)));
        assert_eq!(c.at_caret("это >AN"), Some((3, "ЮФТ".into(), Layout::Ru)));
        assert_eq!(c.convert("AN"), Some(("ФТ".into(), Layout::Ru)));
        assert_eq!(c.convert("ФТ"), Some(("AN".into(), Layout::En)));
        assert_eq!(c.convert("dtn"), Some(("вет".into(), Layout::Ru)));
    }

    #[test]
    fn repeat_option_keeps_punctuation_inside_converted_word() {
        let c = LayoutConverter::new(&StaticKeymap);
        for word in [
            "работает",
            "работает ",
            "люблю",
            "жизнь",
            "съешь",
            "Работает",
        ] {
            let (_, en, _) = c.toggle_at_caret(word, Layout::Ru, None).unwrap();
            if word == "работает" {
                assert_eq!(en, "hf,jnftn");
            }
            let prefix = format!("всё {en}");
            assert_eq!(
                c.toggle_at_caret(
                    &prefix,
                    Layout::En,
                    Some(&(word.to_owned(), en.clone(), Layout::En))
                ),
                Some((en.chars().count(), word.to_owned(), Layout::Ru))
            );
        }
    }

    #[test]
    fn punctuation_round_trip_uses_the_source_layout() {
        let c = LayoutConverter::new(&StaticKeymap);
        for (original, source, inserted, target) in [
            ("?", Layout::En, ",", Layout::Ru),
            ("?", Layout::Ru, "&", Layout::En),
            (",", Layout::En, "б", Layout::Ru),
            (",", Layout::Ru, "?", Layout::En),
        ] {
            let first = c
                .toggle_at_caret(&format!("ERP{original}"), source, None)
                .unwrap();
            assert_eq!(first, (1, inserted.to_owned(), target));
            let previous = (original.to_owned(), first.1, target);
            assert_eq!(
                c.toggle_at_caret(&format!("ERP{inserted}"), target, Some(&previous)),
                Some((1, original.to_owned(), source))
            );
        }
    }
    #[test]
    fn unrelated_comma_is_a_boundary() {
        let c = LayoutConverter::new(&StaticKeymap);
        assert_eq!(
            c.toggle_at_caret(
                "test,ghbdtn",
                Layout::En,
                Some(&("работает".into(), "hf,jnftn".into(), Layout::En))
            ),
            Some((6, "привет".to_owned(), Layout::Ru))
        );
    }

    #[test]
    fn option_converts_erp_before_question_mark() {
        let c = LayoutConverter::new(&StaticKeymap);
        let (count, text, target) = c.at_caret("был УКЗ").unwrap();
        assert_eq!(
            (count, format!("{text}?"), target),
            (3, "ERP?".to_owned(), Layout::En)
        );
    }
    #[test]
    fn option_skips_empty_and_truncated_prefixes() {
        let c = LayoutConverter::new(&StaticKeymap);
        for prefix in ["", "  ", &"a".repeat(128)] {
            assert_eq!(c.at_caret(prefix), None);
        }
    }
}
