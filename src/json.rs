//! Reading the JSON of other programs and websites, where any field may be
//! missing, empty or of another type.

use serde_json::Value;

/// The text in `key`, unless it is blank.
pub(crate) fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).and_then(non_empty)
}

pub(crate) fn non_empty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The address of the largest image of a list of thumbnails; the last one if
/// their size is not known.
pub(crate) fn largest_thumbnail(thumbnails: &Value) -> Option<String> {
    let side = |thumbnail: &Value, key| thumbnail.get(key).and_then(Value::as_u64).unwrap_or(0);
    let (_, url) = thumbnails
        .as_array()?
        .iter()
        .filter_map(|thumbnail| {
            let area = side(thumbnail, "width").saturating_mul(side(thumbnail, "height"));
            Some((area, text(thumbnail, "url")?))
        })
        .max_by_key(|(area, _)| *area)?;
    Some(url)
}
