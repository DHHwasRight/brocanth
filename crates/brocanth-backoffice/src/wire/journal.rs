//! The audit journal across the wire (docs/backoffice.md §8, S10).
//!
//! The backoffice binary holds no journal store. Its [`RemoteJournal`]
//! queues each write the admin made and a task sends it as
//! `Ask::Journal`. The application ignores the entry's `who`: it names the
//! author from the session it resolves, with its own user label, and it
//! records only a write it served for that member of staff in the last
//! [`super::JOURNAL_WINDOW`].

use std::sync::{Mutex, OnceLock, PoisonError};

use brocanth_admin::journal::{AdminWrite, FieldChange, Journal, Written};
use serde::{Deserialize, Serialize};

use super::client::WireClient;

/// The most entries the backoffice queues. Past it an entry is dropped,
/// with one line on standard error that names its model and key.
pub const JOURNAL_QUEUE: usize = 1_024;

/// What a write did, owned. See [`Written`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Wrote {
    /// A create.
    Created,
    /// An edit.
    Updated,
    /// A delete.
    Deleted,
}

impl From<Written> for Wrote {
    fn from(written: Written) -> Wrote {
        match written {
            Written::Created => Wrote::Created,
            Written::Updated => Wrote::Updated,
            Written::Deleted => Wrote::Deleted,
        }
    }
}

impl From<Wrote> for Written {
    fn from(wrote: Wrote) -> Written {
        match wrote {
            Wrote::Created => Written::Created,
            Wrote::Updated => Written::Updated,
            Wrote::Deleted => Written::Deleted,
        }
    }
}

/// One column a write changed, owned. See [`FieldChange`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// The column.
    pub name: String,
    /// The value before.
    pub before: Option<String>,
    /// The value after.
    pub after: Option<String>,
}

/// One write the backoffice made, owned: the fields of [`AdminWrite`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntry {
    /// Who the backoffice says made it. The application ignores it.
    pub who: Option<String>,
    /// The model key.
    pub model: String,
    /// The table.
    pub table: String,
    /// The record's key as stored.
    pub key: String,
    /// What the record is called on screen.
    pub label: String,
    /// Created, updated or deleted.
    pub kind: Wrote,
    /// The columns that changed.
    pub fields: Vec<Change>,
}

impl JournalEntry {
    /// The admin's write, owned.
    pub fn of(write: &AdminWrite<'_>) -> JournalEntry {
        JournalEntry {
            who: write.who.map(str::to_string),
            model: write.model.to_string(),
            table: write.table.to_string(),
            key: write.key.to_string(),
            label: write.label.to_string(),
            kind: write.kind.into(),
            fields: write
                .fields
                .iter()
                .map(|change| Change {
                    name: change.name.clone(),
                    before: change.before.clone(),
                    after: change.after.clone(),
                })
                .collect(),
        }
    }

    /// Records this entry to `journal`, as written by `who`.
    pub fn record_to(&self, journal: &dyn Journal, who: Option<&str>) {
        let fields: Vec<FieldChange> = self
            .fields
            .iter()
            .map(|change| FieldChange {
                name: change.name.clone(),
                before: change.before.clone(),
                after: change.after.clone(),
            })
            .collect();
        journal.record(&AdminWrite {
            who,
            model: &self.model,
            table: &self.table,
            key: &self.key,
            label: &self.label,
            kind: self.kind.into(),
            fields: &fields,
        });
    }
}

type Queued = (String, JournalEntry);

/// The backoffice binary's journal: each write goes to the application.
///
/// [`Journal::record`] is synchronous and must not block, so it queues the
/// entry with the session of the request that made the write; a task on
/// the same runtime sends it. A full queue drops the entry and logs one
/// line. A crash loses what is queued, as a queued journal does today.
pub struct RemoteJournal {
    client: WireClient,
    queue: tokio::sync::mpsc::Sender<Queued>,
    waiting: Mutex<Option<tokio::sync::mpsc::Receiver<Queued>>>,
    sender: OnceLock<()>,
}

impl std::fmt::Debug for RemoteJournal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteJournal")
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}

impl RemoteJournal {
    pub(crate) fn new(client: WireClient) -> RemoteJournal {
        RemoteJournal::with_capacity(client, JOURNAL_QUEUE)
    }

    pub(crate) fn with_capacity(client: WireClient, capacity: usize) -> RemoteJournal {
        let (queue, waiting) = tokio::sync::mpsc::channel(capacity.max(1));
        RemoteJournal {
            client,
            queue,
            waiting: Mutex::new(Some(waiting)),
            sender: OnceLock::new(),
        }
    }

    /// Starts the task that sends the queue, once, on the runtime of the
    /// first write. Without a runtime the queue waits for one.
    fn start(&self) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        self.sender.get_or_init(|| {
            let waiting = self
                .waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(mut waiting) = waiting {
                let client = self.client.clone();
                tokio::spawn(async move {
                    while let Some((session, entry)) = waiting.recv().await {
                        if let Err(error) = client.send_journal(session, entry.clone()).await {
                            eprintln!(
                                "backoffice: the application did not record the write of `{}` \
                                 `{}`: {error}",
                                entry.model, entry.key
                            );
                        }
                    }
                });
            }
        });
    }

    /// Queues one entry for `session`. `false` when the queue was full and
    /// the entry was dropped.
    pub(crate) fn queue(&self, session: String, entry: JournalEntry) -> bool {
        let (model, key) = (entry.model.clone(), entry.key.clone());
        match self.queue.try_send((session, entry)) {
            Ok(()) => {
                self.start();
                true
            }
            Err(_) => {
                eprintln!(
                    "backoffice: the journal queue holds {JOURNAL_QUEUE} entries; the write of \
                     `{model}` `{key}` is not recorded\nhelp: check that the application answers \
                     --backoffice.data_url"
                );
                false
            }
        }
    }
}

impl Journal for RemoteJournal {
    fn record(&self, write: &AdminWrite<'_>) {
        let session = self.client.session();
        self.queue(session, JournalEntry::of(write));
    }
}
