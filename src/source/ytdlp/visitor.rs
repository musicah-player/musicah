//! The number YouTube gives to every anonymous visitor.
//!
//! yt-dlp reads it from the page of each video, which takes longer than all the
//! rest. Any answer of YouTube carries one, and with it the page is not needed.
//!
//! About one number in four is no good: YouTube gives URLs for it, but refuses
//! the audio, at once or after the first MiB, whatever the track. So the first
//! URL got with a number is tried, and a good number is kept, in memory only,
//! until YouTube refuses something.

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use crate::logging;
use crate::source::http::agent_with_timeout;

const VISITOR_URL: &str = "https://www.youtube.com/youtubei/v1/visitor_id?prettyPrint=false";
const REQUEST: &str =
    r#"{"context":{"client":{"clientName":"WEB","clientVersion":"2.20261201.01.00"}}}"#;
const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug)]
pub(super) struct Visitor {
    pub(super) number: String,
    /// Its URLs were seen to work.
    pub(super) proven: bool,
}

static VISITOR: Mutex<Option<Visitor>> = Mutex::new(None);

fn lock() -> MutexGuard<'static, Option<Visitor>> {
    VISITOR.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keeps the number found in an answer of YouTube, unless there is one already.
pub(crate) fn remember(answer: &str) {
    if let Some(visitor) = find(answer) {
        lock().get_or_insert_with(|| Visitor {
            number: visitor.to_owned(),
            proven: false,
        });
    }
}

/// The number in use, proven or not.
pub(super) fn known() -> Option<Visitor> {
    lock().clone()
}

/// Asks YouTube for another number, without putting it in use.
pub(super) fn another() -> Option<Visitor> {
    if cfg!(test) {
        return None;
    }
    let answer = agent_with_timeout(TIMEOUT)
        .post(VISITOR_URL)
        .header("Content-Type", "application/json")
        .header("User-Agent", "Mozilla/5.0")
        .send(REQUEST)
        .and_then(|mut response| response.body_mut().read_to_string());
    match answer {
        Ok(answer) => find(&answer).map(|number| Visitor {
            number: number.to_owned(),
            proven: false,
        }),
        Err(error) => {
            logging::info("yt-dlp", &format!("no visitor number: {error}"));
            None
        }
    }
}

/// Puts in use a number seen to work, unless there is one already.
pub(super) fn prove(number: &str) {
    let mut visitor = lock();
    if !visitor.as_ref().is_some_and(|v| v.proven) {
        *visitor = Some(Visitor {
            number: number.to_owned(),
            proven: true,
        });
    }
}

/// YouTube refused something to this number: the next track gets another one.
pub(super) fn forget(number: &str) {
    lock().take_if(|v| v.number == number);
}

/// YouTube refused the audio of a URL. It may not come from the number in use,
/// but another one costs little.
pub(super) fn forget_any() {
    *lock() = None;
}

fn find(answer: &str) -> Option<&str> {
    let (_, rest) = answer.split_once(r#""visitorData":""#)?;
    let (visitor, _) = rest.split_once('"')?;
    // It ends up among the options of yt-dlp, where ; and , separate.
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_%=".contains(c);
    (!visitor.is_empty() && visitor.chars().all(plain)).then_some(visitor)
}

#[cfg(test)]
mod tests {
    use super::find;

    #[test]
    fn finds_only_plain_numbers() {
        let answer = |v: &str| format!(r#"{{"responseContext":{{"visitorData":"{v}","x":1}}}}"#);
        assert_eq!(find(&answer("Cgt-A_b%3D%3D")), Some("Cgt-A_b%3D%3D"));
        assert_eq!(find(&answer("")), None);
        assert_eq!(find(&answer("a;player_client=tv")), None);
        assert_eq!(find(r#"{"contents":{}}"#), None);
    }
}
