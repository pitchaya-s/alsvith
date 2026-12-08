pub fn safe_text(text: &str) -> String {
    text.chars()
        .filter(|character| terminal_character(*character))
        .collect()
}

pub fn review_text(text: &str) -> String {
    let mut result = String::new();
    for character in text.chars() {
        if terminal_character(character) {
            result.push(character);
        } else {
            result.extend(character.escape_default());
        }
    }
    result
}

fn terminal_character(character: char) -> bool {
    matches!(character, '\n' | '\t')
        || (!character.is_control()
            && !matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}
