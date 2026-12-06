//! ID newtypes over `UUIDv7` (`cross-cutting-contracts.md`, "Identifiers").
//!
//! All primary keys are `UUIDv7` generated in the application, so an ID exists
//! before its insert and B-tree inserts stay local. `bb-db` binds them with
//! [`as_uuid`](EntityId::as_uuid); nothing outside `bb-db` names `sqlx`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::Error;

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            /// A fresh time-ordered (v7) ID.
            #[must_use]
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }

            /// The wrapped UUID, for binding in SQL.
            #[must_use]
            pub const fn as_uuid(&self) -> Uuid {
                self.0
            }

            /// First eight hex characters, for log lines and short stamps.
            #[must_use]
            pub fn short(&self) -> String {
                let mut s = self.0.simple().to_string();
                s.truncate(8);
                s
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl From<Uuid> for $name {
            fn from(u: Uuid) -> Self {
                Self(u)
            }
        }

        impl From<$name> for Uuid {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = Error;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s)
                    .map(Self)
                    .map_err(|_| Error::Invalid(format!("not a UUID: {s}")))
            }
        }
    };
}

id_type!(
    /// `entity.id`
    EntityId
);
id_type!(
    /// `entity_alias.id`
    AliasId
);
id_type!(
    /// `edge.id`
    EdgeId
);
id_type!(
    /// `source_doc.id`
    DocId
);
id_type!(
    /// `chunk.id`
    ChunkId
);
id_type!(
    /// `analysis_run.id`
    RunId
);
id_type!(
    /// `claim.id`
    ClaimId
);
id_type!(
    /// `assessment.id`
    AssessmentId
);
id_type!(
    /// `job.id`
    JobId
);
id_type!(
    /// `staff_user.id`
    StaffId
);
id_type!(
    /// `review_action.id`
    ReviewActionId
);
id_type!(
    /// `dispute.id`
    DisputeId
);
id_type!(
    /// `tip.id`
    TipId
);
id_type!(
    /// `merge_candidate.id`
    MergeCandidateId
);
id_type!(
    /// `model_version.id`
    ModelVersionId
);
id_type!(
    /// `train_label.id`
    TrainLabelId
);
id_type!(
    /// `spot_check.id`
    SpotCheckId
);
id_type!(
    /// `lexicon_term.id`
    LexiconTermId
);

/// The all-zero UUID used in the `edge` unique index for "no release".
pub const NIL_UUID: Uuid = Uuid::nil();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_order() {
        let a = EntityId::new();
        let b: EntityId = a.to_string().parse().unwrap();
        assert_eq!(a, b);
        assert_eq!(a.short().len(), 8);
        assert!("nope".parse::<EntityId>().is_err());
    }

    #[test]
    fn serde_is_transparent() {
        let id = ClaimId::new();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{id}\""));
    }
}
