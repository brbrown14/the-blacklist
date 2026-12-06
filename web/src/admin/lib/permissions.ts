/**
 * Role-aware UI: which actions to offer.
 *
 * The server is the authority (`RequirePermission` on every admin route) and
 * returns the user's permissions in `GET /auth/me`. The names and the matrix
 * below copy crates/bb-api/src/auth/permissions.rs; the matrix is only a
 * fallback for an empty `permissions[]`.
 */
import type { Me, Role } from "../api/types";

export const PERMISSIONS = [
  "view",
  "view_audit",
  "claim_item",
  "review_claim",
  "override",
  "publish",
  "unpublish",
  "republish",
  "decide_merge",
  "undo_merge",
  "triage_tip",
  "resolve_dispute",
  "reveal_contact",
  "reanalyse",
  "approve_model",
  "dismiss_banner",
  "propose_lexicon",
  "edit_lexicon",
  "edit_sources",
  "manage_staff",
  "export_audit",
] as const;

export type Permission = (typeof PERMISSIONS)[number];

/** What a reviewer may not do (everything else is allowed). */
const ADMIN_ONLY: readonly Permission[] = [
  "republish",
  "approve_model",
  "edit_lexicon",
  "edit_sources",
  "manage_staff",
  "export_audit",
];

const MATRIX: Record<Role, readonly Permission[]> = {
  admin: PERMISSIONS,
  reviewer: PERMISSIONS.filter((permission) => !ADMIN_ONLY.includes(permission)),
  viewer: ["view"],
};

/** The role matrix of the API. */
export function roleAllows(role: Role, permission: Permission): boolean {
  return MATRIX[role].includes(permission);
}

/**
 * Whether to offer an action to this user. Uses the server's list when it
 * sent one, otherwise the role matrix. Row-level rules ("not own first
 * approval", "own disputes") are separate checks next to the action.
 */
export function can(me: Pick<Me, "role" | "permissions">, permission: Permission): boolean {
  if (me.permissions.length > 0) return me.permissions.includes(permission);
  return roleAllows(me.role, permission);
}

/** Read-only users see every screen but no action buttons. */
export function isReadOnly(me: Pick<Me, "role" | "permissions">): boolean {
  return !can(me, "review_claim");
}
