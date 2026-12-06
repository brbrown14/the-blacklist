//! Enums that mirror the Postgres enum types in
//! `docs/01-foundation-data-model/schema.md`.
//!
//! Every enum has a stable `snake_case` string form used in the database, in
//! JSON and in job payloads. `bb-db` binds `as_str()` with a cast
//! (`$1::entity_kind`) and reads `col::text` back through `FromStr`.

macro_rules! string_enum {
    (
        $(#[$meta:meta])*
        $name:ident ($pg:literal) { $( $(#[$vmeta:meta])* $variant:ident => $s:literal ),+ $(,)? }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, ::serde::Serialize, ::serde::Deserialize)]
        #[allow(missing_docs)] // variants are named by their string value
        pub enum $name {
            $( $(#[$vmeta])* #[serde(rename = $s)] $variant ),+
        }

        impl $name {
            /// Every value, in declaration order.
            pub const ALL: &'static [Self] = &[ $( Self::$variant ),+ ];

            /// Name of the Postgres enum type (or `text` when stored as text).
            pub const PG_TYPE: &'static str = $pg;

            /// The database / JSON string form.
            #[must_use]
            pub const fn as_str(&self) -> &'static str {
                match self { $( Self::$variant => $s ),+ }
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::std::str::FromStr for $name {
            type Err = $crate::error::Error;
            fn from_str(s: &str) -> ::std::result::Result<Self, Self::Err> {
                match s {
                    $( $s => Ok(Self::$variant), )+
                    other => Err($crate::error::Error::Invalid(format!(
                        concat!("unknown ", stringify!($name), ": {}"), other
                    ))),
                }
            }
        }
    };
}

pub(crate) use string_enum;

string_enum!(
    /// `entity_kind`
    EntityKind("entity_kind") {
        Band => "band",
        Person => "person",
        Label => "label",
        Festival => "festival",
        Release => "release",
        Org => "org",
    }
);

string_enum!(
    /// `entity_status`
    EntityStatus("entity_status") {
        Active => "active",
        Merged => "merged",
        Hidden => "hidden",
    }
);

string_enum!(
    /// `edge_kind`. Direction by kind: person → band (`member_of`), band →
    /// label (`released_on`), band ↔ band (`split_with`, stored once with
    /// `src_id < dst_id`), band → festival (`played_at`), person → org
    /// (`member_of_org`), band → release (`released`, `appears_on`), label →
    /// parent label (`sublabel_of`).
    EdgeKind("edge_kind") {
        MemberOf => "member_of",
        ReleasedOn => "released_on",
        SplitWith => "split_with",
        PlayedAt => "played_at",
        MemberOfOrg => "member_of_org",
        Collab => "collab",
        Released => "released",
        AppearsOn => "appears_on",
        SublabelOf => "sublabel_of",
    }
);

string_enum!(
    /// `date_precision` for partial real-world dates.
    DatePrecision("date_precision") {
        Day => "day",
        Month => "month",
        Year => "year",
        Unknown => "unknown",
    }
);

string_enum!(
    /// `claim_type`
    ClaimType("claim_type") {
        SelfIdentification => "self_identification",
        Lyrics => "lyrics",
        Imagery => "imagery",
        Statement => "statement",
        MemberOrgMembership => "member_org_membership",
        Conviction => "conviction",
        LabelAffiliation => "label_affiliation",
        Festival => "festival",
        Split => "split",
        Disavowal => "disavowal",
        AccusationOnly => "accusation_only",
        Denial => "denial",
    }
);

impl ClaimType {
    /// Human label for `/meta.claim_types` and the console.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::SelfIdentification => "Self-identification",
            Self::Lyrics => "Lyrics",
            Self::Imagery => "Imagery",
            Self::Statement => "Statement",
            Self::MemberOrgMembership => "Member's organisation membership",
            Self::Conviction => "Conviction",
            Self::LabelAffiliation => "Label affiliation",
            Self::Festival => "Festival appearance",
            Self::Split => "Split release",
            Self::Disavowal => "Disavowal",
            Self::AccusationOnly => "Accusation (unsubstantiated)",
            Self::Denial => "Denial",
        }
    }

    /// Claim types that describe an association with another entity rather
    /// than the band's own conduct.
    #[must_use]
    pub const fn is_association(&self) -> bool {
        matches!(self, Self::LabelAffiliation | Self::Festival | Self::Split)
    }
}

string_enum!(
    /// `claim_polarity`: `supports` = evidence of ties, `refutes` = evidence
    /// against.
    ClaimPolarity("claim_polarity") {
        Supports => "supports",
        Refutes => "refutes",
        Neutral => "neutral",
    }
);

string_enum!(
    /// `verdict` of Gate 2 (S5 NLI together with S4's subject result).
    Verdict("verdict") {
        Supported => "supported",
        Unsupported => "unsupported",
        WrongSubject => "wrong_subject",
        Unclear => "unclear",
    }
);

string_enum!(
    /// `model_status` in the model registry.
    ModelStatus("model_status") {
        Candidate => "candidate",
        AwaitingApproval => "awaiting_approval",
        Active => "active",
        Retired => "retired",
        Rejected => "rejected",
    }
);

string_enum!(
    /// `train_label_status`
    TrainLabelStatus("train_label_status") {
        Queued => "queued",
        Kept => "kept",
        Negative => "negative",
        Discarded => "discarded",
        SupersededByReview => "superseded_by_review",
    }
);

string_enum!(
    /// `review_status` of a claim.
    ReviewStatus("review_status") {
        Pending => "pending",
        Approved => "approved",
        Rejected => "rejected",
    }
);

string_enum!(
    /// `assessment_status`. `disputed` is reserved and never written
    /// (A-15, R-09).
    AssessmentStatus("assessment_status") {
        Draft => "draft",
        InReview => "in_review",
        Published => "published",
        Superseded => "superseded",
        Disputed => "disputed",
        Withdrawn => "withdrawn",
    }
);

string_enum!(
    /// `run_status`
    RunStatus("run_status") {
        Queued => "queued",
        Retrieving => "retrieving",
        Extracting => "extracting",
        Verifying => "verifying",
        Done => "done",
        Failed => "failed",
    }
);

string_enum!(
    /// `job_status`
    JobStatus("job_status") {
        Ready => "ready",
        Running => "running",
        Done => "done",
        Failed => "failed",
        Dead => "dead",
    }
);

string_enum!(
    /// `reputation_tier` of a source domain.
    ReputationTier("reputation_tier") {
        Primary => "primary",
        Reference => "reference",
        Journalism => "journalism",
        Research => "research",
        Crowd => "crowd",
        Unknown => "unknown",
    }
);

string_enum!(
    /// `staff_role`
    StaffRole("staff_role") {
        Admin => "admin",
        Reviewer => "reviewer",
        Viewer => "viewer",
    }
);

string_enum!(
    /// `dispute_status`
    DisputeStatus("dispute_status") {
        Open => "open",
        Investigating => "investigating",
        Upheld => "upheld",
        PartiallyUpheld => "partially_upheld",
        Rejected => "rejected",
        Closed => "closed",
    }
);

string_enum!(
    /// `tip_status`
    TipStatus("tip_status") {
        New => "new",
        Triaged => "triaged",
        Ingested => "ingested",
        Discarded => "discarded",
    }
);

string_enum!(
    /// `merge_status`
    MergeStatus("merge_status") {
        Pending => "pending",
        Merged => "merged",
        Distinct => "distinct",
        Deferred => "deferred",
    }
);

string_enum!(
    /// Why a published assessment replaced the previous one
    /// (`assessment.change_cause`, G-18).
    ChangeCause("text") {
        NewEvidence => "new_evidence",
        EvidenceRemoved => "evidence_removed",
        Disavowal => "disavowal",
        DisavowalContradicted => "disavowal_contradicted",
        ReviewDecision => "review_decision",
        AssociationChange => "association_change",
        MethodChange => "method_change",
        DormancyNoted => "dormancy_noted",
    }
);

impl ChangeCause {
    /// Public label (`/meta.change_causes`, wording contract in
    /// `docs/06-public-api-web/pages.md`).
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::NewEvidence => "New evidence",
            Self::EvidenceRemoved => "Evidence withdrawn or corrected",
            Self::Disavowal => "Public disavowal",
            Self::DisavowalContradicted => "Later evidence contradicts the disavowal",
            Self::ReviewDecision => "Reviewer decision",
            Self::AssociationChange => "Change in associations",
            Self::MethodChange => "Our method changed, not the evidence",
            Self::DormancyNoted => "Note added: no recent evidence found",
        }
    }
}

string_enum!(
    /// Which date a claim's `effective_date` came from.
    EffectiveSource("text") {
        Event => "event",
        Published => "published",
        FirstSeen => "first_seen",
    }
);

string_enum!(
    /// GPU mode: who holds the single card (`model-serving.md`).
    GpuMode("text") {
        Inference => "inference",
        Teacher => "teacher",
        Training => "training",
    }
);

string_enum!(
    /// Role of a model in the registry: a chain stage or the scorer.
    StageRole("text") {
        S1 => "s1",
        S2 => "s2",
        S3 => "s3",
        S4 => "s4",
        S5 => "s5",
        S6 => "s6",
        Scorer => "scorer",
    }
);

impl StageRole {
    /// The six chain stages in order, without the scorer.
    pub const CHAIN: &'static [Self] =
        &[Self::S1, Self::S2, Self::S3, Self::S4, Self::S5, Self::S6];
}

string_enum!(
    /// ONNX Runtime execution provider that ran a model.
    Provider("text") {
        Cuda => "cuda",
        Cpu => "cpu",
    }
);

string_enum!(
    /// `review.mode` (G-14): gate T1/T3/T4 before publishing, or publish
    /// unreviewed and review afterwards (personal profile).
    ReviewMode("text") {
        Before => "before",
        After => "after",
    }
);

string_enum!(
    /// `source_doc.access_basis` (I-05).
    AccessBasis("text") {
        Robots => "robots",
        ApiTerms => "api_terms",
        DumpLicence => "dump_licence",
        ManualUpload => "manual_upload",
    }
);

string_enum!(
    /// What the public API says about an entity's analysis (W-01).
    AnalysisState("text") {
        Published => "published",
        Pending => "pending",
        None => "none",
    }
);

string_enum!(
    /// `assessment_claim.role`
    ClaimRole("text") {
        Decisive => "decisive",
        Supporting => "supporting",
        Context => "context",
    }
);

/// External ID sources allowed in `entity_external_id.source`.
pub const EXTERNAL_ID_SOURCES: &[&str] = &[
    "mb", "wikidata", "discogs", "ma", "lastfm", "bandcamp", "bluesky",
];

#[cfg(test)]
mod tests {
    use std::fmt;
    use std::str::FromStr;

    use serde::{Deserialize, Serialize};

    use super::*;
    use crate::error::Error;

    fn round_trip<T>(all: &[T])
    where
        T: Copy
            + PartialEq
            + fmt::Debug
            + fmt::Display
            + FromStr<Err = Error>
            + Serialize
            + for<'a> Deserialize<'a>,
    {
        for v in all {
            let s = v.to_string();
            assert_eq!(&s.parse::<T>().unwrap(), v);
            let json = serde_json::to_string(v).unwrap();
            assert_eq!(json, format!("\"{s}\""));
            assert_eq!(&serde_json::from_str::<T>(&json).unwrap(), v);
        }
    }

    #[test]
    fn every_enum_round_trips() {
        round_trip(EntityKind::ALL);
        round_trip(EntityStatus::ALL);
        round_trip(EdgeKind::ALL);
        round_trip(DatePrecision::ALL);
        round_trip(ClaimType::ALL);
        round_trip(ClaimPolarity::ALL);
        round_trip(Verdict::ALL);
        round_trip(ModelStatus::ALL);
        round_trip(TrainLabelStatus::ALL);
        round_trip(ReviewStatus::ALL);
        round_trip(AssessmentStatus::ALL);
        round_trip(RunStatus::ALL);
        round_trip(JobStatus::ALL);
        round_trip(ReputationTier::ALL);
        round_trip(StaffRole::ALL);
        round_trip(DisputeStatus::ALL);
        round_trip(TipStatus::ALL);
        round_trip(MergeStatus::ALL);
        round_trip(ChangeCause::ALL);
        round_trip(EffectiveSource::ALL);
        round_trip(GpuMode::ALL);
        round_trip(StageRole::ALL);
        round_trip(Provider::ALL);
        round_trip(ReviewMode::ALL);
        round_trip(AccessBasis::ALL);
        round_trip(AnalysisState::ALL);
        round_trip(ClaimRole::ALL);
    }

    #[test]
    fn claim_type_has_twelve_values() {
        assert_eq!(ClaimType::ALL.len(), 12);
    }
}
