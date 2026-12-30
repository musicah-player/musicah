use super::*;

#[test]
fn default_language_is_english_and_toggle_switches() {
    assert_eq!(Language::default(), Language::En);
    assert_eq!(Language::En.toggle(), Language::It);
    assert_eq!(Language::It.toggle(), Language::En);
    assert_ne!(
        text(Language::En).pane_library,
        text(Language::It).pane_library
    );
}

/// Texts name keys by action, "{search}": a wrong name would stay on screen.
#[test]
fn keys_in_the_texts_are_those_of_real_actions() {
    let keys = crate::keymap::Keymap::default();
    for source in [include_str!("en.rs"), include_str!("it.rs")] {
        for name in source.split('"').skip(1).step_by(2) {
            let filled = keys.fill(name, text(Language::En));
            assert!(!filled.replace("{dir}", "").contains('{'), "{name}");
        }
    }
}
