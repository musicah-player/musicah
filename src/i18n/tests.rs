use super::en::EN;
use super::it::IT;
use super::*;

#[test]
fn default_language_is_english_and_toggle_switches() {
    assert_eq!(Language::default(), Language::En);
    assert_eq!(Language::En.toggle(), Language::It);
    assert_eq!(Language::It.toggle(), Language::En);
    assert_eq!(text(Language::En).f1_help, "F1 Help");
    assert_eq!(text(Language::It).f1_help, "F1 Aiuto");
}

#[test]
fn help_tables_have_matching_lengths() {
    assert_eq!(EN.help.len(), IT.help.len());
    assert!(!EN.help.is_empty());
}
