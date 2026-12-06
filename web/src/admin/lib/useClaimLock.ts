import { useCallback, useEffect, useReducer, useRef } from "react";

import { acquireLock, releaseLock } from "../api/endpoints";
import { isProblemError } from "../api/problem";
import { INITIAL_LOCK, LOCK_HEARTBEAT_MS, lockReducer, type LockState } from "./lock";

/**
 * Holds the soft lock on an entity's review item while the caller is mounted:
 * acquires on mount, re-posts every few minutes (heartbeat), releases on
 * unmount and on page hide. Only a lock this tab actually took is released.
 */
export function useClaimLock(
  entityId: string,
  enabled: boolean,
): { lock: LockState; retry: () => void } {
  const [lock, dispatch] = useReducer(lockReducer, INITIAL_LOCK);
  const heldRef = useRef(false);

  const acquire = useCallback(
    (isActive: () => boolean): void => {
      dispatch({ type: "acquire" });
      acquireLock(entityId).then(
        (result) => {
          // Unmounted while the request was in flight: leave the lock to expire
          // by itself. Releasing here could delete a lock that a remount of the
          // same item has just taken.
          if (!isActive()) return;
          heldRef.current = true;
          dispatch({ type: "acquired", lockedUntil: result.locked_until });
        },
        (error: unknown) => {
          if (!isActive()) return;
          if (isProblemError(error) && error.status === 409) {
            heldRef.current = false;
            dispatch({
              type: "conflict",
              lockedBy: error.problem.locked_by ?? null,
              lockedUntil: error.problem.locked_until ?? null,
            });
          } else {
            dispatch({
              type: "failed",
              message: error instanceof Error ? error.message : "The lock could not be taken.",
            });
          }
        },
      );
    },
    [entityId],
  );

  useEffect(() => {
    if (!enabled) return undefined;
    let active = true;
    const isActive = (): boolean => active;

    acquire(isActive);
    const timer = window.setInterval(() => {
      if (document.visibilityState !== "hidden") acquire(isActive);
    }, LOCK_HEARTBEAT_MS);

    const onPageHide = (): void => {
      if (!heldRef.current) return;
      // keepalive lets the request outlive the page.
      void releaseLock(entityId, true).catch(() => undefined);
    };
    window.addEventListener("pagehide", onPageHide);

    return () => {
      active = false;
      window.clearInterval(timer);
      window.removeEventListener("pagehide", onPageHide);
      if (heldRef.current) {
        heldRef.current = false;
        void releaseLock(entityId).catch(() => undefined);
      }
      dispatch({ type: "released" });
    };
  }, [acquire, enabled, entityId]);

  const retry = useCallback((): void => {
    acquire(() => true);
  }, [acquire]);

  return { lock, retry };
}
