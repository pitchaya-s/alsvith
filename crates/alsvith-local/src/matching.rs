pub fn fuzzy_score(value: &str, query: &str) -> Option<usize> {
    score_lowercase_query(value, &query.to_lowercase())
}

pub(crate) fn score_lowercase_query(value: &str, query: &str) -> Option<usize> {
    if query.is_empty() {
        return Some(0);
    }
    let value = value.to_lowercase();
    if let Some(offset) = value.find(query) {
        return Some(offset);
    }
    let mut haystack = value.chars();
    let mut score = 100;
    for needle in query.chars().filter(|character| !character.is_whitespace()) {
        let gap = haystack.position(|character| character == needle)?;
        score += gap;
    }
    Some(score)
}
