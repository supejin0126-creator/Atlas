//! Strongly-typed domain identifiers shared across Atlas crates.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! define_uuid_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// Creates a new random UUIDv4 identifier.
            #[must_use]
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }

            /// Wraps an existing UUID.
            #[must_use]
            pub const fn from_uuid(id: Uuid) -> Self {
                Self(id)
            }

            /// Returns the underlying UUID.
            #[must_use]
            pub const fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self)
            }
        }

        impl From<Uuid> for $name {
            fn from(value: Uuid) -> Self {
                Self(value)
            }
        }
    };
}

define_uuid_id!(
    /// Unique identifier for an indexed or managed local file.
    FileId
);
define_uuid_id!(
    /// Unique identifier for a knowledge graph node.
    NodeId
);
define_uuid_id!(
    /// Unique identifier for a knowledge graph edge.
    EdgeId
);
define_uuid_id!(
    /// Unique identifier for a tag.
    TagId
);
define_uuid_id!(
    /// Unique identifier for a user collection.
    CollectionId
);
define_uuid_id!(
    /// Unique identifier for an indexing job.
    IndexJobId
);
define_uuid_id!(
    /// Unique identifier for a soundboard item.
    SoundId
);
define_uuid_id!(
    /// Unique identifier for a vocabulary entry.
    VocabularyId
);
define_uuid_id!(
    /// Unique identifier for a vocabulary deck.
    VocabularyDeckId
);
define_uuid_id!(
    /// Unique identifier for a vocabulary learning record.
    LearningRecordId
);
define_uuid_id!(
    /// Unique identifier for a scheduled background task.
    TaskId
);
define_uuid_id!(
    /// Unique identifier for an extension or plugin.
    ExtensionId
);

/// Well-known and extensible identifier for Atlas modules.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModuleId {
    /// Core runtime & registry.
    Core,
    /// SQLite database, metadata store, and content store.
    Storage,
    /// Local file manager and explorer/dual-panel operations.
    Files,
    /// File discovery, watcher, and metadata/content extraction.
    Indexer,
    /// Unified full-text and metadata search engine.
    Search,
    /// 2D knowledge graph nodes, edges, and linking.
    Graph,
    /// Local audio library and MP3 soundboard playback.
    Soundboard,
    /// English vocabulary library, quiz, and spaced repetition.
    Vocabulary,
    /// Versioned extension and future local AI contracts.
    Extensions,
    /// Custom or third-party module identifier.
    Custom(String),
}

impl ModuleId {
    /// Returns a stable string slug for logging, diagnostics, and serialization.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Core => "atlas-core",
            Self::Storage => "atlas-storage",
            Self::Files => "atlas-files",
            Self::Indexer => "atlas-indexer",
            Self::Search => "atlas-search",
            Self::Graph => "atlas-graph",
            Self::Soundboard => "atlas-soundboard",
            Self::Vocabulary => "atlas-vocabulary",
            Self::Extensions => "atlas-extensions",
            Self::Custom(name) => name.as_str(),
        }
    }
}

impl fmt::Display for ModuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
