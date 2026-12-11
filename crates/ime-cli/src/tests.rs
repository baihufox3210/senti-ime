use super::*;

#[test]
fn sentences_turn_back_into_dachen_keys() {
    let lex = MemLexicon::from_tsv(
        "你\tㄋㄧˇ\t10\n他\tㄊㄚ\t10\n吃\tㄔ\t10\n飯\tㄈㄢˋ\t10\n了\tㄌㄜ˙\t10\n銀行\tㄧㄣˊ ㄏㄤˊ\t5\n",
    )
    .unwrap();
    let readings = lex.word_readings();
    let words = |w: &[&str]| -> Vec<String> { w.iter().map(|s| s.to_string()).collect() };
    assert_eq!(
        sentence_keys(&words(&["你", "吃飯了"]), &readings).as_deref(),
        Some("su3t z04xk7")
    );
    assert_eq!(
        sentence_keys(&words(&["他", "銀行"]), &readings).as_deref(),
        Some("w8 up6c;6")
    );
    assert_eq!(sentence_keys(&words(&["她"]), &readings), None);
}

fn ghost(text: &str, breaks: &[usize], phrase: bool) -> Option<Ghost> {
    Some(Ghost {
        text: text.into(),
        breaks: breaks.to_vec(),
        kind: if phrase {
            GhostKind::Phrase
        } else {
            GhostKind::Model
        },
    })
}

fn keyed(text: &str) -> Vec<(char, usize)> {
    text.chars().map(|c| (c, 3)).collect()
}

#[test]
fn ghost_tally_accepts_exact_ghosts_whole_and_others_word_by_word() {
    let mut t = GhostTally::default();
    let saved = t.sentence(&keyed("今天天氣很好喔"), |typed| match typed {
        "今" => ghost("天天", &[1], true),
        "今天天" => ghost("氣真不錯", &[1, 2], false),
        "今天天氣" => ghost("很好吧", &[2], false),
        "今天天氣很好" => ghost("嗎", &[], false),
        _ => None,
    });
    assert_eq!(saved, 5 + 2 + 5);
    assert_eq!(
        t,
        GhostTally {
            sentences: 1,
            chars: 7,
            keys: 21,
            asked: 4,
            presses: 3,
            phrase: GhostSource {
                shown: 1,
                exact: 1,
                partial: 0,
                first: 1,
                saved_chars: 2,
                saved_keys: 5,
            },
            word: GhostSource::default(),
            model: GhostSource {
                shown: 3,
                exact: 0,
                partial: 2,
                first: 2,
                saved_chars: 3,
                saved_keys: 7,
            },
        }
    );
}

#[test]
fn char_keys_count_the_dachen_keys_of_each_character() {
    let lex = MemLexicon::from_tsv("你\tㄋㄧˇ\t10\n吃飯\tㄔ ㄈㄢˋ\t10\n").unwrap();
    let readings = lex.word_readings();
    let words = vec!["你".to_string(), "吃飯".to_string()];
    assert_eq!(char_keys(&words, &readings), Some(vec![3, 2, 3]));
}
