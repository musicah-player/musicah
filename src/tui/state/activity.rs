//! Work in progress, announced above the list.

use super::AppState;

/// What happens to a background activity, and to its result, when the user
/// opens another view in the meantime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    /// Its result is a new view: moving elsewhere means giving up on it.
    Page,
    /// A change to the library: it always completes, and its result is shown
    /// only if the user is still waiting for it.
    Library,
    /// Its result is played: playing something else means giving up on it.
    Play,
    /// Never changes the view.
    Background,
}

/// Something running in the background, announced on screen.
#[derive(Clone, Debug)]
pub(super) struct Activity {
    pub(super) id: u64,
    pub(super) kind: ActivityKind,
    pub(super) message: String,
}

impl AppState {
    /// Announces a background activity. The returned id goes with its job.
    pub fn begin_activity(&mut self, kind: ActivityKind, message: String) -> u64 {
        match kind {
            ActivityKind::Page => self.abandon_page(),
            ActivityKind::Play => self.abandon_play(),
            ActivityKind::Library | ActivityKind::Background => {}
        }
        self.last_activity += 1;
        self.activities.push(Activity {
            id: self.last_activity,
            kind,
            message,
        });
        self.last_activity
    }

    /// Ends an activity. `None` if the user gave up on it.
    pub fn finish_activity(&mut self, id: u64) -> Option<ActivityKind> {
        let index = self
            .activities
            .iter()
            .position(|activity| activity.id == id)?;
        Some(self.activities.remove(index).kind)
    }

    /// The user moved on: nothing in progress may change the view any more.
    pub fn abandon_page(&mut self) {
        self.activities
            .retain(|activity| activity.kind != ActivityKind::Page);
        for activity in &mut self.activities {
            if activity.kind == ActivityKind::Library {
                activity.kind = ActivityKind::Background;
            }
        }
    }

    /// The user chose what to play: nothing in progress may replace it.
    pub fn abandon_play(&mut self) {
        self.activities
            .retain(|activity| activity.kind != ActivityKind::Play);
    }

    /// The latest activity in progress.
    pub fn busy_message(&self) -> Option<&str> {
        self.activities
            .last()
            .map(|activity| activity.message.as_str())
    }
}
