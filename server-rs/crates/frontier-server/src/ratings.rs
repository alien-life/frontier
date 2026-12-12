//! fr5_crucible_x360's rating file, persisted (X6, NOTES_X6 X6-4): the instances publish "crucible_ratings" {path, ratings[, changed]}
//! after each balanced match (frontier_features::crucible, X3-22); this applies it to the process's [`RatingsBook`] (which the feature
//! factory lays over the content store, so the next instance starts from it) and writes the file through the shell's Store (temp +
//! fsync + rename + `.prev`, statefile.py's rules; the Python's `_write_json`: `{hex id: rating}` with 2 decimals, sorted keys,
//! indent 1). At start the book reads the file ([`install`]).
//!
//! ```ignore
//! let ratings = ratings::install(&bus, &ctx.store, &bap, &frontier_host::content_root(&bap), &ctx.log);   // hold the Subscription
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;

use frontier_actor::{EventBus, Recipient, Subscription};
use frontier_host::pvp_ratings::{self, RatingsBook};
use frontier_instance::WorldEvent;
use frontier_shell::fields;
use frontier_shell::log::Logger;
use frontier_shell::store::Store;
use serde_json::{Map, Value as J};

pub const TOPIC: &str = "crucible_ratings";

/// What [`install`] made: the book (hand it to the activity host's feature factory) and the bus subscription (hold it).
pub struct Ratings {
    pub book: Arc<RatingsBook>,
    pub subscription: Option<Subscription>,
}

/// The writer's side of one event: apply it to the book -> (the file, the document) to write.
pub fn on_event(book: &RatingsBook, base: &Path, f: &J) -> Option<(PathBuf, Arc<J>)> {
    let (key, doc) = book.apply(f)?;
    Some((pvp_ratings::resolve(base, &key), doc))
}

/// Reads the rating file the settings name into a new book and subscribes the writer to the bus. Without fr5_crucible's balance
/// (no ratings path) the book stays empty and nothing is subscribed.
pub fn install(
    bus: &EventBus<WorldEvent>,
    store: &Store,
    bap: &Map<String, J>,
    base: &Path,
    log: &Logger,
) -> Ratings {
    let book = Arc::new(RatingsBook::new());
    let Some((key, path, problem)) = book.load(bap, base) else {
        return Ratings {
            book,
            subscription: None,
        };
    };
    log.write(
        "handler",
        fields![
            ("note", "crucible_ratings"),
            ("event", "loaded"),
            ("file", path.display().to_string()),
            ("key", key),
            (
                "players",
                book.all()
                    .first()
                    .and_then(|(_, d)| d.as_object().map(|o| o.len()))
                    .unwrap_or(0)
            ),
            ("problem", problem)
        ],
    );
    let (b, store, base, log) = (book.clone(), store.clone(), base.to_path_buf(), log.clone());
    let r = Recipient::from_sink("crucible ratings", move |ev: WorldEvent| {
        let WorldEvent::Custom {
            data: frontier_instance::Record::Other(o),
            ..
        } = &ev
        else {
            return;
        };
        let Some(f) = o.0.downcast_ref::<J>() else {
            return;
        };
        if let Some((path, doc)) = on_event(&b, &base, f) {
            if let Err(e) = store.write(path.clone(), &doc) {
                log.write(
                    "handler",
                    fields![
                        ("note", "crucible_ratings"),
                        ("event", "error"),
                        ("file", path.display().to_string()),
                        ("error", e.to_string())
                    ],
                );
            }
        }
    });
    let sub = bus.subscribe_filtered(
        r,
        |ev| matches!(ev, WorldEvent::Custom { topic, .. } if topic == TOPIC),
    );
    Ratings {
        book,
        subscription: Some(sub),
    }
}
