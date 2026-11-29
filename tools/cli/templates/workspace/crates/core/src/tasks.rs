//! What a task's title is.

/// The longest title a task keeps, in characters.
pub const TITLE_LIMIT: usize = 80;

/// `raw` as a task's title: its words separated by one space, cut to
/// [`TITLE_LIMIT`] characters; `None` when it has no words.
pub fn clean_title(raw: &str) -> Option<String> {
    let title = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        return None;
    }
    Some(title.chars().take(TITLE_LIMIT).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_keeps_its_words_and_drops_the_space_around_them() {
        assert_eq!(clean_title("  buy   milk \n").as_deref(), Some("buy milk"));
    }

    #[test]
    fn a_title_with_no_words_is_none() {
        assert_eq!(clean_title(" \t "), None);
    }

    #[test]
    fn a_long_title_is_cut_to_the_limit() {
        let long = "a".repeat(TITLE_LIMIT + 10);
        assert_eq!(clean_title(&long).map(|t| t.chars().count()), Some(TITLE_LIMIT));
    }
}
