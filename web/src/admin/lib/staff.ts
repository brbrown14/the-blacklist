/** Client-side guards for staff changes. The server enforces the same rules. */
import type { Role, StaffUser } from "../api/types";

export interface StaffChange {
  role?: Role;
  active?: boolean;
}

type StaffLike = Pick<StaffUser, "id" | "role" | "active">;

/** Why a change must not be offered, or null when it may be. */
export function staffChangeBlocker(
  user: StaffLike,
  change: StaffChange,
  all: readonly StaffLike[],
  myId: string,
): string | null {
  const nextRole = change.role ?? user.role;
  const nextActive = change.active ?? user.active;
  if (user.id === myId && (nextRole !== user.role || !nextActive)) {
    return "You cannot change your own role or deactivate yourself.";
  }
  const isActiveAdmin = user.active && user.role === "admin";
  const staysActiveAdmin = nextActive && nextRole === "admin";
  if (isActiveAdmin && !staysActiveAdmin) {
    const otherAdmins = all.filter((u) => u.id !== user.id && u.active && u.role === "admin");
    if (otherAdmins.length === 0) return "This is the last active admin.";
  }
  return null;
}
