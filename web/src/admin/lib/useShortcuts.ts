import { useEffect, useRef } from "react";

import {
  createShortcutMatcher,
  isEditableTarget,
  type ShortcutBinding,
} from "./shortcuts";

/**
 * Binds a shortcut table to the document while the component is mounted.
 *
 * Shortcuts never fire while a text field has focus, while a modifier is
 * held, or while a modal dialog is open (unless `allowInDialog`).
 */
export function useShortcuts<A extends string>(
  bindings: readonly ShortcutBinding<A>[],
  onAction: (action: A) => void,
  options: { enabled?: boolean; allowInDialog?: boolean } = {},
): void {
  const enabled = options.enabled ?? true;
  const allowInDialog = options.allowInDialog ?? false;
  const handlerRef = useRef(onAction);

  useEffect(() => {
    handlerRef.current = onAction;
  }, [onAction]);

  useEffect(() => {
    if (!enabled) return undefined;
    const matcher = createShortcutMatcher(bindings);

    function onKeyDown(event: KeyboardEvent): void {
      if (event.defaultPrevented || event.isComposing) return;
      if (!allowInDialog && document.querySelector("dialog[open]") !== null) return;
      const action = matcher.feed({
        key: event.key,
        ctrlKey: event.ctrlKey,
        metaKey: event.metaKey,
        altKey: event.altKey,
        inEditable: isEditableTarget(event.target),
        time: event.timeStamp,
      });
      if (action !== null) {
        event.preventDefault();
        handlerRef.current(action);
      }
    }

    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [bindings, enabled, allowInDialog]);
}
