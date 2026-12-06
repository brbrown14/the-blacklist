//! The permission matrix of `authn-authz.md`. Roles come from `staff_user`
//! (R-01); every handler names the one permission it needs.

use bb_core::enums::StaffRole;

/// One row of the permission matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    /// View queues, drafts, claims, snapshots.
    View,
    /// View the audit log (reviewers: own actions and entity history).
    ViewAudit,
    /// Claim an item (soft lock).
    ClaimItem,
    /// Approve, reject, add or reclassify claims; answer spot checks.
    ReviewClaim,
    /// Set or clear a tier override.
    Override,
    /// Approve and publish assessments, mark reviewed, send back.
    Publish,
    /// Withdraw an assessment.
    Unpublish,
    /// Republish a withdrawn assessment.
    Republish,
    /// Decide a merge candidate, edit an entity.
    DecideMerge,
    /// Undo a merge (reviewers: within seven days).
    UndoMerge,
    /// Triage tips.
    TriageTip,
    /// Move and resolve disputes.
    ResolveDispute,
    /// Reveal a dispute contact (reviewers: only disputes they handle).
    RevealContact,
    /// Request re-analysis or re-scoring.
    Reanalyse,
    /// Approve or reject a model update.
    ApproveModel,
    /// Dismiss the review-load banner.
    DismissBanner,
    /// Propose a lexicon term (created inactive).
    ProposeLexicon,
    /// Edit and publish the lexicon.
    EditLexicon,
    /// Edit source reputation.
    EditSources,
    /// Manage staff users.
    ManageStaff,
    /// Export the audit log, run the chain check.
    ExportAudit,
}

impl Permission {
    /// Every permission.
    pub const ALL: &'static [Self] = &[
        Self::View,
        Self::ViewAudit,
        Self::ClaimItem,
        Self::ReviewClaim,
        Self::Override,
        Self::Publish,
        Self::Unpublish,
        Self::Republish,
        Self::DecideMerge,
        Self::UndoMerge,
        Self::TriageTip,
        Self::ResolveDispute,
        Self::RevealContact,
        Self::Reanalyse,
        Self::ApproveModel,
        Self::DismissBanner,
        Self::ProposeLexicon,
        Self::EditLexicon,
        Self::EditSources,
        Self::ManageStaff,
        Self::ExportAudit,
    ];

    /// Stable name, as listed in `GET /auth/me`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::View => "view",
            Self::ViewAudit => "view_audit",
            Self::ClaimItem => "claim_item",
            Self::ReviewClaim => "review_claim",
            Self::Override => "override",
            Self::Publish => "publish",
            Self::Unpublish => "unpublish",
            Self::Republish => "republish",
            Self::DecideMerge => "decide_merge",
            Self::UndoMerge => "undo_merge",
            Self::TriageTip => "triage_tip",
            Self::ResolveDispute => "resolve_dispute",
            Self::RevealContact => "reveal_contact",
            Self::Reanalyse => "reanalyse",
            Self::ApproveModel => "approve_model",
            Self::DismissBanner => "dismiss_banner",
            Self::ProposeLexicon => "propose_lexicon",
            Self::EditLexicon => "edit_lexicon",
            Self::EditSources => "edit_sources",
            Self::ManageStaff => "manage_staff",
            Self::ExportAudit => "export_audit",
        }
    }
}

/// Whether `role` holds `perm`.
#[must_use]
pub const fn allowed(role: StaffRole, perm: Permission) -> bool {
    match role {
        StaffRole::Admin => true,
        StaffRole::Viewer => matches!(perm, Permission::View),
        StaffRole::Reviewer => !matches!(
            perm,
            Permission::Republish
                | Permission::ApproveModel
                | Permission::EditLexicon
                | Permission::EditSources
                | Permission::ManageStaff
                | Permission::ExportAudit
        ),
    }
}

/// Names of the permissions a role holds.
#[must_use]
pub fn names(role: StaffRole) -> Vec<&'static str> {
    Permission::ALL
        .iter()
        .filter(|p| allowed(role, **p))
        .map(|p| p.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_holds_everything() {
        assert!(Permission::ALL
            .iter()
            .all(|p| allowed(StaffRole::Admin, *p)));
    }

    #[test]
    fn viewer_only_views() {
        assert_eq!(names(StaffRole::Viewer), vec!["view"]);
    }

    #[test]
    fn reviewer_matrix() {
        let r = StaffRole::Reviewer;
        for p in [
            Permission::Publish,
            Permission::ReviewClaim,
            Permission::UndoMerge,
            Permission::RevealContact,
            Permission::ProposeLexicon,
            Permission::ViewAudit,
        ] {
            assert!(allowed(r, p), "{p:?}");
        }
        for p in [
            Permission::Republish,
            Permission::ApproveModel,
            Permission::EditLexicon,
            Permission::EditSources,
            Permission::ManageStaff,
            Permission::ExportAudit,
        ] {
            assert!(!allowed(r, p), "{p:?}");
        }
    }
}
