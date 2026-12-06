/**
 * Screen 13: staff. Admin only. Adding a user, role changes and deactivation
 * need a recent sign-in (401 `reauth_required` otherwise); you cannot change
 * your own role (403 `own_account`) or remove the last active admin (409
 * `last_admin`).
 */
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState, type ReactElement } from "react";

import { createStaff, listStaff, patchStaff } from "../api/endpoints";
import { keys } from "../api/keys";
import { needsStepUp } from "../api/session";
import { ROLES, staffLabel, type Role, type StaffUser } from "../api/types";
import { ConfirmDialog, Dialog } from "../components/Dialog";
import { StepUpHint } from "../components/SessionDialog";
import {
  Badge,
  Button,
  EmptyState,
  ErrorNotice,
  Field,
  Loading,
  Notice,
  PageHeader,
  Select,
  TextInput,
  useNow,
} from "../components/ui";
import { formatDateTime } from "../lib/format";
import { useCan, useMe } from "../lib/me";
import { staffChangeBlocker, type StaffChange } from "../lib/staff";

/** A staff user's name as shown: display name, else email, else a short ID. */
function nameOf(user: Pick<StaffUser, "id" | "display_name" | "email">): string {
  if (user.display_name !== null && user.display_name.length > 0) return user.display_name;
  if (user.email !== null && user.email.length > 0) return user.email;
  return staffLabel(user.id);
}

function AddDialog({
  onClose,
  onDone,
}: {
  onClose: () => void;
  onDone: (name: string) => void;
}): ReactElement {
  const [form, setForm] = useState({
    oidc_sub: "",
    email: "",
    display_name: "",
    role: "reviewer" as Role,
  });
  const [touched, setTouched] = useState(false);
  // The API requires only the subject and the role; name and email are optional.
  const email = form.email.trim();
  const displayName = form.display_name.trim();
  const error =
    form.oidc_sub.trim().length === 0
      ? "Enter the identity-provider subject."
      : email.length > 0 && !/^[^\s@]+@[^\s@]+$/.test(email)
        ? "The email address is not valid."
        : null;
  const add = useMutation({
    mutationFn: () =>
      createStaff({
        oidc_sub: form.oidc_sub.trim(),
        email: email.length > 0 ? email : undefined,
        display_name: displayName.length > 0 ? displayName : undefined,
        role: form.role,
      }),
    onSuccess: (user) => {
      onDone(nameOf(user));
    },
  });
  return (
    <Dialog
      open
      onClose={onClose}
      title="Add a staff user"
      footer={
        <>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            variant="primary"
            busy={add.isPending}
            onClick={() => {
              setTouched(true);
              if (error === null) add.mutate();
            }}
          >
            Add
          </Button>
        </>
      }
    >
      <Field label="Display name (optional)">
        {({ id }) => (
          <TextInput
            id={id}
            value={form.display_name}
            onChange={(event) => {
              setForm({ ...form, display_name: event.target.value });
            }}
          />
        )}
      </Field>
      <Field label="Email (optional)">
        {({ id }) => (
          <TextInput
            id={id}
            type="email"
            value={form.email}
            onChange={(event) => {
              setForm({ ...form, email: event.target.value });
            }}
          />
        )}
      </Field>
      <Field
        label="Identity-provider subject"
        hint="The `sub` value the identity provider sends for this person."
        error={touched ? error : null}
      >
        {({ id, describedBy }) => (
          <TextInput
            id={id}
            aria-describedby={describedBy}
            value={form.oidc_sub}
            onChange={(event) => {
              setForm({ ...form, oidc_sub: event.target.value });
            }}
          />
        )}
      </Field>
      <Field label="Role">
        {({ id }) => (
          <Select
            id={id}
            value={form.role}
            onChange={(event) => {
              setForm({ ...form, role: event.target.value as Role });
            }}
          >
            {ROLES.map((role) => (
              <option key={role} value={role}>
                {role}
              </option>
            ))}
          </Select>
        )}
      </Field>
      {add.isError ? <ErrorNotice error={add.error} /> : null}
    </Dialog>
  );
}

interface Pending {
  user: StaffUser;
  change: StaffChange;
}

export function StaffScreen(): ReactElement {
  const queryClient = useQueryClient();
  const me = useMe();
  const now = useNow();
  const canManage = useCan("manage_staff");
  const staff = useQuery({ queryKey: keys.staff, queryFn: listStaff, enabled: canManage });
  const [adding, setAdding] = useState(false);
  const [pending, setPending] = useState<Pending | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const stale = needsStepUp(me.login_at, now);

  const refresh = (): void => {
    void queryClient.invalidateQueries({ queryKey: keys.staff });
  };
  const apply = useMutation({
    mutationFn: (p: Pending) => patchStaff(p.user.id, p.user.etag, p.change),
    onSuccess: (user) => {
      setPending(null);
      setDone(`${nameOf(user)}: ${user.role}, ${user.active ? "active" : "deactivated"}.`);
      refresh();
    },
  });

  if (!canManage) {
    return (
      <div>
        <PageHeader title="Staff" />
        <EmptyState>Only an admin can see and manage staff users.</EmptyState>
      </div>
    );
  }
  const users = staff.data?.items ?? [];

  return (
    <div>
      <PageHeader
        title="Staff"
        description="Who can use this console and with which role. Sign-in itself is handled by the identity provider."
        actions={
          <Button
            variant="primary"
            disabled={stale}
            onClick={() => {
              setDone(null);
              setAdding(true);
            }}
          >
            Add user
          </Button>
        }
      />
      {stale ? (
        <div className="mb-3">
          <StepUpHint what="Adding a user, changing a role or deactivating a user" />
        </div>
      ) : null}
      {done ? (
        <div className="mb-3">
          <Notice tone="ok" title={done}>
            {null}
          </Notice>
        </div>
      ) : null}
      {staff.isPending ? <Loading /> : null}
      {staff.isError ? (
        <ErrorNotice
          error={staff.error}
          onRetry={() => {
            void staff.refetch();
          }}
        />
      ) : null}
      {users.length > 0 ? (
        <table className="bb-table bg-white">
          <caption className="sr-only">Staff users</caption>
          <thead>
            <tr>
              <th scope="col">Name</th>
              <th scope="col">Email</th>
              <th scope="col">Role</th>
              <th scope="col">State</th>
              <th scope="col">Last sign-in</th>
              <th scope="col">Actions</th>
            </tr>
          </thead>
          <tbody>
            {users.map((user) => {
              const toggle: StaffChange = { active: !user.active };
              const toggleBlocker = staffChangeBlocker(user, toggle, users, me.id);
              return (
                <tr key={user.id}>
                  <td>
                    {nameOf(user)} {user.id === me.id ? <Badge tone="info">you</Badge> : null}
                  </td>
                  <td>{user.email ?? "—"}</td>
                  <td>
                    <label>
                      <span className="sr-only">Role of {nameOf(user)}</span>
                      <Select
                        value={user.role}
                        disabled={stale || user.id === me.id}
                        onChange={(event) => {
                          apply.reset();
                          setDone(null);
                          setPending({ user, change: { role: event.target.value as Role } });
                        }}
                      >
                        {ROLES.map((role) => (
                          <option key={role} value={role}>
                            {role}
                          </option>
                        ))}
                      </Select>
                    </label>
                  </td>
                  <td>
                    <Badge tone={user.active ? "ok" : "neutral"}>
                      {user.active ? "active" : "deactivated"}
                    </Badge>
                  </td>
                  <td>{user.last_login_at ? formatDateTime(user.last_login_at) : "never"}</td>
                  <td>
                    <Button
                      size="sm"
                      variant={user.active ? "danger" : "secondary"}
                      disabled={stale || toggleBlocker !== null}
                      title={toggleBlocker ?? undefined}
                      onClick={() => {
                        apply.reset();
                        setDone(null);
                        setPending({ user, change: toggle });
                      }}
                    >
                      {user.active ? "Deactivate" : "Reactivate"}
                    </Button>
                    {toggleBlocker !== null ? (
                      <div className="mt-1 text-xs text-slate-700">{toggleBlocker}</div>
                    ) : null}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      ) : null}

      {adding ? (
        <AddDialog
          onClose={() => {
            setAdding(false);
          }}
          onDone={(name) => {
            setAdding(false);
            setDone(`${name} added.`);
            refresh();
          }}
        />
      ) : null}
      {pending ? (
        <ConfirmDialog
          open
          title={
            pending.change.role !== undefined
              ? `Change ${nameOf(pending.user)} to ${pending.change.role}?`
              : pending.change.active === false
                ? `Deactivate ${nameOf(pending.user)}?`
                : `Reactivate ${nameOf(pending.user)}?`
          }
          confirmLabel="Confirm"
          busy={apply.isPending}
          onClose={() => {
            setPending(null);
          }}
          onConfirm={() => {
            if (staffChangeBlocker(pending.user, pending.change, users, me.id) === null) {
              apply.mutate(pending);
            }
          }}
        >
          <p>
            {staffChangeBlocker(pending.user, pending.change, users, me.id) ??
              "The change applies at once: their open sessions are ended, and it is recorded in the audit log."}
          </p>
          {apply.isError ? (
            <div className="mt-3">
              <ErrorNotice
                error={apply.error}
                onReload={() => {
                  setPending(null);
                  refresh();
                }}
              />
            </div>
          ) : null}
        </ConfirmDialog>
      ) : null}
    </div>
  );
}
