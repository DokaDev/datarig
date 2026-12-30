//! Whether the file of a profile is still open ([`Files`]): a session on a file closes it on its own
//! thread, some time after the app dropped the session, and may still write to it until then.

use std::sync::Arc;
use tokio::sync::watch;

#[derive(Default)]
struct Count {
    open: usize,
    ended: bool,
}

/// Counts the sessions of one connection that have a file open. The app keeps it with the
/// connection and gives it to each session ([`super::ConnectOptions::files`]); a driver whose sessions
/// open a file holds an [`OpenFile`] of it until that is closed.
#[derive(Clone, Debug)]
pub struct Files(Arc<watch::Sender<Count>>);

impl std::fmt::Debug for Count {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} open{}", self.open, if self.ended { ", ended" } else { "" })
    }
}

impl Default for Files {
    fn default() -> Self {
        Self(Arc::new(watch::channel(Count::default()).0))
    }
}

impl PartialEq for Files {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Files {}

impl Files {
    /// A session is about to open its file. `None` once the connection ended ([`Files::end`]): then it
    /// must not open it any more.
    pub fn open(&self) -> Option<OpenFile> {
        self.0
            .send_if_modified(|c| {
                c.open += usize::from(!c.ended);
                !c.ended
            })
            .then(|| OpenFile(self.clone()))
    }

    /// The connection ended: whether a session of it still has a file open. None opens one from now on.
    pub fn end(&self) -> bool {
        self.0.send_modify(|c| c.ended = true);
        self.any()
    }

    /// Whether a session has a file open.
    pub fn any(&self) -> bool {
        self.0.borrow().open > 0
    }

    /// Returns once no session has a file open.
    pub async fn closed(self) {
        // The sender is held here: it cannot fail.
        let _ = self.0.subscribe().wait_for(|c| c.open == 0).await;
    }
}

/// A session has a file open until this is dropped: after its connection closed.
#[derive(Debug)]
pub struct OpenFile(Files);

impl Drop for OpenFile {
    fn drop(&mut self) {
        self.0.0.send_modify(|c| c.open -= 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closed_with_the_last_session_and_none_opens_after_the_end() {
        let files = Files::default();
        let (a, b) = (files.open().unwrap(), files.open().unwrap());
        assert!(files.end());
        assert!(files.open().is_none(), "it ended");
        let closed = tokio::spawn(files.clone().closed());
        drop(a);
        tokio::task::yield_now().await;
        assert!(files.any() && !closed.is_finished());
        drop(b);
        closed.await.unwrap();
        assert!(!files.any());
    }
}
